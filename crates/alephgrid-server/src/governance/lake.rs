//! The access plane: reading lakehouse data (docs/TARGET_ARCHITECTURE.md §7, backlog E6).
//!
//! * **Connections** (`lake_connections` in the control database) belong to one space and are
//!   built from structured, allow-listed fields per kind, never raw URIs or option maps.
//!   Credentials are sealed with the `enc` key and never appear in replies, logs or SQL text
//!   shown to anyone. Kinds: `s3` (Parquet under a bucket prefix), `iceberg_rest` (an Iceberg
//!   REST catalog: S3 Tables, Glue, Lakekeeper, Polaris, Unity), `lance` (a Lance dataset).
//! * **The reader** (`alephgrid reader`) is a child process with its own in-memory DuckDB, the
//!   network, and the lakehouse extensions from the extension directory (signed by DuckDB;
//!   unsigned ones are refused). It gets one job on stdin: the source, the per-job secret and
//!   the query. Its DuckDB can reach only the connection's prefixes and the output directory
//!   (`allowed_directories` with external access off), and its configuration is locked before
//!   the query runs. The workbook engine itself never touches the network.
//! * **Every read is pinned**: an Iceberg snapshot id, a Lance version, or for S3 Parquet the
//!   exact files with their sizes and modification times. The pin (a SourceRef) is in the
//!   handle, the receipt and any table made from it.
//! * **Handles**: each result is an immutable Parquet file under `.handles/`, with its
//!   SourceRef. Bringing it into a workbook is a changeset (`ChangeOp::ImportFile`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::Store;

/// Rows a lake query may return into a handle.
pub const MAX_ROWS: u64 = 10_000_000;
/// Rows shown in a reply; the rest are in the handle.
pub const PREVIEW_ROWS: usize = 100;
/// How long a reader job may run.
pub const JOB_SECONDS: u64 = 600;

/// Structured settings of a connection (no secrets).
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LakeConfig {
    S3 {
        region: String,
        bucket: String,
        #[serde(default)]
        prefix: String,
        /// For S3-compatible stores (MinIO, R2); https, or http on loopback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        endpoint: Option<String>,
        /// `credential_chain` (instance role, IRSA, SSO, environment), `static`, or
        /// `on_behalf_of` (the person's own identity through `role_arn`, backlog E10).
        auth: String,
        /// With `on_behalf_of`: the IAM role whose trust policy names this server as issuer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role_arn: Option<String>,
    },
    IcebergRest {
        /// The catalog's REST endpoint; https, or http on loopback.
        uri: String,
        /// The warehouse (an S3 Tables bucket ARN, a Glue account id, a catalog name).
        warehouse: String,
        /// `rest` (default), `s3_tables` or `glue` (signed with AWS credentials).
        #[serde(default = "default_endpoint_type")]
        endpoint_type: String,
        #[serde(default)]
        region: String,
        /// `credential_chain`, `oauth2` (client id and secret) or `token`; table credentials are
        /// vended by the catalog where it supports it.
        auth: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        oauth2_server_uri: Option<String>,
    },
    Lance {
        /// `s3://bucket/path/dataset.lance` or a path the server can read.
        uri: String,
        #[serde(default)]
        region: String,
        auth: String,
    },
    /// A warehouse: queries run inside Athena (backlog E10.2, `governance/warehouse.rs`).
    Athena {
        region: String,
        #[serde(default = "default_workgroup")]
        workgroup: String,
        #[serde(default = "default_athena_catalog")]
        catalog: String,
        database: String,
        /// `s3://…` for results, unless the workgroup sets one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        output_location: Option<String>,
        /// `credential_chain` (the server's AWS environment keys), `static`, or
        /// `on_behalf_of` (the person's own identity through `role_arn`).
        auth: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role_arn: Option<String>,
    },
    /// A warehouse: queries run on a Databricks SQL warehouse.
    DatabricksSql {
        /// The workspace host, `adb-….azuredatabricks.net` or `….cloud.databricks.com`.
        host: String,
        warehouse_id: String,
        catalog: String,
        schema: String,
        /// `token` (a service principal or personal access token, sealed) or `on_behalf_of`
        /// (the person's own token from Databricks token federation).
        auth: String,
    },
    /// A Postgres database whose tables are linked into workbooks (docs/GOVERNED_SCALE_PLAN.md
    /// track E, `governance/postgres.rs`). The server reads them; the engine never connects.
    /// The read password is the sealed `secret.secret`; a separate write credential
    /// (`write_user` and its sealed password) is used only to write approved changesets back.
    Postgres {
        /// A host name or IP address (no scheme, port or path).
        host: String,
        #[serde(default = "default_pg_port")]
        port: u16,
        database: String,
        /// The read credential's user; give it SELECT only.
        user: String,
        /// `verify-full` (TLS, certificate and host name checked; the default) or `disable`
        /// (plain, only with `--allow-private-lake-endpoints`).
        #[serde(default = "default_sslmode")]
        sslmode: String,
        /// A PEM certificate authority to trust instead of the system's (a managed service's CA).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ca_cert: Option<String>,
        /// The write credential's user (its password is sealed apart from the read one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        write_user: Option<String>,
    },
    /// A Snowflake account whose tables are linked into workbooks, read and written through
    /// the SQL API (`governance/snowflake.rs`). The read credential is sealed in `secret`; a
    /// write credential (`write_user`, sealed apart) is used only to write approved changesets.
    Snowflake {
        /// The account identifier: `orgname-account` or a locator (`xy12345.us-east-2.aws`).
        /// The host is always `<account>.snowflakecomputing.com`.
        account: String,
        warehouse: String,
        database: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<String>,
        /// The read user (with `key_pair` or `pat`).
        #[serde(default)]
        user: String,
        /// `key_pair` (a sealed PKCS#8 private key), `pat` (a sealed programmatic access
        /// token) or `on_behalf_of` (the person's own identity, through an External OAuth
        /// integration that trusts this server's workload identity tokens).
        auth: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        write_user: Option<String>,
        /// `key_pair` (default) or `pat`, for the write credential.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        write_auth: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        write_role: Option<String>,
    },
    /// A BigQuery project whose tables are linked into workbooks (`governance/bigquery.rs`).
    #[serde(rename = "bigquery")]
    BigQuery {
        project: String,
        /// Where jobs run: `US`, `EU` or a region.
        #[serde(default = "default_bq_location")]
        location: String,
        /// `service_account` (a sealed JSON key) or `on_behalf_of` (the person's own identity
        /// through workload identity federation).
        auth: String,
        /// With `on_behalf_of`: the provider,
        /// `//iam.googleapis.com/projects/N/locations/global/workloadIdentityPools/P/providers/Q`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        workload_identity_provider: Option<String>,
        /// With `on_behalf_of`, optional: a service account the federated identity acts as.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        impersonate: Option<String>,
    },
    /// A Salesforce org whose objects are linked into workbooks (`governance/salesforce.rs`).
    Salesforce {
        /// The org's My Domain host (`acme.my.salesforce.com`); every request goes there.
        instance: String,
        #[serde(default = "default_sf_version")]
        api_version: String,
        /// `jwt_bearer` (a connected app's consumer key and private key, as `user`) or
        /// `client_credentials` (its consumer key and secret).
        auth: String,
        /// Where tokens come from: `login.salesforce.com`, `test.salesforce.com` or the
        /// instance (the default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        login_host: Option<String>,
        /// The read user's username (with `jwt_bearer`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        user: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        write_user: Option<String>,
    },
    /// One Google Sheets spreadsheet whose cell ranges are linked as tables
    /// (`governance/sheets.rs`).
    GoogleSheets {
        spreadsheet_id: String,
        /// `oauth` (a Google account, through the server's OAuth client; the refresh token is
        /// sealed) or `service_account` (a sealed JSON key; share the spreadsheet with it).
        auth: String,
    },
    /// One Excel workbook in OneDrive or SharePoint, through Microsoft Graph
    /// (`governance/sheets.rs`).
    ExcelOnline {
        /// `me` (the signed-in account's OneDrive) or a drive id.
        #[serde(default = "default_drive")]
        drive: String,
        item_id: String,
        /// `oauth` (a Microsoft account through the server's app; the refresh token is sealed).
        auth: String,
    },
}

fn default_bq_location() -> String {
    "US".into()
}

fn default_sf_version() -> String {
    "62.0".into()
}

fn default_drive() -> String {
    "me".into()
}

fn default_pg_port() -> u16 {
    5432
}

fn default_sslmode() -> String {
    "verify-full".into()
}

fn default_workgroup() -> String {
    "primary".into()
}

fn default_athena_catalog() -> String {
    "AwsDataCatalog".into()
}

