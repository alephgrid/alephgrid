//! BigQuery as a linked source and a change target, through the REST API
//! (docs/CHANGE_TARGETS.md).
//!
//! * **Connect**: `bigquery.googleapis.com` only. A service account key (sealed), or for reads
//!   the person's own identity (`on_behalf_of`): a workload identity token this server signs
//!   is exchanged at Google's security token service for a federated token (RFC 8693), which
//!   may then act as a service account.
//! * **Read**: `tables.get` for the schema and the declared (not enforced) primary key, then
//!   one query with every value as text, paged with `getQueryResults`. The read is pinned by
//!   its job id and start time: within the time travel window, `FOR SYSTEM_TIME AS OF` that
//!   time reads the same rows.
//! * **Write-back** ([`BigQueryTarget`]): one script job whose id the server chooses, so the
//!   ledger records it **before** the job exists:
//!   1. the staging table (`CREATE TEMP TABLE … AS SELECT * FROM UNNEST(@rows)`, the rows as
//!      one array-of-struct query parameter, never spliced into the text), before the
//!      transaction;
//!   2. `BEGIN TRANSACTION`; a no-op `DELETE … WHERE FALSE` on the table (and on the marker
//!      table) to take its write lock first; the idempotency marker
//!      (`alephgrid.applied`, inserted only if absent, exactly one row); the conditional
//!      `UPDATE … FROM`, `DELETE … WHERE EXISTS` and the new rows where their key is absent,
//!      each matching the key and every before-image (`IS NOT DISTINCT FROM`), each row count
//!      checked (`@@row_count`): any difference raises and the handler rolls back;
//!   3. `COMMIT TRANSACTION`.
//!
//!   BigQuery runs transactions under snapshot isolation with table locks; a transaction that
//!   meets another writer fails at once ("concurrent update") and must run again as a new
//!   transaction: the server waits at least 60 seconds, then 120, with a new job id each time
//!   (the workbook waits meanwhile). The job id is the receipt's evidence; the reconciler
//!   asks `jobs.get` and the marker table.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use alephgrid_core::sources::{RowChange, RowKind, SourceMoved, SourceUnavailable, WritebackRows};
use alephgrid_core::SourceLink;

use super::connectors::{Bearer, Cred, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::LakeConfig;
use super::outbound::{self, Http};
use super::postgres::SourceEntry;
use super::targets::{check_reviewed, rows_digest, ChangeTarget, CommitStatus, InDoubt, Intent, TargetCommit, TargetPreview, TargetShape};

/// Most rows one changeset writes back to BigQuery (they travel as one query parameter).
pub const MAX_ROWS: u64 = 20_000;
pub const SCOPE: &str = "https://www.googleapis.com/auth/bigquery";
/// The largest job request sent (BigQuery takes requests up to 10 MB).
const MAX_REQUEST_BYTES: usize = 9_000_000;
/// Seconds to wait before each new transaction after a lock conflict: at least 60, then more.
pub const RETRY_WAIT_SECONDS: [u64; 2] = [60, 120];
const PREVIEW_ROWS: usize = 1_000;
const PAGE_ROWS: u64 = 10_000;
const POLL: Duration = Duration::from_millis(1000);
const MAX_WAIT: Duration = Duration::from_secs(900);

// ------------------------------------------------------------------ names

/// A project id (`acme-data`, or `example.com:acme-data`).
pub fn project_ok(p: &str) -> Result<()> {
    let ok = !p.is_empty() && p.len() <= 128 && p.chars().all(|c| c.is_ascii_alphanumeric() || "-.:".contains(c)) && !p.starts_with('-');
    if !ok {
        bail!(crate::auth::bad_request("project is a Google Cloud project id"));
    }
    Ok(())
}

/// A dataset, table or column name the server quotes: no backtick, backslash or line break.
fn name_ok(s: &str, what: &str) -> Result<()> {
    if s.is_empty() || s.len() > 1024 || s.contains(['`', '\\', '\n', '\r']) {
        bail!(crate::auth::bad_request(format!("the {what} name {s:?} has characters the server does not quote")));
    }
    Ok(())
}

/// A quoted identifier (names were checked by [`name_ok`]).
pub fn ident(s: &str) -> String {
    format!("`{s}`")
}

/// The canonical type name of a field (`mode` REPEATED is an array).
pub fn type_name(ty: &str, mode: &str) -> String {
    let base = match ty.to_ascii_uppercase().as_str() {
        "INTEGER" | "INT64" => "INT64",
        "FLOAT" | "FLOAT64" => "FLOAT64",
        "NUMERIC" => "NUMERIC",
        "BIGNUMERIC" => "BIGNUMERIC",
        "BOOLEAN" | "BOOL" => "BOOL",
        "STRING" => "STRING",
        "BYTES" => "BYTES",
        "DATE" => "DATE",
        "DATETIME" => "DATETIME",
        "TIME" => "TIME",
        "TIMESTAMP" => "TIMESTAMP",
        "GEOGRAPHY" => "GEOGRAPHY",
        "JSON" => "JSON",
        "RECORD" | "STRUCT" => "STRUCT",
        "INTERVAL" => "INTERVAL",
        "RANGE" => "RANGE",
        _ => "UNSUPPORTED",
    };
    if mode.eq_ignore_ascii_case("REPEATED") { format!("ARRAY<{base}>") } else { base.to_string() }
}

/// The DuckDB type a column is kept as.
pub fn duck_of(ty: &str) -> String {
    match ty {
        "INT64" => "BIGINT",
        "FLOAT64" => "DOUBLE",
        "NUMERIC" => "DECIMAL(38,9)",
        "BOOL" => "BOOLEAN",
        "DATE" => "DATE",
        "DATETIME" => "TIMESTAMP",
        "TIME" => "TIME",
        "TIMESTAMP" => "TIMESTAMPTZ",
        _ => "VARCHAR",
    }
    .into()
}

/// Whether the server writes this type.
pub fn writable(ty: &str) -> bool {
    matches!(ty, "INT64" | "FLOAT64" | "NUMERIC" | "BIGNUMERIC" | "BOOL" | "STRING" | "BYTES" | "DATE" | "DATETIME" | "TIME" | "TIMESTAMP" | "GEOGRAPHY" | "JSON")
}

/// Types compared through their text rendering (no cast back from text).
fn by_text(ty: &str) -> bool {
    matches!(ty, "BYTES" | "GEOGRAPHY" | "JSON" | "STRUCT" | "INTERVAL" | "RANGE" | "UNSUPPORTED") || ty.starts_with("ARRAY<")
}

/// How a column is read as text.
fn render(col: &str, ty: &str) -> String {
    match ty {
        "BYTES" => format!("TO_BASE64({col})"),
        "GEOGRAPHY" => format!("ST_ASTEXT({col})"),
        t if t == "JSON" || t == "STRUCT" || t == "RANGE" || t.starts_with("ARRAY<") => format!("TO_JSON_STRING({col})"),
        _ => format!("CAST({col} AS STRING)"),
    }
}

// ------------------------------------------------------------------ identity

/// A federated access token for a person: the workload identity token this server signed is
/// exchanged at Google's security token service (RFC 8693) for `provider`; with
/// `impersonate`, that token then acts as the service account.
pub async fn federated_token(subject_token: &str, provider: &str, impersonate: Option<&str>) -> Result<Zeroizing<String>> {
    let http = Http::new("sts.googleapis.com").await?;
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
        ("audience", provider),
        ("scope", "https://www.googleapis.com/auth/cloud-platform"),
        ("requested_token_type", "urn:ietf:params:oauth:token-type:access_token"),
        ("subject_token", subject_token),
        ("subject_token_type", "urn:ietf:params:oauth:token-type:jwt"),
    ];
    let (status, _, body) = outbound::send_json(http.client.post(http.url(&["v1", "token"])?).form(&form), "exchanging the person's identity with Google").await?;
    if !status.is_success() {
        return Err(outbound::refused(status, &body, "exchanging the person's identity with Google", |b| b["error_description"].as_str().map(str::to_string)));
    }
    let federated = Zeroizing::new(body["access_token"].as_str().ok_or_else(|| anyhow!("Google's token service returned no access_token"))?.to_string());
    let Some(sa) = impersonate else { return Ok(federated) };
    let iam = Http::new("iamcredentials.googleapis.com").await?;
    let url = iam.url(&["v1", "projects", "-", "serviceAccounts", &format!("{sa}:generateAccessToken")])?;
    let (status, _, body) = outbound::send_json(iam.client.post(url).bearer_auth(federated.as_str()).json(&json!({ "scope": [SCOPE] })), "acting as the service account").await?;
    if !status.is_success() {
        return Err(outbound::refused(status, &body, "acting as the service account", |b| b["error"]["message"].as_str().map(str::to_string)));
    }
    Ok(Zeroizing::new(body["accessToken"].as_str().ok_or_else(|| anyhow!("Google returned no accessToken"))?.to_string()))
}

