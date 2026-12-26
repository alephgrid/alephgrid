//! Linked sources beyond Postgres (docs/CHANGE_TARGETS.md): Snowflake, BigQuery, Salesforce,
//! Google Sheets and Excel online, behind the same link, refresh and write-back paths as
//! Postgres (`sources.rs`, `writeback.rs`).
//!
//! * **Connections** are lake connections with structured fields (`lake.rs`); the read and
//!   write credentials are sealed apart and opened only on the server, for one read or one
//!   write ([`Cred`]). Agents and the web never see them. A person's own identity is used for
//!   reads where the broker supports it (`on_behalf_of`: Snowflake through External OAuth with
//!   this server's workload identity token, BigQuery through workload identity federation).
//!   Google and Microsoft accounts are connected through the server's own OAuth clients: a
//!   space owner consents ([`routes::oauth_start`], [`routes::oauth_callback`]) and the refresh
//!   token is sealed.
//! * **Reads** go through the server, never the engine: [`Source`] lists, describes and reads
//!   a table (an object, a cell range) as text into newline-delimited JSON, then a locked-down
//!   in-memory DuckDB writes Parquet with mapped types ([`write_parquet`]); the workbook brings
//!   it in as a linked table. Refresh reads the whole table again and merges by key.
//! * **Write-back** is a [`ChangeTarget`] per kind ([`AnyTarget`]), with the strongest
//!   guarantee the target allows and a plain statement of it ([`guarantee`]) on the review
//!   page, the sign-off and in the docs.

use std::io::Write;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use alephgrid_core::sources::{NewLink, RefreshFacts, WritebackRows};
use alephgrid_core::{SourceLink, Workbook};

use super::lake::{self, LakeConfig, LakeConnection, LakeSecret};
use super::outbound::{self, Provider};
use super::postgres::{PostgresTarget, SourceEntry};
use super::sources::Writeback;
use super::targets::{ChangeTarget, CommitStatus, Intent, TargetCommit, TargetPreview, TargetShape};
use crate::state::Shared;

// ------------------------------------------------------------------ settings

fn name_ok(s: &str, what: &str, max: usize, extra: &str) -> Result<()> {
    if s.is_empty() || s.len() > max || !s.chars().all(|c| c.is_ascii_alphanumeric() || "_$".contains(c) || extra.contains(c)) {
        bail!(crate::auth::bad_request(format!("{what} {s:?} must be 1 to {max} letters, digits or _")));
    }
    Ok(())
}

/// Refuse settings outside the allow-listed shapes (the kinds of this module).
pub fn validate(config: &LakeConfig) -> Result<()> {
    let auth_ok = |a: &str, allowed: &[&str]| -> Result<()> {
        if !allowed.contains(&a) {
            bail!(crate::auth::bad_request(format!("auth is one of {}", allowed.join(", "))));
        }
        Ok(())
    };
    match config {
        LakeConfig::Snowflake { account, warehouse, database, role, user, auth, write_user, write_auth, write_role } => {
            super::snowflake::account_ok(account)?;
            name_ok(warehouse, "warehouse", 255, "")?;
            name_ok(database, "database", 255, "")?;
            for (v, what) in [(role, "role"), (write_role, "write_role")] {
                if let Some(r) = v {
                    name_ok(r, what, 255, "")?;
                }
            }
            auth_ok(auth, &["key_pair", "pat", "on_behalf_of"])?;
            if auth != "on_behalf_of" {
                name_ok(user, "user", 255, "-.@")?;
            }
            if let Some(w) = write_user {
                name_ok(w, "write_user", 255, "-.@")?;
            }
            if let Some(w) = write_auth {
                auth_ok(w, &["key_pair", "pat"])?;
            }
            Ok(())
        }
        LakeConfig::BigQuery { project, location, auth, workload_identity_provider, impersonate } => {
            super::bigquery::project_ok(project)?;
            name_ok(location, "location", 64, "-")?;
            auth_ok(auth, &["service_account", "on_behalf_of"])?;
            if auth == "on_behalf_of" {
                let p = workload_identity_provider.as_deref().unwrap_or("");
                if !p.starts_with("//iam.googleapis.com/projects/") || !p.chars().all(|c| c.is_ascii_alphanumeric() || "/-_.".contains(c)) || !p.contains("/providers/") {
                    bail!(crate::auth::bad_request("on_behalf_of needs workload_identity_provider (//iam.googleapis.com/projects/N/locations/global/workloadIdentityPools/P/providers/Q)"));
                }
            }
            if let Some(sa) = impersonate {
                if !sa.ends_with(".iam.gserviceaccount.com") || !sa.chars().all(|c| c.is_ascii_alphanumeric() || "@.-_".contains(c)) {
                    bail!(crate::auth::bad_request("impersonate is a service account email (….iam.gserviceaccount.com)"));
                }
            }
            Ok(())
        }
        LakeConfig::Salesforce { instance, api_version, auth, login_host, user, write_user } => {
            super::salesforce::instance_ok(instance)?;
            if !api_version.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) || api_version.split('.').count() != 2 {
                bail!(crate::auth::bad_request("api_version looks like 62.0"));
            }
            auth_ok(auth, &["jwt_bearer", "client_credentials"])?;
            if let Some(h) = login_host {
                if !(h == "login.salesforce.com" || h == "test.salesforce.com" || h.eq_ignore_ascii_case(instance)) {
                    bail!(crate::auth::bad_request("login_host is login.salesforce.com, test.salesforce.com or the instance"));
                }
            }
            if auth == "jwt_bearer" && user.as_deref().unwrap_or("").is_empty() {
                bail!(crate::auth::bad_request("jwt_bearer needs user (the read user's username)"));
            }
            for u in [user, write_user].into_iter().flatten() {
                if u.len() > 255 || !u.contains('@') || u.contains(char::is_whitespace) {
                    bail!(crate::auth::bad_request(format!("{u:?} is not a Salesforce username")));
                }
            }
            Ok(())
        }
        LakeConfig::GoogleSheets { spreadsheet_id, auth } => {
            if spreadsheet_id.len() < 10 || spreadsheet_id.len() > 128 || !spreadsheet_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                bail!(crate::auth::bad_request("spreadsheet_id is the id in the spreadsheet's address (…/spreadsheets/d/<id>/edit)"));
            }
            auth_ok(auth, &["oauth", "service_account"])
        }
        LakeConfig::ExcelOnline { drive, item_id, auth } => {
            if drive != "me" && (drive.len() > 256 || !drive.chars().all(|c| c.is_ascii_alphanumeric() || "!-_".contains(c))) {
                bail!(crate::auth::bad_request("drive is me or a drive id"));
            }
            if item_id.is_empty() || item_id.len() > 256 || !item_id.chars().all(|c| c.is_ascii_alphanumeric() || "!-_".contains(c)) {
                bail!(crate::auth::bad_request("item_id is the workbook's drive item id"));
            }
            auth_ok(auth, &["oauth"])
        }
        _ => Ok(()),
    }
}

