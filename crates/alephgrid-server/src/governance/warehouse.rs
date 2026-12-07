//! Warehouse executors (backlog E10.2): run a lake query inside a warehouse engine instead of
//! reading files directly, for tables too large or too governed to read. Results land in a
//! handle (a Parquet file) the same way as the local reader's.
//!
//! * **Athena**: `StartQueryExecution`, polled with `GetQueryExecution`, rows paged with
//!   `GetQueryResults`. Requests are signed with AWS Signature Version 4: static keys, the
//!   server's environment keys (`credential_chain`), or a person's own short-lived keys
//!   (`on_behalf_of`, through STS with the workload identity token).
//! * **Databricks SQL**: the Statement Execution API (`/api/2.0/sql/statements`), inline JSON
//!   chunks. A personal access token or service principal token (`token`), or a person's own
//!   token from an RFC 8693 exchange (`on_behalf_of`).
//!
//! The SQL is the agent's read-only query over the view `src`, already checked by the
//! server's SQL policy; it is sent as `WITH src AS (SELECT * FROM <table>) <query>`. The table
//! name is checked against a strict identifier pattern and quoted for the engine. The
//! warehouse's own permissions still apply: give the connection a read-only principal.
//!
//! A warehouse result is pinned by the engine's query id and time, not by a table snapshot, so
//! its receipt says it cannot be replayed exactly.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::lake::{LakeConfig, LakeSecret, ReaderJob, ReaderReply};

const POLL_EVERY: Duration = Duration::from_millis(500);
const MAX_WAIT: Duration = Duration::from_secs(600);

/// `catalog.schema.table` parts, each `[A-Za-z0-9_]`.
pub fn table_parts(source: &str) -> Result<Vec<String>> {
    let parts: Vec<String> = source.split('.').map(str::to_string).collect();
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || p.len() > 128 || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        bail!(crate::auth::bad_request("a warehouse table is [catalog.]schema.table with letters, digits and underscores"));
    }
    Ok(parts)
}

fn statement(source: &str, sql: Option<&str>, quote: char, limit: u64) -> Result<String> {
    let table = table_parts(source)?.iter().map(|p| format!("{quote}{p}{quote}")).collect::<Vec<_>>().join(".");
    let body = sql.unwrap_or("SELECT * FROM src");
    Ok(format!("WITH src AS (SELECT * FROM {table}) SELECT * FROM ({body}) q LIMIT {limit}"))
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(60)).build()?)
}

// ------------------------------------------------------------------ results to Parquet

/// Write `rows` (arrays of JSON values, in `columns` order) to a Parquet file, casting each
/// column to its warehouse type where DuckDB knows it.
fn write_parquet(out: &std::path::Path, columns: &[(String, String)], rows: &[Vec<Value>]) -> Result<()> {
    let dir = out.parent().ok_or_else(|| anyhow!("no directory"))?;
    let ndjson = out.with_extension("ndjson");
    {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&ndjson)?);
        for r in rows {
            let obj: serde_json::Map<String, Value> = (0..columns.len()).map(|i| (format!("c{i}"), r.get(i).cloned().map(as_text).unwrap_or(Value::Null))).collect();
            writeln!(f, "{}", Value::Object(obj))?;
        }
        f.flush()?;
    }
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch(&format!(
        "SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
        alephgrid_core::sql::lit(&dir.to_string_lossy())
    ))?;
    let schema = columns.iter().enumerate().map(|(i, _)| format!("c{i}: 'VARCHAR'")).collect::<Vec<_>>().join(", ");
    let select = columns
        .iter()
        .enumerate()
        .map(|(i, (name, ty))| format!("TRY_CAST(c{i} AS {}) AS {}", duck_type(ty), alephgrid_core::sql::ident(name)))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = if columns.is_empty() {
        format!("COPY (SELECT 1 AS empty WHERE false) TO {} (FORMAT parquet)", alephgrid_core::sql::lit(&out.to_string_lossy()))
    } else {
        format!(
            "COPY (SELECT {select} FROM read_json({}, columns = {{{schema}}}, format = 'newline_delimited')) TO {} (FORMAT parquet)",
            alephgrid_core::sql::lit(&ndjson.to_string_lossy()),
            alephgrid_core::sql::lit(&out.to_string_lossy())
        )
    };
    let r = conn.execute_batch(&sql);
    let _ = std::fs::remove_file(&ndjson);
    r.context("writing the warehouse result")?;
    Ok(())
}

/// Every value as text (or null): the cast to the column's type happens in DuckDB.
fn as_text(v: Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::String(s) => Value::String(s),
        other => Value::String(other.to_string()),
    }
}