// ------------------------------------------------------------------ the REST API

/// A BigQuery project over REST.
pub struct Client {
    http: Http,
    project: String,
    location: String,
    bearer: Bearer,
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq)]
pub enum JobEnd {
    Done(Value),
    Failed(String),
    /// Another transaction held the table: run it again as a new transaction later.
    Conflict(String),
}

/// A failed job, classified.
pub fn job_failure(message: &str) -> JobEnd {
    let m = message.to_ascii_lowercase();
    if m.contains("concurrent update") || m.contains("could not serialize access") {
        JobEnd::Conflict(message.to_string())
    } else {
        JobEnd::Failed(message.to_string())
    }
}

fn failure(message: &str) -> anyhow::Error {
    if message.contains("alephgrid: the target moved") {
        anyhow!(SourceMoved("BigQuery moved since this change was reviewed: rows changed, went, or a new row's key is taken. Nothing was written, there or here. Refresh the table and ask for the change again.".into()))
    } else if message.contains("alephgrid: the target already holds") {
        anyhow!(SourceUnavailable("BigQuery already holds this change: an earlier attempt committed it. Approve it again to finish recording it here.".into()))
    } else {
        anyhow!("BigQuery refused the job: {message}")
    }
}

fn cell(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn rows_of(body: &Value) -> Vec<Vec<Option<String>>> {
    body["rows"].as_array().into_iter().flatten().map(|r| r["f"].as_array().into_iter().flatten().map(|c| cell(&c["v"])).collect()).collect()
}

/// A query parameter of type STRING.
fn string_param(name: &str, value: &str) -> Value {
    json!({ "name": name, "parameterType": { "type": "STRING" }, "parameterValue": { "value": value } })
}

/// The rows as one `ARRAY<STRUCT<ord INT64, kind STRING, b0 STRING, …, a0 STRING, …>>`
/// parameter named `rows` (NULL cells have no value).
pub fn rows_param(width: usize, rows: &[RowChange]) -> Value {
    let mut fields = vec![json!({ "name": "ord", "type": { "type": "INT64" } }), json!({ "name": "kind", "type": { "type": "STRING" } })];
    for img in ['b', 'a'] {
        for i in 0..width {
            fields.push(json!({ "name": format!("{img}{i}"), "type": { "type": "STRING" } }));
        }
    }
    let values: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(ord, r)| {
            let mut s = serde_json::Map::new();
            s.insert("ord".into(), json!({ "value": ord.to_string() }));
            s.insert("kind".into(), json!({ "value": match r.kind { RowKind::Update => "u", RowKind::Delete => "d", RowKind::Insert => "i" } }));
            for (img, image) in [('b', &r.before), ('a', &r.after)] {
                for i in 0..width {
                    let v = match image.get(i).cloned().flatten() {
                        Some(x) => json!({ "value": x }),
                        None => json!({}),
                    };
                    s.insert(format!("{img}{i}"), v);
                }
            }
            json!({ "structValues": s })
        })
        .collect();
    json!({ "name": "rows", "parameterType": { "type": "ARRAY", "arrayType": { "type": "STRUCT", "structTypes": fields } }, "parameterValue": { "arrayValues": values } })
}