/// The hosts a connection of these kinds reaches, from its settings and fixed suffixes only
/// (checked like lake endpoints at creation and before each connection).
pub fn hosts(config: &LakeConfig) -> Vec<String> {
    match config {
        LakeConfig::Snowflake { account, .. } => vec![super::snowflake::host(account)],
        LakeConfig::BigQuery { .. } => vec!["bigquery.googleapis.com".into(), "oauth2.googleapis.com".into()],
        LakeConfig::Salesforce { instance, login_host, .. } => {
            let mut v = vec![instance.to_ascii_lowercase()];
            v.extend(login_host.iter().map(|h| h.to_ascii_lowercase()).filter(|h| !h.eq_ignore_ascii_case(instance)));
            v
        }
        LakeConfig::GoogleSheets { .. } => vec!["sheets.googleapis.com".into(), "oauth2.googleapis.com".into()],
        LakeConfig::ExcelOnline { .. } => vec!["graph.microsoft.com".into(), "login.microsoftonline.com".into()],
        _ => vec![],
    }
}

// ------------------------------------------------------------------ what each target promises

/// The guarantee a kind's write-back gives, in one plain sentence, as the review page, the
/// sign-off and the docs state it ("This writes to <target>; guarantee: …").
pub fn guarantee(kind: &str) -> &'static str {
    match kind {
        "postgres" => "all or nothing, in one source transaction; each row only if it is still as reviewed; exactly once when the owner made the marker table",
        "snowflake" => "all or nothing, in one transaction that aborts on any error; each row only if it is still as reviewed (table locks, read committed); exactly once when the owner made the marker table; Snowflake does not enforce keys, so a row someone adds at the same moment can duplicate a new row's key",
        "bigquery" => "all or nothing, in one multi-statement transaction (snapshot isolation, table locks); each row only if it is still as reviewed; exactly once when the owner made the marker table",
        "salesforce" => "all or nothing for up to 200 records (one composite request); each record checked against what was reviewed just before the write, and up to 24 records also by If-Unmodified-Since; changes over 200 records are not all or nothing: they go in several requests, and a failed one is taken back where the records still allow it",
        "google_sheets" => "all or nothing per request (one batch update); each row checked against what was reviewed by a read just before the write; Google Sheets has no conditional write, so an edit made in that moment is overwritten; exactly once when the spreadsheet has an _alephgrid tab",
        "excel_online" => "all or nothing for one rectangle of cells (one request); each row checked by a read just before the write and the file's change tag checked again right before it; Microsoft Graph has no conditional write, so an edit made in that moment is overwritten; formulas are never overwritten",
        "s3" => "read only: nothing is written back to files",
        "adbc" => "read only: nothing is written back through an ADBC driver",
        "mysql" => "read only: nothing is written back to MySQL or MariaDB",
        "redshift" => "read only: nothing is written back to Redshift",
        _ => "per the target",
    }
}

/// Most rows one changeset may write back to a source of this kind.
pub fn max_rows(kind: &str) -> u64 {
    match kind {
        "snowflake" => super::snowflake::MAX_ROWS,
        "bigquery" => super::bigquery::MAX_ROWS,
        "salesforce" => super::salesforce::MAX_ROWS,
        "google_sheets" | "excel_online" => super::sheets::MAX_ROWS,
        _ => super::sources::WRITEBACK_MAX_ROWS,
    }
}

// ------------------------------------------------------------------ credentials

/// How a request authenticates: the bearer token and, for Snowflake, its token type. Tokens
/// signed by this server for a person are signed again for every request (they live minutes).
pub struct Bearer {
    /// `X-Snowflake-Authorization-Token-Type` (`KEYPAIR_JWT`, `OAUTH`,
    /// `PROGRAMMATIC_ACCESS_TOKEN`); empty for the others.
    pub kind: &'static str,
    source: BearerSource,
}

enum BearerSource {
    Fixed(Zeroizing<String>),
    Wid { state: Shared, subject: String, audience: String, extra: Value },
}

impl Bearer {
    pub fn fixed(kind: &'static str, token: Zeroizing<String>) -> Bearer {
        Bearer { kind, source: BearerSource::Fixed(token) }
    }

    pub fn token(&self) -> Result<Zeroizing<String>> {
        match &self.source {
            BearerSource::Fixed(t) => Ok(t.clone()),
            BearerSource::Wid { state, subject, audience, extra } => Ok(Zeroizing::new(wid_token(state, subject, audience, extra.clone())?)),
        }
    }
}

fn wid_token(state: &Shared, subject: &str, audience: &str, extra: Value) -> Result<String> {
    let issuer = state.auth.config.public_url.clone().ok_or_else(|| crate::auth::bad_request("reading as a person needs --public-url (the issuer the source trusts)"))?;
    let wid = state.auth.wid.as_ref().ok_or_else(|| anyhow!("no workload identity key"))?;
    wid.token(&issuer, subject, audience, extra)
}

/// The scopes of a Google Sheets or Excel online credential.
pub fn oauth_scope(config: &LakeConfig, write: bool) -> &'static str {
    match (config, write) {
        (LakeConfig::GoogleSheets { .. }, false) => "https://www.googleapis.com/auth/spreadsheets.readonly",
        (LakeConfig::GoogleSheets { .. }, true) => "https://www.googleapis.com/auth/spreadsheets",
        (LakeConfig::ExcelOnline { .. }, false) => "offline_access https://graph.microsoft.com/Files.Read.All",
        (LakeConfig::ExcelOnline { .. }, true) => "offline_access https://graph.microsoft.com/Files.ReadWrite.All",
        _ => "",
    }
}

/// One credential of a connection, opened on the server for one read or one write: the
/// settings, the sealed secret (opened), whether it is the write credential, and the person
/// a read is for (`on_behalf_of`).
pub struct Cred {
    pub config: LakeConfig,
    pub secret: Option<LakeSecret>,
    pub write: bool,
    pub subject: Option<String>,
    /// To sign a person's tokens and to seal a rotated refresh token.
    pub state: Option<Shared>,
    pub connection: String,
}

impl Cred {
    /// The read credential of `conn` (`subject`: the person reading, for `on_behalf_of`).
    pub fn read(state: Option<&Shared>, conn: &LakeConnection, secret: Option<LakeSecret>, subject: Option<&str>) -> Cred {
        Cred { config: conn.config.clone(), secret, write: false, subject: subject.map(str::to_string), state: state.cloned(), connection: conn.id.clone() }
    }

    /// The write credential of `conn` (opened from its own seal); refused when it has none.
    pub fn write(state: &Shared, conn: &LakeConnection) -> Result<Cred> {
        let secret = lake::write_secret(&state.auth.store, &conn.id)?.ok_or_else(|| crate::auth::conflict("the connection has no write credential"))?;
        Ok(Cred { config: conn.config.clone(), secret: Some(secret), write: true, subject: None, state: Some(state.clone()), connection: conn.id.clone() })
    }

    fn secret(&self) -> Result<&LakeSecret> {
        self.secret.as_ref().ok_or_else(|| crate::auth::conflict(if self.write { "the connection has no write credential" } else { "the connection has no read credential; a space owner sets one" }))
    }

    fn person(&self) -> Result<(Shared, String)> {
        if self.write {
            bail!(crate::auth::conflict("a write credential never reads as a person"));
        }
        let subject = self.subject.clone().ok_or_else(|| crate::auth::forbidden("read this connection: it reads as a person, and none is behind this request (scheduled refreshes need a connection credential)"))?;
        let state = self.state.clone().ok_or_else(|| anyhow!("reading as a person needs the server"))?;
        Ok((state, subject))
    }

