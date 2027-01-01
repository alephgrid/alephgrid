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
    /// A Postgres database whose tables are linked into workbooks (docs/OPERATIONS.md,
    /// `governance/postgres.rs`). The server reads them; the engine never connects.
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
        /// (plain: with `--allow-private-lake-endpoints`, or to this computer or a private
        /// network from a server without accounts).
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
    /// A database read through an ADBC driver the operator allowed (`governance/adbc.rs`). Its
    /// tables are linked into workbooks and never written back. The password is the sealed
    /// `secret.secret`.
    Adbc {
        /// The driver's name on the server's list. Never a path.
        driver: String,
        /// A host name or IP address (no scheme, port or path).
        host: String,
        /// 0: the driver's usual port.
        #[serde(default)]
        port: u16,
        /// The database, or for Flight SQL the catalog (may be empty there).
        #[serde(default)]
        database: String,
        #[serde(default)]
        user: String,
        /// `verify-full` (the default) or `disable`, as for Postgres.
        #[serde(default = "default_sslmode")]
        sslmode: String,
    },
    /// A MySQL or MariaDB database whose tables are linked into workbooks and never written
    /// back (`governance/mysql.rs`). The password is the sealed `secret.secret`.
    Mysql {
        /// A host name or IP address (no scheme, port or path).
        host: String,
        #[serde(default = "default_mysql_port")]
        port: u16,
        /// The one database whose tables the connection shows.
        database: String,
        user: String,
        /// `verify-full` (the default) or `disable`, as for Postgres.
        #[serde(default = "default_sslmode")]
        sslmode: String,
        /// PEM certificates to trust instead of the system's roots.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ca_cert: Option<String>,
    },
    /// An Amazon Redshift database whose tables are linked into workbooks and never written
    /// back (`governance/redshift.rs`). The password is the sealed `secret.secret`.
    Redshift {
        /// The cluster's or workgroup's host name (no scheme, port or path).
        host: String,
        #[serde(default = "default_redshift_port")]
        port: u16,
        database: String,
        user: String,
        /// `verify-full` (the default) or `disable`, as for Postgres.
        #[serde(default = "default_sslmode")]
        sslmode: String,
        /// PEM certificates to trust instead of the system's roots.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ca_cert: Option<String>,
    },
}

fn default_mysql_port() -> u16 {
    3306
}