impl Client {
    pub async fn new(config: &LakeConfig, bearer: Bearer) -> Result<Client> {
        let LakeConfig::BigQuery { project, location, .. } = config else { bail!("not a BigQuery connection") };
        Ok(Client { http: Http::new("bigquery.googleapis.com").await?, project: project.clone(), location: location.clone(), bearer })
    }

    fn url(&self, rest: &[&str]) -> Result<reqwest::Url> {
        let mut segs = vec!["bigquery", "v2", "projects", self.project.as_str()];
        segs.extend_from_slice(rest);
        self.http.url(&segs)
    }

    async fn call(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<(reqwest::StatusCode, Value)> {
        let mut r = self.http.client.request(method, url).bearer_auth(self.bearer.token()?.as_str());
        if let Some(b) = body {
            r = r.json(b);
        }
        let (status, _, v) = outbound::send_json(r, doing).await?;
        Ok((status, v))
    }

    async fn ok(&self, method: reqwest::Method, url: reqwest::Url, body: Option<&Value>, doing: &str) -> Result<Value> {
        let (status, v) = self.call(method, url, body, doing).await?;
        if !status.is_success() {
            return Err(outbound::refused(status, &v, doing, |b| b["error"]["message"].as_str().map(str::to_string)));
        }
        Ok(v)
    }

    /// Run a query and return its rows (every page), its job id and start time.
    pub async fn query(&self, sql: &str, params: Vec<Value>) -> Result<(Vec<Vec<Option<String>>>, String, u64, Option<String>)> {
        let body = json!({ "query": sql, "useLegacySql": false, "location": self.location, "maxResults": PAGE_ROWS, "timeoutMs": 60_000, "parameterMode": "NAMED", "queryParameters": params, "requestId": crate::auth::random_id() });
        let mut v = self.ok(reqwest::Method::POST, self.url(&["queries"])?, Some(&body), "running a BigQuery query").await?;
        let job = v["jobReference"]["jobId"].as_str().ok_or_else(|| anyhow!("BigQuery returned no job id"))?.to_string();
        let began = std::time::Instant::now();
        while v["jobComplete"] != true {
            if began.elapsed() > MAX_WAIT {
                bail!(SourceUnavailable(format!("the BigQuery query {job} took longer than {} s", MAX_WAIT.as_secs())));
            }
            v = self.results(&job, None).await?;
        }
        if let Some(e) = v["errors"].as_array().and_then(|e| e.first()) {
            bail!("BigQuery: {}", e["message"].as_str().unwrap_or("the query failed"));
        }
        let total = v["totalRows"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0u64);
        if total > super::lake::MAX_ROWS {
            bail!(crate::auth::bad_request(format!("the result has {total} rows; a linked table holds at most {}", super::lake::MAX_ROWS)));
        }
        let mut rows = rows_of(&v);
        while let Some(token) = v["pageToken"].as_str().map(str::to_string) {
            v = self.results(&job, Some(&token)).await?;
            rows.extend(rows_of(&v));
        }
        Ok((rows, job, total, None))
    }

    async fn results(&self, job: &str, page: Option<&str>) -> Result<Value> {
        let mut u = self.url(&["queries", job])?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("location", &self.location).append_pair("maxResults", &PAGE_ROWS.to_string()).append_pair("timeoutMs", "30000");
            if let Some(p) = page {
                q.append_pair("pageToken", p);
            }
        }
        self.ok(reqwest::Method::GET, u, None, "reading a BigQuery result").await
    }

