//! Snowflake as a linked source and a change target, through the SQL API v2
//! (docs/CHANGE_TARGETS.md).
//!
//! * **Connect**: `https://<account>.snowflakecomputing.com/api/v2/statements` only (the host
//!   is derived from the account identifier, checked like a lake endpoint). A key pair JWT,
//!   a programmatic access token, or for reads the person's own identity (`on_behalf_of`: a
//!   workload identity token this server signs, accepted by an External OAuth integration).
//!   Every request fixes the session's time zone and output formats, so values read as text
//!   compare the same way every time.
//! * **Read**: `INFORMATION_SCHEMA` for columns and types, `SHOW PRIMARY KEYS` for the declared
//!   (not enforced) key, then one `SELECT` with every value as text, paged by result
//!   partitions. The read is pinned by its query id: within Time Travel retention,
//!   `AT(STATEMENT => <query id>)` reads the same rows.
//! * **Write-back** ([`SnowflakeTarget`]): one Snowflake Scripting block, so nothing depends on
//!   a session surviving between requests:
//!   1. `TRANSACTION_ABORT_ON_ERROR = TRUE` and a `LOCK_TIMEOUT` of 120 s for the session;
//!   2. the staging table (`CREATE TEMPORARY TABLE`) and its rows, **before** `BEGIN`, because
//!      DDL commits any open transaction silently;
//!   3. `BEGIN TRANSACTION`; the idempotency marker (`ALEPHGRID.APPLIED`, a `MERGE` that must
//!      insert exactly one row, when the owner made the table); the conditional `UPDATE … FROM`
//!      and `DELETE … USING` matching the key and every before-image (`EQUAL_NULL`), and the
//!      new rows where their key is absent; each statement's row count checked
//!      (`SQLROWCOUNT`), any difference raises, and the handler rolls back;
//!   4. `COMMIT`, returning the counts and each statement's query id.
//!
//!   The ledger records the attempt's query tag before the request is sent; the reconciler
//!   asks the marker table, then the write user's query history, by that tag. Time Travel is
//!   used only to prove the before-state: after the commit, the rows are counted in
//!   `BEFORE(STATEMENT => <update query id>)` and the receipt says whether they matched.
//!
//! Snowflake runs at READ COMMITTED and takes table locks for UPDATE, DELETE and MERGE. It does
//! not enforce primary keys, so the key of a new row is checked inside the transaction but a
//! row someone else inserts at the same moment can still duplicate it. That is in the
//! guarantee the review page states.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use alephgrid_core::sources::{RowChange, RowKind, SourceMoved, SourceUnavailable, WritebackRows};
use alephgrid_core::SourceLink;