    /// A bearer token for this credential now.
    pub async fn bearer(&self) -> Result<Bearer> {
        match &self.config {
            LakeConfig::Snowflake { account, user, auth, write_user, write_auth, role, write_role, .. } => {
                let (method, who) = if self.write { (write_auth.as_deref().unwrap_or("key_pair"), write_user.as_deref().unwrap_or("")) } else { (auth.as_str(), user.as_str()) };
                match method {
                    "on_behalf_of" => {
                        let (state, subject) = self.person()?;
                        let mut extra = json!({});
                        if let Some(r) = if self.write { write_role } else { role } {
                            extra["scp"] = json!(format!("session:role:{r}"));
                        }
                        Ok(Bearer { kind: "OAUTH", source: BearerSource::Wid { state, subject, audience: format!("https://{}", super::snowflake::host(account)), extra } })
                    }
                    "pat" => Ok(Bearer::fixed("PROGRAMMATIC_ACCESS_TOKEN", Zeroizing::new(self.secret()?.token.clone().or(self.secret()?.secret.clone()).ok_or_else(|| crate::auth::conflict("the connection has no programmatic access token"))?))),
                    _ => {
                        let pem = self.secret()?.secret.clone().ok_or_else(|| crate::auth::conflict("the connection has no private key"))?;
                        let key = outbound::rsa_key(&pem)?;
                        Ok(Bearer::fixed("KEYPAIR_JWT", Zeroizing::new(super::snowflake::keypair_jwt(account, who, &key, outbound::now_secs())?)))
                    }
                }
            }
            LakeConfig::BigQuery { auth, workload_identity_provider, impersonate, .. } => {
                if auth == "on_behalf_of" && !self.write {
                    let (state, subject) = self.person()?;
                    let provider = workload_identity_provider.clone().unwrap_or_default();
                    let token = wid_token(&state, &subject, &format!("https:{provider}"), json!({}))?;
                    let access = super::bigquery::federated_token(&token, &provider, impersonate.as_deref()).await?;
                    return Ok(Bearer::fixed("", access));
                }
                let key = outbound::GoogleKey::parse(self.secret()?.secret.as_deref().ok_or_else(|| crate::auth::conflict("the connection has no service account key"))?)?;
                Ok(Bearer::fixed("", outbound::google_sa_token(&key, super::bigquery::SCOPE).await?.access))
            }
            LakeConfig::Salesforce { .. } => Ok(Bearer::fixed("", super::salesforce::token(&self.config, self.secret()?, self.write).await?)),
            LakeConfig::GoogleSheets { auth, .. } => {
                let scope = oauth_scope(&self.config, self.write);
                if auth == "service_account" {
                    let key = outbound::GoogleKey::parse(self.secret()?.secret.as_deref().ok_or_else(|| crate::auth::conflict("the connection has no service account key"))?)?;
                    return Ok(Bearer::fixed("", outbound::google_sa_token(&key, scope).await?.access));
                }
                let refresh = self.secret()?.token.clone().ok_or_else(|| crate::auth::conflict("the Google account is not connected yet; a space owner connects it"))?;
                Ok(Bearer::fixed("", Provider::Google.refresh(&refresh, scope).await?.access))
            }
            LakeConfig::ExcelOnline { .. } => {
                let scope = oauth_scope(&self.config, self.write);
                let refresh = self.secret()?.token.clone().ok_or_else(|| crate::auth::conflict("the Microsoft account is not connected yet; a space owner connects it"))?;
                let t = Provider::Microsoft.refresh(&refresh, scope).await?;
                // Microsoft rotates refresh tokens: seal the new one in place of the old.
                if let (Some(rotated), Some(state)) = (t.rotated.as_ref(), self.state.as_ref()) {
                    if rotated.as_str() != refresh.as_str() {
                        let (s, id, w, sec) = (state.clone(), self.connection.clone(), self.write, LakeSecret { token: Some(rotated.to_string()), ..Default::default() });
                        let _ = tokio::task::spawn_blocking(move || lake::set_sealed(&s.auth.store, &id, w, &sec)).await;
                    }
                }
                Ok(Bearer::fixed("", t.access))
            }
            _ => bail!("not a linked connection of this module"),
        }
    }
}

// ------------------------------------------------------------------ reading

/// One column of a linked source as the server reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteColumn {
    pub name: String,
    /// The source's type, as the source names it (kept in the link).
    pub ty: String,
    pub key: bool,
    /// The source lets this column be written (not computed, not a system field).
    pub writable: bool,
    /// The DuckDB type the workbook keeps it as (`VARCHAR` when unsure).
    pub duck: String,
}

/// A source table (an object, a cell range) as it is now.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTable {
    pub schema: String,
    pub table: String,
    pub view: bool,
    pub columns: Vec<RemoteColumn>,
}

impl RemoteTable {
    /// Mark `key` (column names) as the key instead of what the source declares; empty keeps
    /// the declared key.
    pub fn with_key(mut self, key: &[String]) -> Result<RemoteTable> {
        if key.is_empty() {
            return Ok(self);
        }
        for k in key {
            if !self.columns.iter().any(|c| &c.name == k) {
                bail!(crate::auth::bad_request(format!("{}.{} has no column {k:?} to use as the key", self.schema, self.table)));
            }
        }
        for c in &mut self.columns {
            c.key = key.contains(&c.name);
        }
        Ok(self)
    }

    pub fn key(&self) -> Vec<usize> {
        self.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect()
    }
}

/// What a read found.
#[derive(Debug, Clone, Default)]
pub struct RemoteRead {
    pub rows: u64,
    pub source_rows: u64,
    /// Where the source was (a query or job id, a modstamp, a change tag or a digest).
    pub snapshot: String,
    pub high_water: Option<String>,
    /// How a later reader can read the same rows, in a sentence for the receipt.
    pub replay: String,
}

/// The most one read of a source may write to the scratch folder. Rows are limited too, but a row
/// can hold any amount of text.
pub const MAX_READ_BYTES: u64 = 16 << 30;

/// Rows read as text, written as newline-delimited JSON (`c0`, `c1`, …).
pub struct RowSink {
    file: std::io::BufWriter<std::fs::File>,
    width: usize,
    pub rows: u64,
    bytes: u64,
    max_bytes: u64,
}

impl RowSink {
    pub fn create(ndjson: &Path, width: usize) -> Result<RowSink> {
        Ok(RowSink { file: std::io::BufWriter::new(std::fs::File::create(ndjson).context("writing the read")?), width, rows: 0, bytes: 0, max_bytes: MAX_READ_BYTES })
    }