    /// `jobs.get`: the job, or `None` when BigQuery has no such job.
    pub async fn job(&self, id: &str, location: &str) -> Result<Option<Value>> {
        let mut u = self.url(&["jobs", id])?;
        u.query_pairs_mut().append_pair("location", location);
        let (status, v) = self.call(reqwest::Method::GET, u, None, "asking BigQuery about a job").await?;
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(outbound::refused(status, &v, "asking BigQuery about a job", |b| b["error"]["message"].as_str().map(str::to_string)));
        }
        Ok(Some(v))
    }

    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        let mut u = self.url(&["datasets"])?;
        u.query_pairs_mut().append_pair("maxResults", "1000");
        let ds = self.ok(reqwest::Method::GET, u, None, "listing BigQuery datasets").await?;
        let mut out = Vec::new();
        for d in ds["datasets"].as_array().into_iter().flatten() {
            let Some(dataset) = d["datasetReference"]["datasetId"].as_str() else { continue };
            let mut u = self.url(&["datasets", dataset, "tables"])?;
            u.query_pairs_mut().append_pair("maxResults", "1000");
            let ts = self.ok(reqwest::Method::GET, u, None, "listing BigQuery tables").await?;
            for t in ts["tables"].as_array().into_iter().flatten() {
                let kind = match t["type"].as_str() {
                    Some("VIEW") | Some("MATERIALIZED_VIEW") => "view",
                    Some("EXTERNAL") => "foreign",
                    _ => "table",
                };
                out.push(SourceEntry { schema: dataset.into(), table: t["tableReference"]["tableId"].as_str().unwrap_or("").into(), kind: kind.into(), key: vec![], estimated_rows: -1 });
                if out.len() >= 1000 {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    fn qualified(&self, dataset: &str, table: &str) -> String {
        format!("{}.{}.{}", ident(&self.project), ident(dataset), ident(table))
    }

    pub async fn describe(&mut self, dataset: &str, table: &str) -> Result<RemoteTable> {
        name_ok(dataset, "dataset")?;
        name_ok(table, "table")?;
        let (status, t) = self.call(reqwest::Method::GET, self.url(&["datasets", dataset, "tables", table])?, None, "describing a BigQuery table").await?;
        if status.as_u16() == 404 {
            bail!(crate::auth::not_found(format!("BigQuery has no table {dataset}.{table} this connection may read")));
        }
        if !status.is_success() {
            return Err(outbound::refused(status, &t, "describing a BigQuery table", |b| b["error"]["message"].as_str().map(str::to_string)));
        }
        let view = matches!(t["type"].as_str(), Some("VIEW") | Some("MATERIALIZED_VIEW") | Some("EXTERNAL"));
        let key: Vec<String> = t["tableConstraints"]["primaryKey"]["columns"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(str::to_string)).collect();
        let mut columns = Vec::new();
        for f in t["schema"]["fields"].as_array().into_iter().flatten() {
            let name = f["name"].as_str().unwrap_or("").to_string();
            name_ok(&name, "column")?;
            let ty = type_name(f["type"].as_str().unwrap_or(""), f["mode"].as_str().unwrap_or("NULLABLE"));
            columns.push(RemoteColumn { key: key.contains(&name), writable: writable(&ty) && !view, duck: duck_of(&ty), name, ty });
        }
        if columns.is_empty() {
            bail!(crate::auth::bad_request(format!("{dataset}.{table} has no columns this connection may read")));
        }
        Ok(RemoteTable { schema: dataset.into(), table: table.into(), view, columns })
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let cols: Vec<String> = t.columns.iter().map(|c| render(&format!("t.{}", ident(&c.name)), &c.ty)).collect();
        let sql = format!("SELECT {} FROM {} t", cols.join(", "), self.qualified(&t.schema, &t.table));
        let (rows, job, total, _) = self.query(&sql, vec![]).await?;
        let ndjson = out.with_extension("ndjson");
        let mut sink = RowSink::create(&ndjson, t.columns.len())?;
        for r in &rows {
            sink.push(r)?;
        }
        let n = super::connectors::finish_read(sink, &ndjson, out, &t.columns).await?;
        let started = self.job(&job, &self.location).await.ok().flatten().and_then(|j| j["statistics"]["startTime"].as_str().map(str::to_string)).unwrap_or_default();
        Ok(RemoteRead {
            rows: n,
            source_rows: total.max(n),
            snapshot: format!("job:{}:{job}@{started}", self.location),
            high_water: None,
            replay: format!("a BigQuery read is pinned by its job id {job}: within the time travel window, FOR SYSTEM_TIME AS OF TIMESTAMP_MILLIS({started}) reads the same rows"),
        })
    }

    /// Insert a script job under the id the server chose and wait for it to end. A transport
    /// failure after the insert may have reached BigQuery is [`InDoubt`].
    pub async fn run_job(&self, job_id: &str, script: &str, params: Vec<Value>) -> Result<JobEnd> {
        let body = json!({
            "jobReference": { "projectId": self.project, "jobId": job_id, "location": self.location },
            "configuration": { "query": { "query": script, "useLegacySql": false, "parameterMode": "NAMED", "queryParameters": params }, "labels": { "alephgrid": "writeback" } },
        });
        let bytes = serde_json::to_vec(&body)?.len();
        if bytes > MAX_REQUEST_BYTES {
            bail!(crate::auth::bad_request(format!("this change is too large to write to BigQuery in one job ({} KB); split it", bytes / 1024)));
        }
        let commit_id = format!("job:{}:{job_id}", self.location);
        match self.call(reqwest::Method::POST, self.url(&["jobs"])?, Some(&body), "starting a BigQuery job").await {
            // 409: a job with this id exists already (a retried request): wait for it.
            Ok((s, _)) if s.is_success() || s.as_u16() == 409 => {}
            Ok((s, v)) => {
                let e = outbound::refused(s, &v, "starting a BigQuery job", |b| b["error"]["message"].as_str().map(str::to_string));
                return Err(if outbound::maybe_sent(&e) { e.context(InDoubt(commit_id)) } else { e });
            }
            Err(e) => return Err(e.context(InDoubt(commit_id))),
        }
        let began = std::time::Instant::now();
        loop {
            let j = match self.job(job_id, &self.location).await {
                Ok(Some(j)) => j,
                Ok(None) => bail!("BigQuery lost the job {job_id}"),
                Err(e) => return Err(e.context(InDoubt(commit_id))),
            };
            if j["status"]["state"] == "DONE" {
                return Ok(match j["status"]["errorResult"]["message"].as_str() {
                    Some(m) => job_failure(m),
                    None => JobEnd::Done(j),
                });
            }
            if began.elapsed() > MAX_WAIT {
                return Err(anyhow!(SourceUnavailable(format!("the BigQuery job {job_id} is still running after {} s; the reconciler settles it", MAX_WAIT.as_secs()))).context(InDoubt(commit_id)));
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

// ------------------------------------------------------------------ the write

/// How one column takes part in a write.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteColumn {
    pub name: String,
    pub ty: String,
    pub key: bool,
    pub as_text: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteSpec {
    pub project: String,
    pub dataset: String,
    pub table: String,
    pub columns: Vec<WriteColumn>,
}

impl WriteSpec {
    pub fn of(project: &str, link: &SourceLink, local_types: &[String]) -> Result<WriteSpec> {
        name_ok(&link.schema, "dataset")?;
        name_ok(&link.source_table, "table")?;
        let mut columns = Vec::new();
        for (i, c) in link.columns.iter().enumerate() {
            name_ok(&c.source, "column")?;
            columns.push(WriteColumn { name: c.source.clone(), ty: c.source_type.clone(), key: c.key, as_text: local_types.get(i).map(|t| t.eq_ignore_ascii_case("VARCHAR")).unwrap_or(true) });
        }
        Ok(WriteSpec { project: project.into(), dataset: link.schema.clone(), table: link.source_table.clone(), columns })
    }

    fn q(&self) -> String {
        format!("{}.{}.{}", ident(&self.project), ident(&self.dataset), ident(&self.table))
    }

    fn marker_table(&self) -> String {
        format!("{}.`alephgrid`.`applied`", ident(&self.project))
    }

    fn key(&self) -> Vec<usize> {
        self.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect()
    }

    fn same(&self, i: usize, image: char) -> String {
        let c = &self.columns[i];
        let col = format!("t.{}", ident(&c.name));
        let stage = format!("s.{image}{i}");
        if c.as_text || by_text(&c.ty) {
            format!("{} IS NOT DISTINCT FROM {stage}", render(&col, &c.ty))
        } else {
            format!("{col} IS NOT DISTINCT FROM CAST({stage} AS {})", c.ty)
        }
    }

    fn key_match(&self, image: char) -> String {
        self.key().iter().map(|&k| self.same(k, image)).collect::<Vec<_>>().join(" AND ")
    }

    fn before_match(&self) -> String {
        (0..self.columns.len()).map(|i| self.same(i, 'b')).collect::<Vec<_>>().join(" AND ")
    }

    fn assign(&self, i: usize) -> String {
        let stage = format!("s.a{i}");
        match self.columns[i].ty.as_str() {
            "JSON" => format!("PARSE_JSON({stage})"),
            "BYTES" => format!("FROM_BASE64({stage})"),
            "GEOGRAPHY" => format!("ST_GEOGFROMTEXT({stage})"),
            t => format!("CAST({stage} AS {t})"),
        }
    }
}

/// Columns any update sets (refused when the server does not write one).
pub fn set_columns(spec: &WriteSpec, rows: &WritebackRows) -> Result<Vec<usize>> {
    let mut set: Vec<usize> = Vec::new();
    for r in rows.rows.iter().filter(|r| r.kind == RowKind::Update) {
        for i in 0..spec.columns.len() {
            if r.before.get(i) != r.after.get(i) && !set.contains(&i) {
                if !writable(&spec.columns[i].ty) {
                    bail!(crate::auth::bad_request(format!("this change sets {:?}, a {} column the server does not write to BigQuery", spec.columns[i].name, spec.columns[i].ty)));
                }
                set.push(i);
            }
        }
    }
    set.sort();
    Ok(set)
}

/// The script of one write (see the module's comment for its order) and its parameters.
pub fn apply_script(spec: &WriteSpec, rows: &WritebackRows, marker: Option<(&str, &str, &str, &str)>) -> Result<(String, Vec<Value>)> {
    let set = set_columns(spec, rows)?;
    let (want_i, want_u, want_d) = rows.counts();
    let want_u = if set.is_empty() { 0 } else { want_u };
    let q = spec.q();
    let moved = "RAISE USING MESSAGE = 'alephgrid: the target moved since review';";
    let mut s = String::new();
    // The staging table before the transaction.
    s.push_str("CREATE TEMP TABLE _alephgrid_stage AS SELECT * FROM UNNEST(@rows);\n");
    s.push_str("BEGIN\n  BEGIN TRANSACTION;\n");
    // Take the table's write lock first: another writer makes this fail at once (and retry).
    s.push_str(&format!("  DELETE FROM {q} WHERE FALSE;\n"));
    let mut params = vec![rows_param(spec.columns.len(), &rows.rows)];
    if let Some((wb, cs, attempt, digest)) = marker {
        let m = spec.marker_table();
        s.push_str(&format!("  DELETE FROM {m} WHERE FALSE;\n"));
        s.push_str(&format!(
            "  INSERT INTO {m} (workbook, changeset, attempt, digest, job, applied_at) SELECT @workbook, @changeset, @attempt, @digest, @@script.job_id, CURRENT_TIMESTAMP() FROM (SELECT 1) WHERE NOT EXISTS (SELECT 1 FROM {m} WHERE workbook = @workbook AND changeset = @changeset);\n"
        ));
        s.push_str("  IF @@row_count <> 1 THEN RAISE USING MESSAGE = 'alephgrid: the target already holds this change'; END IF;\n");
        params.extend([string_param("workbook", wb), string_param("changeset", cs), string_param("attempt", attempt), string_param("digest", digest)]);
    }
    if want_u > 0 {
        let sets: Vec<String> = set.iter().map(|&i| format!("{} = {}", ident(&spec.columns[i].name), spec.assign(i))).collect();
        s.push_str(&format!("  UPDATE {q} t SET {} FROM _alephgrid_stage s WHERE s.kind = 'u' AND {} AND {};\n", sets.join(", "), spec.key_match('b'), spec.before_match()));
        s.push_str(&format!("  IF @@row_count <> {want_u} THEN {moved} END IF;\n"));
    }
    if want_d > 0 {
        s.push_str(&format!("  DELETE FROM {q} t WHERE EXISTS (SELECT 1 FROM _alephgrid_stage s WHERE s.kind = 'd' AND {} AND {});\n", spec.key_match('b'), spec.before_match()));
        s.push_str(&format!("  IF @@row_count <> {want_d} THEN {moved} END IF;\n"));
    }
    if want_i > 0 {
        let cols: Vec<String> = spec.columns.iter().map(|c| ident(&c.name)).collect();
        let vals: Vec<String> = (0..spec.columns.len()).map(|i| spec.assign(i)).collect();
        s.push_str(&format!(
            "  INSERT INTO {q} ({}) SELECT {} FROM _alephgrid_stage s WHERE s.kind = 'i' AND NOT EXISTS (SELECT 1 FROM {q} t WHERE {});\n",
            cols.join(", "),
            vals.join(", "),
            spec.key_match('a')
        ));
        s.push_str(&format!("  IF @@row_count <> {want_i} THEN {moved} END IF;\n"));
    }
    s.push_str("  COMMIT TRANSACTION;\nEXCEPTION WHEN ERROR THEN\n  ROLLBACK TRANSACTION;\n  RAISE USING MESSAGE = @@error.message;\nEND;\n");
    Ok((s, params))
}

/// Which rows moved (an existing row no longer exactly its before-image, a new row's key
/// taken): their `ord`s.
pub fn preview_sql(spec: &WriteSpec) -> String {
    let q = spec.q();
    format!(
        "SELECT ord FROM (SELECT s.ord, s.kind, (SELECT COUNT(*) FROM {q} t WHERE IF(s.kind = 'i', {}, {} AND {})) AS n FROM UNNEST(@rows) s) WHERE (kind = 'i' AND n > 0) OR (kind <> 'i' AND n <> 1) ORDER BY ord",
        spec.key_match('a'),
        spec.key_match('b'),
        spec.before_match()
    )
}

/// A linked BigQuery table as a [`ChangeTarget`].
pub struct BigQueryTarget {
    cred: Cred,
    link: SourceLink,
    local_types: Vec<String>,
    client: Option<Client>,
}

impl BigQueryTarget {
    pub fn new(cred: Cred, link: SourceLink, local_types: Vec<String>) -> BigQueryTarget {
        BigQueryTarget { cred, link, local_types, client: None }
    }

    async fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let bearer = self.cred.bearer().await?;
            self.client = Some(Client::new(&self.cred.config, bearer).await?);
        }
        self.client.as_mut().ok_or_else(|| anyhow!("no client"))
    }

    fn spec(&self) -> Result<WriteSpec> {
        let LakeConfig::BigQuery { project, .. } = &self.cred.config else { bail!("not a BigQuery connection") };
        WriteSpec::of(project, &self.link, &self.local_types)
    }

    async fn has_marker(&mut self) -> bool {
        match self.client().await {
            Ok(c) => match c.url(&["datasets", "alephgrid", "tables", "applied"]) {
                Ok(u) => matches!(c.call(reqwest::Method::GET, u, None, "looking for the marker table").await, Ok((s, _)) if s.is_success()),
                Err(_) => false,
            },
            Err(_) => false,
        }
    }

    async fn check_shape(&mut self) -> Result<()> {
        let (d, t) = (self.link.schema.clone(), self.link.source_table.clone());
        let now = self.client().await?.describe(&d, &t).await?;
        let then: Vec<(&str, &str)> = self.link.columns.iter().map(|c| (c.source.as_str(), c.source_type.as_str())).collect();
        let cols: Vec<(&str, &str)> = now.columns.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect();
        if then != cols || now.view {
            bail!(crate::auth::bad_request(format!("the columns of {} changed since it was linked (or it is a view now); link the table again", self.link.qualified())));
        }
        Ok(())
    }
}

/// A commit id the ledger holds: `job:<location>:<job id>`.
fn parse_job(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("job:")?;
    let (loc, job) = rest.split_once(':')?;
    (!loc.is_empty() && !job.is_empty() && job.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then_some((loc, job))
}

/// The ISO time of a BigQuery millisecond timestamp.
fn iso_ms(ms: &str) -> Option<String> {
    let ms: i64 = ms.parse().ok()?;
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    Some(format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000)))
}

impl ChangeTarget for BigQueryTarget {
    fn kind(&self) -> &'static str {
        "bigquery"
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        let (d, t) = (self.link.schema.clone(), self.link.source_table.clone());
        let c = self.client().await?;
        let shape = c.describe(&d, &t).await?;
        let modified = c.ok(reqwest::Method::GET, c.url(&["datasets", &d, "tables", &t])?, None, "describing a BigQuery table").await.ok().and_then(|v| v["lastModifiedTime"].as_str().map(str::to_string));
        Ok(TargetShape { columns: shape.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key)).collect(), snapshot: modified.map(|m| format!("modified:{m}")) })
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        let digest = rows_digest(rows);
        let spec = self.spec()?;
        let checked = rows.rows.len().min(PREVIEW_ROWS);
        if checked == 0 {
            return Ok(TargetPreview { digest, moved: vec![], checked });
        }
        let (found, _, _, _) = self.client().await?.query(&preview_sql(&spec), vec![rows_param(spec.columns.len(), &rows.rows[..checked])]).await?;
        Ok(TargetPreview { digest, moved: found.iter().filter_map(|r| r.first().cloned().flatten().and_then(|x| x.parse().ok())).collect(), checked })
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        if !self.has_marker().await {
            return Ok(None);
        }
        let spec = self.spec()?;
        let loc = match &self.cred.config {
            LakeConfig::BigQuery { location, .. } => location.clone(),
            _ => String::new(),
        };
        let sql = format!("SELECT job FROM {} WHERE workbook = @workbook AND changeset = @changeset LIMIT 1", spec.marker_table());
        let (rows, _, _, _) = self.client().await?.query(&sql, vec![string_param("workbook", workbook), string_param("changeset", changeset)]).await?;
        Ok(rows.first().and_then(|r| r.first().cloned().flatten()).map(|j| format!("job:{loc}:{j}")))
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        let Some((loc, job)) = parse_job(commit_id) else { return Ok(CommitStatus::Unknown) };
        let (loc, job) = (loc.to_string(), job.to_string());
        Ok(match self.client().await?.job(&job, &loc).await? {
            // The id is recorded before the job is inserted: no job, nothing ran.
            None => CommitStatus::Aborted,
            Some(j) if j["status"]["state"] != "DONE" => CommitStatus::InProgress,
            Some(j) if j["status"]["errorResult"].is_object() => CommitStatus::Aborted,
            Some(_) => CommitStatus::Committed,
        })
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        let digest = check_reviewed(rows, reviewed)?;
        self.check_shape().await?;
        let spec = self.spec()?;
        let marker = self.has_marker().await;
        let (script, params) = apply_script(&spec, rows, marker.then_some((intent.workbook, intent.changeset, intent.attempt, digest.as_str())))?;
        let (i, u, d) = rows.counts();
        let u = if set_columns(&spec, rows)?.is_empty() { 0 } else { u };
        let mut tries = 0usize;
        loop {
            let job_id = format!("alephgrid_{}_{tries}", intent.attempt);
            let location = self.client().await?.location.clone();
            let commit_id = format!("job:{location}:{job_id}");
            // The ledger names the job before it exists.
            if let Err(e) = (intent.record)(&commit_id) {
                bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to BigQuery. Try again.")));
            }
            match self.client().await?.run_job(&job_id, &script, params.clone()).await? {
                JobEnd::Done(j) => {
                    let st = &j["statistics"];
                    let details = json!({ "evidence": if marker { "marker row and job id" } else { "job id" }, "job_id": job_id, "location": location, "tries": tries + 1,
                                          "verify": format!("SELECT … FROM {} FOR SYSTEM_TIME AS OF TIMESTAMP_MILLIS({})", spec.q(), st["startTime"].as_str().unwrap_or("<job start>")) });
                    return Ok(TargetCommit {
                        id: commit_id,
                        at: st["endTime"].as_str().and_then(iso_ms),
                        inserted: i,
                        updated: u,
                        deleted: d,
                        method: "script_transaction".into(),
                        digest,
                        returned_digest: None,
                        marker,
                        log_position: None,
                        images: vec![],
                        details,
                    });
                }
                JobEnd::Conflict(m) if tries < RETRY_WAIT_SECONDS.len() => {
                    // A failed transaction cannot run again in place: a new one, after a wait.
                    tracing::info!("BigQuery write {job_id} met another writer ({m}); trying again in {} s", RETRY_WAIT_SECONDS[tries]);
                    tokio::time::sleep(Duration::from_secs(RETRY_WAIT_SECONDS[tries])).await;
                    tries += 1;
                }
                JobEnd::Conflict(m) => bail!(SourceUnavailable(format!("BigQuery kept refusing the change for other writers on the table ({m}); nothing was written. Try again later."))),
                JobEnd::Failed(m) => return Err(failure(&m)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.into())
    }

    fn spec() -> WriteSpec {
        WriteSpec {
            project: "acme-data".into(),
            dataset: "sales".into(),
            table: "orders".into(),
            columns: vec![
                WriteColumn { name: "id".into(), ty: "INT64".into(), key: true, as_text: false },
                WriteColumn { name: "status".into(), ty: "STRING".into(), key: false, as_text: true },
                WriteColumn { name: "amount".into(), ty: "NUMERIC".into(), key: false, as_text: false },
                WriteColumn { name: "meta".into(), ty: "JSON".into(), key: false, as_text: true },
            ],
        }
    }

    fn rows() -> WritebackRows {
        WritebackRows {
            table: "orders".into(),
            columns: vec![],
            key: vec![0],
            rows: vec![
                RowChange { kind: RowKind::Update, before: vec![s("1"), s("open"), s("1.5"), None], after: vec![s("1"), s("closed"), s("1.5"), None] },
                RowChange { kind: RowKind::Delete, before: vec![s("2"), s("x"), None, s("{}")], after: vec![] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("3"), s("new"), None, None] },
            ],
        }
    }

    #[test]
    fn types_map_and_names_are_checked() {
        assert_eq!(type_name("INTEGER", "NULLABLE"), "INT64");
        assert_eq!(type_name("RECORD", "REPEATED"), "ARRAY<STRUCT>");
        assert_eq!(duck_of("TIMESTAMP"), "TIMESTAMPTZ");
        assert_eq!(duck_of("ARRAY<INT64>"), "VARCHAR");
        assert!(writable("JSON") && !writable("STRUCT") && !writable("ARRAY<INT64>"));
        assert!(name_ok("orders", "table").is_ok() && name_ok("or`ders", "table").is_err() && name_ok("a\\b", "table").is_err());
        assert!(project_ok("acme-data").is_ok() && project_ok("example.com:acme").is_ok() && project_ok("a b").is_err());
    }

    #[test]
    fn the_script_stages_first_locks_then_checks_every_count() {
        let (script, params) = apply_script(&spec(), &rows(), Some(("wb", "cs", "a1", "d1"))).unwrap();
        let pos = |n: &str| script.find(n).unwrap_or_else(|| panic!("{n} missing in\n{script}"));
        assert!(pos("CREATE TEMP TABLE _alephgrid_stage AS SELECT * FROM UNNEST(@rows)") < pos("BEGIN TRANSACTION"));
        assert!(pos("DELETE FROM `acme-data`.`sales`.`orders` WHERE FALSE") > pos("BEGIN TRANSACTION"));
        assert!(pos("INSERT INTO `acme-data`.`alephgrid`.`applied`") < pos("UPDATE `acme-data`.`sales`.`orders` t"));
        assert!(script.contains("IF @@row_count <> 1 THEN RAISE USING MESSAGE = 'alephgrid: the target already holds this change'; END IF;"));
        assert_eq!(script.matches("THEN RAISE USING MESSAGE = 'alephgrid: the target moved since review';").count(), 3);
        assert!(pos("COMMIT TRANSACTION") > pos("INSERT INTO `acme-data`.`sales`.`orders`"));
        assert!(script.contains("EXCEPTION WHEN ERROR THEN\n  ROLLBACK TRANSACTION;"));
        // Before-images: typed through CAST, text as rendered, NULL-safe.
        assert!(script.contains("t.`id` IS NOT DISTINCT FROM CAST(s.b0 AS INT64)"));
        assert!(script.contains("CAST(t.`status` AS STRING) IS NOT DISTINCT FROM s.b1"));
        assert!(script.contains("t.`amount` IS NOT DISTINCT FROM CAST(s.b2 AS NUMERIC)"));
        assert!(script.contains("TO_JSON_STRING(t.`meta`) IS NOT DISTINCT FROM s.b3"));
        assert!(script.contains("SET `status` = CAST(s.a1 AS STRING) FROM"));
        assert!(script.contains("PARSE_JSON(s.a3)"));
        // Values travel as parameters, never in the text.
        assert!(!script.contains("closed"));
        assert_eq!(params.len(), 5);
        let p = &params[0];
        assert_eq!(p["parameterType"]["arrayType"]["structTypes"].as_array().unwrap().len(), 2 + 2 * 4);
        assert_eq!(p["parameterValue"]["arrayValues"][0]["structValues"]["a1"]["value"], "closed");
        assert_eq!(p["parameterValue"]["arrayValues"][0]["structValues"]["a3"], json!({}), "NULL has no value");
        let (plain, pp) = apply_script(&spec(), &rows(), None).unwrap();
        assert!(!plain.contains("applied") && pp.len() == 1);
    }

    #[test]
    fn lock_conflicts_wait_at_least_a_minute_and_others_fail() {
        assert!(RETRY_WAIT_SECONDS.iter().all(|s| *s >= 60));
        assert!(RETRY_WAIT_SECONDS.windows(2).all(|w| w[1] > w[0]), "backoff");
        assert!(matches!(job_failure("Transaction is aborted due to concurrent update against table acme-data:sales.orders."), JobEnd::Conflict(_)));
        assert!(matches!(job_failure("alephgrid: the target moved since review"), JobEnd::Failed(_)));
        assert!(failure("alephgrid: the target moved since review").downcast_ref::<SourceMoved>().is_some());
        assert!(failure("alephgrid: the target already holds this change").downcast_ref::<SourceUnavailable>().is_some());
    }

    #[test]
    fn commit_ids_and_times() {
        assert_eq!(parse_job("job:EU:alephgrid_a1_0"), Some(("EU", "alephgrid_a1_0")));
        assert_eq!(parse_job("job:EU:bad id"), None);
        assert_eq!(parse_job("tag:x"), None);
        assert_eq!(iso_ms("1700000000123").as_deref(), Some("2023-11-14T22:13:20.123Z"));
        let p = preview_sql(&spec());
        assert!(p.contains("FROM UNNEST(@rows) s") && p.contains("(kind = 'i' AND n > 0) OR (kind <> 'i' AND n <> 1)"));
    }

    /// End to end against BigQuery, when `ALEPHGRID_TEST_BIGQUERY` is set to a JSON object:
    /// `{"project", "location", "key_file"}` (a service account that may create and drop tables
    /// in the dataset `alephgrid_test`, which must exist).
    #[tokio::test]
    async fn round_trip_against_a_real_bigquery() {
        let Ok(spec_json) = std::env::var("ALEPHGRID_TEST_BIGQUERY") else { return };
        let v: Value = serde_json::from_str(&spec_json).expect("ALEPHGRID_TEST_BIGQUERY is JSON");
        let key = std::fs::read_to_string(v["key_file"].as_str().expect("key_file")).expect("the key file");
        let config: LakeConfig = serde_json::from_value(json!({ "kind": "bigquery", "project": v["project"], "location": v["location"].as_str().unwrap_or("US"), "auth": "service_account" })).unwrap();
        let cred = Cred { config: config.clone(), secret: Some(super::super::lake::LakeSecret { secret: Some(key), ..Default::default() }), write: true, subject: None, state: None, connection: "c".into() };
        let c = Client::new(&config, cred.bearer().await.unwrap()).await.unwrap();
        c.query("CREATE OR REPLACE TABLE alephgrid_test.orders (id INT64, status STRING, PRIMARY KEY (id) NOT ENFORCED) AS SELECT 1 AS id, 'open' AS status UNION ALL SELECT 2, 'open'", vec![]).await.unwrap();
        let mut c2 = Client::new(&config, cred.bearer().await.unwrap()).await.unwrap();
        let t = c2.describe("alephgrid_test", "orders").await.unwrap();
        assert_eq!(t.key(), vec![0]);
        let link = SourceLink {
            id: "l".into(), table: "orders".into(), connection: "c".into(), kind: "bigquery".into(), schema: "alephgrid_test".into(), source_table: "orders".into(), view: false,
            columns: t.columns.iter().map(|x| alephgrid_core::SourceColumn { name: x.name.clone(), source: x.name.clone(), source_type: x.ty.clone(), key: x.key }).collect(),
            updated_column: None, snapshot: None, high_water: None, source_rows: 2, refreshed_at: 0, refreshed_by: "t".into(), refresh_mode: "link".into(), created_at: 0, created_by: "t".into(), query: None,
        };
        let mut target = BigQueryTarget::new(cred, link, vec!["BIGINT".into(), "VARCHAR".into()]);
        let rows = WritebackRows { table: "orders".into(), columns: vec![], key: vec![0], rows: vec![RowChange { kind: RowKind::Update, before: vec![s("1"), s("open")], after: vec![s("1"), s("closed")] }] };
        let mut rec = |_x: &str| -> Result<()> { Ok(()) };
        let mut intent = Intent { workbook: "wb", changeset: "cs", attempt: &crate::auth::random_id(), record: &mut rec };
        let done = target.apply(&rows, None, &mut intent).await.unwrap();
        assert_eq!(target.status(&done.id).await.unwrap(), CommitStatus::Committed);
        assert_eq!(target.preview(&rows).await.unwrap().moved, vec![0]);
        assert!(target.apply(&rows, None, &mut intent).await.unwrap_err().downcast_ref::<SourceMoved>().is_some());
        c.query("DROP TABLE alephgrid_test.orders", vec![]).await.unwrap();
    }
}