use super::connectors::{Bearer, Cred, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::LakeConfig;
use super::outbound::{self, Http};
use super::postgres::SourceEntry;
use super::targets::{check_reviewed, ChangeTarget, CommitStatus, InDoubt, Intent, TargetCommit, TargetPreview, TargetShape};

/// Most rows one changeset writes back to Snowflake (they travel inside one statement).
pub const MAX_ROWS: u64 = 5_000;
/// Rows per staging `INSERT`.
const STAGE_ROWS: usize = 500;
/// The largest apply statement sent (the SQL API takes statements up to about 1 MB).
const MAX_STATEMENT_BYTES: usize = 900_000;
/// Rows a preview checks.
const PREVIEW_ROWS: usize = 1_000;
/// Rows whose before-state is checked in Time Travel after a commit.
const VERIFY_ROWS: usize = 100;
const POLL: Duration = Duration::from_millis(500);
const MAX_WAIT: Duration = Duration::from_secs(900);

// ------------------------------------------------------------------ names

/// An account identifier: `orgname-account`, or a locator with region and cloud
/// (`xy12345.us-east-2.aws`), letters, digits, `-` and `_` per label.
pub fn account_ok(account: &str) -> Result<()> {
    let ok = !account.is_empty()
        && account.len() <= 128
        && account.split('.').all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        && !account.to_ascii_lowercase().ends_with("snowflakecomputing.com");
    if !ok {
        bail!(crate::auth::bad_request("account is the account identifier (orgname-account, or a locator such as xy12345.us-east-2.aws), not a URL"));
    }
    Ok(())
}

/// The account's host (underscores become hyphens in host names).
pub fn host(account: &str) -> String {
    format!("{}.snowflakecomputing.com", account.to_ascii_lowercase().replace('_', "-"))
}

/// The key pair JWT: `iss` = `ACCOUNT.USER.SHA256:<fingerprint>`, `sub` = `ACCOUNT.USER`,
/// valid 59 minutes. The account part is the identifier before any region (upper case).
pub fn keypair_jwt(account: &str, user: &str, key: &ring::signature::RsaKeyPair, now: u64) -> Result<String> {
    if user.is_empty() {
        bail!(crate::auth::bad_request("a key pair needs the Snowflake user"));
    }
    let acct = account.split('.').next().unwrap_or(account).to_ascii_uppercase();
    let who = format!("{acct}.{}", user.to_ascii_uppercase());
    outbound::rs256_jwt(key, &json!({ "alg": "RS256", "typ": "JWT" }), &json!({ "iss": format!("{who}.{}", outbound::rsa_fingerprint(key)), "sub": who, "iat": now, "exp": now + 59 * 60 }))
}

/// A quoted identifier.
pub fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// A string literal: `'` doubled and `\` doubled (Snowflake reads backslash escapes inside
/// single-quoted strings).
pub fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

fn lit_or_null(v: Option<&str>) -> String {
    v.map(lit).unwrap_or_else(|| "NULL".into())
}

/// The type name the server writes in casts, from the catalog's `DATA_TYPE` and precision; only
/// names it knows.
pub fn type_name(data_type: &str, precision: Option<i64>, scale: Option<i64>) -> String {
    match data_type.to_ascii_uppercase().as_str() {
        "NUMBER" | "DECIMAL" | "NUMERIC" => format!("NUMBER({},{})", precision.unwrap_or(38).clamp(1, 38), scale.unwrap_or(0).clamp(0, 37)),
        "FLOAT" | "DOUBLE" | "REAL" | "FLOAT4" | "FLOAT8" | "DOUBLE PRECISION" => "FLOAT".into(),
        "TEXT" | "VARCHAR" | "STRING" | "CHAR" | "CHARACTER" => "TEXT".into(),
        "BOOLEAN" => "BOOLEAN".into(),
        "DATE" => "DATE".into(),
        "TIME" => "TIME".into(),
        "TIMESTAMP_NTZ" | "DATETIME" => "TIMESTAMP_NTZ".into(),
        "TIMESTAMP_LTZ" => "TIMESTAMP_LTZ".into(),
        "TIMESTAMP_TZ" => "TIMESTAMP_TZ".into(),
        "VARIANT" => "VARIANT".into(),
        "OBJECT" => "OBJECT".into(),
        "ARRAY" => "ARRAY".into(),
        "BINARY" | "VARBINARY" => "BINARY".into(),
        "GEOGRAPHY" => "GEOGRAPHY".into(),
        "GEOMETRY" => "GEOMETRY".into(),
        _ => "UNSUPPORTED".into(),
    }
}

fn semi(ty: &str) -> bool {
    matches!(ty, "VARIANT" | "OBJECT" | "ARRAY")
}

/// The DuckDB type a column is kept as.
pub fn duck_of(ty: &str) -> String {
    if let Some(rest) = ty.strip_prefix("NUMBER(") {
        let (p, s) = rest.trim_end_matches(')').split_once(',').unwrap_or(("38", "0"));
        let (p, s): (u32, u32) = (p.parse().unwrap_or(38), s.parse().unwrap_or(0));
        return if s == 0 && p <= 18 { "BIGINT".into() } else { format!("DECIMAL({p},{s})") };
    }
    match ty {
        "FLOAT" => "DOUBLE".into(),
        "BOOLEAN" => "BOOLEAN".into(),
        "DATE" => "DATE".into(),
        "TIME" => "TIME".into(),
        "TIMESTAMP_NTZ" => "TIMESTAMP".into(),
        _ => "VARCHAR".into(),
    }
}

/// Whether the server writes this type (semi-structured through `PARSE_JSON`).
pub fn writable(ty: &str) -> bool {
    ty.starts_with("NUMBER(") || matches!(ty, "FLOAT" | "TEXT" | "BOOLEAN" | "DATE" | "TIME" | "TIMESTAMP_NTZ" | "TIMESTAMP_LTZ" | "TIMESTAMP_TZ" | "VARIANT" | "OBJECT" | "ARRAY")
}

/// How a column is read as text.
fn render(col: &str, ty: &str) -> String {
    match ty {
        t if semi(t) => format!("TO_JSON({col})"),
        "GEOGRAPHY" | "GEOMETRY" => format!("ST_ASWKT({col})"),
        _ => format!("TO_VARCHAR({col})"),
    }
}

/// The session's formats and time zone on every request, so text compares the same way.
fn parameters(tag: Option<&str>) -> Value {
    let mut p = json!({
        "TIMEZONE": "UTC",
        "DATE_OUTPUT_FORMAT": "YYYY-MM-DD",
        "TIME_OUTPUT_FORMAT": "HH24:MI:SS.FF6",
        "TIMESTAMP_NTZ_OUTPUT_FORMAT": "YYYY-MM-DD HH24:MI:SS.FF6",
        "TIMESTAMP_LTZ_OUTPUT_FORMAT": "YYYY-MM-DD HH24:MI:SS.FF6 TZH:TZM",
        "TIMESTAMP_TZ_OUTPUT_FORMAT": "YYYY-MM-DD HH24:MI:SS.FF6 TZH:TZM",
        "BINARY_OUTPUT_FORMAT": "HEX",
    });
    if let Some(t) = tag {
        p["QUERY_TAG"] = json!(t);
    }
    p
}

// ------------------------------------------------------------------ the SQL API

/// One finished statement.
pub struct Statement {
    pub handle: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub partitions: usize,
    pub num_rows: u64,
}

/// A Snowflake account over the SQL API.
pub struct Client {
    http: Http,
    database: String,
    warehouse: String,
    role: Option<String>,
    bearer: Bearer,
}

fn cell(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn rows_of(data: &Value) -> Vec<Vec<Option<String>>> {
    data.as_array().into_iter().flatten().map(|r| r.as_array().into_iter().flatten().map(cell).collect()).collect()
}

/// A failed statement, classified: our own raised exceptions, lock timeouts, the rest.
fn failure(message: &str) -> anyhow::Error {
    if message.contains("alephgrid: the target moved") {
        anyhow!(SourceMoved("Snowflake moved since this change was reviewed: rows changed, went, or a new row's key is taken. Nothing was written, there or here. Refresh the table and ask for the change again.".into()))
    } else if message.contains("alephgrid: the target already holds") {
        anyhow!(SourceUnavailable("Snowflake already holds this change: an earlier attempt committed it. Approve it again to finish recording it here.".into()))
    } else if message.contains("LOCK_TIMEOUT") || message.to_ascii_lowercase().contains("lock") && message.to_ascii_lowercase().contains("wait") {
        anyhow!(SourceUnavailable(format!("Snowflake: the table stayed locked by another transaction ({message}); nothing was written. Try again.")))
    } else {
        anyhow!("Snowflake refused the statement: {message}")
    }
}

impl Client {
    pub async fn new(config: &LakeConfig, bearer: Bearer, write: bool) -> Result<Client> {
        let LakeConfig::Snowflake { account, warehouse, database, role, write_role, .. } = config else { bail!("not a Snowflake connection") };
        Ok(Client { http: Http::new(&host(account)).await?, database: database.clone(), warehouse: warehouse.clone(), role: if write { write_role.clone().or(role.clone()) } else { role.clone() }, bearer })
    }

    fn request(&self, method: reqwest::Method, url: reqwest::Url) -> Result<reqwest::RequestBuilder> {
        let mut r = self.http.client.request(method, url).bearer_auth(self.bearer.token()?.as_str()).header("Accept", "application/json").header("User-Agent", "alephgrid");
        if !self.bearer.kind.is_empty() {
            r = r.header("X-Snowflake-Authorization-Token-Type", self.bearer.kind);
        }
        Ok(r)
    }

    fn body(&self, sql: &str, tag: Option<&str>) -> Value {
        let mut b = json!({ "statement": sql, "timeout": MAX_WAIT.as_secs(), "database": self.database, "warehouse": self.warehouse, "parameters": parameters(tag) });
        if let Some(r) = &self.role {
            b["role"] = json!(r);
        }
        b
    }

    /// Run one statement and wait for it. A failure after the request may have reached
    /// Snowflake (a broken connection, a server error, a wait that ran out) is
    /// [`SourceUnavailable`] marked [`outbound::MaybeSent`].
    pub async fn run(&self, sql: &str, tag: Option<&str>) -> Result<Statement> {
        let mut url = self.http.url(&["api", "v2", "statements"])?;
        url.query_pairs_mut().append_pair("requestId", &uuid_of(&crate::auth::random_id())).append_pair("async", "false");
        let (mut status, _, mut body) = outbound::send_json(self.request(reqwest::Method::POST, url)?.json(&self.body(sql, tag)), "running a Snowflake statement").await?;
        let began = std::time::Instant::now();
        while status.as_u16() == 202 {
            let handle = body["statementHandle"].as_str().ok_or_else(|| anyhow!("Snowflake gave no statement handle"))?.to_string();
            if began.elapsed() > MAX_WAIT {
                return Err(anyhow!(SourceUnavailable(format!("the Snowflake statement {handle} took longer than {} s", MAX_WAIT.as_secs()))).context(outbound::MaybeSent));
            }
            tokio::time::sleep(POLL).await;
            let u = self.http.url(&["api", "v2", "statements", &handle])?;
            (status, _, body) = outbound::send_json(self.request(reqwest::Method::GET, u)?, "waiting for a Snowflake statement").await?;
        }
        if status.as_u16() == 422 {
            return Err(failure(body["message"].as_str().unwrap_or("the statement failed")));
        }
        if !status.is_success() {
            return Err(outbound::refused(status, &body, "Snowflake", |b| b["message"].as_str().map(str::to_string)));
        }
        let meta = &body["resultSetMetaData"];
        Ok(Statement {
            handle: body["statementHandle"].as_str().unwrap_or("").to_string(),
            columns: meta["rowType"].as_array().into_iter().flatten().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect(),
            rows: rows_of(&body["data"]),
            partitions: meta["partitionInfo"].as_array().map(|p| p.len()).unwrap_or(1).max(1),
            num_rows: meta["numRows"].as_u64().unwrap_or(0),
        })
    }

    /// The rows of result partition `i` (after the first).
    async fn partition(&self, handle: &str, i: usize) -> Result<Vec<Vec<Option<String>>>> {
        let mut u = self.http.url(&["api", "v2", "statements", handle])?;
        u.query_pairs_mut().append_pair("partition", &i.to_string());
        let (status, _, body) = outbound::send_json(self.request(reqwest::Method::GET, u)?, "reading a Snowflake result").await?;
        if !status.is_success() {
            return Err(outbound::refused(status, &body, "reading a Snowflake result", |b| b["message"].as_str().map(str::to_string)));
        }
        Ok(rows_of(&body["data"]))
    }

    fn col(st: &Statement, name: &str) -> Option<usize> {
        st.columns.iter().position(|c| c.eq_ignore_ascii_case(name))
    }

    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        let db = ident(&self.database);
        let st = self
            .run(&format!("SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TO_VARCHAR(COALESCE(ROW_COUNT, -1)) FROM {db}.INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA <> 'INFORMATION_SCHEMA' ORDER BY 1, 2 LIMIT 1000"), None)
            .await?;
        let keys = self.run(&format!("SHOW PRIMARY KEYS IN DATABASE {db}"), None).await.ok();
        let mut out = Vec::new();
        for r in &st.rows {
            let (schema, table) = (r[0].clone().unwrap_or_default(), r[1].clone().unwrap_or_default());
            let mut key: Vec<(i64, String)> = Vec::new();
            if let Some(k) = &keys {
                let (s, t, c, q) = (Self::col(k, "schema_name"), Self::col(k, "table_name"), Self::col(k, "column_name"), Self::col(k, "key_sequence"));
                if let (Some(s), Some(t), Some(c), Some(q)) = (s, t, c, q) {
                    for kr in &k.rows {
                        if kr[s].as_deref() == Some(schema.as_str()) && kr[t].as_deref() == Some(table.as_str()) {
                            key.push((kr[q].as_deref().and_then(|x| x.parse().ok()).unwrap_or(0), kr[c].clone().unwrap_or_default()));
                        }
                    }
                }
            }
            key.sort();
            let kind = match r[2].as_deref() {
                Some("VIEW") | Some("MATERIALIZED VIEW") => "view",
                Some("EXTERNAL TABLE") => "foreign",
                _ => "table",
            };
            out.push(SourceEntry { schema, table, kind: kind.into(), key: key.into_iter().map(|(_, c)| c).collect(), estimated_rows: r[3].as_deref().and_then(|x| x.parse().ok()).unwrap_or(-1) });
        }
        Ok(out)
    }

    fn qualified(&self, schema: &str, table: &str) -> String {
        format!("{}.{}.{}", ident(&self.database), ident(schema), ident(table))
    }

    pub async fn describe(&mut self, schema: &str, table: &str) -> Result<RemoteTable> {
        let db = ident(&self.database);
        let kind = self.run(&format!("SELECT TABLE_TYPE FROM {db}.INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {}", lit(schema), lit(table)), None).await?;
        let view = match kind.rows.first().and_then(|r| r[0].clone()) {
            None => bail!(crate::auth::not_found(format!("Snowflake has no table or view {schema}.{table} this connection may read"))),
            Some(k) => k.contains("VIEW"),
        };
        let cols = self
            .run(
                &format!(
                    "SELECT COLUMN_NAME, DATA_TYPE, TO_VARCHAR(NUMERIC_PRECISION), TO_VARCHAR(NUMERIC_SCALE) FROM {db}.INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY ORDINAL_POSITION",
                    lit(schema),
                    lit(table)
                ),
                None,
            )
            .await?;
        let mut key: Vec<String> = Vec::new();
        if !view {
            if let Ok(k) = self.run(&format!("SHOW PRIMARY KEYS IN TABLE {}", self.qualified(schema, table)), None).await {
                if let (Some(c), Some(q)) = (Self::col(&k, "column_name"), Self::col(&k, "key_sequence")) {
                    let mut ks: Vec<(i64, String)> = k.rows.iter().map(|r| (r[q].as_deref().and_then(|x| x.parse().ok()).unwrap_or(0), r[c].clone().unwrap_or_default())).collect();
                    ks.sort();
                    key = ks.into_iter().map(|(_, c)| c).collect();
                }
            }
        }
        let columns: Vec<RemoteColumn> = cols
            .rows
            .iter()
            .map(|r| {
                let ty = type_name(r[1].as_deref().unwrap_or(""), r[2].as_deref().and_then(|x| x.parse().ok()), r[3].as_deref().and_then(|x| x.parse().ok()));
                let name = r[0].clone().unwrap_or_default();
                RemoteColumn { key: key.contains(&name), writable: writable(&ty) && !view, duck: duck_of(&ty), name, ty }
            })
            .collect();
        if columns.is_empty() {
            bail!(crate::auth::bad_request(format!("{schema}.{table} has no columns this connection may read")));
        }
        Ok(RemoteTable { schema: schema.into(), table: table.into(), view, columns })
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let cols: Vec<String> = t.columns.iter().map(|c| render(&format!("t.{}", ident(&c.name)), &c.ty)).collect();
        let order: Vec<String> = t.key().iter().map(|&k| format!("t.{}", ident(&t.columns[k].name))).collect();
        let mut sql = format!("SELECT {} FROM {} t", cols.join(", "), self.qualified(&t.schema, &t.table));
        if !order.is_empty() {
            sql.push_str(&format!(" ORDER BY {}", order.join(", ")));
        }
        let first = self.run(&sql, None).await?;
        if first.num_rows > super::lake::MAX_ROWS {
            bail!(crate::auth::bad_request(format!("{}.{} has {} rows; a linked table holds at most {}", t.schema, t.table, first.num_rows, super::lake::MAX_ROWS)));
        }
        let ndjson = out.with_extension("ndjson");
        let mut sink = RowSink::create(&ndjson, t.columns.len())?;
        for r in &first.rows {
            sink.push(r)?;
        }
        for i in 1..first.partitions {
            for r in self.partition(&first.handle, i).await? {
                sink.push(&r)?;
            }
        }
        let rows = super::connectors::finish_read(sink, &ndjson, out, &t.columns).await?;
        let changed = self.run(&format!("SELECT TO_VARCHAR(SYSTEM$LAST_CHANGE_COMMIT_TIME({}))", lit(&self.qualified(&t.schema, &t.table))), None).await.ok().and_then(|s| s.rows.first().and_then(|r| r[0].clone()));
        Ok(RemoteRead {
            rows,
            source_rows: first.num_rows,
            snapshot: match changed {
                Some(c) => format!("query:{} commit:{c}", first.handle),
                None => format!("query:{}", first.handle),
            },
            high_water: None,
            replay: format!("a Snowflake read is pinned by its query id {}: within Time Travel retention, AT(STATEMENT => '{}') reads the same rows", first.handle, first.handle),
        })
    }
}

/// A 16-hex id as a UUID (the SQL API's `requestId`).
fn uuid_of(id: &str) -> String {
    let h: String = format!("{id}{}", crate::auth::random_id()).chars().filter(|c| c.is_ascii_hexdigit()).chain(std::iter::repeat('0')).take(32).collect();
    format!("{}-{}-4{}-8{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

// ------------------------------------------------------------------ the write

/// How one column takes part in a write.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteColumn {
    pub name: String,
    pub ty: String,
    pub key: bool,
    /// The workbook keeps it as the source's text: compared as text.
    pub as_text: bool,
}

/// What a write needs to know of the table.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteSpec {
    pub database: String,
    pub schema: String,
    pub table: String,
    pub columns: Vec<WriteColumn>,
}

impl WriteSpec {
    pub fn of(database: &str, link: &SourceLink, local_types: &[String]) -> Result<WriteSpec> {
        let columns = link
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| WriteColumn { name: c.source.clone(), ty: c.source_type.clone(), key: c.key, as_text: local_types.get(i).map(|t| t.eq_ignore_ascii_case("VARCHAR")).unwrap_or(true) })
            .collect();
        Ok(WriteSpec { database: database.into(), schema: link.schema.clone(), table: link.source_table.clone(), columns })
    }

    fn q(&self) -> String {
        format!("{}.{}.{}", ident(&self.database), ident(&self.schema), ident(&self.table))
    }

    fn key(&self) -> Vec<usize> {
        self.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect()
    }

    /// `t.col` equals the stage's text `s.<image><i>`, NULL-safe: as text when the workbook
    /// keeps the column as text, else cast to the column's type (timestamps to the microsecond).
    fn same(&self, i: usize, image: char) -> String {
        let c = &self.columns[i];
        let col = format!("t.{}", ident(&c.name));
        let stage = format!("s.{}", ident(&format!("{}{i}", image.to_ascii_uppercase())));
        if c.as_text || !writable(&c.ty) || semi(&c.ty) {
            format!("EQUAL_NULL({}, {stage})", render(&col, &c.ty))
        } else if c.ty.starts_with("TIMESTAMP") || c.ty == "TIME" {
            format!("EQUAL_NULL(DATE_TRUNC('MICROSECOND', {col}), CAST({stage} AS {}))", c.ty)
        } else {
            format!("EQUAL_NULL({col}, CAST({stage} AS {}))", c.ty)
        }
    }

    fn key_match(&self, image: char) -> String {
        self.key().iter().map(|&k| self.same(k, image)).collect::<Vec<_>>().join(" AND ")
    }

    fn before_match(&self) -> String {
        (0..self.columns.len()).map(|i| self.same(i, 'b')).collect::<Vec<_>>().join(" AND ")
    }

    /// The value the stage's after-image `s.A<i>` writes.
    fn assign(&self, i: usize) -> String {
        let c = &self.columns[i];
        let stage = format!("s.{}", ident(&format!("A{i}")));
        if semi(&c.ty) { format!("PARSE_JSON({stage})") } else { format!("CAST({stage} AS {})", c.ty) }
    }

    fn stage_ddl(&self) -> String {
        let n = self.columns.len();
        let cols: Vec<String> = ["\"ORD\" NUMBER".to_string(), "\"KIND\" TEXT".to_string()].into_iter().chain((0..n).map(|i| format!("\"B{i}\" TEXT"))).chain((0..n).map(|i| format!("\"A{i}\" TEXT"))).collect();
        format!("CREATE OR REPLACE TEMPORARY TABLE \"ALEPHGRID_STAGE\" ({})", cols.join(", "))
    }

    fn stage_rows(&self, rows: &WritebackRows) -> Vec<String> {
        let n = self.columns.len();
        let values: Vec<String> = rows
            .rows
            .iter()
            .enumerate()
            .map(|(ord, r)| {
                let kind = match r.kind {
                    RowKind::Update => "u",
                    RowKind::Delete => "d",
                    RowKind::Insert => "i",
                };
                let mut f = vec![ord.to_string(), lit(kind)];
                f.extend((0..n).map(|i| lit_or_null(r.before.get(i).and_then(|v| v.as_deref()))));
                f.extend((0..n).map(|i| lit_or_null(r.after.get(i).and_then(|v| v.as_deref()))));
                format!("({})", f.join(", "))
            })
            .collect();
        values.chunks(STAGE_ROWS).map(|c| format!("INSERT INTO \"ALEPHGRID_STAGE\" VALUES {}", c.join(", "))).collect()
    }
}

