//! The server's Postgres client for linked tables (docs/OPERATIONS.md).
//!
//! The workbook engine never reaches the network; this module, in the server, is the only code
//! that talks to Postgres, and only with SQL it builds itself (people and agents never send SQL
//! here).
//!
//! * **Connect**: structured fields only (host, port, database, user, TLS mode, a sealed
//!   password), never a URI. The host is resolved once, every address is checked against
//!   private, loopback and link-local ranges (unless the operator allows them), and the TCP
//!   connection goes to the checked address, so DNS cannot point it elsewhere in between.
//!   TLS is on by default: rustls with the ring provider, the server's certificate verified
//!   against the system's roots (or the owner's CA) and the host name. Plain connections exist
//!   only with `--allow-private-lake-endpoints`, or to this computer and private networks
//!   from a server without accounts (`lake::PostgresReach`). Each session sets `search_path` to
//!   `pg_catalog`, UTC, and time limits; read sessions are read-only.
//! * **Catalog**: tables and views the read credential may select, with columns, source types
//!   and primary keys.
//! * **Read**: one `REPEATABLE READ READ ONLY` transaction, so every page sees the same
//!   snapshot: the snapshot marker (`xmin:xmax:xip`), the row count, then pages ordered by the
//!   primary key (keyset: `WHERE (k) > (last k)`), each value read as the source's own text.
//!   A view without a key is read through a cursor. Incremental reads take only rows changed
//!   since the last read: by an `updated_at`-style column the owner chose, else by `xmin`
//!   against the last snapshot. Rows go to newline-delimited JSON, then a locked-down
//!   in-memory DuckDB writes them to Parquet with types mapped from the source's.
//! * **Write-back** ([`write_back`]): exactly the rows an approved changeset changes, in one
//!   source transaction, each conditional on its before-image
//!   (`col IS NOT DISTINCT FROM $before`). Up to [`ROW_BY_ROW_MAX`] rows go one statement per
//!   row; larger changes load keys and images into a temporary table, lock and check the rows
//!   in one pass, and apply with one `UPDATE … FROM` and one `DELETE … USING`. Any row that
//!   moved rolls the source back and the changeset goes stale ([`SourceMoved`]).
//!
//! Source type names (from `format_type`) are put into SQL only after [`safe_type`] accepts
//! them; identifiers are always quoted.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_core::sources::{RowChange, RowKind, SourceMoved, WritebackRows};
use serde::Serialize;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_postgres::Client;

use super::lake::{LakeConfig, LakeSecret};
use super::targets::{check_reviewed, rows_digest, target_images, ChangeTarget, CommitStatus, InDoubt, Intent, TargetCommit, TargetPreview, TargetShape};

/// Rows per page of a read.
pub const PAGE_ROWS: i64 = 5_000;
/// Most rows a linked table may have.
pub const MAX_ROWS: u64 = 10_000_000;
/// Changes up to this many updated and deleted rows go one statement per row; larger ones
/// through a temporary table.
pub const ROW_BY_ROW_MAX: usize = 500;
/// Most parameters one statement carries (Postgres allows 65,535).
const MAX_PARAMS: usize = 30_000;
/// How long connecting may take.
const CONNECT_SECONDS: u64 = 10;
/// Rows of a moved-rows message.
const MOVED_SHOWN: usize = 5;

/// Why a source cannot be reached or used right now (a refused connection, a lock held by
/// another transaction). An apply that meets it leaves the changeset pending.
pub use alephgrid_core::sources::SourceUnavailable;

// ------------------------------------------------------------------ identifiers and types

/// A Postgres identifier, quoted.
pub fn qi(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// `schema.table`, quoted.
pub fn qualified(schema: &str, table: &str) -> String {
    format!("{}.{}", qi(schema), qi(table))
}

/// Whether a type name from the source's catalog (`format_type`) is safe to put in a cast:
/// words, quoted names without quotes inside, dots, one `(digits[,digits])` group and `[]`.
/// Nothing that could end the cast, start a comment or a string, or add an operator. A word
/// never directly follows another word, a quoted name or a group: `"a""b"` is one name with a
/// quote inside.
pub fn safe_type(t: &str) -> bool {
    if t.is_empty() || t.len() > 160 {
        return false;
    }
    let b = t.as_bytes();
    let mut i = 0;
    let mut groups = 0;
    let mut words = 0;
    // The last thing read was a word, a quoted name, a group or `[]`, with nothing after it.
    let mut joined = false;
    while i < b.len() {
        let c = b[i];
        if (c.is_ascii_alphabetic() || c == b'_' || c == b'"') && joined {
            return false;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            words += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            joined = true;
        } else if c == b'"' {
            words += 1;
            i += 1;
            let start = i;
            while i < b.len() && b[i] != b'"' {
                if !(b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b' ' || b[i] == b'$') {
                    return false;
                }
                i += 1;
            }
            if i >= b.len() || i == start {
                return false;
            }
            i += 1;
            joined = true;
        } else if c == b' ' || c == b'.' {
            i += 1;
            joined = false;
        } else if c == b'(' {
            groups += 1;
            if groups > 1 {
                return false;
            }
            i += 1;
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b',') {
                i += 1;
            }
            if i >= b.len() || b[i] != b')' || i == start || b[start] == b',' || b[i - 1] == b',' {
                return false;
            }
            i += 1;
            joined = true;
        } else if c == b'[' {
            if i + 1 >= b.len() || b[i + 1] != b']' {
                return false;
            }
            i += 2;
            joined = true;
        } else {
            return false;
        }
    }
    words > 0
}

/// The DuckDB type a source column is kept as. Types without an exact match are kept as the
/// source's own text (`VARCHAR`), which round-trips through write-back exactly.
pub fn duck_type(source_type: &str) -> String {
    let t = source_type.to_ascii_lowercase();
    if t.ends_with("[]") {
        return "VARCHAR".into();
    }
    let base = t.split('(').next().unwrap_or("").trim();
    let digits: Vec<u32> = t.split_once('(').and_then(|(_, r)| r.split_once(')')).map(|(d, _)| d.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    match base {
        "smallint" => "SMALLINT".into(),
        "integer" => "INTEGER".into(),
        "bigint" => "BIGINT".into(),
        "real" => "FLOAT".into(),
        "double precision" => "DOUBLE".into(),
        "numeric" => match digits.as_slice() {
            [] => "DOUBLE".into(),
            [p] if *p <= 38 => format!("DECIMAL({p},0)"),
            [p, s] if *p <= 38 && s <= p => format!("DECIMAL({p},{s})"),
            _ => "VARCHAR".into(),
        },
        "boolean" => "BOOLEAN".into(),
        "date" => "DATE".into(),
        "uuid" => "UUID".into(),
        _ if base.starts_with("timestamp") && t.contains("with time zone") => "TIMESTAMPTZ".into(),
        _ if base.starts_with("timestamp") => "TIMESTAMP".into(),
        _ if base.starts_with("time") && t.contains("without time zone") => "TIME".into(),
        "time" => "TIME".into(),
        _ => "VARCHAR".into(),
    }
}

/// Whether the source type is an unconstrained `numeric`, kept as `DOUBLE`: its values are
/// compared as `float8` on write-back.
fn loose_numeric(source_type: &str) -> bool {
    source_type.trim().eq_ignore_ascii_case("numeric")
}

// ------------------------------------------------------------------ connecting

/// What a connection needs, from a `postgres` or `redshift` lake connection.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub sslmode: String,
    pub ca_cert: Option<String>,
}

impl Target {
    pub fn of(config: &LakeConfig) -> Result<Target> {
        match config {
            LakeConfig::Postgres { host, port, database, sslmode, ca_cert, .. } | LakeConfig::Redshift { host, port, database, sslmode, ca_cert, .. } => {
                Ok(Target { host: host.clone(), port: *port, database: database.clone(), sslmode: sslmode.clone(), ca_cert: ca_cert.clone() })
            }
            _ => bail!("not a Postgres connection"),
        }
    }
}

/// Resolve `host` once, and refuse it unless the server may reach every address it has. The
/// connection goes to these addresses, so the name is not looked up again.
pub(super) async fn resolve(host: &str, port: u16, tls: bool) -> Result<Vec<std::net::SocketAddr>> {
    let addrs: Vec<std::net::SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![std::net::SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host, port)).await.map_err(|e| SourceUnavailable(format!("the host {host} does not resolve: {e}")))?.collect(),
    };
    if addrs.is_empty() {
        bail!(SourceUnavailable(format!("the host {host} does not resolve")));
    }
    let ips: Vec<std::net::IpAddr> = addrs.iter().map(|a| a.ip()).collect();
    super::lake::PostgresReach::now().check(host, &ips, tls)?;
    Ok(addrs)
}

/// The certificate authorities a source is checked against: the owner's when given, else the
/// system's. Each one is known to be usable.
pub(super) fn roots(ca_pem: Option<&str>) -> Result<Vec<rustls_pki_types::CertificateDer<'static>>> {
    use rustls_pki_types::pem::PemObject;
    let mut store = rustls::RootCertStore::empty();
    let mut certs = Vec::new();
    match ca_pem.map(str::trim).filter(|p| !p.is_empty()) {
        Some(pem) => {
            for cert in rustls_pki_types::CertificateDer::pem_slice_iter(pem.as_bytes()) {
                let cert = cert.map_err(|e| crate::auth::bad_request(format!("the CA certificate is not PEM: {e:?}")))?;
                store.add(cert.clone()).map_err(|e| crate::auth::bad_request(format!("the CA certificate: {e}")))?;
                certs.push(cert);
            }
        }
        None => {
            for cert in rustls_native_certs::load_native_certs().certs {
                if store.add(cert.clone()).is_ok() {
                    certs.push(cert);
                }
            }
        }
    }
    if certs.is_empty() {
        bail!("there is no certificate authority to check the source's certificate against");
    }
    Ok(certs)
}

/// The TLS settings: the owner's CA when given, else the system's roots.
fn tls_config(ca_pem: Option<&str>) -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in self::roots(ca_pem)? {
        roots.add(cert)?;
    }
    // aws-lc-rs, offering the hybrid post-quantum key exchange first (tls.rs).
    let config = rustls::ClientConfig::builder_with_provider(crate::tls::provider()).with_safe_default_protocol_versions()?.with_root_certificates(roots).with_no_client_auth();
    Ok(Arc::new(config))
}

/// rustls for tokio-postgres: verifies the certificate and the host name. No channel binding
/// (the verified certificate already rules out a man in the middle).
struct Tls {
    config: Arc<rustls::ClientConfig>,
    name: rustls_pki_types::ServerName<'static>,
}

struct TlsStream(tokio_rustls::client::TlsStream<TcpStream>);

impl tokio::io::AsyncRead for TlsStream {
    fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for TlsStream {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl tokio_postgres::tls::TlsStream for TlsStream {
    fn channel_binding(&self) -> tokio_postgres::tls::ChannelBinding {
        tokio_postgres::tls::ChannelBinding::none()
    }
}

impl tokio_postgres::tls::TlsConnect<TcpStream> for Tls {
    type Stream = TlsStream;
    type Error = std::io::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<TlsStream>> + Send>>;

    fn connect(self, stream: TcpStream) -> Self::Future {
        Box::pin(async move { tokio_rustls::TlsConnector::from(self.config).connect(self.name, stream).await.map(TlsStream) })
    }
}

/// A TCP connection to an address of the source that this server may reach.
async fn dial(t: &Target) -> Result<TcpStream> {
    let addrs = resolve(&t.host, t.port, t.sslmode != "disable").await?;
    let stream = tokio::time::timeout(Duration::from_secs(CONNECT_SECONDS), TcpStream::connect(&addrs[..]))
        .await
        .map_err(|_| SourceUnavailable(format!("connecting to {}:{} took longer than {CONNECT_SECONDS} s", t.host, t.port)))?
        .map_err(|e| SourceUnavailable(format!("connecting to {}:{}: {e}", t.host, t.port)))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn tls_of(t: &Target) -> Result<Tls> {
    let name = rustls_pki_types::ServerName::try_from(t.host.clone()).map_err(|_| crate::auth::bad_request(format!("{} is not a host name TLS can check", t.host)))?;
    Ok(Tls { config: tls_config(t.ca_cert.as_deref())?, name })
}

/// Ask the source to stop the statement `token` stands for, over a connection of its own.
pub(super) async fn cancel(t: &Target, token: tokio_postgres::CancelToken) -> Result<()> {
    let stream = dial(t).await?;
    if t.sslmode == "disable" { token.cancel_query_raw(stream, tokio_postgres::NoTls).await } else { token.cancel_query_raw(stream, tls_of(t)?).await }.map_err(|e| pg_error(e, "stopping the read"))
}

/// Connect as `user` with `password`. `read_only` sessions refuse writes.
pub async fn connect(config: &LakeConfig, user: &str, password: Option<&str>, read_only: bool) -> Result<Client> {
    let (client, _) = sign_in(&Target::of(config)?, user, password).await?;
    client
        .batch_execute(&format!(
            "SET search_path = pg_catalog; SET TimeZone = 'UTC'; SET statement_timeout = '120s'; SET lock_timeout = '10s'; \
             SET idle_in_transaction_session_timeout = '300s'; SET default_transaction_read_only = {};",
            if read_only { "on" } else { "off" }
        ))
        .await
        .map_err(|e| pg_error(e, "preparing the session"))?;
    Ok(client)
}

/// Sign in over the Postgres protocol, with no session settings yet. The handle ends the
/// connection at once, whatever it is doing.
pub(super) async fn sign_in(t: &Target, user: &str, password: Option<&str>) -> Result<(Client, tokio::task::AbortHandle)> {
    let stream = dial(t).await?;
    let mut pg = tokio_postgres::Config::new();
    pg.host(&t.host).port(t.port).user(user).dbname(&t.database).application_name("alephgrid");
    if let Some(p) = password {
        pg.password(p);
    }
    Ok(if t.sslmode == "disable" {
        pg.ssl_mode(tokio_postgres::config::SslMode::Disable);
        let (client, conn) = tokio::time::timeout(Duration::from_secs(CONNECT_SECONDS), pg.connect_raw(stream, tokio_postgres::NoTls))
            .await
            .map_err(|_| SourceUnavailable("the source did not answer in time".into()))?
            .map_err(|e| pg_error(e, "signing in to the source"))?;
        let task = tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("postgres connection ended: {e}");
            }
        });
        (client, task.abort_handle())
    } else {
        // Always required: the default (`prefer`) would fall back to a plain connection.
        pg.ssl_mode(tokio_postgres::config::SslMode::Require);
        let tls = tls_of(t)?;
        let (client, conn) = tokio::time::timeout(Duration::from_secs(CONNECT_SECONDS), pg.connect_raw(stream, tls))
            .await
            .map_err(|_| SourceUnavailable("the source did not answer in time".into()))?
            .map_err(|e| pg_error(e, "signing in to the source"))?;
        let task = tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("postgres connection ended: {e}");
            }
        });
        (client, task.abort_handle())
    })
}