    pub fn push(&mut self, row: &[Option<String>]) -> Result<()> {
        if self.rows >= lake::MAX_ROWS {
            bail!(crate::auth::bad_request(format!("the source has more than {} rows; a linked table holds at most that many", lake::MAX_ROWS)));
        }
        let obj: serde_json::Map<String, Value> = (0..self.width).map(|i| (format!("c{i}"), row.get(i).cloned().flatten().map(Value::String).unwrap_or(Value::Null))).collect();
        let line = Value::Object(obj).to_string();
        self.bytes += line.len() as u64 + 1;
        if self.bytes > self.max_bytes {
            bail!(crate::auth::bad_request(format!("the source holds more than {} GB of data, the most one read takes; link a query with fewer rows or columns", self.max_bytes >> 30)));
        }
        writeln!(self.file, "{line}")?;
        self.rows += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<u64> {
        self.file.flush()?;
        Ok(self.rows)
    }
}

/// Newline-delimited JSON of text values to Parquet with the columns' DuckDB types, by a
/// locked-down in-memory engine. A column whose values do not all convert stays text.
pub fn write_parquet(ndjson: &Path, out: &Path, columns: &[RemoteColumn]) -> Result<()> {
    let dir = out.parent().ok_or_else(|| anyhow!("no directory"))?;
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch(&format!(
        "SET async_threads = 0; SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
        alephgrid_core::sql::lit(&dir.to_string_lossy())
    ))?;
    let _ = conn.execute_batch("SET TimeZone = 'UTC';");
    let lit = |p: &Path| alephgrid_core::sql::lit(&p.to_string_lossy());
    let schema = (0..columns.len()).map(|i| format!("c{i}: 'VARCHAR'")).collect::<Vec<_>>().join(", ");
    conn.execute_batch(&format!("CREATE TEMP TABLE src AS SELECT * FROM read_json({}, columns = {{{schema}}}, format = 'newline_delimited');", lit(ndjson)))?;
    let mut types: Vec<String> = columns.iter().map(|c| c.duck.clone()).collect();
    let checks: Vec<String> = types.iter().enumerate().map(|(i, t)| if t == "VARCHAR" { "0".into() } else { format!("count(*) FILTER (WHERE c{i} IS NOT NULL AND TRY_CAST(c{i} AS {t}) IS NULL)") }).collect();
    if !checks.is_empty() {
        let bad: Vec<i64> = conn.query_row(&format!("SELECT {} FROM src", checks.join(", ")), [], |r| (0..checks.len()).map(|i| r.get::<_, i64>(i)).collect::<duckdb::Result<Vec<_>>>())?;
        for (i, n) in bad.iter().enumerate() {
            if *n > 0 {
                types[i] = "VARCHAR".into();
            }
        }
    }
    let select: Vec<String> = columns.iter().enumerate().map(|(i, c)| format!("CAST(c{i} AS {}) AS {}", types[i], alephgrid_core::sql::ident(&c.name))).collect();
    conn.execute_batch(&format!("COPY (SELECT {} FROM src) TO {} (FORMAT parquet);", select.join(", "), lit(out))).context("writing the read to Parquet")?;
    Ok(())
}

/// Finish a read: the sink's rows to Parquet (off the async runtime), then the NDJSON goes.
pub async fn finish_read(sink: RowSink, ndjson: &Path, out: &Path, columns: &[RemoteColumn]) -> Result<u64> {
    let rows = sink.finish()?;
    let (nd, o, cols) = (ndjson.to_path_buf(), out.to_path_buf(), columns.to_vec());
    let written = tokio::task::spawn_blocking(move || write_parquet(&nd, &o, &cols)).await?;
    let _ = std::fs::remove_file(ndjson);
    written?;
    Ok(rows)
}

/// A client of one source, for reads.
pub enum Source {
    Snowflake(super::snowflake::Client),
    BigQuery(super::bigquery::Client),
    Salesforce(super::salesforce::Client),
    Sheets(super::sheets::Client),
    Adbc(super::adbc::Client),
    Mysql(super::mysql::Client),
    Redshift(super::redshift::Client),
}

impl Source {
    pub async fn open(cred: &Cred) -> Result<Source> {
        if cred.config.is_adbc() {
            return Ok(Source::Adbc(super::adbc::Client::new(&cred.config, cred.secret.as_ref())));
        }
        if let Some(c) = Source::database(&cred.config, cred.secret.as_ref()).await? {
            return Ok(c);
        }
        let bearer = cred.bearer().await?;
        Ok(match &cred.config {
            LakeConfig::Snowflake { .. } => Source::Snowflake(super::snowflake::Client::new(&cred.config, bearer, cred.write).await?),
            LakeConfig::BigQuery { .. } => Source::BigQuery(super::bigquery::Client::new(&cred.config, bearer).await?),
            LakeConfig::Salesforce { .. } => Source::Salesforce(super::salesforce::Client::new(&cred.config, bearer).await?),
            LakeConfig::GoogleSheets { .. } | LakeConfig::ExcelOnline { .. } => Source::Sheets(super::sheets::Client::new(&cred.config, bearer).await?),
            _ => bail!("not a linked connection of this module"),
        })
    }

    /// A database the server signs in to with a password, when `config` is one
    /// (`LakeConfig::is_read_by_client`).
    pub async fn database(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Option<Source>> {
        Ok(match config {
            LakeConfig::Mysql { .. } => Some(Source::Mysql(super::mysql::Client::new(config, secret).await?)),
            LakeConfig::Redshift { .. } => Some(Source::Redshift(super::redshift::Client::new(config, secret).await?)),
            _ => None,
        })
    }

    /// The first rows of a table as text, where the source gives a few cheaply.
    pub async fn first_rows(&mut self, t: &RemoteTable, limit: usize) -> Result<Option<Vec<Vec<Option<String>>>>> {
        Ok(match self {
            Source::Mysql(c) => Some(c.first_rows(t, limit).await?),
            Source::Redshift(c) => Some(c.first_rows(t, limit).await?),
            _ => None,
        })
    }

    /// The names of a schema's tables, for a query over them.
    pub async fn table_names(&mut self, schema: &str) -> Result<Vec<String>> {
        match self {
            Source::Mysql(c) => c.table_names(schema).await,
            Source::Redshift(c) => c.table_names(schema).await,
            other => Ok(other.list().await?.into_iter().filter(|t| t.schema == schema).map(|t| t.table).collect()),
        }
    }

    /// Read several tables whole, all as of one moment.
    pub async fn read_together(&mut self, tables: &[(RemoteTable, std::path::PathBuf)]) -> Result<Vec<RemoteRead>> {
        match self {
            Source::Mysql(c) => c.read_all(tables).await,
            Source::Redshift(c) => c.read_all(tables).await,
            _ => bail!("this source does not read several tables at one moment"),
        }
    }

    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        match self {
            Source::Snowflake(c) => c.list().await,
            Source::BigQuery(c) => c.list().await,
            Source::Salesforce(c) => c.list().await,
            Source::Sheets(c) => c.list().await,
            Source::Adbc(c) => c.list().await,
            Source::Mysql(c) => c.list().await,
            Source::Redshift(c) => c.list().await,
        }
    }