/// The idempotency marker of one write, as the block writes it.
pub struct Marker<'a> {
    pub workbook: &'a str,
    pub changeset: &'a str,
    pub attempt: &'a str,
    pub digest: &'a str,
}

/// Columns any update sets (refused when the source does not let the server write one).
pub fn set_columns(spec: &WriteSpec, rows: &WritebackRows) -> Result<Vec<usize>> {
    let mut set: Vec<usize> = Vec::new();
    for r in rows.rows.iter().filter(|r| r.kind == RowKind::Update) {
        for i in 0..spec.columns.len() {
            if r.before.get(i) != r.after.get(i) && !set.contains(&i) {
                if !writable(&spec.columns[i].ty) {
                    bail!(crate::auth::bad_request(format!("this change sets {:?}, a {} column the server does not write to Snowflake", spec.columns[i].name, spec.columns[i].ty)));
                }
                set.push(i);
            }
        }
    }
    set.sort();
    Ok(set)
}

/// The Snowflake Scripting block of one write (see the module's comment for its order).
pub fn apply_block(spec: &WriteSpec, rows: &WritebackRows, marker: Option<&Marker>) -> Result<String> {
    let set = set_columns(spec, rows)?;
    let (want_i, want_u, want_d) = rows.counts();
    let want_u = if set.is_empty() { 0 } else { want_u };
    let mut b = String::new();
    b.push_str("DECLARE\n  n_m INTEGER DEFAULT 1;\n  n_u INTEGER DEFAULT 0;\n  n_d INTEGER DEFAULT 0;\n  n_i INTEGER DEFAULT 0;\n");
    b.push_str("  q_u VARCHAR DEFAULT '';\n  q_d VARCHAR DEFAULT '';\n  q_i VARCHAR DEFAULT '';\n  at_ VARCHAR DEFAULT '';\n");
    b.push_str("  moved EXCEPTION (-20501, 'alephgrid: the target moved since review');\n  done EXCEPTION (-20502, 'alephgrid: the target already holds this change');\nBEGIN\n");
    b.push_str("  ALTER SESSION SET TRANSACTION_ABORT_ON_ERROR = TRUE;\n  ALTER SESSION SET LOCK_TIMEOUT = 120;\n");
    // The staging table before BEGIN: DDL commits any open transaction silently.
    b.push_str(&format!("  {};\n", spec.stage_ddl()));
    for ins in spec.stage_rows(rows) {
        b.push_str(&format!("  {ins};\n"));
    }
    b.push_str("  BEGIN TRANSACTION;\n");
    if let Some(m) = marker {
        b.push_str(&format!(
            "  MERGE INTO {}.\"ALEPHGRID\".\"APPLIED\" m USING (SELECT {} AS \"WORKBOOK\", {} AS \"CHANGESET\") x ON m.\"WORKBOOK\" = x.\"WORKBOOK\" AND m.\"CHANGESET\" = x.\"CHANGESET\" WHEN NOT MATCHED THEN INSERT (\"WORKBOOK\", \"CHANGESET\", \"ATTEMPT\", \"DIGEST\", \"APPLIED_AT\") VALUES (x.\"WORKBOOK\", x.\"CHANGESET\", {}, {}, CURRENT_TIMESTAMP());\n",
            ident(&spec.database),
            lit(m.workbook),
            lit(m.changeset),
            lit(m.attempt),
            lit(m.digest)
        ));
        b.push_str("  n_m := SQLROWCOUNT;\n  IF (n_m <> 1) THEN RAISE done; END IF;\n");
    }
    let q = spec.q();
    if want_u > 0 {
        let sets: Vec<String> = set.iter().map(|&i| format!("{} = {}", ident(&spec.columns[i].name), spec.assign(i))).collect();
        b.push_str(&format!("  UPDATE {q} t SET {} FROM \"ALEPHGRID_STAGE\" s WHERE s.\"KIND\" = 'u' AND {} AND {};\n", sets.join(", "), spec.key_match('b'), spec.before_match()));
        b.push_str(&format!("  n_u := SQLROWCOUNT;\n  SELECT LAST_QUERY_ID() INTO :q_u;\n  IF (n_u <> {want_u}) THEN RAISE moved; END IF;\n"));
    }
    if want_d > 0 {
        b.push_str(&format!("  DELETE FROM {q} t USING \"ALEPHGRID_STAGE\" s WHERE s.\"KIND\" = 'd' AND {} AND {};\n", spec.key_match('b'), spec.before_match()));
        b.push_str(&format!("  n_d := SQLROWCOUNT;\n  SELECT LAST_QUERY_ID() INTO :q_d;\n  IF (n_d <> {want_d}) THEN RAISE moved; END IF;\n"));
    }
    if want_i > 0 {
        let cols: Vec<String> = spec.columns.iter().map(|c| ident(&c.name)).collect();
        let vals: Vec<String> = (0..spec.columns.len()).map(|i| spec.assign(i)).collect();
        b.push_str(&format!(
            "  INSERT INTO {q} ({}) SELECT {} FROM \"ALEPHGRID_STAGE\" s WHERE s.\"KIND\" = 'i' AND NOT EXISTS (SELECT 1 FROM {q} t WHERE {});\n",
            cols.join(", "),
            vals.join(", "),
            spec.key_match('a')
        ));
        b.push_str(&format!("  n_i := SQLROWCOUNT;\n  SELECT LAST_QUERY_ID() INTO :q_i;\n  IF (n_i <> {want_i}) THEN RAISE moved; END IF;\n"));
    }
    b.push_str("  SELECT TO_VARCHAR(CURRENT_TIMESTAMP(), 'YYYY-MM-DD\"T\"HH24:MI:SS.FF3TZH:TZM') INTO :at_;\n  COMMIT;\n");
    b.push_str("  RETURN 'alephgrid|' || n_u || '|' || n_d || '|' || n_i || '|' || q_u || '|' || q_d || '|' || q_i || '|' || at_;\n");
    b.push_str("EXCEPTION\n  WHEN OTHER THEN\n    ROLLBACK;\n    RAISE;\nEND;\n");
    Ok(b)
}