/// A Postgres error as a sentence, keeping its SQLSTATE where it says something.
pub(super) fn pg_error(e: tokio_postgres::Error, doing: &str) -> anyhow::Error {
    if let Some(db) = e.as_db_error() {
        let code = db.code().code();
        let msg = format!("{doing}: {} (SQLSTATE {code})", db.message());
        return match code {
            "28P01" | "28000" => crate::auth::bad_request(msg),
            "55P03" | "57014" | "53300" | "57P01" | "57P03" => anyhow::Error::new(SourceUnavailable(msg)),
            "40001" | "40P01" => anyhow::Error::new(Retryable(msg)),
            _ => anyhow!(msg),
        };
    }
    if e.is_closed() {
        return anyhow::Error::new(SourceUnavailable(format!("{doing}: the connection closed")));
    }
    anyhow::Error::new(SourceUnavailable(format!("{doing}: {e}")))
}

/// The server's version number (`server_version_num`: 160004 is 16.4).
pub async fn server_version(client: &Client) -> Result<i32> {
    let v: String = client.query_one("SELECT current_setting('server_version_num')", &[]).await.map_err(|e| pg_error(e, "reading the server version"))?.get(0);
    Ok(v.trim().parse().unwrap_or(0))
}

/// The current transaction's id as text: `pg_current_xact_id()` (a 64-bit `xid8` that does
/// not wrap) from Postgres 13, `txid_current()` (the same number) before. Function names are
/// resolved when a statement is parsed, so the choice is made here, not in SQL.
pub fn xact_id_sql(version: i32) -> &'static str {
    if version >= 130_000 { "pg_current_xact_id()::text" } else { "txid_current()::text" }
}

/// Whether a transaction id committed: `pg_xact_status` from Postgres 13, `txid_status` before.
pub fn xact_status_sql(version: i32) -> &'static str {
    if version >= 130_000 { "SELECT pg_xact_status($1::text::xid8)" } else { "SELECT txid_status($1::text::int8)" }
}

/// How long one write transaction may last in all (Postgres 17 and later): shorter than the
/// reconciler waits before it settles an open intent ([`super::writeback::SETTLE_AFTER_MS`]).
pub const TRANSACTION_TIMEOUT: &str = "540s";

/// The idempotency marker table a write-back needs (docs/OPERATIONS.md, "Write-back").
pub const MARKER_DDL: &str = "CREATE SCHEMA IF NOT EXISTS alephgrid; CREATE TABLE alephgrid.applied (workbook text NOT NULL, changeset text NOT NULL, attempt text NOT NULL, digest text NOT NULL, xid text NOT NULL, at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (workbook, changeset));";

/// Why the source cannot keep write-back markers for the session's user, as a sentence, or
/// `None` when it can: `alephgrid.applied` exists with its columns and a unique key on
/// (workbook, changeset), and the user holds each of `rights` (`INSERT`, `SELECT`) on it.
pub async fn marker_problem(client: &Client, who: &str, rights: &[&str]) -> Result<Option<String>> {
    let fix = format!("A database owner creates it once ({MARKER_DDL}) and grants SELECT to the read user and SELECT, INSERT to the write user; see https://github.com/alephgrid/alephgrid/blob/main/docs/OPERATIONS.md, “Write-back”.");
    let exists: bool = client.query_one("SELECT to_regclass('alephgrid.applied') IS NOT NULL", &[]).await.map_err(|e| pg_error(e, "looking for the marker table"))?.get(0);
    if !exists {
        return Ok(Some(format!("The source has no table alephgrid.applied, which makes every write-back happen at most once. {fix}")));
    }
    let columns: i64 = client
        .query_one(
            "SELECT count(*) FROM pg_attribute WHERE attrelid = 'alephgrid.applied'::regclass AND NOT attisdropped AND attname IN ('workbook', 'changeset', 'attempt', 'digest', 'xid')",
            &[],
        )
        .await
        .map_err(|e| pg_error(e, "reading the marker table"))?
        .get(0);
    let unique: bool = client
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = 'alephgrid.applied'::regclass AND i.indisunique AND i.indnatts = 2
               AND (SELECT array_agg(a.attname::text ORDER BY a.attname::text) FROM pg_attribute a WHERE a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey::int2[])) = ARRAY['changeset', 'workbook'])",
            &[],
        )
        .await
        .map_err(|e| pg_error(e, "reading the marker table"))?
        .get(0);
    if columns != 5 || !unique {
        return Ok(Some(format!("The table alephgrid.applied does not have the columns workbook, changeset, attempt, digest, xid with a unique key on (workbook, changeset). {fix}")));
    }
    for right in rights {
        let ok: bool = client.query_one("SELECT has_table_privilege('alephgrid.applied', $1)", &[right]).await.map_err(|e| pg_error(e, "checking rights on the marker table"))?.get(0);
        if !ok {
            return Ok(Some(format!("The {who} may not {} alephgrid.applied. {fix}", right.to_lowercase())));
        }
    }
    Ok(None)
}

/// Make the marker table, all of it or nothing, as the write user.
pub async fn make_marker(config: &LakeConfig, user: &str, password: Option<&str>, ddl: &str) -> Result<()> {
    let client = connect(config, user, password, false).await?;
    client.batch_execute(&format!("BEGIN; {ddl} COMMIT;")).await.map_err(|e| pg_error(e, "making the marker table"))?;
    Ok(())
}

/// The read connection of `config` with its sealed password.
pub async fn connect_read(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Client> {
    let user = match config {
        LakeConfig::Postgres { user, .. } => user.clone(),
        _ => bail!("not a Postgres connection"),
    };
    connect(config, &user, secret.and_then(|s| s.secret.as_deref()), true).await
}

// ------------------------------------------------------------------ catalog

/// One table or view the read credential may select.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct SourceEntry {
    pub schema: String,
    pub table: String,
    /// `table`, `partitioned`, `view`, `materialized_view` or `foreign`.
    pub kind: String,
    /// Primary key columns, in key order (empty: none).
    pub key: Vec<String>,
    /// The planner's estimate.
    #[ts(type = "number")]
    pub estimated_rows: i64,
}

/// One column of a source table.
#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
pub struct PgColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    /// Position in the primary key (1-based), if part of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key: Option<i32>,
    /// Computed by the source (`GENERATED ALWAYS AS`) or an `ALWAYS` identity: never written.
    pub generated: bool,
}

/// A source table as the catalog describes it now.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PgTable {
    pub schema: String,
    pub table: String,
    pub view: bool,
    pub columns: Vec<PgColumn>,
}

impl PgTable {
    /// Positions of the key columns in key order.
    pub fn key(&self) -> Vec<usize> {
        let mut k: Vec<(i32, usize)> = self.columns.iter().enumerate().filter_map(|(i, c)| c.key.map(|p| (p, i))).collect();
        k.sort();
        k.into_iter().map(|(_, i)| i).collect()
    }
}

/// Tables and views the connection's read credential may select (at most 1,000).
pub async fn list_tables(client: &Client) -> Result<Vec<SourceEntry>> {
    let rows = client
        .query(
            "SELECT n.nspname::text, c.relname::text,
                    CASE c.relkind WHEN 'r' THEN 'table' WHEN 'p' THEN 'partitioned' WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized_view' ELSE 'foreign' END,
                    coalesce((SELECT array_agg(a.attname::text ORDER BY array_position(i.indkey::int2[], a.attnum))
                              FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey::int2[])
                              WHERE i.indrelid = c.oid AND i.indisprimary), ARRAY[]::text[]),
                    greatest(c.reltuples, -1)::int8
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp%' AND has_table_privilege(c.oid, 'SELECT')
             ORDER BY 1, 2 LIMIT 1000",
            &[],
        )
        .await
        .map_err(|e| pg_error(e, "listing the source's tables"))?;
    Ok(rows.iter().map(|r| SourceEntry { schema: r.get(0), table: r.get(1), kind: r.get(2), key: r.get(3), estimated_rows: r.get(4) }).collect())
}

/// The names of a schema's tables and views the read credential may select.
pub async fn table_names(client: &Client, schema: &str) -> Result<Vec<String>> {
    let rows = client
        .query(
            "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND n.nspname = $1 AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND has_table_privilege(c.oid, 'SELECT') ORDER BY 1 LIMIT 20000",
            &[&schema],
        )
        .await
        .map_err(|e| pg_error(e, "listing the source's tables"))?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

/// The columns, types and primary key of `schema.table` now.
pub async fn describe(client: &Client, schema: &str, table: &str) -> Result<PgTable> {
    let kind: Option<String> = client
        .query_opt(
            "SELECT c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')",
            &[&schema, &table],
        )
        .await
        .map_err(|e| pg_error(e, "reading the source's catalog"))?
        .map(|r| r.get(0));
    let kind = kind.ok_or_else(|| crate::auth::not_found(format!("the source has no table or view {schema}.{table} this connection may read")))?;
    let rows = client
        .query(
            "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod),
                    array_position(i.indkey::int2[], a.attnum),
                    (a.attgenerated <> '' OR a.attidentity = 'a')
             FROM pg_attribute a
             JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_index i ON i.indrelid = c.oid AND i.indisprimary
             WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&schema, &table],
        )
        .await
        .map_err(|e| pg_error(e, "reading the source's columns"))?;
    let columns: Vec<PgColumn> = rows.iter().map(|r| PgColumn { name: r.get(0), ty: r.get(1), key: r.get(2), generated: r.get(3) }).collect();
    if columns.is_empty() {
        bail!(crate::auth::bad_request(format!("{schema}.{table} has no columns this connection may read")));
    }
    Ok(PgTable { schema: schema.into(), table: table.into(), view: kind == "v" || kind == "m" || kind == "f", columns })
}

// ------------------------------------------------------------------ reading

/// Which rows a read takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Since {
    /// Every row.
    All,
    /// Rows whose column (by position) is at or after the last read's largest value.
    Updated { column: usize, after: String },
    /// Rows written by transactions at or after the 32-bit `xmin` of the last read's snapshot.
    Xmin { xmin32: String },
}

/// What a read found.
#[derive(Debug, Clone, Default)]
pub struct ReadOutcome {
    /// Rows read.
    pub rows: u64,
    /// Rows the source has in the read's snapshot.
    pub source_rows: u64,
    /// The snapshot (`xmin:xmax:xip`).
    pub snapshot: String,
    /// The largest value of the updated-at column, if one is used.
    pub high_water: Option<String>,
}

/// The `xmin` (64-bit) of a snapshot marker `xmin:xmax:xip`.
pub fn snapshot_xmin(snapshot: &str) -> Option<u64> {
    snapshot.split(':').next()?.trim().parse().ok()
}

/// How the next incremental read of a table can find changed rows: by the owner's column,
/// else by `xmin` when the last snapshot is close enough (fewer than 2^31 transactions ago),
/// else not at all (read it whole).
pub fn incremental_since(view: bool, updated: Option<(usize, Option<&str>)>, last_snapshot: Option<&str>, now_snapshot: Option<&str>) -> Since {
    if let Some((column, Some(after))) = updated {
        return Since::Updated { column, after: after.to_string() };
    }
    if updated.is_some() || view {
        return Since::All;
    }
    match (last_snapshot.and_then(snapshot_xmin), now_snapshot.and_then(snapshot_xmin)) {
        (Some(old), Some(now)) if now >= old && now - old < (1u64 << 31) - 1_000_000 => Since::Xmin { xmin32: (old % (1u64 << 32)).to_string() },
        _ => Since::All,
    }
}