    pub async fn describe(&mut self, schema: &str, table: &str) -> Result<RemoteTable> {
        match self {
            Source::Snowflake(c) => c.describe(schema, table).await,
            Source::BigQuery(c) => c.describe(schema, table).await,
            Source::Salesforce(c) => c.describe(schema, table).await,
            Source::Sheets(c) => c.describe(schema, table).await,
            Source::Adbc(c) => c.describe(schema, table).await,
            Source::Mysql(c) => c.describe(schema, table).await,
            Source::Redshift(c) => c.describe(schema, table).await,
        }
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        match self {
            Source::Snowflake(c) => c.read(t, out).await,
            Source::BigQuery(c) => c.read(t, out).await,
            Source::Salesforce(c) => c.read(t, out).await,
            Source::Sheets(c) => c.read(t, out).await,
            Source::Adbc(c) => c.read(t, out).await,
            Source::Mysql(c) => c.read(t, out).await,
            Source::Redshift(c) => c.read(t, out).await,
        }
    }
}

/// List what a connection's read credential reaches, without the server's state (agents'
/// `browse_lake`, through `lake::run_job`): no person, so `on_behalf_of` connections refuse.
pub async fn list_with(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Vec<SourceEntry>> {
    let cred = Cred { config: config.clone(), secret: secret.cloned(), write: false, subject: None, state: None, connection: String::new() };
    Source::open(&cred).await?.list().await
}

/// List with the read credential (or the person's own identity).
pub async fn list(state: &Shared, conn: &LakeConnection, subject: Option<&str>) -> Result<Vec<SourceEntry>> {
    let secret = secret_of(state, conn).await?;
    Source::open(&Cred::read(Some(state), conn, secret, subject)).await?.list().await
}

pub(crate) async fn secret_of(state: &Shared, conn: &LakeConnection) -> Result<Option<LakeSecret>> {
    let (s, id) = (state.clone(), conn.id.clone());
    tokio::task::spawn_blocking(move || lake::secret(&s.auth.store, &id)).await?
}

/// `POST …/lake/{conn}/test` for these kinds: what the read credential lists, and whether the
/// write credential signs in (nothing is written).
pub async fn test(state: &Shared, conn: &LakeConnection, subject: Option<&str>) -> Result<Value> {
    let listing = list(state, conn, subject).await?;
    let mut v = json!({ "ok": true, "listing": listing });
    if conn.has_write_credential {
        let (s, c) = (state.clone(), conn.clone());
        let cred = tokio::task::spawn_blocking(move || Cred::write(&s, &c)).await??;
        v["write_credential"] = match async { Source::open(&cred).await?.list().await }.await {
            Ok(_) => json!({ "ok": true }),
            Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
        };
    }
    Ok(v)
}

// ------------------------------------------------------------------ link and refresh

/// What a first read of a source table brought (`sources::link` brings it in).
pub struct Fetched {
    pub kind: String,
    pub schema: String,
    pub source_table: String,
    pub view: bool,
    pub columns: Vec<(String, String, bool)>,
    pub snapshot: String,
    pub high_water: Option<String>,
    pub source_rows: u64,
    pub replay: String,
}

/// Read `schema.table` of `conn` into `out` (Parquet), with `key` (column names) as its key
/// when given.
pub async fn fetch(state: &Shared, conn: &LakeConnection, subject: Option<&str>, schema: &str, table: &str, key: &[String], out: &Path) -> Result<Fetched> {
    let secret = secret_of(state, conn).await?;
    let mut src = Source::open(&Cred::read(Some(state), conn, secret, subject)).await?;
    let mut t = src.describe(schema, table).await?.with_key(key)?;
    let read = src.read(&t, out).await?;
    if conn.config.is_read_by_client() && !key_holds(out, &t).await? {
        if !key.is_empty() {
            return Err(shared_key(&t));
        }
        // The source declares this key but does not keep it: the rows have no key.
        t.columns.iter_mut().for_each(|c| c.key = false);
    }
    Ok(Fetched {
        kind: conn.config.kind(),
        schema: t.schema.clone(),
        source_table: t.table.clone(),
        view: t.view,
        columns: t.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key)).collect(),
        snapshot: read.snapshot,
        high_water: read.high_water,
        source_rows: read.source_rows,
        replay: read.replay,
    })
}

/// Whether every row that was read has a key of its own. A person may choose any columns, and
/// Redshift keeps a declared key only as a note; a refresh that matched rows by a shared key
/// would mix them up.
async fn key_holds(read: &Path, t: &RemoteTable) -> Result<bool> {
    let names: Vec<String> = t.columns.iter().filter(|c| c.key).map(|c| c.name.clone()).collect();
    if names.is_empty() {
        return Ok(true);
    }
    let file = read.to_path_buf();
    tokio::task::spawn_blocking(move || super::sourceread::distinct(&file, &names)).await?
}

fn shared_key(t: &RemoteTable) -> anyhow::Error {
    let names: Vec<&str> = t.columns.iter().filter(|c| c.key).map(|c| c.name.as_str()).collect();
    crate::auth::conflict(format!("some rows of {}.{} share a key or have none ({}); add the table again with columns that tell its rows apart", t.schema, t.table, names.join(", ")))
}

/// The link's columns, in order, with the source's types now (a changed shape: link again).
fn same_shape(link: &SourceLink, now: &RemoteTable) -> Result<()> {
    let then: Vec<(&str, &str)> = link.columns.iter().map(|c| (c.source.as_str(), c.source_type.as_str())).collect();
    let now_cols: Vec<(&str, &str)> = now.columns.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect();
    if then != now_cols {
        bail!(crate::auth::conflict(format!("the columns of {} changed since it was linked; link it again to bring the new shape in", link.qualified())));
    }
    Ok(())
}

/// The key of a link as column names.
fn link_key(link: &SourceLink) -> Vec<String> {
    link.columns.iter().filter(|c| c.key).map(|c| c.source.clone()).collect()
}

/// Read a linked table of these kinds again (whole) and merge it in by key. Returns the reply
/// and that the read was whole.
pub async fn refresh(state: &Shared, workbook: &str, link: &SourceLink, conn: &LakeConnection, run: &super::refreshes::Run) -> Result<(Value, bool)> {
    let (actor, subject) = (run.actor.as_str(), run.subject.as_deref());
    let file = state.scratch_dir(crate::state::UPLOADS, workbook)?.join("source.parquet");
    let drop_scratch = |f: &Path| {
        if let Some(d) = f.parent() {
            let _ = std::fs::remove_dir_all(d);
        }
    };
    let read = async {
        if link.query.is_some() || conn.config.is_files() {
            return super::sourceread::again(state, conn, link, subject, &file).await;
        }
        let secret = secret_of(state, conn).await?;
        let mut src = Source::open(&Cred::read(Some(state), conn, secret, subject)).await?;
        let t = src.describe(&link.schema, &link.source_table).await?.with_key(&link_key(link))?;
        same_shape(link, &t)?;
        let read = src.read(&t, &file).await?;
        if conn.config.is_read_by_client() && !key_holds(&file, &t).await? {
            return Err(shared_key(&t));
        }
        Ok(read)
    }
    ;
    let read = run.reading(state, read).await;
    let read = match read {
        Ok(r) => r,
        Err(e) => {
            drop_scratch(&file);
            return Err(e);
        }
    };
    let (lid, f, a) = (link.id.clone(), file.clone(), actor.to_string());
    let (snap, high, rows, scheduled) = (read.snapshot.clone(), read.high_water.clone(), read.source_rows, run.scheduled);
    let merged = run.merging(state, workbook, move |wb| {
        let out = wb.refresh_source(&lid, &f, RefreshFacts { mode: "full", snapshot: Some(&snap), high_water: high.as_deref(), source_rows: rows, scheduled }, &a)?;
        Ok((out, wb.revision()?))
    })
    .await;
    drop_scratch(&file);
    let (out, revision) = merged?;
    // Rows that changed at the source without a write-back of the ledger (sources.rs).
    if let Some(d) = out.drift.as_ref().filter(|d| d.total() > 0) {
        let report = super::sources::DriftReport { at: crate::auth::now_ms(), mode: "full".into(), updated: d.updated, inserted: d.inserted, deleted: d.deleted, keys: d.keys.clone(), by: actor.to_string() };
        super::sources::record_drift(state, workbook, link, conn, &report).await;
    }
    let changed = out.inserted + out.updated + out.deleted > 0;
    if changed {
        if let Ok(h) = state.get(workbook) {
            let _ = h.events.send(crate::ws::Event::TablesChanged { origin: 0, revision });
        }
    }
    let kind = conn.config.kind();
    let body = json!({ "action": "source_refreshed", "table": out.table, "link": link.id, "mode": "full", "inserted": out.inserted, "updated": out.updated, "deleted": out.deleted,
                       "source_ref": { "connection": conn.id, "kind": kind, "source": link.qualified(), "snapshot": read.snapshot, "rows": read.source_rows, "read": read.rows },
                       "source_evidence": super::sources::read_evidence(&kind, &conn.id, &link.qualified(), Some(read.snapshot.as_str()), read.source_rows),
                       "drift": out.drift,
                       "revision": revision, "replay": read.replay });
    let mut v = json!({ "outcome": out, "snapshot": read.snapshot, "rows_read": read.rows, "source_rows": read.source_rows });
    if changed || !run.scheduled {
        if let Some(r) = state.auth.receipt("read", Some(&conn.space_id), Some(workbook), actor, body) {
            v["receipt"] = json!({ "seq": r.seq, "hash": r.hash, "kid": r.kid });
        }
    }
    Ok((v, true))
}