/// The rows a preview checks, as a `VALUES` list named like the stage.
fn values_cte(spec: &WriteSpec, rows: &[RowChange]) -> String {
    let n = spec.columns.len();
    let vals: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(ord, r)| {
            let kind = if r.kind == RowKind::Insert { "i" } else { "x" };
            let mut f = vec![ord.to_string(), lit(kind)];
            f.extend((0..n).map(|i| lit_or_null(r.before.get(i).and_then(|v| v.as_deref()))));
            f.extend((0..n).map(|i| lit_or_null(r.after.get(i).and_then(|v| v.as_deref()))));
            format!("({})", f.join(", "))
        })
        .collect();
    let names: Vec<String> = ["\"ORD\"".to_string(), "\"KIND\"".to_string()].into_iter().chain((0..n).map(|i| format!("\"B{i}\""))).chain((0..n).map(|i| format!("\"A{i}\""))).collect();
    let picks: Vec<String> = names.iter().enumerate().map(|(i, nm)| format!("column{} AS {nm}", i + 1)).collect();
    format!("SELECT {} FROM VALUES {}", picks.join(", "), vals.join(", "))
}

/// Which of `rows` moved: an existing row that is no longer exactly its before-image, or a new
/// row whose key is taken. Returns the `ORD`s.
pub fn preview_sql(spec: &WriteSpec, rows: &[RowChange]) -> String {
    let q = spec.q();
    let first = ident(&spec.columns[spec.key().first().copied().unwrap_or(0)].name);
    format!(
        "WITH s AS ({}), m AS (SELECT s.\"ORD\", s.\"KIND\", COUNT(t.{first}) AS n FROM s LEFT JOIN {q} t ON (CASE WHEN s.\"KIND\" = 'i' THEN {} ELSE {} AND {} END) GROUP BY s.\"ORD\", s.\"KIND\") SELECT TO_VARCHAR(\"ORD\") FROM m WHERE (\"KIND\" = 'i' AND n > 0) OR (\"KIND\" <> 'i' AND n <> 1) ORDER BY \"ORD\"",
        values_cte(spec, rows),
        spec.key_match('a'),
        spec.key_match('b'),
        spec.before_match()
    )
}