/// A warehouse type name as a DuckDB type (VARCHAR when unsure).
fn duck_type(t: &str) -> &'static str {
    let t = t.to_ascii_lowercase();
    let base = t.split(['(', '<']).next().unwrap_or("").trim();
    match base {
        "tinyint" | "byte" => "TINYINT",
        "smallint" | "short" => "SMALLINT",
        "int" | "integer" => "INTEGER",
        "bigint" | "long" => "BIGINT",
        "float" | "real" => "FLOAT",
        "double" => "DOUBLE",
        "decimal" => "DOUBLE",
        "boolean" => "BOOLEAN",
        "date" => "DATE",
        "timestamp" | "timestamp_ntz" | "timestamp with time zone" => "TIMESTAMP",
        _ => "VARCHAR",
    }
}

// ------------------------------------------------------------------ AWS Signature V4

/// AWS credentials for signing.
pub struct AwsKeys {
    pub key_id: String,
    pub secret: zeroize::Zeroizing<String>,
    pub session_token: Option<zeroize::Zeroizing<String>>,
}

pub(crate) fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), data).as_ref().to_vec()
}

/// The `Authorization` and date headers for a POST of `body` to `host` (SigV4, path `/`).
pub fn sigv4(keys: &AwsKeys, region: &str, service: &str, host: &str, target: &str, body: &[u8], now: std::time::SystemTime) -> Vec<(String, String)> {
    let secs = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let amz_date = format_amz(secs);
    let date = &amz_date[..8];
    let payload_hash = alephgrid_auth::hex(&Sha256::digest(body));
    let mut headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/x-amz-json-1.1".into()),
        ("host".into(), host.into()),
        ("x-amz-date".into(), amz_date.clone()),
        ("x-amz-target".into(), target.into()),
    ];
    if let Some(t) = &keys.session_token {
        headers.push(("x-amz-security-token".into(), t.to_string()));
    }
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let signed: String = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("POST\n/\n\n{canonical_headers}\n{signed}\n{payload_hash}");
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", alephgrid_auth::hex(&Sha256::digest(canonical.as_bytes())));
    let k_date = hmac(format!("AWS4{}", keys.secret.as_str()).as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, service.as_bytes());
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = alephgrid_auth::hex(&hmac(&k_signing, to_sign.as_bytes()));
    headers.push(("authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", keys.key_id)));
    headers.retain(|(k, _)| k != "host");
    headers
}

/// `YYYYMMDDTHHMMSSZ`.
pub(crate) fn format_amz(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub(crate) fn env_keys() -> Result<AwsKeys> {
    let id = std::env::var("AWS_ACCESS_KEY_ID").map_err(|_| anyhow!("credential_chain for Athena reads AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY from the server's environment; neither is set"))?;
    let secret = std::env::var("AWS_SECRET_ACCESS_KEY").map_err(|_| anyhow!("AWS_SECRET_ACCESS_KEY is not set"))?;
    Ok(AwsKeys { key_id: id, secret: zeroize::Zeroizing::new(secret), session_token: std::env::var("AWS_SESSION_TOKEN").ok().map(zeroize::Zeroizing::new) })
}

fn keys_of(auth: &str, secret: Option<&LakeSecret>) -> Result<AwsKeys> {
    match (auth, secret) {
        ("credential_chain", _) => env_keys(),
        (_, Some(s)) if s.key_id.is_some() && s.secret.is_some() => Ok(AwsKeys {
            key_id: s.key_id.clone().unwrap_or_default(),
            secret: zeroize::Zeroizing::new(s.secret.clone().unwrap_or_default()),
            session_token: s.session_token.clone().map(zeroize::Zeroizing::new),
        }),
        _ => bail!("this Athena connection has no AWS keys"),
    }
}

async fn athena(region: &str, keys: &AwsKeys, action: &str, body: Value) -> Result<Value> {
    let host = format!("athena.{region}.amazonaws.com");
    let bytes = serde_json::to_vec(&body)?;
    let headers = sigv4(keys, region, "athena", &host, &format!("AmazonAthena.{action}"), &bytes, std::time::SystemTime::now());
    let mut req = http()?.post(format!("https://{host}/"));
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let res = req.body(bytes).send().await.with_context(|| format!("contacting Athena in {region}"))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("Athena refused {action}: {}", v["message"].as_str().or(v["Message"].as_str()).unwrap_or("no reason given"));
    }
    Ok(v)
}