/// The link of a fetched read (for `Workbook::link_source`).
pub fn new_link<'a>(conn: &'a str, f: &'a Fetched, updated: Option<&'a str>) -> NewLink<'a> {
    NewLink {
        connection: conn,
        kind: &f.kind,
        schema: &f.schema,
        source_table: &f.source_table,
        view: f.view,
        columns: &f.columns,
        updated_column: updated,
        snapshot: Some(&f.snapshot),
        high_water: f.high_water.as_deref(),
        source_rows: f.source_rows,
        query: None,
    }
}

// ------------------------------------------------------------------ write-back

/// Every change target, so the ledger can hold any of them (the trait has async methods, so
/// it is dispatched here rather than boxed).
pub enum AnyTarget {
    Postgres(PostgresTarget),
    Snowflake(super::snowflake::SnowflakeTarget),
    BigQuery(super::bigquery::BigQueryTarget),
    Salesforce(super::salesforce::SalesforceTarget),
    Sheets(super::sheets::SheetsTarget),
}

macro_rules! each {
    ($self:ident, $t:ident => $e:expr) => {
        match $self {
            AnyTarget::Postgres($t) => $e,
            AnyTarget::Snowflake($t) => $e,
            AnyTarget::BigQuery($t) => $e,
            AnyTarget::Salesforce($t) => $e,
            AnyTarget::Sheets($t) => $e,
        }
    };
}

impl ChangeTarget for AnyTarget {
    fn kind(&self) -> &'static str {
        each!(self, t => t.kind())
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        each!(self, t => t.describe().await)
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        each!(self, t => t.preview(rows).await)
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        each!(self, t => t.applied(workbook, changeset).await)
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        each!(self, t => t.status(commit_id).await)
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        each!(self, t => t.apply(rows, reviewed, intent).await)
    }

    async fn revert(&mut self, applied: &WritebackRows, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        each!(self, t => t.revert(applied, intent).await)
    }

    fn evidence_details(&self) -> serde_json::Value {
        each!(self, t => t.evidence_details())
    }

    fn evidence_check(&self, workbook: &str, changeset: &str, commit_id: &str) -> Option<String> {
        each!(self, t => t.evidence_check(workbook, changeset, commit_id))
    }
}

impl AnyTarget {
    /// Rows the change only read, checked again inside the write transaction (locked
    /// `FOR SHARE`, or at SERIALIZABLE): Postgres only; the other targets leave them to the
    /// premise pins on the workbook's copy, and the receipt's guards say so.
    pub fn with_reads(self, reads: Vec<super::postgres::ReadRequest>, serializable: bool) -> AnyTarget {
        match self {
            AnyTarget::Postgres(t) => AnyTarget::Postgres(t.with_reads(reads, serializable)),
            other => other,
        }
    }

    /// What the last apply checked of the rows the change read (Postgres; empty otherwise).
    pub fn checked_reads(&self) -> &[serde_json::Value] {
        match self {
            AnyTarget::Postgres(t) => t.checked_reads(),
            _ => &[],
        }
    }
}

/// The workbook's column types, in the link's order (how values are compared at the target).
pub fn local_types(wb: &Workbook, link: &SourceLink) -> Result<Vec<String>> {
    let cols = wb.columns(&link.table)?;
    Ok(link.columns.iter().map(|c| cols.iter().find(|x| x.name == c.name).map(|x| x.sql_type.clone()).unwrap_or_else(|| "VARCHAR".into())).collect())
}

fn target_of(cred: Cred, link: SourceLink, local: Vec<String>) -> Result<AnyTarget> {
    Ok(match &cred.config {
        LakeConfig::Snowflake { .. } => AnyTarget::Snowflake(super::snowflake::SnowflakeTarget::new(cred, link, local)),
        LakeConfig::BigQuery { .. } => AnyTarget::BigQuery(super::bigquery::BigQueryTarget::new(cred, link, local)),
        LakeConfig::Salesforce { .. } => AnyTarget::Salesforce(super::salesforce::SalesforceTarget::new(cred, link, local)),
        LakeConfig::GoogleSheets { .. } | LakeConfig::ExcelOnline { .. } => AnyTarget::Sheets(super::sheets::SheetsTarget::new(cred, link, local)),
        _ => bail!("not a linked connection"),
    })
}

/// The write target of a link, with the write credential (opened here, for this write only).
pub fn write_target(state: &Shared, wb: &Workbook, w: &Writeback) -> Result<AnyTarget> {
    let local = local_types(wb, &w.link)?;
    if let LakeConfig::Postgres { write_user, .. } = &w.connection.config {
        let user = write_user.clone().ok_or_else(|| crate::auth::conflict("the connection has no write user"))?;
        let secret = lake::write_secret(&state.auth.store, &w.connection.id)?.ok_or_else(|| crate::auth::conflict("the connection has no write credential"))?;
        return Ok(AnyTarget::Postgres(PostgresTarget::new(w.connection.config.clone(), user, secret.secret.clone(), w.link.clone(), local, false)));
    }
    target_of(Cred::write(state, &w.connection)?, w.link.clone(), local)
}

/// A target the reconciler only asks questions of (`applied`, `status`): Postgres with its
/// read credential; the others with the write credential, whose own job and query history
/// they ask about.
pub async fn reconcile_target(state: &Shared, space: &str, connection: &str, link: SourceLink) -> Result<AnyTarget> {
    let (s, sp, c) = (state.clone(), space.to_string(), connection.to_string());
    let (conn, secret) = tokio::task::spawn_blocking(move || -> Result<_> {
        let conn = super::sources::connection_of(&s, &sp, &c)?;
        let secret = lake::secret(&s.auth.store, &conn.id)?;
        Ok((conn, secret))
    })
    .await??;
    if let LakeConfig::Postgres { user, .. } = &conn.config {
        return Ok(AnyTarget::Postgres(PostgresTarget::new(conn.config.clone(), user.clone(), secret.and_then(|s| s.secret), link, vec![], true)));
    }
    let (s, c2) = (state.clone(), conn.clone());
    let cred = tokio::task::spawn_blocking(move || Cred::write(&s, &c2)).await??;
    target_of(cred, link, vec![])
}