/// Counts the rows of `rows` (updates and deletes) that held their before-image just before
/// statement `query`, in Time Travel: proof of the before-state, independent of the ledger.
pub fn before_state_sql(spec: &WriteSpec, rows: &[RowChange], query: &str) -> String {
    let q = spec.q();
    format!(
        "WITH s AS ({}) SELECT TO_VARCHAR(COUNT(*)) FROM s JOIN {q} BEFORE(STATEMENT => {}) t ON {} AND {}",
        values_cte(spec, rows),
        lit(query),
        spec.key_match('b'),
        spec.before_match()
    )
}

/// A linked Snowflake table as a [`ChangeTarget`].
pub struct SnowflakeTarget {
    cred: Cred,
    link: SourceLink,
    local_types: Vec<String>,
    client: Option<Client>,
}

impl SnowflakeTarget {
    pub fn new(cred: Cred, link: SourceLink, local_types: Vec<String>) -> SnowflakeTarget {
        SnowflakeTarget { cred, link, local_types, client: None }
    }

    async fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let bearer = self.cred.bearer().await?;
            self.client = Some(Client::new(&self.cred.config, bearer, self.cred.write).await?);
        }
        self.client.as_mut().ok_or_else(|| anyhow!("no client"))
    }

    fn database(&self) -> String {
        match &self.cred.config {
            LakeConfig::Snowflake { database, .. } => database.clone(),
            _ => String::new(),
        }
    }

    fn spec(&self) -> Result<WriteSpec> {
        WriteSpec::of(&self.database(), &self.link, &self.local_types)
    }

    /// Whether the owner made the marker table and this user may use it.
    async fn has_marker(&mut self) -> bool {
        let db = ident(&self.database());
        match self.client().await {
            Ok(c) => c
                .run(&format!("SELECT COUNT(*) FROM {db}.INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'ALEPHGRID' AND TABLE_NAME = 'APPLIED'"), None)
                .await
                .ok()
                .and_then(|s| s.rows.first().and_then(|r| r[0].clone()))
                .is_some_and(|n| n != "0"),
            Err(_) => false,
        }
    }

    /// The source still has the link's columns and types.
    async fn check_shape(&mut self) -> Result<()> {
        let (schema, table) = (self.link.schema.clone(), self.link.source_table.clone());
        let now = self.client().await?.describe(&schema, &table).await?;
        let then: Vec<(&str, &str)> = self.link.columns.iter().map(|c| (c.source.as_str(), c.source_type.as_str())).collect();
        let cols: Vec<(&str, &str)> = now.columns.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect();
        if then != cols || now.view {
            bail!(crate::auth::bad_request(format!("the columns of {} changed since it was linked (or it is a view now); link the table again", self.link.qualified())));
        }
        Ok(())
    }
}