impl LakeConfig {
    /// Whether queries run inside a warehouse engine rather than the reader.
    pub fn is_warehouse(&self) -> bool {
        matches!(self, LakeConfig::Athena { .. } | LakeConfig::DatabricksSql { .. })
    }

    /// A Postgres connection (track E's first kind).
    pub fn is_postgres(&self) -> bool {
        matches!(self, LakeConfig::Postgres { .. })
    }

    /// Whether tables of this connection are linked into workbooks (read by the server and
    /// written back through a change target): Postgres, Snowflake, BigQuery, Salesforce,
    /// Google Sheets, Excel online.
    pub fn is_linked(&self) -> bool {
        matches!(self, LakeConfig::Postgres { .. } | LakeConfig::Snowflake { .. } | LakeConfig::BigQuery { .. } | LakeConfig::Salesforce { .. } | LakeConfig::GoogleSheets { .. } | LakeConfig::ExcelOnline { .. })
    }

    /// The kind's name (`postgres`, `snowflake`, …).
    pub fn kind(&self) -> String {
        serde_json::to_value(self).ok().and_then(|v| v["kind"].as_str().map(str::to_string)).unwrap_or_default()
    }

    /// Whether the write credential has a user name of its own in the settings.
    pub fn has_write_user(&self) -> bool {
        matches!(self, LakeConfig::Postgres { .. } | LakeConfig::Snowflake { .. }) || matches!(self, LakeConfig::Salesforce { auth, .. } if auth == "jwt_bearer")
    }

    /// The same settings with another write user (for kinds that have one).
    pub fn with_write_user(&self, user: Option<&str>) -> Result<LakeConfig> {
        let mut c = self.clone();
        match &mut c {
            LakeConfig::Postgres { write_user, .. } | LakeConfig::Snowflake { write_user, .. } | LakeConfig::Salesforce { write_user, .. } => *write_user = user.map(str::to_string),
            _ if user.is_some() => bail!(crate::auth::bad_request("this kind of connection has no write user; give only the write credential")),
            _ => {}
        }
        Ok(c)
    }
}

fn default_endpoint_type() -> String {
    "rest".into()
}

/// The sealed part of a connection.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LakeSecret {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// A connection as listed (never its secret).
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct LakeConnection {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub config: LakeConfig,
    pub has_secret: bool,
    /// A Postgres write credential is set (it is never shown, and used only to write
    /// approved changesets back).
    #[serde(default)]
    pub has_write_credential: bool,
    pub created_by: String,
    #[ts(type = "number")]
    pub created_at: u64,
}

pub const SEAL_PURPOSE: &str = "alephgrid lake connection secret";
/// The seal of a Postgres write credential: a purpose of its own, so a read secret can never
/// be opened as a write one or the other way round.
pub const WRITE_SEAL_PURPOSE: &str = "alephgrid postgres write credential";

fn ident_ok(s: &str, what: &str, extra: &str) -> Result<()> {
    if s.is_empty() || s.len() > 512 || !s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c) || extra.contains(c)) {
        bail!(crate::auth::bad_request(format!("{what} {s:?} has characters that are not allowed")));
    }
    Ok(())
}

fn url_ok(u: &str, what: &str) -> Result<()> {
    let rest = if let Some(r) = u.strip_prefix("https://") {
        r
    } else if let Some(r) = u.strip_prefix("http://") {
        let host = r.split(['/', ':']).next().unwrap_or("");
        if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            bail!(crate::auth::bad_request(format!("{what} must use https (http only on this machine)")));
        }
        r
    } else {
        bail!(crate::auth::bad_request(format!("{what} must be an https URL")));
    };
    if rest.is_empty() || rest.contains(['\'', '"', ' ', '\\']) || rest.len() > 1024 {
        bail!(crate::auth::bad_request(format!("{what} is not a plain URL")));
    }
    Ok(())
}

/// Whether lake connections may name hosts on private networks or this machine (MinIO, an
/// internal catalog): off unless the operator starts the server with
/// `--allow-private-lake-endpoints`.
pub static ALLOW_PRIVATE_ENDPOINTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The URLs of a connection the reader will connect to.
fn endpoints(config: &LakeConfig) -> Vec<(&'static str, &str)> {
    match config {
        LakeConfig::S3 { endpoint, .. } => endpoint.iter().map(|e| ("endpoint", e.as_str())).collect(),
        LakeConfig::IcebergRest { uri, oauth2_server_uri, .. } => std::iter::once(("uri", uri.as_str())).chain(oauth2_server_uri.iter().map(|o| ("oauth2_server_uri", o.as_str()))).collect(),
        _ => Vec::new(),
    }
}

/// Refuse a connection whose endpoints reach this machine, a private network, link-local
/// addresses (cloud metadata services) or plain http, unless the operator allowed private
/// endpoints. Every address a host name resolves to is checked, at creation and before each
/// reader job. The reader resolves names again itself, so this does not stop DNS rebinding;
/// run the server with egress rules when space managers are not trusted with the network.
pub fn check_network(config: &LakeConfig) -> Result<()> {
    if ALLOW_PRIVATE_ENDPOINTS.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    for (what, url) in endpoints(config) {
        let rest = url.strip_prefix("https://").ok_or_else(|| crate::auth::bad_request(format!("{what} must use https; http endpoints need --allow-private-lake-endpoints")))?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.contains('@') || authority.is_empty() {
            bail!(crate::auth::bad_request(format!("{what} has no plain host")));
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(v6) => {
                let (h, after) = v6.split_once(']').ok_or_else(|| crate::auth::bad_request(format!("{what} has a malformed host")))?;
                (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(443u16))
            }
            None => match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), p.parse().map_err(|_| crate::auth::bad_request(format!("{what} has a malformed port")))?),
                None => (authority.to_string(), 443),
            },
        };
        check_host(what, &host, port)?;
    }
    if let LakeConfig::Postgres { host, port, sslmode, .. } = config {
        if sslmode == "disable" {
            bail!(crate::auth::bad_request("a Postgres connection without TLS (sslmode disable) needs --allow-private-lake-endpoints"));
        }
        check_host("host", host, *port)?;
    }
    // Linked sources over HTTPS: hosts derived from the settings and fixed suffixes only.
    for host in super::connectors::hosts(config) {
        check_host("host", &host, 443)?;
    }
    Ok(())
}

/// Refuse a host that resolves to a private, loopback or link-local address (every address
/// it resolves to is checked).
fn check_host(what: &str, host: &str, port: u16) -> Result<()> {
    let addrs: Vec<std::net::IpAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => std::net::ToSocketAddrs::to_socket_addrs(&(host, port)).map_err(|e| crate::auth::bad_request(format!("{what} host {host} does not resolve: {e}")))?.map(|a| a.ip()).collect(),
    };
    if addrs.is_empty() {
        bail!(crate::auth::bad_request(format!("{what} host {host} does not resolve")));
    }
    if let Some(bad) = addrs.iter().find(|ip| crate::auth::oauth::forbidden_ip(**ip)) {
        bail!(crate::auth::bad_request(format!("{what} host {host} is a private, loopback or link-local address ({bad}); an operator allows these with --allow-private-lake-endpoints")));
    }
    Ok(())
}