fn default_redshift_port() -> u16 {
    5439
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
    /// Google Sheets, Excel online, and (never written back) ADBC, MySQL and Redshift.
    pub fn is_linked(&self) -> bool {
        matches!(self, LakeConfig::Postgres { .. } | LakeConfig::Snowflake { .. } | LakeConfig::BigQuery { .. } | LakeConfig::Salesforce { .. } | LakeConfig::GoogleSheets { .. } | LakeConfig::ExcelOnline { .. } | LakeConfig::Adbc { .. } | LakeConfig::Mysql { .. } | LakeConfig::Redshift { .. })
    }

    /// A linked kind that is never written back: it takes no write credential.
    pub fn is_read_only(&self) -> bool {
        matches!(self, LakeConfig::Adbc { .. } | LakeConfig::Mysql { .. } | LakeConfig::Redshift { .. })
    }

    /// MySQL, MariaDB or Redshift: read whole by the server's own client, in one snapshot.
    pub fn is_read_by_client(&self) -> bool {
        matches!(self, LakeConfig::Mysql { .. } | LakeConfig::Redshift { .. })
    }

    /// Read through an ADBC driver (`adbc.rs`): only an administrator adds one.
    pub fn is_adbc(&self) -> bool {
        matches!(self, LakeConfig::Adbc { .. })
    }

    /// Files in a bucket: read into a table by the reader process (`sourceread.rs`), never
    /// written back.
    pub fn is_files(&self) -> bool {
        matches!(self, LakeConfig::S3 { .. })
    }

    /// Whether a person can bring its data into a workbook as a connected table.
    pub fn is_readable(&self) -> bool {
        self.is_linked() || self.is_files()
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

/// Whether Postgres connections may name this computer or a private network without that flag:
/// set by `main` only for a server without accounts that nothing but this computer reaches.
pub static ALLOW_OWN_POSTGRES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether lake connections may use what the server itself can reach: its own AWS identity
/// (`credential_chain`, S3 Tables and Glue) and Lance datasets on its disk. On for a server
/// without accounts; with accounts only when the operator starts it with
/// `--allow-lake-server-identity`, and then only an administrator adds such a connection.
pub static ALLOW_SERVER_IDENTITY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Which addresses a Postgres connection may go to, as the server was started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostgresReach {
    /// `--allow-private-lake-endpoints`: anywhere.
    pub any: bool,
    /// [`ALLOW_OWN_POSTGRES`]: this computer and private networks too.
    pub own: bool,
}

impl PostgresReach {
    pub fn now() -> PostgresReach {
        use std::sync::atomic::Ordering::Relaxed;
        PostgresReach { any: ALLOW_PRIVATE_ENDPOINTS.load(Relaxed), own: ALLOW_OWN_POSTGRES.load(Relaxed) }
    }

    /// Refuse `host` unless every address it resolved to may be reached. Decided on the
    /// addresses, never on the spelling: `localhost`, `2130706433`, `::ffff:127.0.0.1` and a
    /// public name that points at 127.0.0.1 are all one case.
    pub fn check(self, host: &str, addrs: &[std::net::IpAddr], tls: bool) -> Result<()> {
        if self.any {
            return Ok(());
        }
        if let Some(bad) = addrs.iter().find(|ip| crate::auth::oauth::forbidden_ip(unwrapped(**ip)) && !(self.own && own_network(**ip))) {
            bail!(crate::auth::bad_request(format!(
                "the host {host} is a private, loopback or link-local address ({bad}); a server with accounts, or one others can reach, connects there only when its operator starts it with --allow-private-lake-endpoints"
            )));
        }
        // Without TLS the password and the rows are readable on the way.
        if !tls && !(self.own && addrs.iter().all(|ip| own_network(*ip))) {
            bail!(crate::auth::bad_request("a connection without TLS (sslmode disable) over the internet needs --allow-private-lake-endpoints; turn encryption on"));
        }
        Ok(())
    }
}

/// The IPv4 address an IPv6 one stands for (`::ffff:a.b.c.d` and the old `::a.b.c.d`).
fn unwrapped(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v) if !v.is_loopback() && !v.is_unspecified() => v.to_ipv4().map(std::net::IpAddr::V4).unwrap_or(ip),
        _ => ip,
    }
}

/// This computer or a private network. Not link-local addresses or a cloud's metadata service.
fn own_network(ip: std::net::IpAddr) -> bool {
    match unwrapped(ip) {
        std::net::IpAddr::V4(v) => v.is_loopback() || v.is_private(),
        std::net::IpAddr::V6(v) => {
            let s = v.segments();
            // fd00:ec2::/32 is where a cloud answers with a machine's credentials.
            v.is_loopback() || (s[0] & 0xfe00) == 0xfc00 && !(s[0] == 0xfd00 && s[1] == 0x0ec2)
        }
    }
}

/// Whether a reader may connect to `ip` without `--allow-private-lake-endpoints`.
pub(super) fn public_address(ip: std::net::IpAddr) -> bool {
    !crate::auth::oauth::forbidden_ip(unwrapped(ip))
}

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
/// reader job. What the reader then connects to is checked again, and bound, by its proxy
/// (`egress.rs`).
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
    if let LakeConfig::Postgres { host, port, sslmode, .. } | LakeConfig::Mysql { host, port, sslmode, .. } | LakeConfig::Redshift { host, port, sslmode, .. } = config {
        PostgresReach::now().check(host, &resolved("host", host, *port)?, sslmode != "disable")?;
    }
    if let LakeConfig::Adbc { host, sslmode, .. } = config {
        reachable(host, super::adbc::port_of(config)?, sslmode != "disable")?;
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
    let addrs = resolved(what, host, port)?;
    if let Some(bad) = addrs.iter().find(|ip| crate::auth::oauth::forbidden_ip(unwrapped(**ip))) {
        bail!(crate::auth::bad_request(format!("{what} host {host} is a private, loopback or link-local address ({bad}); an operator allows these with --allow-private-lake-endpoints")));
    }
    Ok(())
}