/// The parts of the block's `RETURN`.
fn parse_return(v: &str) -> Option<(u64, u64, u64, [String; 3], String)> {
    let parts: Vec<&str> = v.split('|').collect();
    if parts.len() != 8 || parts[0] != "alephgrid" {
        return None;
    }
    Some((parts[1].parse().ok()?, parts[2].parse().ok()?, parts[3].parse().ok()?, [parts[4].into(), parts[5].into(), parts[6].into()], parts[7].into()))
}

impl ChangeTarget for SnowflakeTarget {
    fn kind(&self) -> &'static str {
        "snowflake"
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        let (schema, table) = (self.link.schema.clone(), self.link.source_table.clone());
        let q = format!("{}.{}.{}", ident(&self.database()), ident(&schema), ident(&table));
        let c = self.client().await?;
        let t = c.describe(&schema, &table).await?;
        let snapshot = c.run(&format!("SELECT TO_VARCHAR(SYSTEM$LAST_CHANGE_COMMIT_TIME({}))", lit(&q)), None).await.ok().and_then(|s| s.rows.first().and_then(|r| r[0].clone()));
        Ok(TargetShape { columns: t.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key)).collect(), snapshot })
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        let digest = super::targets::rows_digest(rows);
        let spec = self.spec()?;
        let checked = rows.rows.len().min(PREVIEW_ROWS);
        if checked == 0 {
            return Ok(TargetPreview { digest, moved: vec![], checked });
        }
        let st = self.client().await?.run(&preview_sql(&spec, &rows.rows[..checked]), None).await?;
        let moved = st.rows.iter().filter_map(|r| r[0].as_deref().and_then(|x| x.parse().ok())).collect();
        Ok(TargetPreview { digest, moved, checked })
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        if !self.has_marker().await {
            return Ok(None);
        }
        let db = ident(&self.database());
        let st = self.client().await?.run(&format!("SELECT \"ATTEMPT\" FROM {db}.\"ALEPHGRID\".\"APPLIED\" WHERE \"WORKBOOK\" = {} AND \"CHANGESET\" = {} LIMIT 1", lit(workbook), lit(changeset)), None).await?;
        Ok(st.rows.first().and_then(|r| r[0].clone()).map(|a| format!("tag:{a}")))
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        let Some(attempt) = commit_id.strip_prefix("tag:").filter(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric())) else { return Ok(CommitStatus::Unknown) };
        let db = ident(&self.database());
        if self.has_marker().await {
            let st = self.client().await?.run(&format!("SELECT COUNT(*) FROM {db}.\"ALEPHGRID\".\"APPLIED\" WHERE \"ATTEMPT\" = {}", lit(attempt)), None).await?;
            if st.rows.first().and_then(|r| r[0].clone()).is_some_and(|n| n != "0") {
                return Ok(CommitStatus::Committed);
            }
        }
        // The write user's own query history, by the attempt's query tag (seven days).
        let st = self
            .client()
            .await?
            .run(
                &format!(
                    "SELECT EXECUTION_STATUS, QUERY_TYPE, LEFT(QUERY_TEXT, 7) FROM TABLE({db}.INFORMATION_SCHEMA.QUERY_HISTORY_BY_USER(RESULT_LIMIT => 10000)) WHERE QUERY_TAG = {}",
                    lit(attempt)
                ),
                None,
            )
            .await?;
        Ok(history_status(&st.rows))
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        let digest = check_reviewed(rows, reviewed)?;
        self.check_shape().await?;
        let spec = self.spec()?;
        let marker = self.has_marker().await;
        let m = Marker { workbook: intent.workbook, changeset: intent.changeset, attempt: intent.attempt, digest: &digest };
        let block = apply_block(&spec, rows, marker.then_some(&m))?;
        if block.len() > MAX_STATEMENT_BYTES {
            bail!(crate::auth::bad_request(format!("this change is too large to write to Snowflake in one statement ({} KB); split it", block.len() / 1024)));
        }
        let tag = format!("tag:{}", intent.attempt);
        // The ledger names the attempt before anything is sent.
        if let Err(e) = (intent.record)(&tag) {
            bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to Snowflake. Try again.")));
        }
        let attempt = intent.attempt.to_string();
        let c = self.client().await?;
        let st = match c.run(&block, Some(&attempt)).await {
            Ok(s) => s,
            // The request may have reached Snowflake: the reconciler asks by the tag.
            Err(e) if outbound::maybe_sent(&e) => return Err(e.context(InDoubt(tag))),
            Err(e) => return Err(e),
        };
        let ret = st.rows.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default();
        let (updated, deleted, inserted, queries, at) = parse_return(&ret).ok_or_else(|| anyhow!("Snowflake answered the write with {ret:?}; the reconciler checks it").context(InDoubt(tag.clone())))?;
        // Time Travel proves the before-state of the first rows written (not the ledger).
        let checked: Vec<RowChange> = rows.rows.iter().filter(|r| r.kind != RowKind::Insert).take(VERIFY_ROWS).cloned().collect();
        let proof_query = if !queries[0].is_empty() && checked.iter().all(|r| r.kind == RowKind::Update) { queries[0].clone() } else if !queries[1].is_empty() && checked.iter().all(|r| r.kind == RowKind::Delete) { queries[1].clone() } else { String::new() };
        let mut before_state = json!(null);
        if !proof_query.is_empty() && !checked.is_empty() {
            let sql = before_state_sql(&spec, &checked, &proof_query);
            before_state = match c.run(&sql, None).await {
                Ok(s) => json!({ "rows_checked": checked.len(), "held": s.rows.first().and_then(|r| r[0].clone()).and_then(|n| n.parse::<usize>().ok()), "statement": proof_query }),
                Err(e) => json!({ "rows_checked": checked.len(), "error": format!("{e:#}"), "statement": proof_query }),
            };
        }
        let details = json!({ "evidence": if marker { "marker row and query id" } else { "query id" }, "query_id": st.handle, "query_tag": attempt,
                              "update_query": queries[0], "delete_query": queries[1], "insert_query": queries[2], "before_state": before_state,
                              "verify": format!("SELECT … FROM {} BEFORE(STATEMENT => '<update or delete query id>')", spec.q()) });
        Ok(TargetCommit { id: st.handle, at: Some(at), inserted, updated, deleted, method: "scripting_block".into(), digest, returned_digest: None, marker, log_position: None, images: vec![], details })
    }
}