impl LakeConfig {
    /// Refuse anything outside the allow-listed shapes.
    pub fn validate(&self) -> Result<()> {
        let auth_ok = |a: &str, allowed: &[&str]| -> Result<()> {
            if !allowed.contains(&a) {
                bail!(crate::auth::bad_request(format!("auth is one of {}", allowed.join(", "))));
            }
            Ok(())
        };
        match self {
            LakeConfig::S3 { region, bucket, prefix, endpoint, auth, role_arn } => {
                if auth == "on_behalf_of" {
                    let arn = role_arn.as_deref().unwrap_or("");
                    if !arn.starts_with("arn:aws:iam::") || arn.contains(['\'', '"', ' ']) {
                        bail!(crate::auth::bad_request("on_behalf_of needs role_arn (arn:aws:iam::…:role/…)"));
                    }
                }
                ident_ok(region, "region", "")?;
                ident_ok(bucket, "bucket", "")?;
                if !prefix.is_empty() {
                    ident_ok(prefix, "prefix", "/=*")?;
                }
                if let Some(e) = endpoint {
                    url_ok(e, "endpoint")?;
                }
                auth_ok(auth, &["credential_chain", "static", "on_behalf_of"])
            }
            LakeConfig::IcebergRest { uri, warehouse, endpoint_type, region, auth, oauth2_server_uri } => {
                url_ok(uri, "uri")?;
                ident_ok(warehouse, "warehouse", ":/")?;
                if !region.is_empty() {
                    ident_ok(region, "region", "")?;
                }
                if !matches!(endpoint_type.as_str(), "rest" | "s3_tables" | "glue") {
                    bail!(crate::auth::bad_request("endpoint_type is rest, s3_tables or glue"));
                }
                if let Some(o) = oauth2_server_uri {
                    url_ok(o, "oauth2_server_uri")?;
                }
                auth_ok(auth, &["credential_chain", "oauth2", "token"])
            }
            LakeConfig::Lance { uri, region, auth } => {
                if !(uri.starts_with("s3://") || uri.starts_with('/')) || uri.contains(['\'', '"', ' ', '\\']) {
                    bail!(crate::auth::bad_request("a Lance uri is s3://bucket/path or an absolute path"));
                }
                if !region.is_empty() {
                    ident_ok(region, "region", "")?;
                }
                auth_ok(auth, &["credential_chain", "static"])
            }
            LakeConfig::Athena { region, workgroup, catalog, database, output_location, auth, role_arn } => {
                ident_ok(region, "region", "")?;
                ident_ok(workgroup, "workgroup", "")?;
                ident_ok(catalog, "catalog", "")?;
                ident_ok(database, "database", "")?;
                if let Some(o) = output_location {
                    if !o.starts_with("s3://") || o.contains(['\'', '"', ' ', '\\']) {
                        bail!(crate::auth::bad_request("output_location is an s3:// URL"));
                    }
                }
                if auth == "on_behalf_of" && !role_arn.as_deref().unwrap_or("").starts_with("arn:aws:iam::") {
                    bail!(crate::auth::bad_request("on_behalf_of needs role_arn (arn:aws:iam::…:role/…)"));
                }
                auth_ok(auth, &["credential_chain", "static", "on_behalf_of"])
            }
            LakeConfig::DatabricksSql { host, warehouse_id, catalog, schema, auth } => {
                let h = host.to_ascii_lowercase();
                if !(h.ends_with(".cloud.databricks.com") || h.ends_with(".azuredatabricks.net") || h.ends_with(".gcp.databricks.com")) || !h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
                    bail!(crate::auth::bad_request("host is a Databricks workspace host name (….cloud.databricks.com, ….azuredatabricks.net or ….gcp.databricks.com)"));
                }
                ident_ok(warehouse_id, "warehouse_id", "")?;
                ident_ok(catalog, "catalog", "")?;
                ident_ok(schema, "schema", "")?;
                auth_ok(auth, &["token", "on_behalf_of"])
            }
            LakeConfig::Postgres { host, port, database, user, sslmode, ca_cert, write_user } => {
                pg_host_ok(host)?;
                if *port == 0 {
                    bail!(crate::auth::bad_request("port is 1 to 65535"));
                }
                pg_name_ok(database, "database")?;
                pg_name_ok(user, "user")?;
                if let Some(w) = write_user {
                    pg_name_ok(w, "write_user")?;
                }
                if !matches!(sslmode.as_str(), "verify-full" | "disable") {
                    bail!(crate::auth::bad_request("sslmode is verify-full (TLS with the certificate checked) or disable"));
                }
                if let Some(pem) = ca_cert {
                    if pem.len() > 64 * 1024 || !pem.contains("-----BEGIN CERTIFICATE-----") {
                        bail!(crate::auth::bad_request("ca_cert is one or more PEM certificates (-----BEGIN CERTIFICATE-----)"));
                    }
                }
                Ok(())
            }
            // Snowflake, BigQuery, Salesforce, Google Sheets, Excel online.
            other => super::connectors::validate(other),
        }
    }
}

/// A Postgres host: a DNS name or an IP address, nothing else (no scheme, user, port or path).
fn pg_host_ok(host: &str) -> Result<()> {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    let ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-'));
    if !ok {
        bail!(crate::auth::bad_request(format!("host {host:?} is not a host name or IP address (give the scheme, port and database in their own fields)")));
    }
    Ok(())
}

/// A Postgres database or role name as a structured field: 1 to 63 plain characters.
fn pg_name_ok(s: &str, what: &str) -> Result<()> {
    if s.is_empty() || s.len() > 63 || !s.chars().all(|c| c.is_ascii_alphanumeric() || "_-.$".contains(c)) {
        bail!(crate::auth::bad_request(format!("{what} {s:?} must be 1 to 63 letters, digits, _, -, . or $")));
    }
    Ok(())
}

// ------------------------------------------------------------------ registry

pub fn create(store: &Store, space: &str, name: &str, config: &LakeConfig, secret: Option<&LakeSecret>, by: &str) -> Result<LakeConnection> {
    create_with(store, space, name, config, secret, None, by)
}

/// [`create`] with a Postgres write credential (its password, sealed apart from the read one).
pub fn create_with(store: &Store, space: &str, name: &str, config: &LakeConfig, secret: Option<&LakeSecret>, write: Option<&LakeSecret>, by: &str) -> Result<LakeConnection> {
    config.validate()?;
    check_network(config)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        bail!(crate::auth::bad_request("name the connection (1 to 100 characters)"));
    }
    if write.is_some() && !config.is_linked() {
        bail!(crate::auth::bad_request("only connections whose tables are linked into workbooks take a write credential"));
    }
    if write.is_some() && config.has_write_user() && !matches!(config, LakeConfig::Postgres { write_user: Some(_), .. } | LakeConfig::Snowflake { write_user: Some(_), .. } | LakeConfig::Salesforce { write_user: Some(_), .. }) {
        bail!(crate::auth::bad_request("a write credential needs write_user"));
    }
    let id = crate::auth::random_id();
    let sealed = secret.map(|s| store.seal(SEAL_PURPOSE, serde_json::to_string(s)?.as_bytes())).transpose()?;
    let sealed_write = write.map(|s| store.seal(WRITE_SEAL_PURPOSE, serde_json::to_string(s)?.as_bytes())).transpose()?;
    let kind = serde_json::to_value(config)?["kind"].as_str().unwrap_or("").to_string();
    store.txn(|c| {
        c.execute(
            "INSERT INTO lake_connections (id, space_id, kind, name, config, secret, created_by, created_at, revoked_at, write_secret) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)",
            params![id, space, kind, name, serde_json::to_string(config)?, sealed, by, crate::auth::now_ms() as i64, sealed_write],
        )?;
        Ok(())
    })?;
    get(store, &id)?.ok_or_else(|| anyhow!("connection vanished"))
}

/// Set, replace (`Some`) or remove (`None`) a linked connection's write credential. Kinds
/// with a write user (Postgres, Snowflake, Salesforce with the JWT bearer flow) take the user
/// and its secret together; the others take the secret alone (a service account key, or a
/// refresh token from a consent).
pub fn set_write_credential(store: &Store, id: &str, user: Option<&str>, write: Option<&LakeSecret>) -> Result<LakeConnection> {
    let conn = get(store, id)?.ok_or_else(|| crate::auth::not_found("connection not found"))?;
    if !conn.config.is_linked() {
        bail!(crate::auth::bad_request("only connections whose tables are linked into workbooks have a write credential"));
    }
    let config = if conn.config.has_write_user() { conn.config.with_write_user(user)? } else { conn.config.with_write_user(None)? };
    if !conn.config.has_write_user() && user.is_some() {
        bail!(crate::auth::bad_request("this kind of connection has no write user; give only the write credential"));
    }
    config.validate()?;
    let sealed = match (conn.config.has_write_user(), user, write) {
        (true, Some(_), Some(s)) | (false, None, Some(s)) => Some(store.seal(WRITE_SEAL_PURPOSE, serde_json::to_string(s)?.as_bytes())?),
        (true, None, _) | (false, None, None) => None,
        (true, Some(_), None) => bail!(crate::auth::bad_request("give the write user's credential")),
        (false, Some(_), _) => unreachable!("refused above"),
    };
    store.txn(|c| {
        c.execute("UPDATE lake_connections SET config = ?, write_secret = ? WHERE id = ? AND revoked_at IS NULL", params![serde_json::to_string(&config)?, sealed, id])?;
        Ok(())
    })?;
    get(store, id)?.ok_or_else(|| anyhow!("connection vanished"))
}

/// Seal `secret` as a connection's read credential (`write` false) or write credential: what a
/// finished OAuth consent, or a rotated refresh token, leaves.
pub fn set_sealed(store: &Store, id: &str, write: bool, secret: &LakeSecret) -> Result<()> {
    let (purpose, column) = if write { (WRITE_SEAL_PURPOSE, "write_secret") } else { (SEAL_PURPOSE, "secret") };
    let sealed = store.seal(purpose, serde_json::to_string(secret)?.as_bytes())?;
    store.txn(|c| {
        let n = c.execute(&format!("UPDATE lake_connections SET {column} = ? WHERE id = ? AND revoked_at IS NULL"), params![sealed, id])?;
        if n != 1 {
            bail!(crate::auth::not_found("connection not found"));
        }
        Ok(())
    })
}