/// An address of `host` that this server may connect to; refused when any of its addresses is
/// one it may not ([`PostgresReach`]).
pub(crate) fn reachable(host: &str, port: u16, tls: bool) -> Result<std::net::IpAddr> {
    let addrs = resolved("host", host, port)?;
    PostgresReach::now().check(host, &addrs, tls)?;
    Ok(addrs[0])
}

/// Every address `host` stands for now (at least one).
fn resolved(what: &str, host: &str, port: u16) -> Result<Vec<std::net::IpAddr>> {
    let addrs: Vec<std::net::IpAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => std::net::ToSocketAddrs::to_socket_addrs(&(host, port)).map_err(|e| crate::auth::bad_request(format!("{what} host {host} does not resolve: {e}")))?.map(|a| a.ip()).collect(),
    };
    if addrs.is_empty() {
        bail!(crate::auth::bad_request(format!("{what} host {host} does not resolve")));
    }
    Ok(addrs)
}

/// Refuse a connection that uses the server's own identity unless the operator allowed it. Asked
/// when it is added and before each job, so that one added earlier stops as well.
fn check_identity(config: &LakeConfig) -> Result<()> {
    if config.uses_server_identity() && !ALLOW_SERVER_IDENTITY.load(std::sync::atomic::Ordering::Relaxed) {
        bail!(crate::auth::forbidden("use this server's own AWS identity or disk in a connection: its operator has to start it with --allow-lake-server-identity. Give the connection its own keys instead"));
    }
    Ok(())
}

impl LakeConfig {
    /// Whether reading it uses what the server itself can reach, not what its maker gave.
    pub fn uses_server_identity(&self) -> bool {
        match self {
            LakeConfig::S3 { auth, .. } | LakeConfig::Athena { auth, .. } => auth == "credential_chain",
            // S3 Tables and Glue catalogs are always read with it (`secret_sql`).
            LakeConfig::IcebergRest { auth, endpoint_type, .. } => auth == "credential_chain" || endpoint_type != "rest",
            LakeConfig::Lance { uri, auth, .. } => auth == "credential_chain" || uri.starts_with('/'),
            _ => false,
        }
    }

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
                if let Some(w) = write_user {
                    pg_name_ok(w, "write_user")?;
                }
                database_ok(host, *port, database, user, sslmode, ca_cert.as_deref())
            }
            LakeConfig::Mysql { host, port, database, user, sslmode, ca_cert } | LakeConfig::Redshift { host, port, database, user, sslmode, ca_cert } => database_ok(host, *port, database, user, sslmode, ca_cert.as_deref()),
            LakeConfig::Adbc { .. } => super::adbc::validate(self),
            // Snowflake, BigQuery, Salesforce, Google Sheets, Excel online.
            other => super::connectors::validate(other),
        }
    }
}

/// The structured fields of a database the server signs in to with a password.
fn database_ok(host: &str, port: u16, database: &str, user: &str, sslmode: &str, ca_cert: Option<&str>) -> Result<()> {
    pg_host_ok(host)?;
    if port == 0 {
        bail!(crate::auth::bad_request("port is 1 to 65535"));
    }
    pg_name_ok(database, "database")?;
    pg_name_ok(user, "user")?;
    if !matches!(sslmode, "verify-full" | "disable") {
        bail!(crate::auth::bad_request("sslmode is verify-full (TLS with the certificate checked) or disable"));
    }
    if let Some(pem) = ca_cert {
        if pem.len() > 64 * 1024 || !pem.contains("-----BEGIN CERTIFICATE-----") {
            bail!(crate::auth::bad_request("ca_cert is one or more PEM certificates (-----BEGIN CERTIFICATE-----)"));
        }
    }
    Ok(())
}