/// `SELECT c::text, … FROM t [WHERE since] [AND (k) > (last k)] ORDER BY k LIMIT n`: the
/// statement of one page. Parameters: the `since` value (if any), then the last key values.
pub fn page_sql(table: &PgTable, key: &[usize], since: &Since, after_key: bool) -> Result<String> {
    let cols: Vec<String> = table.columns.iter().map(|c| format!("t.{}::text", qi(&c.name))).collect();
    let mut sql = format!("SELECT {} FROM {} t", cols.join(", "), qualified(&table.schema, &table.table));
    let mut conds = Vec::new();
    let mut n = 1;
    match since {
        Since::All => {}
        Since::Updated { column, .. } => {
            let c = &table.columns[*column];
            if !safe_type(&c.ty) {
                bail!("the column {} has a type this server does not cast ({})", c.name, c.ty);
            }
            conds.push(format!("t.{} >= ${n}::text::{}", qi(&c.name), c.ty));
            n += 1;
        }
        Since::Xmin { .. } => {
            conds.push(format!("age(t.xmin) <= age(${n}::text::xid)"));
            n += 1;
        }
    }
    if after_key && !key.is_empty() {
        let mut left = Vec::new();
        let mut right = Vec::new();
        for &k in key {
            let c = &table.columns[k];
            if !safe_type(&c.ty) {
                bail!("the key column {} has a type this server does not cast ({})", c.name, c.ty);
            }
            left.push(format!("t.{}", qi(&c.name)));
            right.push(format!("${n}::text::{}", c.ty));
            n += 1;
        }
        conds.push(format!("({}) > ({})", left.join(", "), right.join(", ")));
    }
    if !conds.is_empty() {
        sql.push_str(&format!(" WHERE {}", conds.join(" AND ")));
    }
    if !key.is_empty() {
        let order: Vec<String> = key.iter().map(|&k| format!("t.{}", qi(&table.columns[k].name))).collect();
        sql.push_str(&format!(" ORDER BY {} LIMIT {PAGE_ROWS}", order.join(", ")));
    }
    Ok(sql)
}

/// Read `table` (rows per `since`) into `out` (Parquet). One transaction: every page sees
/// the same snapshot.
pub async fn read_table(client: &mut Client, table: &PgTable, since: &Since, updated: Option<usize>, out: &Path) -> Result<ReadOutcome> {
    let tx = client.build_transaction().isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).read_only(true).start().await.map_err(|e| pg_error(e, "starting the read"))?;
    let read = read_in(&tx, table, since, updated, out).await?;
    tx.commit().await.map_err(|e| pg_error(e, "ending the read"))?;
    convert(table, out).await?;
    Ok(read)
}

/// Read several tables whole, in one transaction: a query over them sees one moment.
pub async fn read_tables(client: &mut Client, tables: &[(PgTable, std::path::PathBuf)]) -> Result<Vec<ReadOutcome>> {
    let tx = client.build_transaction().isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).read_only(true).start().await.map_err(|e| pg_error(e, "starting the read"))?;
    let mut out = Vec::new();
    for (table, file) in tables {
        out.push(read_in(&tx, table, &Since::All, None, file).await?);
    }
    tx.commit().await.map_err(|e| pg_error(e, "ending the read"))?;
    for (table, file) in tables {
        convert(table, file).await?;
    }
    Ok(out)
}

/// The first `limit` rows of `table`, each value as the source's own text.
pub async fn first_rows(client: &Client, table: &PgTable, limit: usize) -> Result<Vec<Vec<Option<String>>>> {
    let cols: Vec<String> = table.columns.iter().map(|c| format!("t.{}::text", qi(&c.name))).collect();
    let rows = client
        .query(&format!("SELECT {} FROM {} t LIMIT {limit}", cols.join(", "), qualified(&table.schema, &table.table)), &[])
        .await
        .map_err(|e| pg_error(e, "reading the source's first rows"))?;
    Ok(rows.iter().map(|r| (0..cols.len()).map(|i| r.get(i)).collect()).collect())
}

/// The rows a read left as newline-delimited JSON next to `out`, as Parquet.
async fn convert(table: &PgTable, out: &Path) -> Result<()> {
    let (columns, nd, o) = (table.columns.clone(), out.with_extension("ndjson"), out.to_path_buf());
    let ndjson = nd.clone();
    let written = tokio::task::spawn_blocking(move || write_parquet(&nd, &o, &columns)).await?;
    let _ = std::fs::remove_file(&ndjson);
    written
}

/// The read itself, inside the caller's transaction: rows as newline-delimited JSON.
async fn read_in(tx: &tokio_postgres::Transaction<'_>, table: &PgTable, since: &Since, updated: Option<usize>, out: &Path) -> Result<ReadOutcome> {
    use std::io::Write;
    let key = table.key();
    let version: i32 = tx.query_one("SELECT current_setting('server_version_num')::int4", &[]).await.map_err(|e| pg_error(e, "reading the server version"))?.get(0);
    let snap_sql = if version >= 130000 { "SELECT pg_current_snapshot()::text" } else { "SELECT txid_current_snapshot()::text" };
    let snapshot: String = tx.query_one(snap_sql, &[]).await.map_err(|e| pg_error(e, "reading the snapshot"))?.get(0);
    if matches!(since, Since::Xmin { .. }) && version < 130000 {
        bail!("reading changed rows by xmin needs Postgres 13 or later");
    }
    let q = qualified(&table.schema, &table.table);
    let source_rows: i64 = tx.query_one(&format!("SELECT count(*) FROM {q}"), &[]).await.map_err(|e| pg_error(e, "counting the source's rows"))?.get(0);
    if source_rows as u64 > MAX_ROWS {
        bail!(crate::auth::bad_request(format!("{}.{} has {source_rows} rows; a linked table holds at most {MAX_ROWS}", table.schema, table.table)));
    }
    let high_water: Option<String> = match updated {
        Some(c) => tx.query_one(&format!("SELECT max({})::text FROM {q}", qi(&table.columns[c].name)), &[]).await.map_err(|e| pg_error(e, "reading the newest change"))?.get(0),
        None => None,
    };
    let ndjson = out.with_extension("ndjson");
    let mut file = std::io::BufWriter::new(std::fs::File::create(&ndjson).context("writing the read")?);
    let width = table.columns.len();
    let mut rows: u64 = 0;
    let since_param: Option<String> = match since {
        Since::All => None,
        Since::Updated { after, .. } => Some(after.clone()),
        Since::Xmin { xmin32 } => Some(xmin32.clone()),
    };
    let write_rows = |page: &[tokio_postgres::Row], file: &mut std::io::BufWriter<std::fs::File>| -> Result<()> {
        for r in page {
            let obj: serde_json::Map<String, Value> = (0..width).map(|i| (format!("c{i}"), r.get::<_, Option<String>>(i).map(Value::String).unwrap_or(Value::Null))).collect();
            writeln!(file, "{}", Value::Object(obj))?;
        }
        Ok(())
    };
    if key.is_empty() {
        // No key to page by: a cursor in the same snapshot.
        let sql = page_sql(table, &key, since, false)?;
        tx.batch_execute(&format!("DECLARE alephgrid_read NO SCROLL CURSOR FOR {}", sql.replace("$1", &since_param.clone().map(|v| quote_literal(&v)).unwrap_or_default())))
            .await
            .map_err(|e| pg_error(e, "reading the source"))?;
        loop {
            let page = tx.query(&format!("FETCH {PAGE_ROWS} FROM alephgrid_read"), &[]).await.map_err(|e| pg_error(e, "reading the source"))?;
            write_rows(&page, &mut file)?;
            rows += page.len() as u64;
            super::refreshes::note_rows(rows);
            if (page.len() as i64) < PAGE_ROWS {
                break;
            }
            if rows > MAX_ROWS {
                bail!(crate::auth::bad_request(format!("the source has more than {MAX_ROWS} rows")));
            }
        }
        tx.batch_execute("CLOSE alephgrid_read").await.map_err(|e| pg_error(e, "reading the source"))?;
    } else {
        let mut last: Option<Vec<String>> = None;
        loop {
            let sql = page_sql(table, &key, since, last.is_some())?;
            let mut params: Vec<String> = Vec::new();
            params.extend(since_param.clone());
            if let Some(l) = &last {
                params.extend(l.iter().cloned());
            }
            let refs: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = params.iter().map(|p| p as &(dyn tokio_postgres::types::ToSql + Sync)).collect();
            let page = tx.query(&sql, &refs).await.map_err(|e| pg_error(e, "reading the source"))?;
            write_rows(&page, &mut file)?;
            rows += page.len() as u64;
            super::refreshes::note_rows(rows);
            if (page.len() as i64) < PAGE_ROWS {
                break;
            }
            if rows > MAX_ROWS {
                bail!(crate::auth::bad_request(format!("the source has more than {MAX_ROWS} rows")));
            }
            let end = page.last().ok_or_else(|| anyhow!("an empty page"))?;
            let mut next = Vec::new();
            for &k in &key {
                next.push(end.get::<_, Option<String>>(k).ok_or_else(|| anyhow!("a key value of {}.{} is NULL", table.schema, table.table))?);
            }
            last = Some(next);
        }
    }
    file.flush()?;
    drop(file);
    Ok(ReadOutcome { rows, source_rows: source_rows as u64, snapshot, high_water })
}

/// A string literal for Postgres (`standard_conforming_strings` is on since 9.1).
fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Newline-delimited JSON of text values to Parquet with the columns' DuckDB types, by a
/// locked-down in-memory engine. A column whose values do not all convert is kept as text.
fn write_parquet(ndjson: &Path, out: &Path, columns: &[PgColumn]) -> Result<()> {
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
    let mut types: Vec<String> = columns.iter().map(|c| duck_type(&c.ty)).collect();
    // Values a type cannot hold (a BC date, say) keep the column as text, never NULL.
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

// ------------------------------------------------------------------ write-back

/// How one column takes part in a write-back.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteColumn {
    /// Its name in the source.
    pub name: String,
    /// Its source type (checked by [`safe_type`]).
    pub ty: String,
    pub key: bool,
    /// The workbook keeps it as the source's text: compared as text.
    pub as_text: bool,
    /// An unconstrained `numeric` kept as a double: compared as `float8`.
    pub as_float: bool,
    /// Computed by the source: never set.
    pub generated: bool,
}

/// The source table a write-back writes, column by column in the link's order.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteTarget {
    pub schema: String,
    pub table: String,
    pub columns: Vec<WriteColumn>,
}

impl WriteTarget {
    fn q(&self) -> String {
        qualified(&self.schema, &self.table)
    }

    fn key(&self) -> Vec<usize> {
        self.columns.iter().enumerate().filter(|(_, c)| c.key).map(|(i, _)| i).collect()
    }

    /// `column = $n` for the key (typed, so the source's index is used).
    fn key_match(&self, alias: &str, first: usize) -> (String, usize) {
        let mut n = first;
        let parts: Vec<String> = self
            .key()
            .iter()
            .map(|&k| {
                let c = &self.columns[k];
                let s = format!("{alias}{} = ${n}::text::{}", qi(&c.name), c.ty);
                n += 1;
                s
            })
            .collect();
        (parts.join(" AND "), n)
    }

    /// One column compared with its before-image in `value` (a parameter or a temp column).
    fn same(&self, alias: &str, i: usize, value: &str) -> String {
        let c = &self.columns[i];
        let col = format!("{alias}{}", qi(&c.name));
        if c.as_text {
            format!("{col}::text IS NOT DISTINCT FROM {value}::text")
        } else if c.as_float {
            format!("{col}::float8 IS NOT DISTINCT FROM {value}::text::float8")
        } else {
            format!("{col} IS NOT DISTINCT FROM {value}::text::{}", c.ty)
        }
    }

    /// The before-image of every column, from parameters `$first…`.
    fn before_match(&self, alias: &str, first: usize) -> (String, usize) {
        let parts: Vec<String> = (0..self.columns.len()).map(|i| self.same(alias, i, &format!("${}", first + i))).collect();
        (parts.join(" AND "), first + self.columns.len())
    }

    /// ` RETURNING` every column as text, in the link's order: the row as the source holds it
    /// after the statement (with its defaults and triggers), for the receipt and a revert.
    fn returning(&self, alias: &str) -> String {
        let cols: Vec<String> = self.columns.iter().map(|c| format!("{alias}{}::text", qi(&c.name))).collect();
        format!(" RETURNING {}", cols.join(", "))
    }

    /// `UPDATE t SET c = $1, … WHERE key = $k AND <before-image> RETURNING …`; parameters: the
    /// values of `set`, the key, then every column's before-image.
    pub fn update_sql(&self, set: &[usize]) -> String {
        let mut n = 1;
        let sets: Vec<String> = set
            .iter()
            .map(|&i| {
                let c = &self.columns[i];
                let s = format!("{} = ${n}::text::{}", qi(&c.name), c.ty);
                n += 1;
                s
            })
            .collect();
        let (key, n) = self.key_match("", n);
        let (before, _) = self.before_match("", n);
        format!("UPDATE {} SET {} WHERE {key} AND {before}{}", self.q(), sets.join(", "), self.returning(""))
    }

    /// `DELETE FROM t WHERE key = $k AND <before-image> RETURNING …`; parameters: the key, then
    /// every column's before-image.
    pub fn delete_sql(&self) -> String {
        let (key, n) = self.key_match("", 1);
        let (before, _) = self.before_match("", n);
        format!("DELETE FROM {} WHERE {key} AND {before}{}", self.q(), self.returning(""))
    }

    /// `INSERT INTO t (cols) VALUES (…), (…) RETURNING …` for `rows` rows of the columns `cols`.
    pub fn insert_sql(&self, cols: &[usize], rows: usize) -> String {
        let names: Vec<String> = cols.iter().map(|&i| qi(&self.columns[i].name)).collect();
        let mut n = 1;
        let tuples: Vec<String> = (0..rows)
            .map(|_| {
                let vals: Vec<String> = cols
                    .iter()
                    .map(|&i| {
                        let s = format!("${n}::text::{}", self.columns[i].ty);
                        n += 1;
                        s
                    })
                    .collect();
                format!("({})", vals.join(", "))
            })
            .collect();
        format!("INSERT INTO {} ({}) VALUES {}{}", self.q(), names.join(", "), tuples.join(", "), self.returning(""))
    }