/// Turning write-back on for a link of these kinds: the write credential signs in, the source
/// still has the link's shape, and the target can take writes (a table with a key; for
/// Salesforce, writable fields).
pub async fn check_writeback(state: &Shared, conn: &LakeConnection, link: &SourceLink, local: Vec<String>) -> Result<()> {
    if !link.has_key() || link.view {
        bail!(crate::auth::bad_request(format!("{} has no key; changes are written back only to tables with one", link.qualified())));
    }
    let (s, c) = (state.clone(), conn.clone());
    let cred = tokio::task::spawn_blocking(move || Cred::write(&s, &c)).await??;
    // The write credential signs in and sees the table as it was linked.
    let mut src = Source::open(&cred).await?;
    let now = src.describe(&link.schema, &link.source_table).await?.with_key(&link_key(link))?;
    same_shape(link, &now)?;
    if now.view {
        bail!(crate::auth::bad_request(format!("{} is a view; changes are written back only to tables", link.qualified())));
    }
    if !now.columns.iter().any(|c| c.writable) {
        bail!(crate::auth::bad_request(format!("the write credential may not write any column of {}", link.qualified())));
    }
    target_of(cred, link.clone(), local).map(|_| ())
}

// ------------------------------------------------------------------ consent (Google, Microsoft)

const STATE_PURPOSE: &str = "alephgrid lake oauth state";
/// How long a consent may take.
const CONSENT_SECONDS: u64 = 600;

fn provider_of(config: &LakeConfig) -> Option<Provider> {
    match config {
        LakeConfig::GoogleSheets { auth, .. } if auth == "oauth" => Some(Provider::Google),
        LakeConfig::ExcelOnline { auth, .. } if auth == "oauth" => Some(Provider::Microsoft),
        _ => None,
    }
}

fn redirect_uri(state: &Shared) -> Result<String> {
    let base = state.auth.config.public_url.clone().ok_or_else(|| crate::auth::bad_request("connecting an account needs --public-url (where the provider sends people back)"))?;
    Ok(format!("{base}/api/lake/oauth/callback"))
}

pub mod routes {
    use axum::extract::{Path, Query, State};
    use axum::response::{Html, IntoResponse};
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::{blocking, ApiResult};
    use crate::state::Shared;

    #[derive(Deserialize)]
    pub struct StartBody {
        /// `read` (the default) or `write`: which credential the consent becomes.
        #[serde(default)]
        purpose: Option<String>,
    }

    /// `POST /api/spaces/{id}/lake/{conn}/oauth/start {purpose}`: where a space owner consents
    /// to connect a Google or Microsoft account (owners, people only; recent sign-in for the
    /// write credential). The reply is the provider's consent address; the provider sends the
    /// person back to `/api/lake/oauth/callback`.
    pub async fn oauth_start(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>, Json(b): Json<StartBody>) -> ApiResult<Json<Value>> {
        let write = matches!(b.purpose.as_deref(), Some("write"));
        let url = blocking(move || {
            if !p.is_person() {
                return Err(crate::auth::forbidden("connect an account with a token"));
            }
            state.auth.require_space(&p, &id, Cap::ManageSpace)?;
            if write {
                state.auth.require_recent_auth(&p, "connect an account for write-back")?;
            }
            let c = crate::governance::lake::get(&state.auth.store, &conn)?.filter(|c| c.space_id == id).ok_or_else(|| crate::auth::not_found("connection not found"))?;
            let provider = super::provider_of(&c.config).ok_or_else(|| crate::auth::bad_request("only Google Sheets and Excel online connections with auth oauth connect an account"))?;
            let redirect = super::redirect_uri(&state)?;
            let (verifier, challenge) = super::outbound::pkce();
            let doc = json!({ "connection": c.id, "space": id, "who": p.actor(), "write": write, "verifier": verifier, "exp": crate::auth::now_ms() / 1000 + super::CONSENT_SECONDS });
            let sealed = state.auth.store.seal(super::STATE_PURPOSE, doc.to_string().as_bytes())?;
            provider.authorize_url(super::oauth_scope(&c.config, write), &sealed, &challenge, &redirect)
        })
        .await?;
        Ok(Json(json!({ "url": url })))
    }

    #[derive(Deserialize)]
    pub struct Callback {
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        state: Option<String>,
        #[serde(default)]
        error: Option<String>,
    }

    fn page(title: &str, text: &str) -> Html<String> {
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        Html(format!(
            "<!doctype html><meta charset=\"utf-8\"><title>{}</title><body style=\"font-family:system-ui;margin:3rem\"><h1>{}</h1><p>{}</p><p><a href=\"/\">Back to Alephgrid</a></p>",
            esc(title),
            esc(title),
            esc(text)
        ))
    }

    /// `GET /api/lake/oauth/callback?code&state`: the provider sends the person back here.
    /// The state is sealed by this server and names the person, the connection and which
    /// credential; the code is traded for tokens (with the PKCE verifier) and the refresh token
    /// is sealed in the connection. Audited.
    pub async fn oauth_callback(State(state): State<Shared>, Extension(p): Extension<Principal>, Query(q): Query<Callback>) -> impl IntoResponse {
        match finish(&state, &p, q).await {
            Ok(name) => page("Account connected", &format!("The connection “{name}” can now be used. You can close this tab.")),
            Err(e) => page("The account was not connected", &crate::http::sentence(&format!("{e:#}"))),
        }
    }