/// A Postgres host: a DNS name or an IP address, nothing else (no scheme, user, port or path).
pub(crate) fn pg_host_ok(host: &str) -> Result<()> {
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
pub(crate) fn pg_name_ok(s: &str, what: &str) -> Result<()> {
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
    check_identity(config)?;
    check_network(config)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        bail!(crate::auth::bad_request("name the connection (1 to 100 characters)"));
    }
    if write.is_some() && config.is_read_only() {
        bail!(crate::auth::bad_request("tables of this kind of connection are read only, so it takes no write credential"));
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
    if conn.config.is_read_only() {
        bail!(crate::auth::bad_request("tables of this kind of connection are read only, so it takes no write credential"));
    }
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
    /// `list` (namespaces and tables), `pin` (resolve the current snapshot), `query`, or
    /// `derive` (run `sql` over local Parquet files, `tables`; no network).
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
    /// For `derive`: each table's name and its Parquet file, next to `out`.
    #[serde(default)]
    pub tables: Vec<(String, PathBuf)>,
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

/// Run a query over the Parquet files of a read, in the reader process: a stranger's SQL gets
/// a memory limit, a deadline, and an engine that can reach only the read's own directory.
fn derive(job: &ReaderJob) -> Result<ReaderReply> {
    let out = job.out.clone().ok_or_else(|| anyhow!("no output file"))?;
    let dir = out.parent().ok_or_else(|| anyhow!("no directory"))?;
    let sql = job.sql.clone().ok_or_else(|| anyhow!("no query"))?;
    let conn = duckdb::Connection::open_in_memory()?;
    conn.execute_batch(&format!(
        "SET autoinstall_known_extensions = false; SET autoload_known_extensions = false; SET allow_community_extensions = false; SET allow_unsigned_extensions = false;
         SET memory_limit = '2GB'; SET temp_directory = {}; SET allowed_directories = [{}]; SET enable_external_access = false;",
        sql_lit(&dir.join("spill").to_string_lossy()),
        sql_lit(&dir.to_string_lossy())
    ))?;
    // Only now: before, the engine would look for this setting's extension on the internet.
    let _ = conn.execute_batch("SET TimeZone = 'UTC';");
    for (name, file) in &job.tables {
        conn.execute_batch(&format!("CREATE VIEW main.{} AS SELECT * FROM read_parquet({});", alephgrid_core::sql::ident(name), sql_lit(&file.to_string_lossy())))?;
    }
    let to = sql_lit(&out.to_string_lossy());
    // The line break ends a comment the query may close with.
    conn.execute_batch(&format!("SET lock_configuration = true; COPY (SELECT * FROM ({sql}\n) LIMIT {}) TO {to} (FORMAT parquet);", job.limit.max(1)))?;
    let rows = conn.query_row(&format!("SELECT count(*) FROM read_parquet({to})"), [], |r| r.get::<_, i64>(0))? as u64;
    Ok(ReaderReply { ok: true, error: None, snapshot: None, files: None, rows, columns: vec![], listing: None })
}

fn reader_inner(job: &ReaderJob) -> Result<ReaderReply> {
    if job.action == "derive" {
        return derive(job);
    }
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
    check_identity(&job.config)?;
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
    spawn_reader(job).await
}

/// The reader process itself, for jobs whose network was checked or that need none.
pub(crate) async fn spawn_reader(job: &ReaderJob) -> Result<ReaderReply> {
    let chain = job.action != "derive" && matches!(&job.config, LakeConfig::S3 { auth, .. } | LakeConfig::Lance { auth, .. } | LakeConfig::IcebergRest { auth, .. } if auth == "credential_chain");
    let keep: &[&str] = if chain {
        &["HOME", "AWS_PROFILE", "AWS_REGION", "AWS_DEFAULT_REGION", "AWS_CONFIG_FILE", "AWS_SHARED_CREDENTIALS_FILE", "AWS_WEB_IDENTITY_TOKEN_FILE", "AWS_ROLE_ARN", "AWS_CONTAINER_CREDENTIALS_FULL_URI", "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "AWS_CONTAINER_AUTHORIZATION_TOKEN"]
    } else {
        &[]
    };
    let mut env: Vec<(String, String)> = keep.iter().filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))).collect();
    // Windows cannot open sockets without the first, nor find a temporary folder of this user's
    // without the others.
    #[cfg(windows)]
    env.extend(["SystemRoot", "TEMP", "TMP"].iter().filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))));
    // The extensions connect by name on their own: through a proxy that checks the address it
    // connects to. Held until the job is over.
    let networked = job.action != "derive" && matches!(&job.config, LakeConfig::S3 { .. } | LakeConfig::Lance { .. } | LakeConfig::IcebergRest { .. });
    let proxy = if networked && !ALLOW_PRIVATE_ENDPOINTS.load(std::sync::atomic::Ordering::Relaxed) {
        let proxy = super::egress::Egress::start(public_address).await?;
        // The server's own identity comes from addresses on its own network; the operator
        // allowed its use (check_identity).
        env.extend(proxy.env(chain.then_some("169.254.169.254,169.254.170.2,169.254.170.23,localhost,127.0.0.1")));
        Some(proxy)
    } else {
        None
    };
    let text = run_child("reader", env, serde_json::to_vec(job)?).await?;
    drop(proxy);
    let reply: ReaderReply = serde_json::from_str(&text).context("the reader stopped before it answered")?;
    if !reply.ok {
        bail!(crate::auth::bad_request(reply.error.clone().unwrap_or_else(|| "the lake read failed".into())));
    }
    Ok(reply)
}