    /// Lock the rows with `rows` keys, in key order, so two writers never wait on each other
    /// in a circle: `SELECT 1 FROM t WHERE (k) IN ((…), …) ORDER BY k FOR <strength>`.
    /// `NO KEY UPDATE` for rows that are updated (it does not block foreign-key checks),
    /// `UPDATE` for rows that are deleted. Parameters: the keys.
    pub fn lock_sql(&self, rows: usize, strength: &str) -> String {
        let key = self.key();
        let cols: Vec<String> = key.iter().map(|&k| qi(&self.columns[k].name)).collect();
        let mut n = 1;
        let tuples: Vec<String> = (0..rows)
            .map(|_| {
                let v: Vec<String> = key
                    .iter()
                    .map(|&k| {
                        let s = format!("${n}::text::{}", self.columns[k].ty);
                        n += 1;
                        s
                    })
                    .collect();
                format!("({})", v.join(", "))
            })
            .collect();
        format!("SELECT 1 FROM {} WHERE ({}) IN ({}) ORDER BY {} FOR {strength}", self.q(), cols.join(", "), tuples.join(", "), cols.join(", "))
    }

    /// The temporary table a large change is loaded into: `ord`, `kind` (`u`, `d`, `i`), then
    /// the before-image `b0…` and after-image `a0…` of every column, as text.
    pub fn temp_ddl(&self) -> String {
        let n = self.columns.len();
        let b: Vec<String> = (0..n).map(|i| format!("b{i} text")).collect();
        let a: Vec<String> = (0..n).map(|i| format!("a{i} text")).collect();
        format!("CREATE TEMPORARY TABLE alephgrid_writeback (ord int4 NOT NULL, kind text NOT NULL, {}, {}) ON COMMIT DROP", b.join(", "), a.join(", "))
    }

    fn temp_key(&self, image: char) -> String {
        self.key().iter().map(|&k| format!("t.{} = w.{image}{k}::text::{}", qi(&self.columns[k].name), self.columns[k].ty)).collect::<Vec<_>>().join(" AND ")
    }

    /// `SELECT count(*) … WHERE key = $k AND <before-image>` (a preview's check of one row);
    /// parameters: the key, then every column's before-image.
    pub fn check_sql(&self) -> String {
        let (key, n) = self.key_match("", 1);
        let (before, _) = self.before_match("", n);
        format!("SELECT count(*) FROM {} WHERE {key} AND {before}", self.q())
    }

    /// `SELECT count(*) … WHERE key = $k` (whether a new row's key is taken).
    pub fn taken_sql(&self) -> String {
        let (key, _) = self.key_match("", 1);
        format!("SELECT count(*) FROM {} WHERE {key}", self.q())
    }

    /// Lock the rows of a large change of one kind (`u` or `d`), in key order.
    pub fn temp_lock_sql(&self, kind: char, strength: &str) -> String {
        let order: Vec<String> = self.key().iter().map(|&k| format!("t.{}", qi(&self.columns[k].name))).collect();
        format!(
            "SELECT 1 FROM {} t JOIN pg_temp.alephgrid_writeback w ON {} WHERE w.kind = '{kind}' ORDER BY {} FOR {strength} OF t",
            self.q(),
            self.temp_key('b'),
            order.join(", ")
        )
    }

    /// The rows of a large change that moved: gone, or not as their before-image says.
    pub fn temp_moved_sql(&self) -> String {
        let first_key = self.key().first().map(|&k| qi(&self.columns[k].name)).unwrap_or_default();
        let before: Vec<String> = (0..self.columns.len()).map(|i| self.same("t.", i, &format!("w.b{i}"))).collect();
        format!(
            "SELECT w.ord FROM pg_temp.alephgrid_writeback w LEFT JOIN {} t ON {} WHERE w.kind IN ('u', 'd') AND (t.{first_key} IS NULL OR NOT ({})) ORDER BY w.ord LIMIT {}",
            self.q(),
            self.temp_key('b'),
            before.join(" AND "),
            MOVED_SHOWN + 1
        )
    }

    /// New rows of a large change whose key the source already has.
    pub fn temp_taken_sql(&self) -> String {
        format!("SELECT w.ord FROM pg_temp.alephgrid_writeback w JOIN {} t ON {} WHERE w.kind = 'i' ORDER BY w.ord LIMIT {}", self.q(), self.temp_key('a'), MOVED_SHOWN + 1)
    }

    /// One `UPDATE … FROM` for every updated row, setting the columns in `set`; returns each
    /// row's `ord` and its image after the change.
    pub fn temp_update_sql(&self, set: &[usize]) -> String {
        let sets: Vec<String> = set.iter().map(|&i| format!("{} = w.a{i}::text::{}", qi(&self.columns[i].name), self.columns[i].ty)).collect();
        format!(
            "UPDATE {} t SET {} FROM pg_temp.alephgrid_writeback w WHERE w.kind = 'u' AND {}{}",
            self.q(),
            sets.join(", "),
            self.temp_key('b'),
            self.returning("t.").replacen(" RETURNING ", " RETURNING w.ord, ", 1)
        )
    }

    /// One `DELETE … USING` for every deleted row; returns each row's `ord` and the row as it
    /// was deleted.
    pub fn temp_delete_sql(&self) -> String {
        format!(
            "DELETE FROM {} t USING pg_temp.alephgrid_writeback w WHERE w.kind = 'd' AND {}{}",
            self.q(),
            self.temp_key('b'),
            self.returning("t.").replacen(" RETURNING ", " RETURNING w.ord, ", 1)
        )
    }

    /// The idempotency marker of one changeset, written in the same source transaction as the
    /// change: a second attempt for the same changeset fails on its key.
    pub fn marker_sql(version: i32) -> String {
        format!("INSERT INTO alephgrid.applied (workbook, changeset, attempt, digest, xid) VALUES ($1, $2, $3, $4, {})", xact_id_sql(version))
    }

    /// The temporary table the rows a change only read are loaded into: `ord`, then each
    /// column's value in the workbook's copy (`b0…`), as text.
    pub fn readset_ddl(&self, name: &str) -> String {
        let b: Vec<String> = (0..self.columns.len()).map(|i| format!("b{i} text")).collect();
        format!("CREATE TEMPORARY TABLE {name} (ord int4 NOT NULL, {}) ON COMMIT DROP", b.join(", "))
    }

    /// Lock the rows a change read, in key order, so no other writer changes them before this
    /// transaction ends (`FOR SHARE`: other readers and other `FOR SHARE` lockers go on).
    pub fn readset_lock_sql(&self, name: &str) -> String {
        let order: Vec<String> = self.key().iter().map(|&k| format!("t.{}", qi(&self.columns[k].name))).collect();
        format!("SELECT 1 FROM {} t JOIN pg_temp.{name} w ON {} ORDER BY {} FOR SHARE OF t", self.q(), self.temp_key('b'), order.join(", "))
    }

    /// The rows a change read that are not at the source as the copy has them (gone, or
    /// another value in any column).
    pub fn readset_moved_sql(&self, name: &str) -> String {
        let first_key = self.key().first().map(|&k| qi(&self.columns[k].name)).unwrap_or_default();
        let same: Vec<String> = (0..self.columns.len()).map(|i| self.same("t.", i, &format!("w.b{i}"))).collect();
        format!(
            "SELECT w.ord FROM pg_temp.{name} w LEFT JOIN {} t ON {} WHERE t.{first_key} IS NULL OR NOT ({}) ORDER BY w.ord LIMIT {}",
            self.q(),
            self.temp_key('b'),
            same.join(" AND "),
            MOVED_SHOWN + 1
        )
    }

    /// Rows in the table (a read of the whole table must find as many as the copy has).
    pub fn count_sql(&self) -> String {
        format!("SELECT count(*) FROM {}", self.q())
    }

    /// `(qualified name)` as people read it.
    pub fn name(&self) -> String {
        format!("{}.{}", self.schema, self.table)
    }

    /// One row's key, from a full image, as text (to match rows across reads and writes).
    pub fn key_of(&self, image: &[Option<String>]) -> Vec<Option<String>> {
        self.key().iter().map(|&k| image.get(k).cloned().flatten()).collect()
    }
}

/// Rows a change only read: its premises and the tables its operation reads, on a linked table
/// of the same source. They are checked again inside the write transaction (locked
/// `FOR SHARE`, or read under SERIALIZABLE), against the workbook's copy that the premises were
/// checked on, so a source that moved since its last refresh refuses the write.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadTable {
    pub target: WriteTarget,
    /// The workbook table it is a copy of.
    pub table: String,
    /// The copy's rows, each value as text, in the target's column order.
    pub rows: Vec<Vec<Option<String>>>,
    /// The read covers the whole table, which has this many rows in the copy: the source must
    /// hold exactly as many.
    pub total: Option<usize>,
}

impl ReadTable {
    /// SHA-256 over the rows in order (NULL apart from any text): what the receipt names.
    pub fn digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for r in &self.rows {
            h.update((r.len() as u64).to_le_bytes());
            for v in r {
                match v {
                    None => h.update(b"\x00null"),
                    Some(s) => {
                        h.update((s.len() as u64).to_le_bytes());
                        h.update(s.as_bytes());
                    }
                }
            }
        }
        alephgrid_auth::hex(&h.finalize())
    }
}

/// How one write transaction runs.
#[derive(Debug, Clone, Copy)]
pub struct WriteOptions<'a> {
    /// The server's `server_version_num`.
    pub version: i32,
    /// Write the idempotency marker (`alephgrid.applied`).
    pub marker: bool,
    /// Run at SERIALIZABLE: the rows read are tracked by the source's serializable snapshot
    /// isolation instead of `FOR SHARE` locks, which also catches rows that appeared.
    pub serializable: bool,
    /// Rows the change only read, checked again in the transaction.
    pub read_set: &'a [ReadTable],
}

/// The stale reason for rows a change read that moved at the source.
pub fn read_moved_reason(read: &ReadTable, moved: &[usize], count: Option<(i64, usize)>) -> String {
    let key = read.target.key();
    let shown: Vec<String> = moved
        .iter()
        .take(MOVED_SHOWN)
        .filter_map(|&o| read.rows.get(o))
        .map(|r| {
            let parts: Vec<String> = key.iter().map(|&k| format!("{}={}", read.target.columns[k].name, r.get(k).cloned().flatten().unwrap_or_else(|| "NULL".into()))).collect();
            if parts.len() == 1 { parts[0].clone() } else { format!("({})", parts.join(", ")) }
        })
        .collect();
    let what = match count {
        Some((now, copy)) if shown.is_empty() => format!("it has {now} rows where the workbook's copy has {copy}"),
        _ => format!("rows are not as the workbook's copy has them ({}{})", shown.join(", "), if moved.len() > MOVED_SHOWN { " and more" } else { "" }),
    };
    format!(
        "The data this change relied on moved at the source: at {}, which the change read as {}, {what}. Nothing was written, there or here. Refresh {} and ask for the change again.",
        read.target.name(),
        read.table,
        read.table
    )
}

/// The write target of a link, checked against the source's catalog now: the same columns
/// with the same types, a primary key on the same columns, and type names safe to cast to.
/// `local_types`: the workbook column types, in the link's order.
pub fn write_target(link: &alephgrid_core::SourceLink, now: &PgTable, local_types: &[String]) -> Result<WriteTarget> {
    if now.view || link.view {
        bail!(crate::auth::bad_request(format!("{} is a view; changes are written back only to tables", link.qualified())));
    }
    let mut columns = Vec::new();
    for (i, c) in link.columns.iter().enumerate() {
        let found = now.columns.iter().find(|x| x.name == c.source).ok_or_else(|| {
            crate::auth::bad_request(format!("the source's column {:?} is gone since {} was linked; link the table again", c.source, link.qualified()))
        })?;
        if found.ty != c.source_type {
            bail!(crate::auth::bad_request(format!(
                "the source's column {:?} is now {} (it was {} when linked); link the table again",
                c.source, found.ty, c.source_type
            )));
        }
        if found.key.is_some() != c.key {
            bail!(crate::auth::bad_request(format!("the primary key of {} changed since it was linked; link the table again", link.qualified())));
        }
        if !safe_type(&found.ty) {
            bail!(crate::auth::bad_request(format!("the column {:?} has a type this server does not write ({})", c.source, found.ty)));
        }
        let local = local_types.get(i).map(|t| t.to_ascii_uppercase()).unwrap_or_else(|| "VARCHAR".into());
        columns.push(WriteColumn {
            name: c.source.clone(),
            ty: found.ty.clone(),
            key: c.key,
            as_text: local == "VARCHAR",
            as_float: local != "VARCHAR" && loose_numeric(&found.ty),
            generated: found.generated,
        });
    }
    if now.columns.iter().filter(|c| c.key.is_some()).count() != columns.iter().filter(|c| c.key).count() || !columns.iter().any(|c| c.key) {
        bail!(crate::auth::bad_request(format!("{} has no primary key the link knows; changes are written back only to tables with one", link.qualified())));
    }
    Ok(WriteTarget { schema: link.schema.clone(), table: link.source_table.clone(), columns })
}

/// The plan of a write-back: what goes how, before anything runs (checked in unit tests).
#[derive(Debug, Clone, PartialEq)]
pub struct WritePlan {
    /// Updated and deleted rows go one statement per row (else through a temporary table).
    pub row_by_row: bool,
    /// Columns any updated row sets.
    pub set: Vec<usize>,
    /// New rows, grouped by the columns they give a value to (NULLs are left to the source's
    /// defaults), with the rows of each group.
    pub inserts: Vec<(Vec<usize>, Vec<usize>)>,
}