async fn run_athena(job: &ReaderJob, region: &str, workgroup: &str, catalog: &str, database: &str, output_location: Option<&str>, auth: &str) -> Result<ReaderReply> {
    let keys = keys_of(auth, job.secret.as_ref())?;
    if job.action == "list" {
        let v = athena(region, &keys, "ListTableMetadata", json!({ "CatalogName": catalog, "DatabaseName": database, "MaxResults": 50 })).await?;
        let tables: Vec<Value> = v["TableMetadataList"].as_array().into_iter().flatten().map(|t| json!({ "name": format!("{database}.{}", t["Name"].as_str().unwrap_or("")), "type": t["TableType"] })).collect();
        return Ok(ReaderReply { ok: true, error: None, snapshot: None, files: None, rows: 0, columns: vec![], listing: Some(json!(tables)) });
    }
    let source = job.source.clone().ok_or_else(|| crate::auth::bad_request("name a table: schema.table"))?;
    let sql = statement(&source, job.sql.as_deref(), '"', job.limit.max(1))?;
    let mut start = json!({ "QueryString": sql, "WorkGroup": workgroup, "QueryExecutionContext": { "Catalog": catalog, "Database": database }, "ClientRequestToken": job.jti });
    if let Some(o) = output_location {
        start["ResultConfiguration"] = json!({ "OutputLocation": o });
    }
    let id = athena(region, &keys, "StartQueryExecution", start).await?["QueryExecutionId"].as_str().ok_or_else(|| anyhow!("Athena returned no query id"))?.to_string();
    let began = std::time::Instant::now();
    loop {
        let v = athena(region, &keys, "GetQueryExecution", json!({ "QueryExecutionId": id })).await?;
        match v["QueryExecution"]["Status"]["State"].as_str() {
            Some("SUCCEEDED") => break,
            Some("FAILED") | Some("CANCELLED") => bail!(crate::auth::bad_request(format!("Athena: {}", v["QueryExecution"]["Status"]["StateChangeReason"].as_str().unwrap_or("the query failed")))),
            _ => {}
        }
        if began.elapsed() > MAX_WAIT {
            let _ = athena(region, &keys, "StopQueryExecution", json!({ "QueryExecutionId": id })).await;
            bail!("the Athena query took longer than {} s and was stopped", MAX_WAIT.as_secs());
        }
        tokio::time::sleep(POLL_EVERY).await;
    }
    let mut columns: Vec<(String, String)> = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut next: Option<String> = None;
    let mut first = true;
    loop {
        let mut req = json!({ "QueryExecutionId": id, "MaxResults": 1000 });
        if let Some(t) = &next {
            req["NextToken"] = json!(t);
        }
        let v = athena(region, &keys, "GetQueryResults", req).await?;
        if columns.is_empty() {
            columns = v["ResultSet"]["ResultSetMetadata"]["ColumnInfo"].as_array().into_iter().flatten().map(|c| (c["Name"].as_str().unwrap_or("").to_string(), c["Type"].as_str().unwrap_or("varchar").to_string())).collect();
        }
        for (i, r) in v["ResultSet"]["Rows"].as_array().into_iter().flatten().enumerate() {
            // The first row of the first page repeats the column names.
            if first && i == 0 {
                continue;
            }
            rows.push(r["Data"].as_array().into_iter().flatten().map(|d| d.get("VarCharValue").cloned().unwrap_or(Value::Null)).collect());
            if rows.len() as u64 >= job.limit.max(1) {
                break;
            }
        }
        first = false;
        next = v["NextToken"].as_str().map(str::to_string);
        if next.is_none() || rows.len() as u64 >= job.limit.max(1) {
            break;
        }
    }
    finish(job, &columns, &rows, format!("athena:{id}"))
}

fn finish(job: &ReaderJob, columns: &[(String, String)], rows: &[Vec<Value>], pin: String) -> Result<ReaderReply> {
    let out = job.out.as_ref().ok_or_else(|| anyhow!("no output file"))?;
    write_parquet(out, columns, rows)?;
    Ok(ReaderReply {
        ok: true,
        error: None,
        snapshot: Some(pin),
        files: None,
        rows: rows.len() as u64,
        columns: columns.iter().map(|(n, _)| n.clone()).collect(),
        listing: None,
    })
}

// ------------------------------------------------------------------ Databricks SQL

async fn databricks(host: &str, token: &str, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
    let mut req = http()?.request(method, format!("https://{host}{path}")).bearer_auth(token);
    if let Some(b) = body {
        req = req.json(&b);
    }
    let res = req.send().await.with_context(|| format!("contacting Databricks at {host}"))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("Databricks refused the request: {}", v["message"].as_str().unwrap_or("no reason given"));
    }
    Ok(v)
}