/// The sealed write credential of a linked connection, opened for one write-back. Only the
/// apply path (and its reconciler) calls this.
pub fn write_secret(store: &Store, id: &str) -> Result<Option<LakeSecret>> {
    let sealed: Option<String> = store.txn(|c| Ok(c.query_row("SELECT write_secret FROM lake_connections WHERE id = ? AND revoked_at IS NULL", params![id], |r| r.get(0)).optional()?.flatten()))?;
    match sealed {
        None => Ok(None),
        Some(s) => Ok(Some(serde_json::from_slice(&store.unseal(WRITE_SEAL_PURPOSE, &s)?)?)),
    }
}

fn row(r: &duckdb::Row) -> duckdb::Result<LakeConnection> {
    let config: String = r.get(3)?;
    Ok(LakeConnection {
        id: r.get(0)?,
        space_id: r.get(1)?,
        name: r.get(2)?,
        config: serde_json::from_str(&config).map_err(|e| duckdb::Error::FromSqlConversionFailure(3, duckdb::types::Type::Text, Box::new(e)))?,
        has_secret: r.get::<_, Option<String>>(4)?.is_some(),
        created_by: r.get(5)?,
        created_at: r.get::<_, i64>(6)? as u64,
        has_write_credential: r.get::<_, Option<String>>(7)?.is_some(),
    })
}

const COLS: &str = "id, space_id, name, config, secret, created_by, created_at, write_secret";

pub fn get(store: &Store, id: &str) -> Result<Option<LakeConnection>> {
    store.txn(|c| Ok(c.query_row(&format!("SELECT {COLS} FROM lake_connections WHERE id = ? AND revoked_at IS NULL"), params![id], row).optional()?))
}

pub fn list(store: &Store, space: &str) -> Result<Vec<LakeConnection>> {
    store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT {COLS} FROM lake_connections WHERE space_id = ? AND revoked_at IS NULL ORDER BY name"))?;
        let r = s.query_map(params![space], row)?;
        Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

pub fn revoke(store: &Store, id: &str) -> Result<bool> {
    store.txn(|c| Ok(c.execute("UPDATE lake_connections SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL", params![crate::auth::now_ms() as i64, id])? > 0))
}

/// The sealed credentials of a connection, opened for one reader job.
pub fn secret(store: &Store, id: &str) -> Result<Option<LakeSecret>> {
    secret_of(store, id)
}

fn secret_of(store: &Store, id: &str) -> Result<Option<LakeSecret>> {
    let sealed: Option<String> = store.txn(|c| Ok(c.query_row("SELECT secret FROM lake_connections WHERE id = ?", params![id], |r| r.get(0)).optional()?.flatten()))?;
    match sealed {
        None => Ok(None),
        Some(s) => Ok(Some(serde_json::from_slice(&store.unseal(SEAL_PURPOSE, &s)?)?)),
    }
}

// --------------------------------------------------------------- reader jobs

/// What the reader is asked to do (sent on its stdin; it holds the job's secret, so it never
/// goes into arguments, the environment or logs).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReaderJob {
    pub jti: String,
    pub config: LakeConfig,
    #[serde(default)]
    pub secret: Option<LakeSecret>,
    /// `list` (namespaces and tables), `pin` (resolve the current snapshot), `query`.
    pub action: String,
    /// The Iceberg table (`namespace.table`) or the S3 sub-path/glob, for pin and query.
    #[serde(default)]
    pub source: Option<String>,
    /// Reuse this pin instead of resolving the current one.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// A read-only query over the view `src` (already checked by the server's SQL policy).
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub out: Option<PathBuf>,
    #[serde(default)]
    pub extension_dir: Option<PathBuf>,
    #[serde(default)]
    pub limit: u64,
    /// Columns an agent's read sees masked (lake labels, `lakelabels.rs`).
    #[serde(default)]
    pub masks: Vec<super::lakelabels::LakeMask>,
    /// The key hash masks use (set with `masks`).
    #[serde(default)]
    pub mask_key: Option<String>,
}

/// What the reader answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReaderReply {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// The pin: an Iceberg snapshot id, a Lance version, or the SHA-256 of the S3 file list.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// For S3: the pinned file list (path, size, modified), so a replay reads the same files.
    #[serde(default)]
    pub files: Option<Vec<Value>>,
    #[serde(default)]
    pub rows: u64,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub listing: Option<Value>,
}

fn sql_lit(s: &str) -> String {
    alephgrid_core::sql::lit(s)
}