pub fn plan(target: &WriteTarget, rows: &WritebackRows) -> Result<WritePlan> {
    let mut set: Vec<usize> = Vec::new();
    for r in rows.rows.iter().filter(|r| r.kind == RowKind::Update) {
        for i in 0..target.columns.len() {
            if r.before.get(i) != r.after.get(i) && !set.contains(&i) {
                if target.columns[i].generated {
                    bail!(crate::auth::bad_request(format!("this change sets {:?}, which the source computes itself", target.columns[i].name)));
                }
                set.push(i);
            }
        }
    }
    set.sort();
    let mut inserts: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (n, r) in rows.rows.iter().enumerate().filter(|(_, r)| r.kind == RowKind::Insert) {
        let cols: Vec<usize> = (0..target.columns.len()).filter(|&i| r.after.get(i).is_some_and(|v| v.is_some()) && !target.columns[i].generated).collect();
        match inserts.iter_mut().find(|(c, _)| *c == cols) {
            Some((_, list)) => list.push(n),
            None => inserts.push((cols, vec![n])),
        }
    }
    let changed = rows.rows.iter().filter(|r| r.kind != RowKind::Insert).count();
    Ok(WritePlan { row_by_row: changed <= ROW_BY_ROW_MAX, set, inserts })
}

/// One row's key as people read it: `id=17` or `(region=EU, id=17)`.
fn key_text(target: &WriteTarget, r: &RowChange) -> String {
    let key = target.key();
    let parts: Vec<String> = r.key(&key).zip(key.iter()).map(|(v, &k)| format!("{}={}", target.columns[k].name, v.unwrap_or("NULL"))).collect();
    if parts.len() == 1 { parts[0].clone() } else { format!("({})", parts.join(", ")) }
}

/// The stale reason for rows that moved at the source.
pub fn moved_reason(target: &WriteTarget, moved: &[&RowChange], taken: bool) -> String {
    let shown: Vec<String> = moved.iter().take(MOVED_SHOWN).map(|r| key_text(target, r)).collect();
    let more = if moved.len() > MOVED_SHOWN { " and more" } else { "" };
    let what = if taken { "a row with the same key now exists" } else { "rows changed or went" };
    format!(
        "The source moved since this change was reviewed: at {}.{} {what} ({}{more}). Nothing was written, there or here. Refresh the table and ask for the change again.",
        target.schema,
        target.table,
        shown.join(", ")
    )
}

type Params = Vec<Option<String>>;

fn refs(p: &Params) -> Vec<&(dyn tokio_postgres::types::ToSql + Sync)> {
    p.iter().map(|v| v as &(dyn tokio_postgres::types::ToSql + Sync)).collect()
}

/// COPY text format: tab-separated, `\N` for NULL, backslash escapes.
pub fn copy_field(v: Option<&str>) -> String {
    match v {
        None => "\\N".into(),
        Some(s) => {
            let mut o = String::with_capacity(s.len());
            for c in s.chars() {
                match c {
                    '\\' => o.push_str("\\\\"),
                    '\t' => o.push_str("\\t"),
                    '\n' => o.push_str("\\n"),
                    '\r' => o.push_str("\\r"),
                    _ => o.push(c),
                }
            }
            o
        }
    }
}

/// Check the rows a change only read inside the write transaction `tx` (see [`ReadTable`]):
/// each table's rows go into a temporary table with `COPY`, are locked `FOR SHARE` in key
/// order (not under SERIALIZABLE, where the source tracks the reads itself), and must equal the
/// copy, every column; a whole-table read must also find as many rows. Returns what the receipt
/// says about each table; a row that moved is [`SourceMoved`].
async fn check_read_set(tx: &tokio_postgres::Transaction<'_>, read_set: &[ReadTable], serializable: bool) -> Result<Vec<Value>> {
    use futures_util::SinkExt;
    let mut order: Vec<&ReadTable> = read_set.iter().filter(|r| !r.rows.is_empty() || r.total.is_some()).collect();
    // One order for every writer, so two of them never wait on each other in a circle.
    order.sort_by_key(|r| r.target.name());
    let mut out = Vec::new();
    for (i, read) in order.into_iter().enumerate() {
        let name = format!("alephgrid_read_{i}");
        let t = &read.target;
        let n = t.columns.len();
        tx.batch_execute(&t.readset_ddl(&name)).await.map_err(|e| pg_error(e, "loading the rows the change read"))?;
        if !read.rows.is_empty() {
            let cols: Vec<String> = std::iter::once("ord".to_string()).chain((0..n).map(|c| format!("b{c}"))).collect();
            let sink = tx.copy_in(&format!("COPY pg_temp.{name} ({}) FROM STDIN", cols.join(", "))).await.map_err(|e| pg_error(e, "loading the rows the change read"))?;
            futures_util::pin_mut!(sink);
            let mut buf = String::new();
            for (ord, r) in read.rows.iter().enumerate() {
                let mut fields = vec![ord.to_string()];
                fields.extend((0..n).map(|c| copy_field(r.get(c).and_then(|v| v.as_deref()))));
                buf.push_str(&fields.join("\t"));
                buf.push('\n');
                if buf.len() > 1 << 20 {
                    sink.send(bytes::Bytes::from(std::mem::take(&mut buf))).await.map_err(|e| pg_error(e, "loading the rows the change read"))?;
                }
            }
            if !buf.is_empty() {
                sink.send(bytes::Bytes::from(buf)).await.map_err(|e| pg_error(e, "loading the rows the change read"))?;
            }
            sink.finish().await.map_err(|e| pg_error(e, "loading the rows the change read"))?;
            if !serializable {
                tx.execute(&t.readset_lock_sql(&name), &[]).await.map_err(|e| pg_error(e, "locking the rows the change read"))?;
            }
            let moved: Vec<usize> = tx.query(&t.readset_moved_sql(&name), &[]).await.map_err(|e| pg_error(e, "checking the rows the change read"))?.iter().map(|r| r.get::<_, i32>(0) as usize).collect();
            if !moved.is_empty() {
                bail!(SourceMoved(read_moved_reason(read, &moved, None)));
            }
        }
        if let Some(total) = read.total {
            let now: i64 = tx.query_one(&t.count_sql(), &[]).await.map_err(|e| pg_error(e, "counting the rows the change read"))?.get(0);
            if now != total as i64 {
                bail!(SourceMoved(read_moved_reason(read, &[], Some((now, total)))));
            }
        }
        out.push(serde_json::json!({ "table": read.table, "source": t.name(), "rows": read.rows.len(), "whole": read.total.is_some(), "digest": read.digest(),
                                     "held": if serializable { "serializable" } else { "for share" } }));
    }
    Ok(out)
}

/// Write `rows` to the source in one transaction and commit it. At READ COMMITTED (the
/// default) each conditional statement re-checks its before-image against the newest committed
/// row after waiting for a concurrent writer, so the rows it writes are sound, and the rows the
/// change only read ([`WriteOptions::read_set`]) are locked `FOR SHARE` and compared with the
/// copy. At SERIALIZABLE the source's serializable snapshot isolation guards them instead (and a
/// serialization failure runs the transaction again).
///
/// In order: the idempotency marker, the rows the change read, locks on the rows that change in
/// key order, the conditional writes with `RETURNING` (the rows as the source holds them now),
/// the count checks, the transaction id handed to the ledger (`intent.record`, before `COMMIT`,
/// so the ledger names every commit), then `COMMIT`. Rows that moved roll the source back
/// ([`SourceMoved`]); a connection lost during `COMMIT` is in doubt ([`InDoubt`]). Returns the
/// commit and what was checked of the rows read.
pub async fn write_back(client: &mut Client, target: &WriteTarget, rows: &WritebackRows, digest: String, intent: &mut Intent<'_>, opts: &WriteOptions<'_>) -> Result<(TargetCommit, Vec<Value>)> {
    use futures_util::SinkExt;
    let plan = plan(target, rows)?;
    let n = target.columns.len();
    let key = target.key();
    let (want_i, want_u, want_d) = rows.counts();
    let wanted_u = if plan.set.is_empty() { 0 } else { want_u };
    let mut images: Vec<Option<Vec<Option<String>>>> = vec![None; rows.rows.len()];
    let image = |r: &tokio_postgres::Row, from: usize| -> Vec<Option<String>> { (from..from + n).map(|i| r.get::<_, Option<String>>(i)).collect() };
    if opts.version >= 170_000 {
        // The whole transaction is bounded, not only each statement (Postgres 17 and later).
        client.batch_execute(&format!("SET transaction_timeout = '{TRANSACTION_TIMEOUT}'")).await.map_err(|e| pg_error(e, "starting the write"))?;
    }
    let tx = if opts.serializable {
        client.build_transaction().isolation_level(tokio_postgres::IsolationLevel::Serializable).start().await
    } else {
        client.transaction().await
    }
    .map_err(|e| pg_error(e, "starting the write"))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '300s'").await.map_err(|e| pg_error(e, "starting the write"))?;
    // The marker first: a second attempt for the same changeset stops here.
    if opts.marker {
        if let Err(e) = tx.execute(&WriteTarget::marker_sql(opts.version), &[&intent.workbook, &intent.changeset, &intent.attempt, &digest]).await {
            if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) {
                drop(tx);
                bail!(SourceUnavailable("The source already holds this change: an earlier attempt committed it. Approve it again to finish recording it here.".into()));
            }
            return Err(pg_error(e, "writing the change's marker"));
        }
    }
    // The rows the change only read: as the copy has them, and held until the commit.
    let read = check_read_set(&tx, opts.read_set, opts.serializable).await?;
    let (mut updated, mut deleted, mut inserted) = (0u64, 0u64, 0u64);
    let method;
    if plan.row_by_row {
        method = "row_by_row";
        // Lock what changes, in key order: updated rows, then deleted rows.
        for (kind, strength) in [(RowKind::Update, "NO KEY UPDATE"), (RowKind::Delete, "UPDATE")] {
            let keys: Vec<&RowChange> = rows.rows.iter().filter(|r| r.kind == kind && (kind != RowKind::Update || !plan.set.is_empty())).collect();
            for chunk in keys.chunks((MAX_PARAMS / key.len().max(1)).max(1)) {
                let params: Params = chunk.iter().flat_map(|r| key.iter().map(move |&k| r.before[k].clone())).collect();
                tx.execute(&target.lock_sql(chunk.len(), strength), &refs(&params)).await.map_err(|e| pg_error(e, "locking the rows"))?;
            }
        }
        let mut moved: Vec<&RowChange> = Vec::new();
        let update = if plan.set.is_empty() { None } else { Some(tx.prepare(&target.update_sql(&plan.set)).await.map_err(|e| pg_error(e, "preparing the write"))?) };
        let delete = if want_d > 0 { Some(tx.prepare(&target.delete_sql()).await.map_err(|e| pg_error(e, "preparing the write"))?) } else { None };
        for (i, r) in rows.rows.iter().enumerate() {
            let (stmt, mut params): (_, Params) = match r.kind {
                RowKind::Update => {
                    let Some(s) = &update else { continue };
                    (s, plan.set.iter().map(|&c| r.after[c].clone()).collect())
                }
                RowKind::Delete => match &delete {
                    Some(s) => (s, Vec::new()),
                    None => continue,
                },
                RowKind::Insert => continue,
            };
            params.extend(key.iter().map(|&k| r.before[k].clone()));
            params.extend((0..n).map(|c| r.before[c].clone()));
            let got = tx.query(stmt, &refs(&params)).await.map_err(|e| pg_error(e, "writing a row"))?;
            match got.first() {
                Some(row) if got.len() == 1 => {
                    images[i] = Some(image(row, 0));
                    if r.kind == RowKind::Update {
                        updated += 1;
                    } else {
                        deleted += 1;
                    }
                }
                _ => moved.push(r),
            }
        }
        if !moved.is_empty() {
            drop(tx);
            bail!(SourceMoved(moved_reason(target, &moved, false)));
        }
    } else {
        method = "temp_table";
        tx.batch_execute(&target.temp_ddl()).await.map_err(|e| pg_error(e, "preparing the write"))?;
        let cols: Vec<String> = ["ord".to_string(), "kind".to_string()].into_iter().chain((0..n).map(|i| format!("b{i}"))).chain((0..n).map(|i| format!("a{i}"))).collect();
        let sink = tx.copy_in(&format!("COPY pg_temp.alephgrid_writeback ({}) FROM STDIN", cols.join(", "))).await.map_err(|e| pg_error(e, "loading the change"))?;
        futures_util::pin_mut!(sink);
        let mut buf = String::new();
        for (ord, r) in rows.rows.iter().enumerate() {
            let kind = match r.kind {
                RowKind::Update => "u",
                RowKind::Delete => "d",
                RowKind::Insert => "i",
            };
            let mut fields = vec![ord.to_string(), kind.to_string()];
            fields.extend((0..n).map(|i| copy_field(r.before.get(i).and_then(|v| v.as_deref()))));
            fields.extend((0..n).map(|i| copy_field(r.after.get(i).and_then(|v| v.as_deref()))));
            buf.push_str(&fields.join("\t"));
            buf.push('\n');
            if buf.len() > 1 << 20 {
                sink.send(bytes::Bytes::from(std::mem::take(&mut buf))).await.map_err(|e| pg_error(e, "loading the change"))?;
            }
        }
        if !buf.is_empty() {
            sink.send(bytes::Bytes::from(buf)).await.map_err(|e| pg_error(e, "loading the change"))?;
        }
        sink.finish().await.map_err(|e| pg_error(e, "loading the change"))?;
        if wanted_u > 0 {
            tx.execute(&target.temp_lock_sql('u', "NO KEY UPDATE"), &[]).await.map_err(|e| pg_error(e, "locking the rows"))?;
        }
        if want_d > 0 {
            tx.execute(&target.temp_lock_sql('d', "UPDATE"), &[]).await.map_err(|e| pg_error(e, "locking the rows"))?;
        }
        let moved: Vec<i32> = tx.query(&target.temp_moved_sql(), &[]).await.map_err(|e| pg_error(e, "checking the rows"))?.iter().map(|r| r.get(0)).collect();
        if !moved.is_empty() {
            let list: Vec<&RowChange> = moved.iter().filter_map(|&o| rows.rows.get(o as usize)).collect();
            drop(tx);
            bail!(SourceMoved(moved_reason(target, &list, false)));
        }
        if wanted_u > 0 {
            for r in tx.query(&target.temp_update_sql(&plan.set), &[]).await.map_err(|e| pg_error(e, "writing the rows"))? {
                let ord: i32 = r.get(0);
                if let Some(slot) = images.get_mut(ord as usize) {
                    *slot = Some(image(&r, 1));
                }
                updated += 1;
            }
        }
        if want_d > 0 {
            for r in tx.query(&target.temp_delete_sql(), &[]).await.map_err(|e| pg_error(e, "deleting the rows"))? {
                let ord: i32 = r.get(0);
                if let Some(slot) = images.get_mut(ord as usize) {
                    *slot = Some(image(&r, 1));
                }
                deleted += 1;
            }
        }
        if want_i > 0 {
            let taken: Vec<i32> = tx.query(&target.temp_taken_sql(), &[]).await.map_err(|e| pg_error(e, "checking the new rows"))?.iter().map(|r| r.get(0)).collect();
            if !taken.is_empty() {
                let list: Vec<&RowChange> = taken.iter().filter_map(|&o| rows.rows.get(o as usize)).collect();
                drop(tx);
                bail!(SourceMoved(moved_reason(target, &list, true)));
            }
        }
    }
    // New rows, grouped by the columns they set, many per statement; VALUES are inserted and
    // returned in order.
    for (cols, list) in &plan.inserts {
        let per = (MAX_PARAMS / cols.len().max(1)).clamp(1, 1000);
        for chunk in list.chunks(per) {
            let params: Params = chunk.iter().flat_map(|&ri| cols.iter().map(move |&c| rows.rows[ri].after[c].clone())).collect();
            match tx.query(&target.insert_sql(cols, chunk.len()), &refs(&params)).await {
                Ok(back) => {
                    for (&ri, r) in chunk.iter().zip(back.iter()) {
                        images[ri] = Some(image(r, 0));
                    }
                    inserted += back.len() as u64;
                }
                Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
                    let list: Vec<&RowChange> = chunk.iter().map(|&ri| &rows.rows[ri]).collect();
                    drop(tx);
                    bail!(SourceMoved(moved_reason(target, &list, true)));
                }
                Err(e) => return Err(pg_error(e, "adding rows")),
            }
        }
    }
    if updated != wanted_u || deleted != want_d || inserted != want_i {
        drop(tx);
        bail!(SourceMoved(format!(
            "The source moved since this change was reviewed: at {}.{} it would update {updated} of {wanted_u}, delete {deleted} of {want_d} and add {inserted} of {want_i} rows. Nothing was written, there or here. Refresh the table and ask for the change again.",
            target.schema, target.table
        )));
    }
    let txid: String = tx.query_one(&format!("SELECT {}", xact_id_sql(opts.version)), &[]).await.map_err(|e| pg_error(e, "reading the transaction id"))?.get(0);
    let at: String = tx.query_one("SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')", &[]).await.map_err(|e| pg_error(e, "reading the time"))?.get(0);
    // The ledger names this transaction before it commits.
    if let Err(e) = (intent.record)(&txid) {
        drop(tx);
        bail!(SourceUnavailable(format!("The ledger could not record this attempt ({e:#}), so nothing was written to the source. Try again.")));
    }
    if let Err(e) = tx.commit().await {
        let code = e.code().cloned();
        return Err(match code {
            Some(c) if c == tokio_postgres::error::SqlState::T_R_SERIALIZATION_FAILURE || c == tokio_postgres::error::SqlState::T_R_DEADLOCK_DETECTED => anyhow::Error::new(Retryable(format!("committing at the source: {e}"))),
            Some(c) if c == tokio_postgres::error::SqlState::UNIQUE_VIOLATION => {
                anyhow::Error::new(SourceMoved(format!("The source refused the change at commit ({e}). Nothing was written, there or here. Refresh the table and ask for the change again.")))
            }
            Some(_) => pg_error(e, "committing at the source"),
            // The connection went while COMMIT was in flight: it may or may not have committed.
            None => anyhow::Error::new(SourceUnavailable(format!("the connection to the source was lost while it committed transaction {txid}; the reconciler settles it"))).context(InDoubt(txid.clone())),
        });
    }
    // Evidence after the commit (best effort, outside the transaction).
    let log_position: Option<String> = client.query_one("SELECT pg_current_wal_lsn()::text", &[]).await.ok().and_then(|r| r.get(0));
    let mut commit = TargetCommit { id: txid, at: Some(at), inserted, updated, deleted, method: method.to_string(), digest, returned_digest: None, marker: opts.marker, log_position, images, details: Value::Null };
    commit.returned_digest = Some(rows_digest(&target_images(rows, &commit)));
    Ok((commit, read))
}