/// The program that runs reader jobs, when it is not this one (tests run the server inside
/// their own program).
pub static READER_PROGRAM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Run `alephgrid <command>` as a child with only `env` as its environment, `input` on its stdin
/// and [`JOB_SECONDS`] to finish. Returns the last line it wrote to stdout.
pub(crate) async fn run_child(command: &'static str, env: Vec<(String, String)>, input: Vec<u8>) -> Result<String> {
    let exe = match READER_PROGRAM.get() {
        Some(p) => p.clone(),
        None => std::env::current_exe()?,
    };
    let mut cmd = Command::new(exe);
    cmd.arg(command).env_clear().envs(env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    tokio::task::spawn_blocking(move || -> Result<String> {
        let mut child = cmd.spawn().context("starting the reader")?;
        // Its output is read while it runs: a long answer would fill the pipe and stop it.
        fn drain(from: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<String> {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut f) = from {
                    let _ = f.read_to_end(&mut bytes);
                }
                String::from_utf8_lossy(&bytes).into_owned()
            })
        }
        let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
        let sent = child.stdin.take().ok_or_else(|| anyhow!("reader stdin"))?.write_all(&input);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(JOB_SECONDS);
        while child.try_wait()?.is_none() {
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("the read took longer than {JOB_SECONDS} s and was stopped");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
        match out.lines().last().filter(|l| !l.trim().is_empty()) {
            Some(line) => Ok(line.to_string()),
            None => {
                tracing::warn!("a reader stopped without an answer (sent: {}): {}", sent.is_ok(), err.lines().last().unwrap_or(""));
                bail!(crate::auth::bad_request("the read stopped before it finished"))
            }
        }
    })
    .await?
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

/// What a job on `conn` signs in with: its sealed credential, or for `on_behalf_of` short-lived
/// credentials of the person (`subject`) themselves.
pub(crate) async fn credentials_for(state: &crate::state::Shared, conn: &LakeConnection, subject: Option<String>) -> Result<(LakeConfig, Option<LakeSecret>)> {
    Ok(match &conn.config {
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
    })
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
    let (config, secret) = credentials_for(state, conn, subject).await?;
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
        tables: vec![],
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

    /// An ADBC connection makes the server run a native driver, and some connections read with
    /// the server's own identity: only an administrator of the server adds one or tries its
    /// settings (on one's own computer, that is its user).
    fn server_admin(p: &Principal, config: &super::LakeConfig) -> anyhow::Result<()> {
        if config.is_adbc() && !p.is_instance_admin() {
            return Err(crate::auth::forbidden("add ADBC connections: only an administrator of this server can"));
        }
        if config.uses_server_identity() && !p.is_instance_admin() {
            return Err(crate::auth::forbidden("use this server's own AWS identity or disk in a connection: only an administrator of this server can. Give the connection its own keys instead"));
        }
        Ok(())
    }

    /// Times a minute one person may try connections. A test makes the server call a name the
    /// person chose, so it is not a tool for trying many.
    const TESTS_PER_MINUTE: u32 = 10;

    fn count_test(state: &Shared, p: &Principal) -> anyhow::Result<()> {
        state.lake_tests.check_at_most(&p.actor(), crate::auth::now_ms(), TESTS_PER_MINUTE).map_err(|left| {
            anyhow::Error::new(crate::quota::QuotaExceeded {
                kind: crate::quota::QuotaKind::Jobs,
                message: format!("You tried {TESTS_PER_MINUTE} connections in a minute. Try again in {} seconds.", left.div_ceil(1000).max(1)),
            })
        })
    }

    /// `POST /api/spaces/{id}/lake {name, config, secret?, write_secret?}` (owners, people only).
    pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
        Ok(Json(
            blocking(move || {
                if !p.is_person() {
                    return Err(crate::auth::forbidden("add lake connections with a token"));
                }
                let (space, _) = state.auth.require_space(&p, &id, Cap::ManageSpace)?;
                server_admin(&p, &b.config)?;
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

    #[derive(Deserialize)]
    pub struct TestBody {
        config: super::LakeConfig,
        #[serde(default)]
        secret: Option<super::LakeSecret>,
    }

    /// `POST /api/spaces/{id}/lake/test {config, secret?}`: try settings before they are kept.
    /// Answers what they reach; nothing is stored, and the secret is not written anywhere
    /// (owners, people only). The settings meet the same checks as a connection's: structured
    /// fields, and no address this server must not contact.
    pub async fn test_settings(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<TestBody>) -> ApiResult<Json<Value>> {
        crate::ops::authorize_risk(&p, crate::ops::Risk::Write, crate::ops::Mode::Commit)?;
        let (s, pp, i) = (state.clone(), p.clone(), id.clone());
        let config = b.config;
        let (space, config) = blocking(move || {
            if !pp.is_person() {
                return Err(crate::auth::forbidden("test lake connections with a token"));
            }
            let (space, _) = s.auth.require_space(&pp, &i, Cap::ManageSpace)?;
            server_admin(&pp, &config)?;
            config.validate()?;
            count_test(&s, &pp)?;
            Ok((space, config))
        })
        .await?;
        let kind = config.kind();
        let files = config.is_files();
        let job = super::ReaderJob { jti: crate::auth::random_id(), config: config.clone(), secret: b.secret, action: "list".into(), source: None, snapshot: None, sql: None, out: None, extension_dir: Some(state.config.data_dir.join("extensions")), limit: 0, masks: vec![], mask_key: None, tables: vec![] };
        let answer = super::run_job(&job).await;
        state.auth.audit(&p, "lake_connection_tested", Some(&space.org_id), Some(&id), None, json!({ "kind": kind, "ok": answer.is_ok() }));
        let listing = answer?.listing.unwrap_or_default();
        let listing = if files { json!(crate::governance::sourceread::file_entries(&config, &listing)) } else { listing };
        Ok(Json(json!({ "ok": true, "listing": listing })))
    }

    /// `POST /api/spaces/{id}/lake/{conn}/test`: list what the connection reaches (owners).
    pub async fn test(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, conn)): Path<(String, String)>) -> ApiResult<Json<Value>> {
        let (s, pp, i, c) = (state.clone(), p.clone(), id.clone(), conn.clone());
        let (c, secret) = blocking(move || {
            s.auth.require_space(&pp, &i, Cap::ManageSpace)?;
            let c = super::get(&s.auth.store, &c)?.filter(|x| x.space_id == i).ok_or_else(|| crate::auth::not_found("connection not found"))?;
            count_test(&s, &pp)?;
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
        let job = super::ReaderJob { jti: crate::auth::random_id(), config: c.config.clone(), secret, action: "list".into(), source: None, snapshot: None, sql: None, out: None, extension_dir: Some(state.config.data_dir.join("extensions")), limit: 0, masks: vec![], mask_key: None, tables: vec![] };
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

    /// Without accounts, on this computer: its own databases, by address, however it is spelled.
    #[test]
    fn own_databases_are_reached_only_by_a_server_without_accounts() {
        use std::net::ToSocketAddrs;
        let ip = |s: &str| vec![s.parse::<std::net::IpAddr>().unwrap()];
        let accounts = PostgresReach { any: false, own: false };
        let own = PostgresReach { any: false, own: true };
        for a in ["127.0.0.1", "127.8.9.1", "10.0.0.5", "172.16.0.9", "192.168.1.20", "::1", "fd12:3456::1", "::ffff:127.0.0.1", "::ffff:10.0.0.5", "::127.0.0.1"] {
            let e = accounts.check("db", &ip(a), true).unwrap_err().to_string();
            assert!(e.contains("private, loopback or link-local") && e.contains("--allow-private-lake-endpoints"), "{a}: {e}");
            assert!(own.check("db", &ip(a), true).is_ok() && own.check("db", &ip(a), false).is_ok(), "{a}");
        }
        // Never without the operator: metadata services, link-local, and what is no host at all.
        for a in ["169.254.169.254", "::ffff:169.254.169.254", "fe80::1", "fd00:ec2::254", "0.0.0.0", "::", "100.64.0.1", "224.0.0.1", "64:ff9b::7f00:1"] {
            assert!(own.check("db", &ip(a), true).is_err(), "{a}");
        }
        // A name with one address outside is refused whole; no TLS never leaves the network.
        assert!(own.check("db", &[ip("10.0.0.5"), ip("169.254.169.254")].concat(), true).is_err());
        assert!(own.check("db", &[ip("10.0.0.5"), ip("8.8.8.8")].concat(), false).is_err());
        assert!(own.check("db", &ip("8.8.8.8"), false).is_err() && own.check("db", &ip("8.8.8.8"), true).is_ok());
        // Other spellings the system understands resolve first, then meet the same check.
        for host in ["localhost", "2130706433", "0x7f000001", "127.1"] {
            let Ok(found) = (host, 5432).to_socket_addrs() else { continue };
            let found: Vec<std::net::IpAddr> = found.map(|a| a.ip()).collect();
            assert!(found.is_empty() || accounts.check(host, &found, true).is_err(), "{host} as {found:?}");
        }
    }

    /// MySQL and Redshift meet every check a Postgres connection meets.
    #[test]
    fn mysql_and_redshift_meet_the_same_address_rule() {
        for (kind, port) in [("mysql", 3306), ("redshift", 5439)] {
            let config = |host: &str, sslmode: &str| -> LakeConfig { serde_json::from_value(serde_json::json!({ "kind": kind, "host": host, "database": "app", "user": "reader", "sslmode": sslmode })).unwrap() };
            for host in ["mysql://db.example.com", "user@db.example.com", "db.example.com:3306", "db.example.com/app", ""] {
                assert!(config(host, "verify-full").validate().is_err(), "{kind} {host}");
            }
            assert!(config("db.example.com", "prefer").validate().is_err(), "TLS is verify-full or off");
            assert!(config("db.example.com", "verify-full").validate().is_ok());
            assert_eq!(serde_json::to_value(config("db.example.com", "verify-full")).unwrap()["port"], port);
            for host in ["127.0.0.1", "10.0.0.5", "169.254.169.254", "::1", "fd00::1"] {
                assert!(check_network(&config(host, "verify-full")).is_err(), "{kind} {host}");
            }
            assert!(check_network(&config("8.8.8.8", "disable")).is_err(), "{kind} without TLS");
            assert!(check_network(&config("8.8.8.8", "verify-full")).is_ok());
            let c = config("8.8.8.8", "verify-full");
            assert!(c.is_linked() && c.is_read_only() && !c.has_write_user() && !c.uses_server_identity(), "{kind}");
        }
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