/// The DuckDB statements that make the job's secret (temporary: in memory only).
fn secret_sql(config: &LakeConfig, secret: Option<&LakeSecret>) -> Vec<String> {
    let mut out = Vec::new();
    let s3 = |region: &str, auth: &str, endpoint: Option<&String>| -> String {
        let mut parts = vec!["TYPE s3".to_string()];
        if auth == "credential_chain" {
            parts.push("PROVIDER credential_chain".into());
        } else if let Some(sec) = secret {
            if let Some(k) = &sec.key_id {
                parts.push(format!("KEY_ID {}", sql_lit(k)));
            }
            if let Some(k) = &sec.secret {
                parts.push(format!("SECRET {}", sql_lit(k)));
            }
            if let Some(k) = &sec.session_token {
                parts.push(format!("SESSION_TOKEN {}", sql_lit(k)));
            }
        }
        if !region.is_empty() {
            parts.push(format!("REGION {}", sql_lit(region)));
        }
        if let Some(e) = endpoint {
            let host = e.trim_start_matches("https://").trim_start_matches("http://");
            parts.push(format!("ENDPOINT {}", sql_lit(host)));
            parts.push(format!("USE_SSL {}", e.starts_with("https://")));
            parts.push("URL_STYLE 'path'".into());
        }
        format!("CREATE TEMPORARY SECRET lake_s3 ({})", parts.join(", "))
    };
    match config {
        LakeConfig::S3 { region, auth, endpoint, .. } => out.push(s3(region, auth, endpoint.as_ref())),
        LakeConfig::Lance { region, auth, .. } => out.push(s3(region, auth, None)),
        LakeConfig::IcebergRest { region, auth, oauth2_server_uri, endpoint_type, .. } => {
            if auth == "credential_chain" || endpoint_type != "rest" {
                out.push(s3(region, "credential_chain", None));
            }
            match (auth.as_str(), secret) {
                ("oauth2", Some(s)) => {
                    let mut parts = vec!["TYPE iceberg".to_string()];
                    if let Some(c) = &s.client_id {
                        parts.push(format!("CLIENT_ID {}", sql_lit(c)));
                    }
                    if let Some(c) = &s.client_secret {
                        parts.push(format!("CLIENT_SECRET {}", sql_lit(c)));
                    }
                    if let Some(u) = oauth2_server_uri {
                        parts.push(format!("OAUTH2_SERVER_URI {}", sql_lit(u)));
                    }
                    out.push(format!("CREATE TEMPORARY SECRET lake_catalog ({})", parts.join(", ")));
                }
                ("token", Some(s)) => {
                    if let Some(t) = &s.token {
                        out.push(format!("CREATE TEMPORARY SECRET lake_catalog (TYPE iceberg, TOKEN {})", sql_lit(t)));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    out
}

/// The prefixes the reader's DuckDB may reach for this connection.
fn allowed_prefixes(config: &LakeConfig, out_dir: Option<&Path>) -> Vec<String> {
    let mut v: Vec<String> = out_dir.map(|d| d.to_string_lossy().to_string()).into_iter().collect();
    match config {
        LakeConfig::S3 { bucket, prefix, endpoint, .. } => {
            v.push(format!("s3://{bucket}/{prefix}"));
            if let Some(e) = endpoint {
                v.push(e.clone());
            }
        }
        LakeConfig::IcebergRest { uri, oauth2_server_uri, .. } => {
            v.push(uri.clone());
            v.extend(oauth2_server_uri.clone());
            // Vended table locations: the catalog decides; s3:// is reachable only with the
            // credentials it vends for that table.
            v.push("s3://".into());
        }
        LakeConfig::Lance { uri, .. } => v.push(uri.clone()),
        _ => {}
    }
    v
}

/// Run one job inside the reader process (`alephgrid reader`).
pub fn run_reader_job(job: &ReaderJob) -> ReaderReply {
    match reader_inner(job) {
        Ok(r) => r,
        Err(e) => ReaderReply { ok: false, error: Some(format!("{e:#}")), snapshot: None, files: None, rows: 0, columns: vec![], listing: None },
    }
}

fn reader_inner(job: &ReaderJob) -> Result<ReaderReply> {
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch("SET autoinstall_known_extensions = false; SET autoload_known_extensions = false; SET allow_community_extensions = false; SET allow_unsigned_extensions = false;")?;
    if let Some(d) = &job.extension_dir {
        conn.execute_batch(&format!("SET extension_directory = {};", sql_lit(&d.to_string_lossy())))?;
    }
    let needs: &[&str] = match job.config {
        LakeConfig::S3 { .. } => &["httpfs", "aws"],
        LakeConfig::IcebergRest { .. } => &["httpfs", "aws", "avro", "iceberg"],
        LakeConfig::Lance { .. } => &["httpfs", "aws", "lance"],
        LakeConfig::Athena { .. } | LakeConfig::DatabricksSql { .. } => bail!("warehouse connections run in the warehouse, not the reader"),
        _ => bail!("linked connections (Postgres, Snowflake, BigQuery, Salesforce, Google Sheets, Excel online) are read by the server, not the reader"),
    };
    for ext in needs {
        conn.execute_batch(&format!("LOAD {ext};")).with_context(|| format!("the {ext} extension is not installed: run `alephgrid extensions install`"))?;
    }
    for s in secret_sql(&job.config, job.secret.as_ref()) {
        conn.execute_batch(&s)?;
    }
    if let LakeConfig::IcebergRest { uri, warehouse, endpoint_type, .. } = &job.config {
        let mut opts = vec!["TYPE iceberg".to_string()];
        match endpoint_type.as_str() {
            "s3_tables" => opts.push("ENDPOINT_TYPE s3_tables".into()),
            "glue" => opts.push("ENDPOINT_TYPE glue".into()),
            _ => opts.push(format!("ENDPOINT {}", sql_lit(uri))),
        }
        if job.secret.is_some() {
            opts.push("SECRET lake_catalog".into());
        }
        conn.execute_batch(&format!("ATTACH {} AS lake ({});", sql_lit(warehouse), opts.join(", ")))?;
    }
    // Egress allow-list and no more configuration changes from here on.
    let allowed: Vec<String> = allowed_prefixes(&job.config, job.out.as_deref().and_then(Path::parent)).iter().map(|p| sql_lit(p)).collect();
    conn.execute_batch(&format!("SET allowed_directories = [{}]; SET enable_external_access = false; SET lock_configuration = true;", allowed.join(", ")))?;

    let mut reply = ReaderReply { ok: true, error: None, snapshot: None, files: None, rows: 0, columns: vec![], listing: None };
    if job.action == "publish" || job.action == "promote" {
        // Lake writes (E9): only Iceberg catalogs; `source` is the target `namespace.table`.
        if !matches!(job.config, LakeConfig::IcebergRest { .. }) {
            bail!("publishing needs an Iceberg catalog connection");
        }
        let target = job.source.clone().unwrap_or_default();
        let (ns, table) = target.rsplit_once('.').ok_or_else(|| anyhow!("name the target as namespace.table"))?;
        ident_ok(ns, "namespace", ".")?;
        ident_ok(table, "table", "")?;
        let qualified = format!("lake.{}.{}", alephgrid_core::sql::ident(ns), alephgrid_core::sql::ident(table));
        let from = if job.action == "publish" {
            let file = job.out.clone().ok_or_else(|| anyhow!("no file to publish"))?;
            format!("SELECT * FROM read_parquet({})", sql_lit(&file.to_string_lossy()))
        } else {
            // Promote: the staged table at its pinned snapshot.
            let staged = job.sql.clone().ok_or_else(|| anyhow!("no staged table"))?;
            let (sns, st) = staged.rsplit_once('.').ok_or_else(|| anyhow!("staged table as namespace.table"))?;
            ident_ok(sns, "namespace", ".")?;
            ident_ok(st, "table", "")?;
            let snap = job.snapshot.clone().filter(|s| s.chars().all(|c| c.is_ascii_digit())).ok_or_else(|| anyhow!("promote needs the staged snapshot"))?;
            format!("SELECT * FROM lake.{}.{} AT (VERSION => {snap})", alephgrid_core::sql::ident(sns), alephgrid_core::sql::ident(st))
        };
        conn.execute_batch(&format!("CREATE TABLE {qualified} AS {from};")).context("writing the table to the catalog")?;
        reply.snapshot = Some(conn.query_row(&format!("SELECT CAST(snapshot_id AS VARCHAR) FROM iceberg_snapshots({qualified}) ORDER BY timestamp_ms DESC LIMIT 1"), [], |r| r.get::<_, String>(0))?);
        reply.rows = conn.query_row(&format!("SELECT count(*) FROM {qualified}"), [], |r| r.get::<_, i64>(0))? as u64;
        return Ok(reply);
    }
    if job.action == "list" {
        let listing = match &job.config {
            LakeConfig::IcebergRest { .. } => {
                let mut s = conn.prepare("SELECT schema_name, table_name FROM duckdb_tables() WHERE database_name = 'lake' ORDER BY 1, 2 LIMIT 1000")?;
                let r = s.query_map([], |r| Ok(json!({ "namespace": r.get::<_, String>(0)?, "table": r.get::<_, String>(1)? })))?;
                json!(r.collect::<duckdb::Result<Vec<_>>>()?)
            }
            LakeConfig::S3 { bucket, prefix, .. } => {
                let glob = format!("s3://{bucket}/{prefix}**/*.parquet");
                let mut s = conn.prepare(&format!("SELECT file FROM glob({}) LIMIT 1000", sql_lit(&glob)))?;
                let r = s.query_map([], |r| r.get::<_, String>(0))?;
                json!(r.collect::<duckdb::Result<Vec<_>>>()?)
            }
            LakeConfig::Lance { uri, .. } => json!([uri]),
            _ => unreachable!("refused above"),
        };
        reply.listing = Some(listing);
        return Ok(reply);
    }
    // Pin the source and define `src` over exactly that version.
    let source = job.source.clone().unwrap_or_default();
    let src_sql = match &job.config {
        LakeConfig::IcebergRest { .. } => {
            let (ns, table) = source.rsplit_once('.').ok_or_else(|| anyhow!("name the table as namespace.table"))?;
            ident_ok(ns, "namespace", ".")?;
            ident_ok(table, "table", "")?;
            let qualified = format!("lake.{}.{}", alephgrid_core::sql::ident(ns), alephgrid_core::sql::ident(table));
            let snap = match &job.snapshot {
                Some(s) => s.clone(),
                None => conn
                    .query_row(&format!("SELECT CAST(snapshot_id AS VARCHAR) FROM iceberg_snapshots({qualified}) ORDER BY timestamp_ms DESC LIMIT 1"), [], |r| r.get::<_, String>(0))
                    .context("reading the table's current snapshot")?,
            };
            if !snap.chars().all(|c| c.is_ascii_digit()) {
                bail!("a snapshot id is a number");
            }
            reply.snapshot = Some(snap.clone());
            format!("SELECT * FROM {qualified} AT (VERSION => {snap})")
        }
        LakeConfig::S3 { bucket, prefix, .. } => {
            let sub = if source.is_empty() { "**/*.parquet".to_string() } else { source.clone() };
            ident_ok(&sub, "path", "/*=")?;
            let glob = format!("s3://{bucket}/{prefix}{sub}");
            let mut s = conn.prepare(&format!("SELECT filename, size, CAST(last_modified AS VARCHAR) FROM read_blob({}) ORDER BY filename LIMIT 10000", sql_lit(&glob)))?;
            let files: Vec<(String, i64, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<duckdb::Result<_>>()?;
            if files.is_empty() {
                bail!("no Parquet files under {glob}");
            }
            let listing: Vec<Value> = files.iter().map(|(f, s, m)| json!({ "file": f, "size": s, "modified": m })).collect();
            let digest = alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&listing)?));
            if let Some(want) = &job.snapshot {
                if want != &digest {
                    bail!("the files changed since this source was pinned ({want}); query it again to pin the current files");
                }
            }
            reply.snapshot = Some(digest);
            reply.files = Some(listing);
            let list: Vec<String> = files.iter().map(|(f, _, _)| sql_lit(f)).collect();
            format!("SELECT * FROM read_parquet([{}])", list.join(", "))
        }
        LakeConfig::Lance { uri, .. } => {
            let version = job.snapshot.clone();
            if let Some(v) = &version {
                if !v.chars().all(|c| c.is_ascii_digit()) {
                    bail!("a Lance version is a number");
                }
            }
            reply.snapshot = version.clone();
            match version {
                Some(v) => format!("SELECT * FROM lance_scan({}, version => {v})", sql_lit(uri)),
                None => format!("SELECT * FROM lance_scan({})", sql_lit(uri)),
            }
        }
        _ => unreachable!("refused above"),
    };
    if job.masks.is_empty() {
        conn.execute_batch(&format!("CREATE TEMPORARY VIEW src AS {src_sql};"))?;
    } else {
        // An agent's read: `src` shows the labelled columns through their masks, and the raw
        // view is named so the agent's query (which may read `src` only) cannot reach it.
        conn.execute_batch(&format!("CREATE TEMPORARY VIEW _rf_src_raw AS {src_sql};"))?;
        conn.execute("CREATE TEMPORARY TABLE _rf_lake_key AS SELECT ?::VARCHAR AS value", [job.mask_key.clone().unwrap_or_default()])?;
        let mut s = conn.prepare("SELECT column_name FROM (DESCRIBE SELECT * FROM _rf_src_raw)")?;
        let columns: Vec<String> = s.query_map([], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<_>>()?;
        match super::lakelabels::masked_view_sql(&columns, &job.masks) {
            Some(view) => conn.execute_batch(&format!("CREATE TEMPORARY VIEW src AS {view};"))?,
            None => conn.execute_batch("CREATE TEMPORARY VIEW src AS SELECT * FROM _rf_src_raw;")?,
        }
    }
    if job.action == "pin" {
        return Ok(reply);
    }
    let sql = job.sql.clone().unwrap_or_else(|| "SELECT * FROM src".into());
    let out = job.out.clone().ok_or_else(|| anyhow!("no output file"))?;
    let limit = job.limit.clamp(1, MAX_ROWS);
    conn.execute_batch(&format!("COPY (SELECT * FROM ({sql}) LIMIT {limit}) TO {} (FORMAT parquet);", sql_lit(&out.to_string_lossy())))?;
    reply.rows = conn.query_row(&format!("SELECT count(*) FROM read_parquet({})", sql_lit(&out.to_string_lossy())), [], |r| r.get::<_, i64>(0))? as u64;
    let mut s = conn.prepare(&format!("SELECT column_name || ': ' || column_type FROM (DESCRIBE SELECT * FROM read_parquet({}))", sql_lit(&out.to_string_lossy())))?;
    reply.columns = s.query_map([], |r| r.get::<_, String>(0))?.collect::<duckdb::Result<_>>()?;
    Ok(reply)
}

/// `alephgrid reader`: read one job from stdin, answer on stdout, exit.
pub fn reader_main() -> Result<()> {
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let job: ReaderJob = serde_json::from_str(&input).context("the reader job")?;
    let reply = run_reader_job(&job);
    let mut out = std::io::stdout();
    writeln!(out, "{}", serde_json::to_string(&reply)?)?;
    Ok(())
}

/// Run a job in a fresh reader process with a cleared environment (plus what the AWS
/// credential chain needs when the connection uses it) and a time limit.
pub async fn run_job(job: &ReaderJob) -> Result<ReaderReply> {
    // Again before each job: a name may resolve elsewhere now than when it was added.
    let config = job.config.clone();
    tokio::task::spawn_blocking(move || check_network(&config)).await??;
    if job.config.is_postgres() {
        // Linked tables (track E): the server lists what the read credential may select; it
        // never runs SQL anyone sends it against the source.
        if job.action != "list" {
            bail!(crate::auth::bad_request(
                "a Postgres source is read through linked tables: a person links the table into a workbook, then it is read like any table"
            ));
        }
        let client = super::postgres::connect_read(&job.config, job.secret.as_ref()).await.map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
        let tables = super::postgres::list_tables(&client).await.map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
        return Ok(ReaderReply { ok: true, error: None, snapshot: None, files: None, rows: 0, columns: vec![], listing: Some(json!(tables)) });
    }
    if job.config.is_linked() {
        // Snowflake, BigQuery, Salesforce, Google Sheets, Excel online: listed by the server
        // with the read credential; read only through linked tables.
        if job.action != "list" {
            bail!(crate::auth::bad_request("this source is read through linked tables: a person links a table into a workbook, then it is read like any table"));
        }
        let tables = super::connectors::list_with(&job.config, job.secret.as_ref()).await.map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
        return Ok(ReaderReply { ok: true, error: None, snapshot: None, files: None, rows: 0, columns: vec![], listing: Some(json!(tables)) });
    }
    if job.config.is_warehouse() {
        return super::warehouse::run(job).await.map_err(|e| match e.downcast_ref::<crate::auth::Denied>() {
            Some(_) => e,
            None => crate::auth::bad_request(format!("{e:#}")),
        });
    }
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.arg("reader").env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let chain = matches!(&job.config, LakeConfig::S3 { auth, .. } | LakeConfig::Lance { auth, .. } | LakeConfig::IcebergRest { auth, .. } if auth == "credential_chain");
    if chain {
        for k in ["HOME", "AWS_PROFILE", "AWS_REGION", "AWS_DEFAULT_REGION", "AWS_CONFIG_FILE", "AWS_SHARED_CREDENTIALS_FILE", "AWS_WEB_IDENTITY_TOKEN_FILE", "AWS_ROLE_ARN", "AWS_CONTAINER_CREDENTIALS_FULL_URI", "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "AWS_CONTAINER_AUTHORIZATION_TOKEN"] {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
    }
    let input = serde_json::to_vec(job)?;
    let reply = tokio::task::spawn_blocking(move || -> Result<ReaderReply> {
        let mut child = cmd.spawn().context("starting the reader")?;
        child.stdin.take().ok_or_else(|| anyhow!("reader stdin"))?.write_all(&input)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(JOB_SECONDS);
        loop {
            if child.try_wait()?.is_some() {
                break;
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                bail!("the lake read took longer than {JOB_SECONDS} s and was stopped");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let out = child.wait_with_output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.lines().last().unwrap_or("")).with_context(|| format!("the reader failed: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")))
    })
    .await??;
    if !reply.ok {
        bail!(crate::auth::bad_request(reply.error.clone().unwrap_or_else(|| "the lake read failed".into())));
    }
    Ok(reply)
}

// ------------------------------------------------------------------ handles

/// Where handles live.
pub fn handles_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(".handles")
}

/// A lake result: the Parquet file and where it came from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handle {
    pub id: String,
    pub connection: String,
    pub space_id: String,
    /// The pinned source (docs/TARGET_ARCHITECTURE.md §7: SourceRef).
    pub source_ref: Value,
    pub sql: String,
    pub rows: u64,
    pub columns: Vec<String>,
    pub created_by: String,
    pub created_at: u64,
}

/// Read a lake source pinned to its current (or a given) version into a new handle.
#[allow(clippy::too_many_arguments)]
pub async fn query(state: &crate::state::Shared, conn: &LakeConnection, source: Option<String>, sql: Option<String>, snapshot: Option<String>, by: &str, subject: Option<String>, agent_label: Option<alephgrid_core::Label>) -> Result<(Handle, Vec<Value>)> {
    if conn.config.is_linked() {
        bail!(crate::auth::bad_request(
            "this source is read through linked tables: a person links the table into a workbook, then it is read like any table"
        ));
    }
    if let Some(q) = &sql {
        // The server's SQL policy: one read-only SELECT, no file, network or system functions.
        let parser = duckdb::Connection::open_in_memory()?;
        alephgrid_core::sqlpolicy::check_select(&parser, &["src".to_string()], q).map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
    }
    // An agent reads the connection through its column labels (lakelabels.rs).
    let (masks, mask_key) = match agent_label {
        Some(max) => {
            let (s, c) = (state.clone(), conn.id.clone());
            tokio::task::spawn_blocking(move || -> Result<(Vec<super::lakelabels::LakeMask>, Option<String>)> {
                let m = super::lakelabels::masks_for(&s.auth.store, &c, max)?;
                let key = (!m.is_empty()).then(|| super::lakelabels::mask_key(&s.auth.store, &c));
                Ok((m, key))
            })
            .await??
        }
        None => (Vec::new(), None),
    };
    let dir = handles_dir(&state.config.data_dir);
    std::fs::create_dir_all(&dir)?;
    let id = crate::auth::random_id();
    let out = dir.join(format!("{id}.parquet"));
    // On-behalf-of (E10): the person's own short-lived credentials, never the connection's.
    let (config, secret) = match &conn.config {
        LakeConfig::S3 { region, bucket, prefix, endpoint, auth, role_arn } if auth == "on_behalf_of" => {
            let subject = subject.ok_or_else(|| crate::auth::forbidden("read this connection: it reads as a person, and none is behind this request"))?;
            let issuer = state.auth.config.public_url.clone().ok_or_else(|| crate::auth::bad_request("on-behalf-of reads need --public-url (the issuer AWS trusts)"))?;
            let wid = state.auth.wid.as_ref().ok_or_else(|| anyhow!("no workload identity key"))?;
            let token = wid.token(&issuer, &subject, "sts.amazonaws.com", json!({ "connection": conn.id }))?;
            let session = format!("alephgrid-{}", subject.replace([':', '@'], "-").chars().take(48).collect::<String>());
            let creds = super::broker::assume_role(region, role_arn.as_deref().unwrap_or(""), &token, &session, &super::broker::read_policy(bucket, prefix)).await?;
            (
                LakeConfig::S3 { region: region.clone(), bucket: bucket.clone(), prefix: prefix.clone(), endpoint: endpoint.clone(), auth: "static".into(), role_arn: None },
                Some(LakeSecret { key_id: Some(creds.key_id.clone()), secret: Some(creds.secret.to_string()), session_token: Some(creds.session_token.to_string()), ..Default::default() }),
            )
        }
        LakeConfig::Athena { region, workgroup, catalog, database, output_location, auth, role_arn } if auth == "on_behalf_of" => {
            let subject = subject.ok_or_else(|| crate::auth::forbidden("read this connection: it reads as a person, and none is behind this request"))?;
            let issuer = state.auth.config.public_url.clone().ok_or_else(|| crate::auth::bad_request("on-behalf-of reads need --public-url (the issuer AWS trusts)"))?;
            let wid = state.auth.wid.as_ref().ok_or_else(|| anyhow!("no workload identity key"))?;
            let token = wid.token(&issuer, &subject, "sts.amazonaws.com", json!({ "connection": conn.id }))?;
            let session = format!("alephgrid-{}", subject.replace([':', '@'], "-").chars().take(48).collect::<String>());
            let creds = super::broker::assume_role(region, role_arn.as_deref().unwrap_or(""), &token, &session, &super::broker::athena_policy()).await?;
            (
                LakeConfig::Athena { region: region.clone(), workgroup: workgroup.clone(), catalog: catalog.clone(), database: database.clone(), output_location: output_location.clone(), auth: "static".into(), role_arn: None },
                Some(LakeSecret { key_id: Some(creds.key_id.clone()), secret: Some(creds.secret.to_string()), session_token: Some(creds.session_token.to_string()), ..Default::default() }),
            )
        }
        LakeConfig::DatabricksSql { host, warehouse_id, catalog, schema, auth } if auth == "on_behalf_of" => {
            let subject = subject.ok_or_else(|| crate::auth::forbidden("read this connection: it reads as a person, and none is behind this request"))?;
            let issuer = state.auth.config.public_url.clone().ok_or_else(|| crate::auth::bad_request("on-behalf-of reads need --public-url (the issuer Databricks trusts)"))?;
            let wid = state.auth.wid.as_ref().ok_or_else(|| anyhow!("no workload identity key"))?;
            let token = wid.token(&issuer, &subject, host, json!({ "connection": conn.id }))?;
            let access = super::broker::token_exchange(&format!("https://{host}/oidc/v1/token"), &token, host, Some("all-apis")).await?;
            (
                LakeConfig::DatabricksSql { host: host.clone(), warehouse_id: warehouse_id.clone(), catalog: catalog.clone(), schema: schema.clone(), auth: "token".into() },
                Some(LakeSecret { token: Some(access.to_string()), ..Default::default() }),
            )
        }
        _ => (conn.config.clone(), { let (s, c) = (state.clone(), conn.id.clone()); tokio::task::spawn_blocking(move || secret_of(&s.auth.store, &c)).await?? }),
    };
    let job = ReaderJob {
        jti: crate::auth::random_id(),
        config,
        secret,
        action: "query".into(),
        source: source.clone(),
        snapshot,
        sql: sql.clone(),
        out: Some(out.clone()),
        extension_dir: Some(state.config.data_dir.join("extensions")),
        limit: MAX_ROWS,
        masks: masks.clone(),
        mask_key,
    };
    let reply = run_job(&job).await?;
    if !out.starts_with(&dir) || !out.exists() {
        bail!("the reader wrote no result");
    }
    let mut source_ref = json!({ "connection": conn.id, "kind": serde_json::to_value(&conn.config)?["kind"], "source": source, "snapshot": reply.snapshot, "files": reply.files });
    if !masks.is_empty() {
        // The handle holds the masked values the agent read.
        source_ref["masked"] = json!(masks.iter().map(|m| &m.column).collect::<Vec<_>>());
    }
    if conn.config.is_warehouse() {
        // Pinned by the engine's query id, not a table version: not replayable exactly.
        source_ref["replayable"] = json!(false);
        source_ref["executor"] = json!("warehouse");
    }
    let h = Handle { id: id.clone(), connection: conn.id.clone(), space_id: conn.space_id.clone(), source_ref, sql: sql.unwrap_or_else(|| "SELECT * FROM src".into()), rows: reply.rows, columns: reply.columns, created_by: by.into(), created_at: crate::auth::now_ms() };
    std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(&h)?)?;
    let preview = preview(&out, PREVIEW_ROWS)?;
    Ok((h, preview))
}

/// The first rows of a handle, read by a locked-down in-memory engine.
pub fn preview(file: &Path, n: usize) -> Result<Vec<Value>> {
    let conn = duckdb::Connection::open_in_memory()?;
    let dir = file.parent().ok_or_else(|| anyhow!("no directory"))?;
    conn.execute_batch(&format!(
        "SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
        sql_lit(&dir.to_string_lossy())
    ))?;
    let mut s = conn.prepare(&format!("SELECT CAST(to_json(x) AS VARCHAR) FROM read_parquet({}) x LIMIT {n}", sql_lit(&file.to_string_lossy())))?;
    let r = s.query_map([], |r| r.get::<_, String>(0))?;
    r.map(|j| Ok(serde_json::from_str(&j?)?)).collect()
}

pub fn handle(data_dir: &Path, id: &str) -> Result<Handle> {
    if !id.chars().all(|c| c.is_ascii_hexdigit()) || id.len() != 16 {
        bail!(crate::auth::not_found("no such handle"));
    }
    let text = std::fs::read(handles_dir(data_dir).join(format!("{id}.json"))).map_err(|_| crate::auth::not_found("no such handle"))?;
    let h: Handle = serde_json::from_slice(&text)?;
    // Callers build paths from the handle's id: it must be the file's own name (SEC.02).
    if h.id != id {
        bail!(crate::auth::not_found("no such handle"));
    }
    Ok(h)
}

/// `alephgrid extensions install [--dir DIR]`: install the lakehouse extensions (httpfs, aws,
/// avro, iceberg, lance) for this DuckDB version from DuckDB's repository. DuckDB checks each
/// extension's signature; unsigned ones are refused. Run once with network access; servers
/// then load them offline from `<data dir>/extensions`.
pub fn install_extensions(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch(&format!("SET extension_directory = {}; SET allow_unsigned_extensions = false;", sql_lit(&dir.to_string_lossy())))?;
    // `postgres` serves a cluster's shared control database (`--control-db`).
    for ext in ["httpfs", "aws", "avro", "iceberg", "postgres"] {
        conn.execute_batch(&format!("INSTALL {ext}; LOAD {ext};")).with_context(|| format!("installing {ext}"))?;
        println!("installed {ext}");
    }
    match conn.execute_batch("INSTALL lance FROM core; LOAD lance;").or_else(|_| conn.execute_batch("INSTALL lance; LOAD lance;")) {
        Ok(()) => println!("installed lance"),
        Err(e) => println!("lance not available for this DuckDB version ({e}); Lance connections will not work"),
    }
    Ok(())
}

// ------------------------------------------------------------- HTTP (space owners)

pub mod routes {
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::{Extension, Json};
    use serde::Deserialize;
    use serde_json::{json, Value};

    use crate::auth::{Cap, Principal};
    use crate::http::{blocking, ApiResult};
    use crate::state::Shared;

    /// `GET /api/spaces/{id}/lake`: the space's connections (members who can view).
    pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                state.auth.require_space(&p, &id, Cap::View)?;
                Ok(json!(super::list(&state.auth.store, &id)?))
            })
            .await?,
        ))
    }

    #[derive(Deserialize)]
    pub struct CreateBody {
        name: String,
        config: super::LakeConfig,
        #[serde(default)]
        secret: Option<super::LakeSecret>,
        /// A Postgres write credential's password (`{secret}`), with `config.write_user`.
        #[serde(default)]
        write_secret: Option<super::LakeSecret>,
    }

    /// `POST /api/spaces/{id}/lake {name, config, secret?, write_secret?}` (owners, people only).
    pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                if !p.is_person() {
                    return Err(crate::auth::forbidden("add lake connections with a token"));
                }
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                if b.write_secret.is_some() {
                    state.auth.require_recent_auth(&p, "give a connection a write credential")?;
                }
                let c = super::create_with(&state.auth.store, &id, &b.name, &b.config, b.secret.as_ref(), b.write_secret.as_ref(), &p.actor())?;
                state.auth.audit(&p, "lake_connection_created", Some(&space.org_id), Some(&id), None, json!({ "connection": c.id, "name": c.name, "kind": json!(c.config)["kind"], "write_credential": c.has_write_credential }));
                Ok(json!(c))
            })
            .await?,
        ))
    }

    #[derive(Deserialize)]
    pub struct WriteCredentialBody {
        /// `None` removes the write credential.
        #[serde(default)]
        user: Option<String>,
        #[serde(default)]
        password: Option<String>,
        /// The write credential of other kinds: a private key (`secret`), a programmatic access
        /// token (`token`), a service account key (`secret`), a consumer key (`client_id`).
        #[serde(default)]
        secret: Option<super::LakeSecret>,
    }

    /// `PUT /api/spaces/{id}/lake/{conn}/write-credential {user?, password? | secret?}`: set,
    /// replace or (with neither) remove a linked connection's write credential (owners, people
    /// only, recent sign-in; audited). It is sealed and never shown again. Google and Microsoft
    /// accounts give theirs through a consent instead (`…/oauth/start` with `purpose: write`).
    pub async fn set_write_credential(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>, Json(b): Json<WriteCredentialBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                if !p.is_person() {
                    return Err(crate::auth::forbidden("change a write credential with a token"));
                }
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                state.auth.require_recent_auth(&p, "change a connection's write credential")?;
                super::get(&state.auth.store, &conn)?.filter(|c| c.space_id == id).ok_or_else(|| crate::auth::not_found("connection not found"))?;
                let user = b.user.as_deref().map(str::trim).filter(|u| !u.is_empty());
                let secret = b.secret.or(b.password.map(|pw| super::LakeSecret { secret: Some(pw), ..Default::default() }));
                let c = super::set_write_credential(&state.auth.store, &conn, user, secret.as_ref())?;
                state.auth.audit(&p, "lake_write_credential_changed", Some(&space.org_id), Some(&id), None, json!({ "connection": conn, "write_credential": c.has_write_credential }));
                Ok(json!(c))
            })
            .await?,
        ))
    }

    /// `DELETE /api/spaces/{id}/lake/{conn}` (owners).
    pub async fn revoke(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>) -> ApiResult<impl IntoResponse> {
        blocking(move || {
            let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
            super::get(&state.auth.store, &conn)?.filter(|c| c.space_id == id).ok_or_else(|| crate::auth::not_found("connection not found"))?;
            super::revoke(&state.auth.store, &conn)?;
            state.auth.audit(&p, "lake_connection_revoked", Some(&space.org_id), Some(&id), None, json!({ "connection": conn }));
            Ok(())
        })
        .await?;
        Ok(StatusCode::NO_CONTENT)
    }

    /// `POST /api/spaces/{id}/lake/{conn}/test`: list what the connection reaches (owners).
    pub async fn test(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (s, pp, i, c) = (state.clone(), p.clone(), id.clone(), conn.clone());
        let (c, secret) = blocking(move || {
            s.auth.require_space(&pp, &i, Cap::ManageSpace)?;
            let c = super::get(&s.auth.store, &c)?.filter(|x| x.space_id == i).ok_or_else(|| crate::auth::not_found("connection not found"))?;
            let secret = super::secret_of(&s.auth.store, &c.id)?;
            Ok((c, secret))
        })
        .await?;
        if c.config.is_linked() && !c.config.is_postgres() {
            // Snowflake, BigQuery, Salesforce, Google Sheets, Excel online: listed with the
            // read credential (or the owner's own identity), the write credential signs in.
            let subject = crate::governance::broker::subject_of(&p, None);
            return Ok(Json(crate::governance::connectors::test(&state, &c, subject.as_deref()).await?));
        }
        let job = super::ReaderJob { jti: crate::auth::random_id(), config: c.config.clone(), secret, action: "list".into(), source: None, snapshot: None, sql: None, out: None, extension_dir: Some(state.config.data_dir.join("extensions")), limit: 0, masks: vec![], mask_key: None };
        let r = super::run_job(&job).await?;
        let mut v = json!({ "ok": true, "listing": r.listing });
        if let (super::LakeConfig::Postgres { write_user: Some(user), .. }, true) = (&c.config, c.has_write_credential) {
            // The write credential only signs in here; nothing is written.
            let (s, id2) = (state.clone(), c.id.clone());
            let write = blocking(move || super::write_secret(&s.auth.store, &id2)).await?;
            v["write_credential"] = match super::super::postgres::connect(&c.config, user, write.as_ref().and_then(|w| w.secret.as_deref()), true).await {
                Ok(_) => json!({ "ok": true }),
                Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
            };
        }
        Ok(Json(v))
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;

    fn iceberg(uri: &str) -> LakeConfig {
        serde_json::from_value(serde_json::json!({ "kind": "iceberg_rest", "uri": uri, "warehouse": "w", "auth": "token" })).unwrap()
    }

    #[test]
    fn endpoints_on_private_networks_are_refused() {
        for uri in ["https://169.254.169.254/latest", "https://10.0.0.5/catalog", "https://127.0.0.1:8181", "https://[::1]/x", "https://[fd00::1]/x", "http://localhost:8181", "https://user@example.com/x"] {
            assert!(check_network(&iceberg(uri)).is_err(), "{uri}");
        }
        assert!(check_network(&iceberg("https://8.8.8.8/catalog")).is_ok(), "a public address");
    }

    fn pg(host: &str, sslmode: &str) -> LakeConfig {
        serde_json::from_value(serde_json::json!({ "kind": "postgres", "host": host, "database": "app", "user": "reader", "sslmode": sslmode })).unwrap()
    }

    #[test]
    fn postgres_connections_are_structured_fields_on_public_addresses() {
        // Structured fields only: no scheme, credentials, port or path in the host.
        for host in ["postgres://db.example.com", "user@db.example.com", "db.example.com:5432", "db.example.com/app", "db example", "-db.example.com", ""] {
            assert!(pg(host, "verify-full").validate().is_err(), "{host}");
        }
        assert!(pg("db.example.com", "verify-full").validate().is_ok());
        assert!(pg("10.1.2.3", "verify-full").validate().is_ok(), "an IP address is a host");
        assert!(pg("db.example.com", "prefer").validate().is_err(), "TLS is verify-full or off");
        let defaults = pg("db.example.com", "verify-full");
        assert!(matches!(defaults, LakeConfig::Postgres { port: 5432, .. }));
        // Private, loopback and link-local addresses, and plain connections, need the operator.
        for host in ["127.0.0.1", "10.0.0.5", "169.254.169.254", "::1", "fd00::1"] {
            assert!(check_network(&pg(host, "verify-full")).is_err(), "{host}");
        }
        assert!(check_network(&pg("8.8.8.8", "disable")).is_err(), "no TLS");
        assert!(check_network(&pg("8.8.8.8", "verify-full")).is_ok());
        // Names in the database and user fields are plain.
        let bad: Result<LakeConfig, _> = serde_json::from_value(serde_json::json!({ "kind": "postgres", "host": "db.example.com", "database": "app; DROP", "user": "r" }));
        assert!(bad.unwrap().validate().is_err());
    }
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    /// SEC.02: a handle file whose id is not its own name is "not found", so no path is ever
    /// built from an id read out of a file.
    #[test]
    fn a_handle_file_must_name_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(handles_dir(dir.path())).unwrap();
        let write = |name: &str, id: &str| {
            let h = Handle { id: id.into(), connection: "c".into(), space_id: "s".into(), source_ref: serde_json::json!({}), sql: String::new(), rows: 0, columns: vec![], created_by: "t".into(), created_at: 0 };
            std::fs::write(handles_dir(dir.path()).join(format!("{name}.json")), serde_json::to_vec(&h).unwrap()).unwrap();
        };
        write("0123456789abcdef", "0123456789abcdef");
        assert_eq!(handle(dir.path(), "0123456789abcdef").unwrap().id, "0123456789abcdef");
        for hostile in ["../../canary", "/tmp/elsewhere", "fedcba9876543210"] {
            write("00000000000000aa", hostile);
            assert!(handle(dir.path(), "00000000000000aa").is_err(), "{hostile}");
        }
    }
}