/// A serialization failure or deadlock: nothing committed, the whole transaction may run again.
#[derive(Debug)]
pub struct Retryable(pub String);

impl std::fmt::Display for Retryable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Retryable {}

/// How many times a write runs again after a serialization failure or deadlock.
const RETRIES: usize = 3;

/// A read of a linked table that a change relied on, before it is matched against the
/// source's catalog: the link, the workbook column types and the copy's rows.
#[derive(Debug, Clone)]
pub struct ReadRequest {
    pub link: alephgrid_core::SourceLink,
    pub local_types: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub whole: bool,
}

/// A linked Postgres table as a [`ChangeTarget`]: the first implementation of the interface
/// every system of record will share. It connects lazily with the credential it is given
/// (the write credential for apply and revert; the read one is enough for describe, preview,
/// `applied` and `status`), checks the source's catalog against the link before writing, and
/// keeps an idempotency marker in `alephgrid.applied` (required: without it nothing is
/// written).
pub struct PostgresTarget {
    config: LakeConfig,
    user: String,
    password: Option<zeroize::Zeroizing<String>>,
    link: alephgrid_core::SourceLink,
    /// The workbook column types, in the link's order (how values are compared).
    local_types: Vec<String>,
    read_only: bool,
    client: Option<Client>,
    /// `server_version_num`, once connected.
    version: i32,
    /// Rows the change only read, checked again in the write transaction.
    reads: Vec<ReadRequest>,
    /// Run writes at SERIALIZABLE.
    serializable: bool,
    /// What the last apply checked of the rows read, for the receipt.
    checked: Vec<Value>,
}

impl PostgresTarget {
    /// `read_only`: describe, preview, `applied` and `status` only.
    pub fn new(config: LakeConfig, user: String, password: Option<String>, link: alephgrid_core::SourceLink, local_types: Vec<String>, read_only: bool) -> PostgresTarget {
        PostgresTarget { config, user, password: password.map(zeroize::Zeroizing::new), link, local_types, read_only, client: None, version: 0, reads: vec![], serializable: false, checked: vec![] }
    }

    /// Check `reads` (rows the change only read) again inside each write, at SERIALIZABLE when
    /// `serializable`, else locked `FOR SHARE`.
    pub fn with_reads(mut self, reads: Vec<ReadRequest>, serializable: bool) -> PostgresTarget {
        self.reads = reads;
        self.serializable = serializable;
        self
    }

    /// What the last apply checked of the rows the change read (one entry per table).
    pub fn checked_reads(&self) -> &[Value] {
        &self.checked
    }

    /// The server's version number, once connected (0 before).
    pub fn version(&self) -> i32 {
        self.version
    }

    async fn client(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            let pw = self.password.as_ref().map(|p| p.as_str().to_string());
            let c = connect(&self.config, &self.user, pw.as_deref(), self.read_only).await?;
            self.version = server_version(&c).await.unwrap_or(0);
            self.client = Some(c);
        }
        self.client.as_mut().ok_or_else(|| anyhow!("no connection"))
    }

    /// The reads matched against the source's catalog now; rows of the written table that the
    /// change writes are left out (the write checks them, whole row, under a stronger lock).
    async fn read_set(&mut self, writing: &WriteTarget, rows: &WritebackRows) -> Result<Vec<ReadTable>> {
        let mut out = Vec::new();
        let reads = std::mem::take(&mut self.reads);
        let written: std::collections::HashSet<Vec<Option<String>>> = rows
            .rows
            .iter()
            .map(|r| r.key(&rows.key).map(|v| v.map(str::to_string)).collect::<Vec<_>>())
            .collect();
        for r in &reads {
            let now = describe(self.client().await?, &r.link.schema, &r.link.source_table).await?;
            let target = write_target(&r.link, &now, &r.local_types)?;
            let same_table = target.schema == writing.schema && target.table == writing.table;
            let rows: Vec<Vec<Option<String>>> = if same_table { r.rows.iter().filter(|x| !written.contains(&target.key_of(x))).cloned().collect() } else { r.rows.clone() };
            // The count is checked before anything is written, so it is the copy's whole count.
            let total = r.whole.then_some(r.rows.len());
            out.push(ReadTable { target, table: r.link.table.clone(), rows, total });
        }
        self.reads = reads;
        Ok(out)
    }

    /// The write target, checked against the source's catalog now.
    async fn target(&mut self) -> Result<WriteTarget> {
        let (schema, table) = (self.link.schema.clone(), self.link.source_table.clone());
        let now = describe(self.client().await?, &schema, &table).await?;
        write_target(&self.link, &now, &self.local_types)
    }

    /// Whether the source keeps markers this user may write (`alephgrid.applied`). Asked
    /// outside any transaction, so a missing table or right costs nothing.
    async fn has_marker(&mut self, right: &str) -> bool {
        let sql = format!("SELECT CASE WHEN to_regclass('alephgrid.applied') IS NULL THEN false ELSE has_table_privilege('alephgrid.applied', '{right}') END");
        match self.client().await {
            Ok(c) => c.query_one(&sql, &[]).await.ok().map(|r| r.get::<_, bool>(0)).unwrap_or(false),
            Err(_) => false,
        }
    }
}

/// Rows a preview checks one by one (the rest are left to the apply's own checks).
const PREVIEW_ROWS: usize = 1_000;