    async fn finish(state: &Shared, p: &Principal, q: Callback) -> anyhow::Result<String> {
        if let Some(e) = q.error {
            anyhow::bail!("the provider said: {}", e.chars().take(200).collect::<String>());
        }
        let (code, sealed) = (q.code.ok_or_else(|| anyhow::anyhow!("no code came back"))?, q.state.ok_or_else(|| anyhow::anyhow!("no state came back"))?);
        let (s, pp) = (state.clone(), p.clone());
        let (doc, conn, org) = blocking(move || {
            let doc: Value = serde_json::from_slice(&s.auth.store.unseal(super::STATE_PURPOSE, &sealed).map_err(|_| crate::auth::bad_request("this consent link is not from this server"))?)?;
            if doc["exp"].as_u64().unwrap_or(0) < crate::auth::now_ms() / 1000 {
                return Err(crate::auth::bad_request("the consent took too long; start it again"));
            }
            if doc["who"].as_str() != Some(pp.actor().as_str()) {
                return Err(crate::auth::forbidden("finish a consent another person started"));
            }
            let space = doc["space"].as_str().unwrap_or("").to_string();
            let (sp, _) = s.auth.require_space(&pp, &space, Cap::ManageSpace)?;
            let c = crate::governance::lake::get(&s.auth.store, doc["connection"].as_str().unwrap_or(""))?.filter(|c| c.space_id == space).ok_or_else(|| crate::auth::not_found("connection not found"))?;
            Ok((doc, c, sp.org_id))
        })
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
        let write = doc["write"].as_bool().unwrap_or(false);
        let provider = super::provider_of(&conn.config).ok_or_else(|| anyhow::anyhow!("the connection no longer connects an account"))?;
        let scope = super::oauth_scope(&conn.config, write);
        let token = provider.exchange(&code, doc["verifier"].as_str().unwrap_or(""), &super::redirect_uri(state)?, scope).await?;
        let refresh = token.rotated.ok_or_else(|| anyhow::anyhow!("the provider gave no refresh token; remove this server's access in the account's settings and connect again"))?;
        let (s, pp, c) = (state.clone(), p.clone(), conn.clone());
        blocking(move || {
            crate::governance::lake::set_sealed(&s.auth.store, &c.id, write, &crate::governance::lake::LakeSecret { token: Some(refresh.to_string()), ..Default::default() })?;
            s.auth.audit(&pp, "lake_account_connected", Some(&org), Some(&c.space_id), None, json!({ "connection": c.id, "credential": if write { "write" } else { "read" } }));
            Ok(())
        })
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.1))?;
        Ok(conn.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(v: Value) -> LakeConfig {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn settings_are_structured_and_hosts_fixed() {
        let sf = cfg(json!({ "kind": "snowflake", "account": "acme-prod", "warehouse": "WH", "database": "DB", "user": "READER", "auth": "key_pair" }));
        assert!(validate(&sf).is_ok());
        assert_eq!(hosts(&sf), vec!["acme-prod.snowflakecomputing.com".to_string()]);
        assert!(validate(&cfg(json!({ "kind": "snowflake", "account": "acme.evil.example/x", "warehouse": "WH", "database": "DB", "user": "R", "auth": "pat" }))).is_err());
        assert!(validate(&cfg(json!({ "kind": "snowflake", "account": "acme", "warehouse": "WH; DROP", "database": "DB", "user": "R", "auth": "pat" }))).is_err());
        let bq = cfg(json!({ "kind": "bigquery", "project": "acme-data", "auth": "service_account" }));
        assert!(validate(&bq).is_ok());
        assert!(matches!(&bq, LakeConfig::BigQuery { location, .. } if location == "US"));
        assert!(validate(&cfg(json!({ "kind": "bigquery", "project": "acme-data", "auth": "on_behalf_of" }))).is_err(), "needs the provider");
        let sfdc = cfg(json!({ "kind": "salesforce", "instance": "acme.my.salesforce.com", "auth": "jwt_bearer", "user": "reader@acme.com" }));
        assert!(validate(&sfdc).is_ok());
        assert!(validate(&cfg(json!({ "kind": "salesforce", "instance": "evil.example", "auth": "client_credentials" }))).is_err());
        assert!(validate(&cfg(json!({ "kind": "salesforce", "instance": "acme.my.salesforce.com", "auth": "jwt_bearer", "user": "reader@acme.com", "login_host": "evil.example" }))).is_err());
        let gs = cfg(json!({ "kind": "google_sheets", "spreadsheet_id": "1AbCdEfGhIjKlMnOp_qrs-tu", "auth": "oauth" }));
        assert!(validate(&gs).is_ok());
        assert_eq!(hosts(&gs)[0], "sheets.googleapis.com");
        let xl = cfg(json!({ "kind": "excel_online", "item_id": "01ABCDEF", "auth": "oauth" }));
        assert!(validate(&xl).is_ok());
        assert!(validate(&cfg(json!({ "kind": "excel_online", "item_id": "../x", "auth": "oauth" }))).is_err());
        assert!(sf.is_linked() && bq.is_linked() && sfdc.is_linked() && gs.is_linked() && xl.is_linked());
        assert_eq!(bq.kind(), "bigquery");
    }

    #[test]
    fn every_kind_states_a_guarantee_and_a_limit() {
        for k in ["postgres", "snowflake", "bigquery", "salesforce", "google_sheets", "excel_online"] {
            assert!(guarantee(k).len() > 20, "{k}");
            assert!(max_rows(k) > 0);
        }
        for k in ["s3", "adbc", "mysql", "redshift"] {
            assert!(guarantee(k).starts_with("read only"), "{k}");
        }
        assert!(guarantee("salesforce").contains("over 200 records are not all or nothing"));
        assert!(guarantee("google_sheets").contains("no conditional write"));
    }

    #[test]
    fn a_chosen_key_replaces_the_declared_one() {
        let t = RemoteTable {
            schema: "s".into(),
            table: "t".into(),
            view: false,
            columns: vec![
                RemoteColumn { name: "id".into(), ty: "NUMBER(38,0)".into(), key: true, writable: true, duck: "BIGINT".into() },
                RemoteColumn { name: "code".into(), ty: "TEXT".into(), key: false, writable: true, duck: "VARCHAR".into() },
            ],
        };
        assert_eq!(t.clone().with_key(&[]).unwrap().key(), vec![0]);
        assert_eq!(t.clone().with_key(&["code".into()]).unwrap().key(), vec![1]);
        assert!(t.with_key(&["nope".into()]).is_err());
    }

    /// G4 of security review 2: a read is limited in bytes, and what is over is not written.
    #[test]
    fn a_read_stops_at_its_limit_of_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let nd = dir.path().join("r.ndjson");
        let mut sink = RowSink::create(&nd, 1).unwrap();
        assert_eq!(sink.max_bytes, MAX_READ_BYTES);
        sink.max_bytes = 10_000;
        let row = [Some("x".repeat(1_000))];
        let pushed = (0..20).map_while(|_| sink.push(&row).ok()).count();
        assert_eq!(pushed, 9);
        assert!(sink.push(&row).unwrap_err().to_string().contains("the most one read takes"));
        assert_eq!(sink.finish().unwrap(), 9);
        assert!(std::fs::metadata(&nd).unwrap().len() <= 10_000);
    }

    #[test]
    fn reads_become_typed_parquet_and_odd_values_stay_text() {
        let dir = tempfile::tempdir().unwrap();
        let nd = dir.path().join("r.ndjson");
        let out = dir.path().join("r.parquet");
        let cols = vec![
            RemoteColumn { name: "id".into(), ty: "INT64".into(), key: true, writable: true, duck: "BIGINT".into() },
            RemoteColumn { name: "when".into(), ty: "DATE".into(), key: false, writable: true, duck: "DATE".into() },
        ];
        let mut sink = RowSink::create(&nd, 2).unwrap();
        sink.push(&[Some("1".into()), Some("2024-01-02".into())]).unwrap();
        sink.push(&[Some("2".into()), Some("not a date".into())]).unwrap();
        assert_eq!(sink.finish().unwrap(), 2);
        write_parquet(&nd, &out, &cols).unwrap();
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let ty: String = conn.query_row(&format!("SELECT typeof(\"when\") FROM read_parquet('{}') LIMIT 1", out.display()), [], |r| r.get(0)).unwrap();
        assert_eq!(ty, "VARCHAR");
        let id_ty: String = conn.query_row(&format!("SELECT typeof(id) FROM read_parquet('{}') LIMIT 1", out.display()), [], |r| r.get(0)).unwrap();
        assert_eq!(id_ty, "BIGINT");
    }
}