async fn run_databricks(job: &ReaderJob, host: &str, warehouse_id: &str, catalog: &str, schema: &str) -> Result<ReaderReply> {
    let token = job.secret.as_ref().and_then(|s| s.token.clone()).ok_or_else(|| anyhow!("this Databricks connection has no token"))?;
    if job.action == "list" {
        let v = databricks(host, &token, reqwest::Method::GET, &format!("/api/2.1/unity-catalog/tables?catalog_name={catalog}&schema_name={schema}&max_results=50"), None).await?;
        let tables: Vec<Value> = v["tables"].as_array().into_iter().flatten().map(|t| json!({ "name": t["full_name"], "type": t["table_type"] })).collect();
        return Ok(ReaderReply { ok: true, error: None, snapshot: None, files: None, rows: 0, columns: vec![], listing: Some(json!(tables)) });
    }
    let source = job.source.clone().ok_or_else(|| crate::auth::bad_request("name a table: [catalog.]schema.table"))?;
    let sql = statement(&source, job.sql.as_deref(), '`', job.limit.max(1))?;
    let mut v = databricks(
        host,
        &token,
        reqwest::Method::POST,
        "/api/2.0/sql/statements",
        Some(json!({ "statement": sql, "warehouse_id": warehouse_id, "catalog": catalog, "schema": schema, "wait_timeout": "30s", "on_wait_timeout": "CONTINUE", "disposition": "INLINE", "format": "JSON_ARRAY", "row_limit": job.limit.max(1) })),
    )
    .await?;
    let id = v["statement_id"].as_str().ok_or_else(|| anyhow!("Databricks returned no statement id"))?.to_string();
    let began = std::time::Instant::now();
    loop {
        match v["status"]["state"].as_str() {
            Some("SUCCEEDED") => break,
            Some("FAILED") | Some("CANCELED") | Some("CLOSED") => bail!(crate::auth::bad_request(format!("Databricks: {}", v["status"]["error"]["message"].as_str().unwrap_or("the statement failed")))),
            _ => {}
        }
        if began.elapsed() > MAX_WAIT {
            let _ = databricks(host, &token, reqwest::Method::POST, &format!("/api/2.0/sql/statements/{id}/cancel"), None).await;
            bail!("the Databricks statement took longer than {} s and was stopped", MAX_WAIT.as_secs());
        }
        tokio::time::sleep(POLL_EVERY).await;
        v = databricks(host, &token, reqwest::Method::GET, &format!("/api/2.0/sql/statements/{id}"), None).await?;
    }
    let columns: Vec<(String, String)> = v["manifest"]["schema"]["columns"].as_array().into_iter().flatten().map(|c| (c["name"].as_str().unwrap_or("").to_string(), c["type_name"].as_str().unwrap_or("STRING").to_string())).collect();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut chunk = v["result"].clone();
    loop {
        for r in chunk["data_array"].as_array().into_iter().flatten() {
            rows.push(r.as_array().cloned().unwrap_or_default());
        }
        let Some(link) = chunk["next_chunk_internal_link"].as_str().map(str::to_string) else { break };
        if rows.len() as u64 >= job.limit.max(1) || !link.starts_with("/api/") {
            break;
        }
        chunk = databricks(host, &token, reqwest::Method::GET, &link, None).await?;
    }
    rows.truncate(job.limit.max(1) as usize);
    finish(job, &columns, &rows, format!("databricks:{id}"))
}

/// Run a job on a warehouse connection.
pub async fn run(job: &ReaderJob) -> Result<ReaderReply> {
    match &job.config {
        LakeConfig::Athena { region, workgroup, catalog, database, output_location, auth, .. } => run_athena(job, region, workgroup, catalog, database, output_location.as_deref(), auth).await,
        LakeConfig::DatabricksSql { host, warehouse_id, catalog, schema, .. } => run_databricks(job, host, warehouse_id, catalog, schema).await,
        _ => bail!("not a warehouse connection"),
    }
}

/// Athena and Databricks SQL as [`super::broker::Executor`]s.
pub struct Warehouse;

impl super::broker::Executor for Warehouse {
    fn name(&self) -> &'static str {
        "warehouse"
    }

    async fn run(&self, job: &ReaderJob) -> Result<ReaderReply> {
        run(job).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_and_statements() {
        assert!(table_parts("sales.orders").is_ok());
        assert!(table_parts("a.b.c.d").is_err());
        assert!(table_parts("sales.orders; DROP TABLE x").is_err());
        assert_eq!(statement("s.t", Some("SELECT count(*) FROM src"), '"', 10).unwrap(), "WITH src AS (SELECT * FROM \"s\".\"t\") SELECT * FROM (SELECT count(*) FROM src) q LIMIT 10");
    }

    #[test]
    fn amz_dates() {
        assert_eq!(format_amz(1_440_938_160), "20150830T123600Z");
    }

    /// The example from the AWS Signature Version 4 documentation's key derivation.
    #[test]
    fn signing_key_derivation() {
        let k_date = hmac(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", b"20120215");
        let k_region = hmac(&k_date, b"us-east-1");
        let k_service = hmac(&k_region, b"iam");
        let k_signing = hmac(&k_service, b"aws4_request");
        assert_eq!(alephgrid_auth::hex(&k_signing), "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d");
    }
}