impl ChangeTarget for PostgresTarget {
    fn kind(&self) -> &'static str {
        "postgres"
    }

    fn evidence_details(&self) -> Value {
        let database = match &self.config {
            LakeConfig::Postgres { database, .. } => Some(database.clone()),
            _ => None,
        };
        serde_json::json!({ "server_version": self.version, "database": database, "marker_table": "alephgrid.applied", "isolation": if self.serializable { "serializable" } else { "read committed" } })
    }

    fn evidence_check(&self, workbook: &str, changeset: &str, commit_id: &str) -> Option<String> {
        let status = if self.version >= 130_000 { format!("pg_xact_status('{commit_id}'::xid8)") } else { format!("txid_status({commit_id})") };
        Some(format!(
            "In the source database: SELECT xid FROM alephgrid.applied WHERE workbook = '{workbook}' AND changeset = '{changeset}' returns {commit_id}; SELECT {status} returns committed while Postgres still keeps the status."
        ))
    }

    async fn describe(&mut self) -> Result<TargetShape> {
        let (schema, table) = (self.link.schema.clone(), self.link.source_table.clone());
        let c = self.client().await?;
        let t = describe(c, &schema, &table).await?;
        let snapshot: Option<String> = c.query_one("SELECT CASE WHEN current_setting('server_version_num')::int4 >= 130000 THEN pg_current_snapshot()::text ELSE txid_current_snapshot()::text END", &[]).await.ok().and_then(|r| r.get(0));
        Ok(TargetShape { columns: t.columns.iter().map(|c| (c.name.clone(), c.ty.clone(), c.key.is_some())).collect(), snapshot })
    }

    async fn preview(&mut self, rows: &WritebackRows) -> Result<TargetPreview> {
        let digest = rows_digest(rows);
        let target = self.target().await?;
        let key = target.key();
        let n = target.columns.len();
        let check = target.check_sql();
        let taken = target.taken_sql();
        let c = self.client().await?;
        let mut moved = Vec::new();
        let checked = rows.rows.len().min(PREVIEW_ROWS);
        for (i, r) in rows.rows.iter().take(PREVIEW_ROWS).enumerate() {
            let (sql, params): (&str, Params) = match r.kind {
                RowKind::Insert => (&taken, key.iter().map(|&k| r.after[k].clone()).collect()),
                _ => (&check, key.iter().map(|&k| r.before[k].clone()).chain((0..n).map(|j| r.before[j].clone())).collect()),
            };
            let found: i64 = c.query_one(sql, &refs(&params)).await.map_err(|e| pg_error(e, "checking a row"))?.get(0);
            let ok = if r.kind == RowKind::Insert { found == 0 } else { found == 1 };
            if !ok {
                moved.push(i);
            }
        }
        Ok(TargetPreview { digest, moved, checked })
    }

    async fn applied(&mut self, workbook: &str, changeset: &str) -> Result<Option<String>> {
        if !self.has_marker("SELECT").await {
            return Ok(None);
        }
        let c = self.client().await?;
        Ok(c.query_opt("SELECT xid FROM alephgrid.applied WHERE workbook = $1 AND changeset = $2", &[&workbook, &changeset]).await.map_err(|e| pg_error(e, "reading the change's marker"))?.and_then(|r| r.get(0)))
    }

    async fn status(&mut self, commit_id: &str) -> Result<CommitStatus> {
        if commit_id.is_empty() || !commit_id.chars().all(|c| c.is_ascii_digit()) {
            return Ok(CommitStatus::Unknown);
        }
        self.client().await?;
        let sql = xact_status_sql(self.version);
        let c = self.client().await?;
        let s: Option<String> = c.query_one(sql, &[&commit_id]).await.map_err(|e| pg_error(e, "asking whether a transaction committed"))?.get(0);
        Ok(match s.as_deref() {
            Some("committed") => CommitStatus::Committed,
            Some("aborted") => CommitStatus::Aborted,
            Some("in progress") => CommitStatus::InProgress,
            _ => CommitStatus::Unknown,
        })
    }

    async fn apply(&mut self, rows: &WritebackRows, reviewed: Option<&str>, intent: &mut Intent<'_>) -> Result<TargetCommit> {
        let digest = check_reviewed(rows, reviewed)?;
        let target = self.target().await?;
        // The marker is what makes a write happen at most once (a new row without a natural
        // key has nothing else) and keeps the evidence after the source forgets the
        // transaction: without it, nothing is written.
        if !self.has_marker("INSERT").await {
            bail!(SourceUnavailable(
                "The source's marker table alephgrid.applied is gone, or the write user may no longer insert into it, so nothing was written. A space owner restores it (https://github.com/alephgrid/alephgrid/blob/main/docs/OPERATIONS.md, “Write-back”); the change stays waiting.".into()
            ));
        }
        let read_set = self.read_set(&target, rows).await?;
        let (version, serializable) = (self.version, self.serializable);
        let mut tries = 0;
        loop {
            tries += 1;
            let c = self.client().await?;
            let opts = WriteOptions { version, marker: true, serializable, read_set: &read_set };
            match write_back(c, &target, rows, digest.clone(), intent, &opts).await {
                Err(e) if e.downcast_ref::<Retryable>().is_some() => {
                    if tries >= RETRIES {
                        bail!(SourceUnavailable(format!("the source kept refusing the change for conflicts with other writers ({e}); nothing was written. Try again.")));
                    }
                }
                Ok((commit, checked)) => {
                    self.checked = checked;
                    return Ok(commit);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> WriteTarget {
        WriteTarget {
            schema: "public".into(),
            table: "orders".into(),
            columns: vec![
                WriteColumn { name: "id".into(), ty: "bigint".into(), key: true, as_text: false, as_float: false, generated: false },
                WriteColumn { name: "status".into(), ty: "text".into(), key: false, as_text: true, as_float: false, generated: false },
                WriteColumn { name: "amount".into(), ty: "numeric(12,2)".into(), key: false, as_text: false, as_float: false, generated: false },
                WriteColumn { name: "meta".into(), ty: "jsonb".into(), key: false, as_text: true, as_float: false, generated: false },
            ],
        }
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn type_names_are_checked_before_they_reach_sql() {
        for ok in ["bigint", "numeric(12,2)", "character varying(20)", "timestamp(3) with time zone", "text[]", "public.\"Order Status\"", "double precision", "\"my_enum\"[]"] {
            assert!(safe_type(ok), "{ok}");
        }
        for bad in ["", "int) OR (true", "text; DROP TABLE x", "int -- x", "text'", "\"a\"\"b\"", "numeric(1,2)(3)", "int[", "a/*b*/", "numeric()", "numeric(,2)", "x\"y"] {
            assert!(!safe_type(bad), "{bad}");
        }
    }

    #[test]
    fn source_types_map_to_engine_types() {
        assert_eq!(duck_type("integer"), "INTEGER");
        assert_eq!(duck_type("numeric(12,2)"), "DECIMAL(12,2)");
        assert_eq!(duck_type("numeric"), "DOUBLE");
        assert_eq!(duck_type("numeric(50,2)"), "VARCHAR");
        assert_eq!(duck_type("timestamp(3) with time zone"), "TIMESTAMPTZ");
        assert_eq!(duck_type("timestamp without time zone"), "TIMESTAMP");
        assert_eq!(duck_type("time without time zone"), "TIME");
        assert_eq!(duck_type("time with time zone"), "VARCHAR");
        assert_eq!(duck_type("jsonb"), "VARCHAR");
        assert_eq!(duck_type("integer[]"), "VARCHAR");
        assert_eq!(duck_type("uuid"), "UUID");
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(qi("a\"b"), "\"a\"\"b\"");
        assert_eq!(qualified("public", "Orders"), "\"public\".\"Orders\"");
    }

    #[test]
    fn row_statements_check_every_before_value() {
        let t = target();
        assert_eq!(
            t.update_sql(&[1]),
            "UPDATE \"public\".\"orders\" SET \"status\" = $1::text::text WHERE \"id\" = $2::text::bigint AND \"id\" IS NOT DISTINCT FROM $3::text::bigint AND \"status\"::text IS NOT DISTINCT FROM $4::text AND \"amount\" IS NOT DISTINCT FROM $5::text::numeric(12,2) AND \"meta\"::text IS NOT DISTINCT FROM $6::text RETURNING \"id\"::text, \"status\"::text, \"amount\"::text, \"meta\"::text"
        );
        assert_eq!(
            t.delete_sql(),
            "DELETE FROM \"public\".\"orders\" WHERE \"id\" = $1::text::bigint AND \"id\" IS NOT DISTINCT FROM $2::text::bigint AND \"status\"::text IS NOT DISTINCT FROM $3::text AND \"amount\" IS NOT DISTINCT FROM $4::text::numeric(12,2) AND \"meta\"::text IS NOT DISTINCT FROM $5::text RETURNING \"id\"::text, \"status\"::text, \"amount\"::text, \"meta\"::text"
        );
        assert_eq!(t.insert_sql(&[0, 2], 2), "INSERT INTO \"public\".\"orders\" (\"id\", \"amount\") VALUES ($1::text::bigint, $2::text::numeric(12,2)), ($3::text::bigint, $4::text::numeric(12,2)) RETURNING \"id\"::text, \"status\"::text, \"amount\"::text, \"meta\"::text");
        // Locks in key order: updated rows without blocking foreign-key checks, deleted rows fully.
        assert_eq!(t.lock_sql(2, "NO KEY UPDATE"), "SELECT 1 FROM \"public\".\"orders\" WHERE (\"id\") IN (($1::text::bigint), ($2::text::bigint)) ORDER BY \"id\" FOR NO KEY UPDATE");
        assert!(WriteTarget::marker_sql(120_000).starts_with("INSERT INTO alephgrid.applied (workbook, changeset, attempt, digest, xid)"));
        // Transaction ids: xid8 functions from Postgres 13, the txid ones before.
        assert!(WriteTarget::marker_sql(160_000).ends_with("pg_current_xact_id()::text)"));
        assert!(WriteTarget::marker_sql(120_000).ends_with("txid_current()::text)"));
        assert_eq!(xact_status_sql(130_000), "SELECT pg_xact_status($1::text::xid8)");
        assert_eq!(xact_status_sql(120_017), "SELECT txid_status($1::text::int8)");
    }

    #[test]
    fn rows_a_change_read_are_locked_and_compared_with_the_copy() {
        let t = target();
        assert!(t.readset_ddl("alephgrid_read_0").starts_with("CREATE TEMPORARY TABLE alephgrid_read_0 (ord int4 NOT NULL, b0 text, b1 text, b2 text, b3 text)"));
        assert_eq!(
            t.readset_lock_sql("alephgrid_read_0"),
            "SELECT 1 FROM \"public\".\"orders\" t JOIN pg_temp.alephgrid_read_0 w ON t.\"id\" = w.b0::text::bigint ORDER BY t.\"id\" FOR SHARE OF t"
        );
        let moved = t.readset_moved_sql("alephgrid_read_0");
        assert!(moved.contains("LEFT JOIN \"public\".\"orders\" t ON t.\"id\" = w.b0::text::bigint WHERE t.\"id\" IS NULL OR NOT (t.\"id\" IS NOT DISTINCT FROM w.b0::text::bigint AND t.\"status\"::text IS NOT DISTINCT FROM w.b1::text"), "{moved}");
        assert_eq!(t.count_sql(), "SELECT count(*) FROM \"public\".\"orders\"");
        let read = ReadTable { target: t.clone(), table: "orders".into(), rows: vec![vec![s("17"), s("a"), None, None]], total: Some(1) };
        let why = read_moved_reason(&read, &[0], None);
        assert!(why.contains("public.orders") && why.contains("id=17") && why.contains("Refresh orders"), "{why}");
        assert!(read_moved_reason(&read, &[], Some((3, 1))).contains("it has 3 rows where the workbook's copy has 1"));
        let mut other = read.clone();
        other.rows[0][1] = None;
        assert_ne!(read.digest(), other.digest(), "NULL is not text");
        assert_eq!(t.key_of(&read.rows[0]), vec![s("17")]);
    }

    #[test]
    fn large_changes_go_through_one_temporary_table() {
        let t = target();
        assert!(t.temp_ddl().contains("b0 text, b1 text, b2 text, b3 text, a0 text, a1 text, a2 text, a3 text"));
        assert_eq!(t.temp_update_sql(&[1, 2]), "UPDATE \"public\".\"orders\" t SET \"status\" = w.a1::text::text, \"amount\" = w.a2::text::numeric(12,2) FROM pg_temp.alephgrid_writeback w WHERE w.kind = 'u' AND t.\"id\" = w.b0::text::bigint RETURNING w.ord, t.\"id\"::text, t.\"status\"::text, t.\"amount\"::text, t.\"meta\"::text");
        assert_eq!(t.temp_delete_sql(), "DELETE FROM \"public\".\"orders\" t USING pg_temp.alephgrid_writeback w WHERE w.kind = 'd' AND t.\"id\" = w.b0::text::bigint RETURNING w.ord, t.\"id\"::text, t.\"status\"::text, t.\"amount\"::text, t.\"meta\"::text");
        let moved = t.temp_moved_sql();
        assert!(moved.contains("LEFT JOIN \"public\".\"orders\" t ON t.\"id\" = w.b0::text::bigint"));
        assert!(moved.contains("t.\"id\" IS NULL OR NOT (t.\"id\" IS NOT DISTINCT FROM w.b0::text::bigint AND t.\"status\"::text IS NOT DISTINCT FROM w.b1::text"));
        assert!(t.temp_lock_sql('u', "NO KEY UPDATE").ends_with("WHERE w.kind = 'u' ORDER BY t.\"id\" FOR NO KEY UPDATE OF t"));
        assert!(t.temp_lock_sql('d', "UPDATE").ends_with("ORDER BY t.\"id\" FOR UPDATE OF t"));
        assert!(t.temp_taken_sql().contains("t.\"id\" = w.a0::text::bigint"));
    }

    #[test]
    fn the_plan_sets_changed_columns_and_groups_new_rows_by_what_they_set() {
        let t = target();
        let rows = WritebackRows {
            table: "orders".into(),
            columns: vec!["id".into(), "status".into(), "amount".into(), "meta".into()],
            key: vec![0],
            rows: vec![
                RowChange { kind: RowKind::Update, before: vec![s("1"), s("open"), s("10.00"), None], after: vec![s("1"), s("closed"), s("10.00"), None] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("2"), s("open"), None, None] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("3"), s("open"), None, None] },
                RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("4"), None, s("5.00"), None] },
                RowChange { kind: RowKind::Delete, before: vec![s("9"), s("void"), s("0.00"), None], after: vec![] },
            ],
        };
        let p = plan(&t, &rows).unwrap();
        assert!(p.row_by_row);
        assert_eq!(p.set, vec![1]);
        assert_eq!(p.inserts, vec![(vec![0, 1], vec![1, 2]), (vec![0, 2], vec![3])]);
        let mut big = rows.clone();
        big.rows = (0..ROW_BY_ROW_MAX + 1).map(|i| RowChange { kind: RowKind::Delete, before: vec![Some(i.to_string()), None, None, None], after: vec![] }).collect();
        assert!(!plan(&t, &big).unwrap().row_by_row);
    }

    #[test]
    fn a_change_to_a_computed_column_is_refused() {
        let mut t = target();
        t.columns[2].generated = true;
        let rows = WritebackRows {
            table: "orders".into(),
            columns: vec![],
            key: vec![0],
            rows: vec![RowChange { kind: RowKind::Update, before: vec![s("1"), s("a"), s("1"), None], after: vec![s("1"), s("a"), s("2"), None] }],
        };
        assert!(plan(&t, &rows).is_err());
    }

    #[test]
    fn moved_rows_are_named_by_key() {
        let t = target();
        let r = RowChange { kind: RowKind::Update, before: vec![s("17"), s("a"), None, None], after: vec![s("17"), s("b"), None, None] };
        let why = moved_reason(&t, &[&r], false);
        assert!(why.contains("public.orders") && why.contains("id=17") && why.contains("Nothing was written"), "{why}");
    }

    #[test]
    fn copy_fields_escape_what_copy_reads() {
        assert_eq!(copy_field(None), "\\N");
        assert_eq!(copy_field(Some("a\tb\nc\\d")), "a\\tb\\nc\\\\d");
        assert_eq!(copy_field(Some("\\N")), "\\\\N");
    }

    #[test]
    fn pages_follow_the_key() {
        let table = PgTable {
            schema: "s".into(),
            table: "t".into(),
            view: false,
            columns: vec![
                PgColumn { name: "region".into(), ty: "text".into(), key: Some(1), generated: false },
                PgColumn { name: "id".into(), ty: "integer".into(), key: Some(2), generated: false },
                PgColumn { name: "updated_at".into(), ty: "timestamp with time zone".into(), key: None, generated: false },
            ],
        };
        assert_eq!(table.key(), vec![0, 1]);
        assert_eq!(page_sql(&table, &[0, 1], &Since::All, false).unwrap(), "SELECT t.\"region\"::text, t.\"id\"::text, t.\"updated_at\"::text FROM \"s\".\"t\" t ORDER BY t.\"region\", t.\"id\" LIMIT 5000");
        assert_eq!(
            page_sql(&table, &[0, 1], &Since::Updated { column: 2, after: "x".into() }, true).unwrap(),
            "SELECT t.\"region\"::text, t.\"id\"::text, t.\"updated_at\"::text FROM \"s\".\"t\" t WHERE t.\"updated_at\" >= $1::text::timestamp with time zone AND (t.\"region\", t.\"id\") > ($2::text::text, $3::text::integer) ORDER BY t.\"region\", t.\"id\" LIMIT 5000"
        );
        assert!(page_sql(&table, &[0, 1], &Since::Xmin { xmin32: "5".into() }, false).unwrap().contains("age(t.xmin) <= age($1::text::xid)"));
    }

    #[test]
    fn incremental_reads_pick_a_safe_way() {
        assert_eq!(incremental_since(false, Some((2, Some("2026-01-01"))), None, None), Since::Updated { column: 2, after: "2026-01-01".into() });
        assert_eq!(incremental_since(false, Some((2, None)), Some("100:105:"), Some("200:200:")), Since::All);
        assert_eq!(incremental_since(true, None, Some("100:105:"), Some("200:200:")), Since::All);
        assert_eq!(incremental_since(false, None, Some("4294967396:4294967400:"), Some("4294967500:4294967500:")), Since::Xmin { xmin32: "100".into() });
        assert_eq!(incremental_since(false, None, Some("100:105:"), Some(&format!("{}:0:", 100u64 + (1 << 31)))), Since::All);
        assert_eq!(incremental_since(false, None, None, Some("1:1:")), Since::All);
    }

    /// End to end against a real Postgres, when `ALEPHGRID_TEST_POSTGRES_URL` names one
    /// (`postgres://user:password@127.0.0.1:5432/db`, test-only; plain TCP on loopback).
    #[tokio::test]
    async fn round_trip_against_a_real_postgres() {
        let Ok(url) = std::env::var("ALEPHGRID_TEST_POSTGRES_URL") else { return };
        super::super::lake::ALLOW_PRIVATE_ENDPOINTS.store(true, std::sync::atomic::Ordering::Relaxed);
        let rest = url.split_once("://").map(|x| x.1).unwrap_or(&url);
        let (auth, place) = rest.split_once('@').expect("user:password@host:port/db");
        let (user, password) = auth.split_once(':').unwrap_or((auth, ""));
        let (hostport, db) = place.split_once('/').expect("a database");
        let (host, port) = hostport.split_once(':').map(|(h, p)| (h, p.parse().unwrap())).unwrap_or((hostport, 5432));
        let config = LakeConfig::Postgres {
            host: host.into(),
            port,
            database: db.split('?').next().unwrap().into(),
            user: user.into(),
            sslmode: "disable".into(),
            ca_cert: None,
            write_user: Some(user.into()),
        };
        let mut c = connect(&config, user, Some(password), false).await.expect("connect");
        c.batch_execute(
            "DROP TABLE IF EXISTS public.alephgrid_test_orders; CREATE TABLE public.alephgrid_test_orders (id bigint PRIMARY KEY, status text NOT NULL, amount numeric(12,2), meta jsonb, created_at timestamptz DEFAULT now());
             INSERT INTO public.alephgrid_test_orders (id, status, amount, meta) SELECT g, 'open', g * 1.5, '{\"a\": 1}' FROM generate_series(1, 12000) g;",
        )
        .await
        .unwrap();
        let table = describe(&c, "public", "alephgrid_test_orders").await.unwrap();
        assert_eq!(table.key(), vec![0]);
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("read.parquet");
        let read = read_table(&mut c, &table, &Since::All, None, &out).await.unwrap();
        assert_eq!((read.rows, read.source_rows), (12000, 12000));
        assert!(snapshot_xmin(&read.snapshot).is_some());
        // Write back one update, conditional on its before-image.
        let link = alephgrid_core::SourceLink {
            id: "l".into(),
            table: "orders".into(),
            connection: "c".into(),
            kind: "postgres".into(),
            schema: "public".into(),
            source_table: "alephgrid_test_orders".into(),
            view: false,
            columns: table.columns.iter().map(|x| alephgrid_core::SourceColumn { name: x.name.clone(), source: x.name.clone(), source_type: x.ty.clone(), key: x.key.is_some() }).collect(),
            updated_column: None,
            snapshot: None,
            high_water: None,
            source_rows: 12000,
            refreshed_at: 0,
            refreshed_by: "t".into(),
            refresh_mode: "link".into(),
            created_at: 0,
            created_by: "t".into(),
            query: None,
        };
        let types: Vec<String> = table.columns.iter().map(|x| duck_type(&x.ty)).collect();
        let target = write_target(&link, &table, &types).unwrap();
        let before = vec![s("7"), s("open"), s("10.50"), s("{\"a\": 1}"), None];
        let mut created: Option<String> = c.query_one("SELECT created_at::text FROM public.alephgrid_test_orders WHERE id = 7", &[]).await.unwrap().get(0);
        let mut b = before.clone();
        b[4] = created.take();
        let mut a = b.clone();
        a[1] = s("closed");
        let rows = WritebackRows { table: "orders".into(), columns: vec![], key: vec![0], rows: vec![RowChange { kind: RowKind::Update, before: b.clone(), after: a }] };
        // The ledger names each transaction before the source commits it.
        let recorded = std::cell::RefCell::new(Vec::<String>::new());
        let mut record = |x: &str| -> Result<()> {
            recorded.borrow_mut().push(x.to_string());
            Ok(())
        };
        let mut intent = Intent { workbook: "wb", changeset: "cs1", attempt: "a1", record: &mut record };
        let ver = server_version(&c).await.unwrap();
        assert!(ver >= 90_600, "a version number: {ver}");
        let plain = WriteOptions { version: ver, marker: false, serializable: false, read_set: &[] };
        let (done, _) = write_back(&mut c, &target, &rows, rows_digest(&rows), &mut intent, &plain).await.unwrap();
        assert_eq!(done.updated, 1);
        assert!(!done.id.is_empty());
        assert_eq!(recorded.borrow().last(), Some(&done.id));
        assert_eq!(done.images[0].as_ref().map(|i| i[1].clone()), Some(s("closed")), "the row as the source holds it");
        // The same before-image again: the row moved, nothing is written.
        let again = write_back(&mut c, &target, &rows, rows_digest(&rows), &mut intent, &plain).await.unwrap_err();
        assert!(again.downcast_ref::<SourceMoved>().is_some(), "{again:#}");
        // Through the change-target interface: the commit's status, a preview that finds the
        // moved row, a compensating revert from the source's own images, and the digest check.
        let mut t = PostgresTarget::new(config.clone(), user.into(), Some(password.into()), link.clone(), types.clone(), false);
        assert_eq!(t.status(&done.id).await.unwrap(), CommitStatus::Committed);
        assert_eq!(t.describe().await.unwrap().columns.len(), 5);
        assert_eq!(t.preview(&rows).await.unwrap().moved, vec![0]);
        let held = super::super::targets::target_images(&rows, &done);
        // Without the marker table the change target writes nothing.
        c.batch_execute("DROP TABLE IF EXISTS alephgrid.applied").await.unwrap();
        let mut irev = Intent { workbook: "wb", changeset: "cs1:revert", attempt: "a1r", record: &mut |_x: &str| -> Result<()> { Ok(()) } };
        let refused = t.revert(&held, &mut irev).await.unwrap_err();
        assert!(refused.downcast_ref::<alephgrid_core::sources::SourceUnavailable>().is_some(), "{refused:#}");
        assert!(marker_problem(&c, "write user", &["INSERT", "SELECT"]).await.unwrap().is_some());
        c.batch_execute(MARKER_DDL).await.unwrap();
        assert_eq!(marker_problem(&c, "write user", &["INSERT", "SELECT"]).await.unwrap(), None);
        let back = t.revert(&held, &mut irev).await.unwrap();
        assert_eq!(back.updated, 1);
        assert!(back.marker);
        assert!(t.preview(&rows).await.unwrap().moved.is_empty());
        let mut i4 = Intent { workbook: "wb", changeset: "cs4", attempt: "a4", record: &mut |_x: &str| -> Result<()> { Ok(()) } };
        assert!(t.apply(&rows, Some("not the reviewed digest"), &mut i4).await.unwrap_err().downcast_ref::<SourceMoved>().is_some());
        let applied = t.apply(&rows, Some(&rows_digest(&rows)), &mut i4).await.unwrap();
        assert_eq!(applied.digest, rows_digest(&rows));
        // The marker refuses a second attempt for the same changeset.
        assert_eq!(t.applied("wb", "cs4").await.unwrap(), Some(applied.id.clone()));
        let twice = t.apply(&rows, None, &mut i4).await.unwrap_err();
        assert!(twice.downcast_ref::<alephgrid_core::sources::SourceUnavailable>().is_some(), "{twice:#}");
        // Rows the change only read: one that is not as the copy has it refuses the write; one
        // that is lets it through, here at SERIALIZABLE; a whole-table read counts the rows.
        let at8: Option<String> = c.query_one("SELECT created_at::text FROM public.alephgrid_test_orders WHERE id = 8", &[]).await.unwrap().get(0);
        let good = vec![s("8"), s("open"), s("12.00"), s("{\"a\": 1}"), at8];
        let mut stale = good.clone();
        stale[1] = s("closed");
        let undo7 = super::super::targets::inverse(&super::super::targets::target_images(&rows, &applied));
        let moved_read = ReadTable { target: target.clone(), table: "orders".into(), rows: vec![stale], total: None };
        let mut i5 = Intent { workbook: "wb", changeset: "cs5", attempt: "a5", record: &mut |_x: &str| -> Result<()> { Ok(()) } };
        let opts = WriteOptions { version: ver, marker: false, serializable: false, read_set: std::slice::from_ref(&moved_read) };
        let err = write_back(&mut c, &target, &undo7, rows_digest(&undo7), &mut i5, &opts).await.unwrap_err();
        assert!(err.downcast_ref::<SourceMoved>().is_some_and(|m| m.0.contains("relied on") && m.0.contains("id=8")), "{err:#}");
        let counted = ReadTable { rows: vec![good.clone()], total: Some(5), ..moved_read.clone() };
        let opts = WriteOptions { version: ver, marker: false, serializable: false, read_set: std::slice::from_ref(&counted) };
        let err = write_back(&mut c, &target, &undo7, rows_digest(&undo7), &mut i5, &opts).await.unwrap_err();
        assert!(err.downcast_ref::<SourceMoved>().is_some_and(|m| m.0.contains("where the workbook's copy has 5")), "{err:#}");
        let held_read = ReadTable { rows: vec![good], ..moved_read.clone() };
        let opts = WriteOptions { version: ver, marker: false, serializable: true, read_set: std::slice::from_ref(&held_read) };
        let (ok, checked) = write_back(&mut c, &target, &undo7, rows_digest(&undo7), &mut i5, &opts).await.unwrap();
        assert_eq!(ok.updated, 1);
        assert_eq!(checked[0]["held"], "serializable");
        c.batch_execute("DROP TABLE alephgrid.applied").await.unwrap();
        // A large change goes through the temporary table.
        let mut big = Vec::new();
        let page: Vec<(i64, String)> = c.query("SELECT id, created_at::text FROM public.alephgrid_test_orders WHERE id BETWEEN 100 AND 1100 ORDER BY id", &[]).await.unwrap().iter().map(|r| (r.get(0), r.get(1))).collect();
        for (id, at) in page {
            let b = vec![Some(id.to_string()), s("open"), Some(format!("{:.2}", id as f64 * 1.5)), s("{\"a\": 1}"), Some(at)];
            let mut a = b.clone();
            a[1] = s("held");
            big.push(RowChange { kind: RowKind::Update, before: b, after: a });
        }
        big.push(RowChange { kind: RowKind::Insert, before: vec![], after: vec![s("20000"), s("new"), None, None, None] });
        let big = WritebackRows { table: "orders".into(), columns: vec![], key: vec![0], rows: big };
        let mut intent3 = Intent { workbook: "wb", changeset: "cs3", attempt: "a3", record: &mut |_x: &str| -> Result<()> { Ok(()) } };
        let (done, _) = write_back(&mut c, &target, &big, rows_digest(&big), &mut intent3, &plain).await.unwrap();
        assert_eq!((done.updated, done.inserted, done.method.as_str()), (1001, 1, "temp_table"));
        assert!(done.images.last().unwrap().as_ref().unwrap()[4].is_some(), "the new row's default came back");
        c.batch_execute("DROP TABLE public.alephgrid_test_orders").await.unwrap();
    }
}