/// The reconciler's reading of the attempt's query history.
pub fn history_status(rows: &[Vec<Option<String>>]) -> CommitStatus {
    if rows.is_empty() {
        return CommitStatus::Unknown;
    }
    let status = |r: &Vec<Option<String>>| r.first().cloned().flatten().unwrap_or_default();
    if rows.iter().any(|r| matches!(status(r).as_str(), "RUNNING" | "QUEUED" | "BLOCKED" | "RESUMING_WAREHOUSE")) {
        return CommitStatus::InProgress;
    }
    let block = |r: &Vec<Option<String>>| r.get(2).cloned().flatten().unwrap_or_default().eq_ignore_ascii_case("DECLARE");
    let commit = |r: &Vec<Option<String>>| r.get(1).cloned().flatten().unwrap_or_default() == "COMMIT";
    if rows.iter().any(|r| status(r) == "SUCCESS" && (block(r) || commit(r))) {
        return CommitStatus::Committed;
    }
    if rows.iter().any(|r| block(r) && status(r).starts_with("FAILED")) {
        return CommitStatus::Aborted;
    }
    CommitStatus::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    fn spec() -> WriteSpec {
        WriteSpec {
            database: "DB".into(),
            schema: "SALES".into(),
            table: "ORDERS".into(),
            columns: vec![
                WriteColumn { name: "ID".into(), ty: "NUMBER(38,0)".into(), key: true, as_text: false },
                WriteColumn { name: "STATUS".into(), ty: "TEXT".into(), key: false, as_text: true },
                WriteColumn { name: "AMOUNT".into(), ty: "NUMBER(12,2)".into(), key: false, as_text: false },
                WriteColumn { name: "AT".into(), ty: "TIMESTAMP_NTZ".into(), key: false, as_text: false },
                WriteColumn { name: "META".into(), ty: "VARIANT".into(), key: false, as_text: true },
            ],
        }
    }

    fn rows() -> WritebackRows {
        WritebackRows {
            table: "orders".into(),
            columns: vec![],
            key: vec![0],
            rows: vec![
                RowChange { kind: RowKind::Update, before: vec![s("1"), s("open"), s("1.50"), s("2024-01-01 10:00:00"), s("{\"a\":1}")], after: vec![s("1"), s("it's done\\"), s("1.50"), s("2024-01-01 10:00:00"), s("{\"a\":1}")] },
                RowChange { kind: RowKind::Delete, before: vec![s("2"), None, None, None, None], after: vec![] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("3"), s("new"), None, None, None] },
            ],
        }
    }

    #[test]
    fn literals_escape_quotes_and_backslashes() {
        assert_eq!(lit("it's"), "'it''s'");
        assert_eq!(lit("a\\'b"), "'a\\\\''b'");
        assert_eq!(ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(lit_or_null(None), "NULL");
    }

    #[test]
    fn accounts_hosts_and_types() {
        assert!(account_ok("acme-prod").is_ok() && account_ok("xy12345.us-east-2.aws").is_ok());
        assert!(account_ok("acme.snowflakecomputing.com").is_err() && account_ok("https://x").is_err() && account_ok("a b").is_err());
        assert_eq!(host("ACME_PROD"), "acme-prod.snowflakecomputing.com");
        assert_eq!(type_name("NUMBER", Some(12), Some(2)), "NUMBER(12,2)");
        assert_eq!(type_name("TEXT", None, None), "TEXT");
        assert_eq!(type_name("VECTOR", None, None), "UNSUPPORTED");
        assert_eq!(duck_of("NUMBER(38,0)"), "DECIMAL(38,0)");
        assert_eq!(duck_of("NUMBER(10,0)"), "BIGINT");
        assert_eq!(duck_of("NUMBER(12,2)"), "DECIMAL(12,2)");
        assert_eq!(duck_of("TIMESTAMP_TZ"), "VARCHAR");
        assert!(writable("VARIANT") && !writable("BINARY") && !writable("GEOGRAPHY") && !writable("UNSUPPORTED"));
        assert_eq!(uuid_of("0123456789abcdef").len(), 36);
    }

    #[test]
    fn the_block_stages_before_begin_and_checks_every_count() {
        let m = Marker { workbook: "wb1", changeset: "cs1", attempt: "a1", digest: "d1" };
        let b = apply_block(&spec(), &rows(), Some(&m)).unwrap();
        let pos = |needle: &str| b.find(needle).unwrap_or_else(|| panic!("{needle} missing in\n{b}"));
        // Abort on any error, a short lock wait, and DDL before the transaction.
        assert!(pos("TRANSACTION_ABORT_ON_ERROR = TRUE") < pos("BEGIN TRANSACTION"));
        assert!(pos("LOCK_TIMEOUT = 120") < pos("BEGIN TRANSACTION"));
        assert!(pos("CREATE OR REPLACE TEMPORARY TABLE \"ALEPHGRID_STAGE\"") < pos("BEGIN TRANSACTION"));
        assert!(pos("INSERT INTO \"ALEPHGRID_STAGE\" VALUES") < pos("BEGIN TRANSACTION"));
        // The marker first, exactly one row, then the writes, each count checked.
        assert!(pos("MERGE INTO \"DB\".\"ALEPHGRID\".\"APPLIED\"") < pos("UPDATE \"DB\".\"SALES\".\"ORDERS\""));
        assert!(b.contains("IF (n_m <> 1) THEN RAISE done; END IF;"));
        assert!(b.contains("IF (n_u <> 1) THEN RAISE moved; END IF;"));
        assert!(b.contains("IF (n_d <> 1) THEN RAISE moved; END IF;"));
        assert!(b.contains("IF (n_i <> 1) THEN RAISE moved; END IF;"));
        assert!(pos("COMMIT;") > pos("IF (n_i <> 1)"));
        assert!(b.contains("WHEN OTHER THEN\n    ROLLBACK;\n    RAISE;"));
        // Every before-image is matched, NULL-safe, typed or as text.
        assert!(b.contains("EQUAL_NULL(t.\"ID\", CAST(s.\"B0\" AS NUMBER(38,0)))"));
        assert!(b.contains("EQUAL_NULL(TO_VARCHAR(t.\"STATUS\"), s.\"B1\")"));
        assert!(b.contains("EQUAL_NULL(DATE_TRUNC('MICROSECOND', t.\"AT\"), CAST(s.\"B3\" AS TIMESTAMP_NTZ))"));
        assert!(b.contains("EQUAL_NULL(TO_JSON(t.\"META\"), s.\"B4\")"));
        // Only the changed column is set; new rows only where the key is absent.
        assert!(b.contains("SET \"STATUS\" = CAST(s.\"A1\" AS TEXT) FROM"));
        assert!(b.contains("NOT EXISTS (SELECT 1 FROM \"DB\".\"SALES\".\"ORDERS\" t WHERE EQUAL_NULL(t.\"ID\", CAST(s.\"A0\" AS NUMBER(38,0))))"));
        assert!(b.contains("PARSE_JSON(s.\"A4\")"));
        // Values are literals, escaped.
        assert!(b.contains("'it''s done\\\\'"));
        // Without the marker table there is no marker statement.
        let plain = apply_block(&spec(), &rows(), None).unwrap();
        assert!(!plain.contains("ALEPHGRID\".\"APPLIED") && !plain.contains("RAISE done"));
    }

    #[test]
    fn a_change_to_a_column_the_server_cannot_write_is_refused() {
        let mut sp = spec();
        sp.columns[1].ty = "GEOGRAPHY".into();
        assert!(apply_block(&sp, &rows(), None).is_err());
    }

    #[test]
    fn the_preview_and_the_proof_read_the_same_conditions() {
        let r = rows();
        let p = preview_sql(&spec(), &r.rows);
        assert!(p.contains("FROM VALUES (0, 'x', '1', 'open'") && p.contains("(2, 'i', NULL"));
        assert!(p.contains("(\"KIND\" = 'i' AND n > 0) OR (\"KIND\" <> 'i' AND n <> 1)"));
        let proof = before_state_sql(&spec(), &r.rows[..1], "01b2-q");
        assert!(proof.contains("BEFORE(STATEMENT => '01b2-q')"));
    }

    #[test]
    fn the_block_answer_and_the_history_are_read_strictly() {
        assert_eq!(parse_return("alephgrid|2|0|1|q1||q3|2026-12-06T10:00:00.000+00:00").map(|x| (x.0, x.1, x.2)), Some((2, 0, 1)));
        assert!(parse_return("something else").is_none());
        let row = |st: &str, ty: &str, text: &str| vec![s(st), s(ty), s(text)];
        assert_eq!(history_status(&[]), CommitStatus::Unknown);
        assert_eq!(history_status(&[row("RUNNING", "UNKNOWN", "DECLARE")]), CommitStatus::InProgress);
        assert_eq!(history_status(&[row("SUCCESS", "UNKNOWN", "DECLARE"), row("SUCCESS", "COMMIT", "COMMIT")]), CommitStatus::Committed);
        assert_eq!(history_status(&[row("FAILED_WITH_ERROR", "UNKNOWN", "DECLARE"), row("FAILED_WITH_ERROR", "UPDATE", "UPDATE ")]), CommitStatus::Aborted);
    }

    #[test]
    fn errors_keep_their_meaning() {
        assert!(failure("Uncaught exception of type 'MOVED' ... alephgrid: the target moved since review").downcast_ref::<SourceMoved>().is_some());
        assert!(failure("alephgrid: the target already holds this change").downcast_ref::<SourceUnavailable>().is_some());
        assert!(failure("Statement aborted because lock wait exceeded LOCK_TIMEOUT").downcast_ref::<SourceUnavailable>().is_some());
        assert!(failure("SQL compilation error").downcast_ref::<SourceMoved>().is_none());
    }

    /// End to end against a real Snowflake account, when `ALEPHGRID_TEST_SNOWFLAKE` is set to a
    /// JSON object: `{"account", "warehouse", "database", "user", "private_key_file"}` (a key
    /// pair user that may create and drop tables in the schema `ALEPHGRID_TEST`).
    #[tokio::test]
    async fn round_trip_against_a_real_snowflake() {
        let Ok(spec_json) = std::env::var("ALEPHGRID_TEST_SNOWFLAKE") else { return };
        let v: Value = serde_json::from_str(&spec_json).expect("ALEPHGRID_TEST_SNOWFLAKE is JSON");
        let pem = std::fs::read_to_string(v["private_key_file"].as_str().expect("private_key_file")).expect("the key file");
        let config: LakeConfig = serde_json::from_value(json!({ "kind": "snowflake", "account": v["account"], "warehouse": v["warehouse"], "database": v["database"], "user": v["user"], "auth": "key_pair", "write_user": v["user"] })).unwrap();
        let cred = Cred { config: config.clone(), secret: Some(super::super::lake::LakeSecret { secret: Some(pem), ..Default::default() }), write: true, subject: None, state: None, connection: "c".into() };
        let mut c = Client::new(&config, cred.bearer().await.unwrap(), true).await.unwrap();
        c.run("CREATE SCHEMA IF NOT EXISTS ALEPHGRID_TEST", None).await.unwrap();
        c.run("CREATE OR REPLACE TABLE ALEPHGRID_TEST.ORDERS (ID NUMBER(38,0) PRIMARY KEY, STATUS TEXT, AMOUNT NUMBER(12,2))", None).await.unwrap();
        c.run("INSERT INTO ALEPHGRID_TEST.ORDERS VALUES (1, 'open', 1.50), (2, 'open', 3.00)", None).await.unwrap();
        let t = c.describe("ALEPHGRID_TEST", "ORDERS").await.unwrap();
        assert_eq!(t.key(), vec![0]);
        let dir = tempfile::tempdir().unwrap();
        let read = c.read(&t, &dir.path().join("r.parquet")).await.unwrap();
        assert_eq!(read.source_rows, 2);
        let link = SourceLink {
            id: "l".into(), table: "orders".into(), connection: "c".into(), kind: "snowflake".into(), schema: "ALEPHGRID_TEST".into(), source_table: "ORDERS".into(), view: false,
            columns: t.columns.iter().map(|x| alephgrid_core::SourceColumn { name: x.name.clone(), source: x.name.clone(), source_type: x.ty.clone(), key: x.key }).collect(),
            updated_column: None, snapshot: None, high_water: None, source_rows: 2, refreshed_at: 0, refreshed_by: "t".into(), refresh_mode: "link".into(), created_at: 0, created_by: "t".into(), query: None,
        };
        let mut target = SnowflakeTarget::new(cred, link, vec!["DECIMAL(38,0)".into(), "VARCHAR".into(), "DECIMAL(12,2)".into()]);
        let rows = WritebackRows { table: "orders".into(), columns: vec![], key: vec![0], rows: vec![RowChange { kind: RowKind::Update, before: vec![s("1"), s("open"), s("1.50")], after: vec![s("1"), s("closed"), s("1.50")] }] };
        let mut recorded = Vec::new();
        let mut rec = |x: &str| -> Result<()> {
            recorded.push(x.to_string());
            Ok(())
        };
        let mut intent = Intent { workbook: "wb", changeset: "cs", attempt: "a1", record: &mut rec };
        let done = target.apply(&rows, None, &mut intent).await.unwrap();
        assert_eq!(done.updated, 1);
        assert!(target.preview(&rows).await.unwrap().moved == vec![0], "the row moved");
        let again = target.apply(&rows, None, &mut intent).await.unwrap_err();
        assert!(again.downcast_ref::<SourceMoved>().is_some(), "{again:#}");
        let back = target.revert(&rows, &mut intent).await.unwrap();
        assert_eq!(back.updated, 1);
        assert_eq!(recorded.first().map(String::as_str), Some("tag:a1"));
        c.run("DROP TABLE ALEPHGRID_TEST.ORDERS", None).await.unwrap();
    }
}
