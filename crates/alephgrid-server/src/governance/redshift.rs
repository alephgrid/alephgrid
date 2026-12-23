//! Tables read from Amazon Redshift (docs/REDSHIFT.md). Read only: nothing is written back.
//!
//! Redshift speaks the Postgres protocol but is not Postgres: the catalog queries, session
//! settings, `xmin` and snapshots of `postgres.rs` do not exist there. This module shares only
//! the connection (address rule, checked addresses, TLS: `postgres::sign_in`) and has its own
//! catalog, types and reads.
//!
//! * Every statement goes by the simple protocol and every value arrives as text. The client
//!   library would otherwise look types up in catalog tables that Redshift does not have.
//! * A read is one `SELECT` in a read-only transaction, streamed. Dropping it closes the
//!   connection and asks the cluster to stop the statement ([`Session`]).
//! * A primary key in Redshift is a note, not a rule. `connectors.rs` checks the rows that were
//!   read, and uses the key only when no two rows share it.
//!
//! The tests here cover names, types, statements and catalog parsing. It has not been run
//! against a real cluster.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use tokio_postgres::{Client as Pg, SimpleQueryMessage};

use super::connectors::{finish_read, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::{self, LakeConfig, LakeSecret};
use super::postgres::{self, qi, qualified, SourceEntry, Target};

/// Milliseconds one statement of the catalog or a preview may take.
const SHORT_MS: u64 = 120_000;
/// Milliseconds reading one table may take.
const READ_MS: u64 = 1_800_000;
/// Most tables a listing shows.
const MAX_LISTED: usize = 1_000;
/// Schemas of the cluster itself.
const SYSTEM: &str = "('pg_catalog', 'information_schema', 'pg_internal', 'pg_automv', 'pg_auto_copy', 'pg_s3', 'pg_mv')";

// ------------------------------------------------------------------ names and types

/// A name as a string literal. Redshift reads a backslash in a literal as an escape, so a name
/// with one (or with a control character) is refused rather than guessed at.
fn literal(s: &str) -> Result<String> {
    if s.contains('\\') || s.chars().any(char::is_control) {
        bail!(crate::auth::bad_request(format!("{s:?} has a character this server does not send to Redshift")));
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}

/// A column's type from the catalog's parts, as Redshift writes it: `numeric(12,2)`.
pub fn type_name(data_type: &str, length: Option<u32>, precision: Option<u32>, scale: Option<u32>) -> String {
    let t = data_type.trim().to_ascii_lowercase();
    match (t.as_str(), length, precision) {
        ("numeric" | "decimal", _, Some(p)) => format!("{t}({p},{})", scale.unwrap_or(0)),
        ("character varying" | "character", Some(n), _) => format!("{t}({n})"),
        _ => t,
    }
}

/// The DuckDB type a column is kept as (`ty` from [`type_name`], or a type of an external
/// table). What has no exact match stays text.
pub fn duck_type(ty: &str) -> String {
    let base = ty.split('(').next().unwrap_or("").trim();
    match base {
        "smallint" | "int2" | "tinyint" => "SMALLINT".into(),
        "integer" | "int" | "int4" => "INTEGER".into(),
        "bigint" | "int8" => "BIGINT".into(),
        "real" | "float4" | "float" => "FLOAT".into(),
        "double precision" | "double" | "float8" => "DOUBLE".into(),
        // Redshift's widest number is numeric(38, 37); without parts it is numeric(18, 0).
        "numeric" | "decimal" => match ty.split_once('(').map(|(_, r)| r.trim_end_matches(')').split(',').filter_map(|x| x.trim().parse::<u32>().ok()).collect::<Vec<_>>()).as_deref() {
            None => "DECIMAL(18,0)".into(),
            Some([p]) if *p <= 38 => format!("DECIMAL({p},0)"),
            Some([p, s]) if *p <= 38 && s <= p => format!("DECIMAL({p},{s})"),
            _ => "VARCHAR".into(),
        },
        "boolean" | "bool" => "BOOLEAN".into(),
        "date" => "DATE".into(),
        "timestamp with time zone" | "timestamptz" => "TIMESTAMPTZ".into(),
        "timestamp without time zone" | "timestamp" => "TIMESTAMP".into(),
        "time without time zone" | "time" => "TIME".into(),
        // super, geometry, geography, varbyte, hllsketch, intervals, time with time zone.
        _ => "VARCHAR".into(),
    }
}

/// How a column is selected. A SUPER value is sent as its JSON text.
fn read_expr(name: &str, ty: &str) -> String {
    let c = format!("t.{}", qi(name));
    if ty == "super" { format!("JSON_SERIALIZE({c})") } else { c }
}

fn select_sql(t: &RemoteTable, limit: Option<usize>) -> String {
    let cols: Vec<String> = t.columns.iter().map(|c| read_expr(&c.name, &c.ty)).collect();
    let limit = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    format!("SELECT {} FROM {} t{limit}", cols.join(", "), qualified(&t.schema, &t.table))
}

// ------------------------------------------------------------------ the catalog's statements

fn tables_sql(schema: Option<&str>, limit: usize) -> Result<String> {
    let only = schema.map(|s| Ok::<_, anyhow::Error>(format!(" AND table_schema = {}", literal(s)?))).transpose()?.unwrap_or_default();
    Ok(format!(
        "SELECT table_schema, table_name, table_type FROM svv_tables WHERE table_catalog = current_database() AND table_schema NOT IN {SYSTEM} AND table_schema NOT LIKE 'pg!_temp!_%' ESCAPE '!'{only} ORDER BY 1, 2 LIMIT {limit}"
    ))
}

fn columns_sql(schema: &str, table: &str) -> Result<String> {
    Ok(format!(
        "SELECT column_name, data_type, character_maximum_length, numeric_precision, numeric_scale FROM svv_columns WHERE table_catalog = current_database() AND table_schema = {} AND table_name = {} ORDER BY ordinal_position",
        literal(schema)?,
        literal(table)?
    ))
}

/// Declared primary keys. Redshift has no `array_position` or `unnest`; `= ANY` on the
/// constraint's columns is what its catalog supports.
fn keys_sql(of: Option<(&str, &str)>) -> Result<String> {
    let only = match of {
        Some((s, t)) => format!(" AND n.nspname = {} AND c.relname = {}", literal(s)?, literal(t)?),
        None => String::new(),
    };
    Ok(format!(
        "SELECT n.nspname, c.relname, a.attname FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY(k.conkey) WHERE k.contype = 'p'{only} ORDER BY 1, 2, a.attnum"
    ))
}

type TextRow = Vec<Option<String>>;

fn cell(row: &TextRow, i: usize) -> String {
    row.get(i).cloned().flatten().unwrap_or_default()
}

fn entries_of(tables: &[TextRow], keys: &[TextRow]) -> Vec<SourceEntry> {
    let mut by_table: std::collections::HashMap<(String, String), Vec<String>> = Default::default();
    for k in keys {
        by_table.entry((cell(k, 0), cell(k, 1))).or_default().push(cell(k, 2));
    }
    tables
        .iter()
        .map(|t| {
            let kind = match cell(t, 2).to_ascii_uppercase().as_str() {
                k if k.contains("VIEW") => "view",
                k if k.contains("EXTERNAL") => "foreign",
                _ => "table",
            };
            SourceEntry { key: by_table.remove(&(cell(t, 0), cell(t, 1))).unwrap_or_default(), schema: cell(t, 0), table: cell(t, 1), kind: kind.into(), estimated_rows: -1 }
        })
        .collect()
}

fn columns_of(rows: &[TextRow], keys: &[TextRow]) -> Vec<RemoteColumn> {
    let number = |r: &TextRow, i: usize| cell(r, i).parse::<u32>().ok();
    rows.iter()
        .map(|r| {
            let name = cell(r, 0);
            let ty = type_name(&cell(r, 1), number(r, 2), number(r, 3), number(r, 4));
            RemoteColumn { key: keys.iter().any(|k| cell(k, 2) == name), duck: duck_type(&ty), writable: false, name, ty }
        })
        .collect()
}

// ------------------------------------------------------------------ connecting

/// A sign-in error, with what to do about the one a new cluster gives first.
fn sign_in_error(e: anyhow::Error) -> anyhow::Error {
    if format!("{e:#}").contains("unknown authentication tag") {
        return crate::auth::bad_request("this database user's password is kept as SHA-256, which this server cannot sign in with; make a user for it with an MD5 password (CREATE USER … PASSWORD 'md5…')");
    }
    e
}

/// A connection whose statement stops when it is dropped.
struct Session {
    pg: Pg,
    target: Target,
    task: tokio::task::AbortHandle,
    busy: bool,
}

impl Session {
    async fn open(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Session> {
        let LakeConfig::Redshift { user, .. } = config else { bail!("not a Redshift connection") };
        let target = Target::of(config)?;
        let (pg, task) = postgres::sign_in(&target, user, secret.and_then(|s| s.secret.as_deref())).await.map_err(sign_in_error)?;
        let mut s = Session { pg, target, task, busy: false };
        // One by one: Redshift takes no list of settings, and each must hold.
        s.run("SET timezone TO 'UTC'", "preparing the session").await?;
        s.run("SET extra_float_digits TO 2", "preparing the session").await?;
        s.time_limit(SHORT_MS).await?;
        Ok(s)
    }

    async fn run(&mut self, sql: &str, doing: &str) -> Result<()> {
        self.busy = true;
        self.pg.batch_execute(sql).await.map_err(|e| postgres::pg_error(e, doing))?;
        self.busy = false;
        Ok(())
    }

    async fn time_limit(&mut self, ms: u64) -> Result<()> {
        self.run(&format!("SET statement_timeout TO {ms}"), "preparing the session").await
    }

    async fn rows(&mut self, sql: &str, doing: &str) -> Result<Vec<TextRow>> {
        let mut out = Vec::new();
        self.stream(sql, doing, |r| {
            out.push(r);
            Ok(())
        })
        .await?;
        Ok(out)
    }

    async fn stream(&mut self, sql: &str, doing: &str, mut each: impl FnMut(TextRow) -> Result<()>) -> Result<()> {
        self.busy = true;
        let mut messages = std::pin::pin!(self.pg.simple_query_raw(sql).await.map_err(|e| postgres::pg_error(e, doing))?);
        while let Some(m) = messages.next().await {
            if let SimpleQueryMessage::Row(r) = m.map_err(|e| postgres::pg_error(e, doing))? {
                each((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect())?;
            }
        }
        self.busy = false;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.busy {
            return; // Idle: dropping the client says goodbye.
        }
        self.task.abort();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (target, token) = (self.target.clone(), self.pg.cancel_token());
            rt.spawn(async move {
                if let Err(e) = tokio::time::timeout(Duration::from_secs(20), postgres::cancel(&target, token)).await.unwrap_or_else(|_| Err(anyhow!("no answer in time"))) {
                    tracing::debug!("stopping a Redshift statement: {e:#}");
                }
            });
        }
    }
}

// ------------------------------------------------------------------ the client

/// A client of one Redshift database, for reads.
pub struct Client {
    session: Session,
}

impl Client {
    pub async fn new(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Client> {
        Ok(Client { session: Session::open(config, secret).await? })
    }

    /// The database's tables, views and external tables (at most 1,000).
    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        let doing = "listing the source's tables";
        let tables = self.session.rows(&tables_sql(None, MAX_LISTED)?, doing).await?;
        let keys = self.session.rows(&keys_sql(None)?, doing).await?;
        Ok(entries_of(&tables, &keys))
    }

    /// The names of a schema's tables and views, for a query.
    pub async fn table_names(&mut self, schema: &str) -> Result<Vec<String>> {
        Ok(self.session.rows(&tables_sql(Some(schema), 20_000)?, "listing the source's tables").await?.iter().map(|r| cell(r, 1)).collect())
    }

    /// The columns, types and declared key of a table now.
    pub async fn describe(&mut self, schema: &str, table: &str) -> Result<RemoteTable> {
        let doing = "reading the source's catalog";
        let found = self.session.rows(&tables_sql(Some(schema), 20_000)?, doing).await?;
        let kind = found.iter().find(|r| cell(r, 1) == table).map(|r| cell(r, 2).to_ascii_uppercase());
        let kind = kind.ok_or_else(|| crate::auth::not_found(format!("the source has no table or view {schema}.{table} this connection may read")))?;
        let columns = self.session.rows(&columns_sql(schema, table)?, doing).await?;
        if columns.is_empty() {
            bail!(crate::auth::bad_request(format!("the table {schema}.{table} has no columns this connection may read")));
        }
        let keys = self.session.rows(&keys_sql(Some((schema, table)))?, doing).await?;
        Ok(RemoteTable { schema: schema.into(), table: table.into(), view: kind.contains("VIEW") || kind.contains("EXTERNAL"), columns: columns_of(&columns, &keys) })
    }

    /// Without this setting Redshift reads a quoted `"Name"` as `name`. It is set only when a
    /// name needs it: row security and masking expect it left alone.
    async fn keep_case(&mut self, t: &RemoteTable) -> Result<()> {
        if needs_case(t) {
            self.session.run("SET enable_case_sensitive_identifier TO true", "preparing the session").await?;
        }
        Ok(())
    }

    /// The first `limit` rows.
    pub async fn first_rows(&mut self, t: &RemoteTable, limit: usize) -> Result<Vec<TextRow>> {
        self.keep_case(t).await?;
        self.session.rows(&select_sql(t, Some(limit)), "reading the source's first rows").await
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let read = self.read_all(&[(t.clone(), out.to_path_buf())]).await?;
        read.into_iter().next().ok_or_else(|| anyhow!("nothing was read"))
    }

    /// Read tables whole, in one read-only transaction.
    pub async fn read_all(&mut self, tables: &[(RemoteTable, PathBuf)]) -> Result<Vec<RemoteRead>> {
        for (t, _) in tables {
            self.keep_case(t).await?;
        }
        self.session.time_limit(READ_MS).await?;
        self.session.run("BEGIN READ ONLY", "starting the read").await?;
        // The time the transaction began, in UTC (the session's zone).
        let at = self.session.rows("SELECT SYSDATE", "starting the read").await?;
        let snapshot = at.first().map(|r| cell(r, 0)).unwrap_or_default();
        let mut sinks = Vec::new();
        for (t, out) in tables {
            let n = self.session.rows(&format!("SELECT COUNT(*) FROM {}", qualified(&t.schema, &t.table)), "counting the source's rows").await?;
            let n: u64 = n.first().and_then(|r| cell(r, 0).parse().ok()).unwrap_or(0);
            if n > lake::MAX_ROWS {
                bail!(crate::auth::bad_request(format!("the table {}.{} has {n} rows; a linked table holds at most {}", t.schema, t.table, lake::MAX_ROWS)));
            }
            let mut sink = RowSink::create(&out.with_extension("ndjson"), t.columns.len())?;
            self.session
                .stream(&select_sql(t, None), "reading the source", |row| {
                    sink.push(&row)?;
                    if sink.rows % 1_000 == 0 {
                        super::refreshes::note_rows(sink.rows);
                    }
                    Ok(())
                })
                .await?;
            super::refreshes::note_rows(sink.rows);
            sinks.push(sink);
        }
        self.session.run("COMMIT", "ending the read").await?;
        let mut reads = Vec::new();
        for (sink, (t, out)) in sinks.into_iter().zip(tables) {
            let rows = finish_read(sink, &out.with_extension("ndjson"), out, &t.columns).await?;
            reads.push(RemoteRead {
                rows,
                source_rows: rows,
                snapshot: snapshot.clone(),
                high_water: None,
                replay: "read in one transaction, marked by the time it began and the row count; the source has no time travel".into(),
            });
        }
        Ok(reads)
    }
}

fn needs_case(t: &RemoteTable) -> bool {
    [&t.schema, &t.table].into_iter().chain(t.columns.iter().map(|c| &c.name)).any(|n| n.chars().any(char::is_uppercase))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> TextRow {
        cells.iter().map(|c| (!c.is_empty()).then(|| c.to_string())).collect()
    }

    #[test]
    fn types_keep_every_value() {
        for (data_type, len, p, s, name, duck) in [
            ("integer", None, Some(32), Some(0), "integer", "INTEGER"),
            ("bigint", None, Some(64), Some(0), "bigint", "BIGINT"),
            ("numeric", None, Some(12), Some(2), "numeric(12,2)", "DECIMAL(12,2)"),
            ("numeric", None, None, None, "numeric", "DECIMAL(18,0)"),
            ("double precision", None, Some(53), None, "double precision", "DOUBLE"),
            ("character varying", Some(256), None, None, "character varying(256)", "VARCHAR"),
            ("boolean", None, None, None, "boolean", "BOOLEAN"),
            ("timestamp with time zone", None, None, None, "timestamp with time zone", "TIMESTAMPTZ"),
            ("timestamp without time zone", None, None, None, "timestamp without time zone", "TIMESTAMP"),
            ("time with time zone", None, None, None, "time with time zone", "VARCHAR"),
            ("SUPER", None, None, None, "super", "VARCHAR"),
            ("binary varying", None, None, None, "binary varying", "VARCHAR"),
            ("decimal(10,2)", None, None, None, "decimal(10,2)", "DECIMAL(10,2)"),
        ] {
            assert_eq!(type_name(data_type, len, p, s), name);
            assert_eq!(duck_type(name), duck, "{name}");
        }
    }

    #[test]
    fn names_never_leave_their_quotes() {
        assert_eq!(literal("it's").unwrap(), "'it''s'");
        assert!(literal("a\\").is_err(), "a backslash would escape the closing quote");
        assert!(columns_sql("public", "x\\' OR 1=1 --").is_err());
        assert!(columns_sql("public", "x' OR '1'='1").unwrap().contains("table_name = 'x'' OR ''1''=''1'"));
    }

    #[test]
    fn the_catalog_is_not_asked_in_postgres_terms() {
        for sql in [tables_sql(None, 10).unwrap(), columns_sql("public", "orders").unwrap(), keys_sql(Some(("public", "orders"))).unwrap()] {
            for absent in ["array_agg", "array_position", "ARRAY[", "xmin", "to_regclass", "has_table_privilege", "unnest"] {
                assert!(!sql.contains(absent), "{absent} in {sql}");
            }
        }
    }

    #[test]
    fn catalog_rows_become_tables_and_columns() {
        let tables = [row(&["public", "orders", "BASE TABLE"]), row(&["public", "totals", "VIEW"]), row(&["spectrum", "clicks", "EXTERNAL TABLE"])];
        let keys = [row(&["public", "orders", "id"])];
        let e = entries_of(&tables, &keys);
        assert_eq!(e.iter().map(|x| (x.kind.as_str(), x.key.len())).collect::<Vec<_>>(), [("table", 1), ("view", 0), ("foreign", 0)]);
        let columns = columns_of(&[row(&["id", "bigint", "", "64", "0"]), row(&["total", "numeric", "", "12", "2"]), row(&["props", "super", "", "", ""])], &keys);
        assert_eq!(columns.iter().map(|c| (c.ty.as_str(), c.duck.as_str(), c.key, c.writable)).collect::<Vec<_>>(), [("bigint", "BIGINT", true, false), ("numeric(12,2)", "DECIMAL(12,2)", false, false), ("super", "VARCHAR", false, false)]);
        let t = RemoteTable { schema: "public".into(), table: "orders".into(), view: false, columns };
        assert_eq!(select_sql(&t, Some(5)), "SELECT t.\"id\", t.\"total\", JSON_SERIALIZE(t.\"props\") FROM \"public\".\"orders\" t LIMIT 5");
        assert!(!needs_case(&t));
        assert!(needs_case(&RemoteTable { table: "Orders".into(), ..t }));
    }

    #[test]
    fn a_sha256_user_is_told_what_to_do() {
        let e = sign_in_error(anyhow!("signing in to the source: error parsing response from server: unknown authentication tag `13`"));
        assert!(e.to_string().contains("MD5"), "{e}");
        assert_eq!(sign_in_error(anyhow!("other")).to_string(), "other");
    }
}
