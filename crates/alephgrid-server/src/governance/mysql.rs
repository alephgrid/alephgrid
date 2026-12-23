//! Tables read from MySQL and MariaDB (docs/MYSQL.md). Read only: nothing is written back.
//!
//! * **Connect**: structured fields only (host, port, database, user, TLS mode, a sealed
//!   password), as for Postgres and with the same address rule (`lake::PostgresReach`). The
//!   host is resolved once and the client connects to the checked addresses. TLS is on by
//!   default and checks the server's certificate and host name. The client library would move a
//!   local connection to a Unix socket that the server names; that is off. It never sends a
//!   local file and never sends the password in the clear.
//! * **Session**: read-only, UTC, `utf8mb4`, with time limits kept by the source too.
//! * **Catalog**: the tables and views of the connection's one database, from
//!   `information_schema`. A statement names only what the catalog listed.
//! * **Read**: one `START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY`, so all tables of a
//!   query are read as of one moment (for InnoDB; other engines have no snapshots). Rows are
//!   streamed as the source's own text, then typed by a locked-down DuckDB
//!   (`connectors::finish_read`).
//! * **Stopping**: a read that is dropped closes its connection at once and asks the source to
//!   end the statement ([`Session`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, DriverError, Error, IoError, Opts, OptsBuilder, Row, SslOpts, Value};

use super::connectors::{finish_read, RemoteColumn, RemoteRead, RemoteTable, RowSink};
use super::lake::{self, LakeConfig, LakeSecret};
use super::postgres::{self, SourceEntry, SourceUnavailable};

/// How long connecting and signing in may take.
const CONNECT_SECONDS: u64 = 10;
/// How long one statement of the catalog or a preview may take, in seconds.
const SHORT_SECONDS: u64 = 120;
/// How long reading one table may take, in seconds (the refresh's own deadline is no longer).
const READ_SECONDS: u64 = 1_800;
/// Largest packet taken from the source: a bigger value ends the read.
const MAX_PACKET: usize = 64 * 1024 * 1024;
/// Most tables a listing shows.
const MAX_LISTED: usize = 1_000;

// ------------------------------------------------------------------ names and types

/// A MySQL identifier, quoted.
pub fn qi(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

/// A source type as the link keeps it: without what may change while the data stays the same
/// (display widths, which newer servers dropped, and the list of an `enum` or a `set`).
pub fn plain_type(column_type: &str) -> String {
    let t = column_type.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("").to_string();
    match base.as_str() {
        "enum" | "set" | "year" => base,
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" => if t.contains("unsigned") { format!("{base} unsigned") } else { base },
        _ => t,
    }
}

/// The numbers in the parentheses of a type: `decimal(10,2)` is 10 and 2.
fn digits(ty: &str) -> Vec<u32> {
    ty.split_once('(').and_then(|(_, r)| r.split_once(')')).map(|(d, _)| d.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default()
}

/// The DuckDB type a column is kept as (`ty` from [`plain_type`]). Unsigned integers go one
/// size up, so every value fits. What has no exact match stays text.
pub fn duck_type(ty: &str) -> String {
    let base = ty.split(['(', ' ']).next().unwrap_or("");
    let unsigned = ty.contains("unsigned");
    match (base, unsigned) {
        // `tinyint(1)` too: MySQL's BOOL also holds 2 or -1, which a yes/no column would lose.
        ("tinyint", false) => "TINYINT".into(),
        ("tinyint", true) | ("smallint", false) | ("year", _) => "SMALLINT".into(),
        ("smallint", true) | ("mediumint", _) | ("int" | "integer", false) => "INTEGER".into(),
        ("int" | "integer", true) | ("bigint", false) => "BIGINT".into(),
        ("bigint", true) => "DECIMAL(20,0)".into(),
        ("bit", _) => match digits(ty).first() {
            None | Some(1) => "BOOLEAN".into(),
            Some(n) if *n < 64 => "BIGINT".into(),
            _ => "DECIMAL(20,0)".into(),
        },
        ("decimal" | "numeric", _) => match digits(ty).as_slice() {
            [p] if *p <= 38 => format!("DECIMAL({p},0)"),
            [p, s] if *p <= 38 && s <= p => format!("DECIMAL({p},{s})"),
            _ => "VARCHAR".into(),
        },
        ("float", _) => "FLOAT".into(),
        ("double" | "real", _) => "DOUBLE".into(),
        ("date", _) => "DATE".into(),
        // A DATETIME has no zone and gets none; a TIMESTAMP is a moment, read in UTC.
        ("datetime", _) => "TIMESTAMP".into(),
        ("timestamp", _) => "TIMESTAMPTZ".into(),
        // A MySQL TIME may be negative or over 24 hours; such a column stays text.
        ("time", _) => "TIME".into(),
        ("uuid", _) => "UUID".into(),
        _ => "VARCHAR".into(),
    }
}

/// How a column is selected, so that its value arrives as text that says all of it.
pub fn read_expr(name: &str, ty: &str) -> String {
    let c = format!("t.{}", qi(name));
    match ty.split(['(', ' ']).next().unwrap_or("") {
        // The bytes of a number, not digits.
        "bit" => format!("CAST({c} AS UNSIGNED)"),
        // As text a FLOAT is cut to six digits; as a double it is whole.
        "float" => format!("({c} + 0e0)"),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "vector" => format!("HEX({c})"),
        "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection" => format!("ST_AsText({c})"),
        _ => c,
    }
}

/// A value as the workbook takes it. MySQL's zero date (`0000-00-00`) means no date, so it is
/// no value; a TIMESTAMP was sent in UTC and says so.
pub fn text_of(value: Option<Value>, ty: &str) -> Option<String> {
    let s = match value? {
        Value::NULL => return None,
        Value::Bytes(b) => String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        other => other.as_sql(true).trim_matches('\'').to_string(),
    };
    match ty.split(['(', ' ']).next().unwrap_or("") {
        "date" | "datetime" | "timestamp" if s.starts_with("0000-00-00") => None,
        "timestamp" => Some(format!("{s}+00")),
        _ => Some(s),
    }
}

fn select_sql(t: &RemoteTable, limit: Option<usize>) -> String {
    let cols: Vec<String> = t.columns.iter().map(|c| read_expr(&c.name, &c.ty)).collect();
    let limit = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    format!("SELECT {} FROM {}.{} t{limit}", cols.join(", "), qi(&t.schema), qi(&t.table))
}

// ------------------------------------------------------------------ errors

/// A client error as a sentence. The password is in none of them.
fn my_error(e: Error, doing: &str) -> anyhow::Error {
    let away = |m: String| anyhow::Error::new(SourceUnavailable(format!("{doing}: {m}")));
    match e {
        Error::Server(s) => {
            let msg = format!("{doing}: {} (MySQL error {})", s.message, s.code);
            match s.code {
                // Wrong password, no right to the database or table, no such database.
                1044 | 1045 | 1049 | 1142 | 1143 | 1227 | 1370 | 1698 => crate::auth::bad_request(msg),
                // Too many connections, a lock, shutting down, stopped, out of time.
                1040 | 1053 | 1129 | 1203 | 1205 | 1226 | 1317 | 1969 | 3024 | 3159 => anyhow::Error::new(SourceUnavailable(msg)),
                _ => anyhow!(msg),
            }
        }
        Error::Driver(DriverError::NoClientSslFlagFromServer) => crate::auth::bad_request(format!("{doing}: the server does not offer encryption")),
        Error::Driver(DriverError::UnknownAuthPlugin { name }) => crate::auth::bad_request(format!("{doing}: this user signs in with {name:?}, which is not supported; use a user with caching_sha2_password, mysql_native_password or ed25519")),
        Error::Driver(DriverError::CleartextPluginDisabled) => crate::auth::bad_request(format!("{doing}: the server asked for the password in the clear, which is never sent; use a database user with its own password")),
        Error::Driver(DriverError::PacketTooLarge) => crate::auth::bad_request(format!("{doing}: a value is larger than {} MB", MAX_PACKET / 1024 / 1024)),
        Error::Io(IoError::Tls(t)) => away(format!("the server's certificate was not accepted: {t}")),
        Error::Io(IoError::Io(io)) if io.get_ref().is_some_and(|x| x.is::<rustls::Error>()) => away(format!("the server's certificate was not accepted: {io}")),
        other => away(other.to_string()),
    }
}

// ------------------------------------------------------------------ connecting

/// The settings of a `mysql` lake connection and its opened password, with the addresses the
/// host stands for now, each allowed.
async fn options(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Opts> {
    let LakeConfig::Mysql { host, port, database, user, sslmode, ca_cert } = config else { bail!("not a MySQL connection") };
    let tls = sslmode != "disable";
    let addrs = postgres::resolve(host, *port, tls).await?;
    let ips: Vec<std::net::IpAddr> = addrs.iter().map(|a| a.ip()).collect();
    let ssl = if tls {
        let roots = postgres::roots(ca_cert.as_deref())?;
        Some(SslOpts::default().with_disable_built_in_roots(true).with_root_certs(roots.into_iter().map(|c| c.as_ref().to_vec().into()).collect()))
    } else {
        None
    };
    Ok(OptsBuilder::default()
        .ip_or_hostname(host.clone())
        .tcp_port(*port)
        .resolved_ips(Some(ips))
        .user(Some(user.clone()))
        .pass(secret.and_then(|s| s.secret.clone()))
        .db_name(Some(database.clone()))
        .ssl_opts(ssl)
        // Never a socket the server names, never a file, never a clear password.
        .prefer_socket(false)
        .enable_cleartext_plugin(false)
        .secure_auth(true)
        .max_allowed_packet(Some(MAX_PACKET))
        .stmt_cache_size(0)
        .into())
}

async fn dial(opts: Opts) -> Result<Conn> {
    // The client library builds its TLS settings from the process's provider.
    crate::tls::install();
    tokio::time::timeout(Duration::from_secs(CONNECT_SECONDS), Conn::new(opts))
        .await
        .map_err(|_| SourceUnavailable(format!("the source did not answer within {CONNECT_SECONDS} s")))?
        .map_err(|e| my_error(e, "signing in to the source"))
}

/// Which server and connection a statement runs on.
#[derive(Clone, PartialEq)]
struct Place {
    server: String,
    id: u64,
}

/// A connection whose statement stops when it is dropped. Left alone, the client library would
/// read a dropped result to its end in the background.
struct Session {
    conn: Option<Conn>,
    opts: Opts,
    place: Option<Place>,
    /// A statement was sent and its answer is not read to the end.
    busy: bool,
}

const SERVER_SQL: &str = "SELECT CONCAT(@@hostname, ':', @@port, ':', @@server_id), CONNECTION_ID()";

impl Session {
    async fn open(opts: Opts) -> Result<Session> {
        let mut s = Session { conn: Some(dial(opts.clone()).await?), opts, place: None, busy: false };
        s.set("SET NAMES utf8mb4", "preparing the session").await?;
        s.set("SET SESSION sql_mode = '', time_zone = '+00:00', net_write_timeout = 600, lock_wait_timeout = 10", "preparing the session").await?;
        s.set("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ", "preparing the session").await?;
        s.set("SET SESSION TRANSACTION READ ONLY", "preparing the session").await?;
        s.time_limit(SHORT_SECONDS).await?;
        let at: Vec<(String, u64)> = s.rows(SERVER_SQL, (), "preparing the session").await?;
        s.place = at.into_iter().next().map(|(server, id)| Place { server, id });
        Ok(s)
    }

    fn conn(&mut self) -> Result<&mut Conn> {
        self.conn.as_mut().ok_or_else(|| anyhow!("the connection to the source is closed"))
    }

    async fn set(&mut self, sql: &str, doing: &str) -> Result<()> {
        self.busy = true;
        self.conn()?.query_drop(sql).await.map_err(|e| my_error(e, doing))?;
        self.busy = false;
        Ok(())
    }

    /// How long a statement may run, kept by the source: MySQL counts milliseconds of a SELECT,
    /// MariaDB seconds of any statement. A server that knows neither has only our own limit.
    async fn time_limit(&mut self, seconds: u64) -> Result<()> {
        self.busy = true;
        let conn = self.conn()?;
        for sql in [format!("SET SESSION max_execution_time = {}", seconds * 1000), format!("SET SESSION max_statement_time = {seconds}")] {
            match conn.query_drop(sql).await {
                Ok(()) => break,
                // Unknown system variable: the other kind of server.
                Err(Error::Server(s)) if s.code == 1193 => {}
                Err(e) => return Err(my_error(e, "preparing the session")),
            }
        }
        self.busy = false;
        Ok(())
    }

    /// Rows of a catalog statement with bound values.
    async fn rows<T, P>(&mut self, sql: &str, params: P, doing: &str) -> Result<Vec<T>>
    where
        T: mysql_async::prelude::FromRow + Send + 'static,
        P: Into<mysql_async::Params> + Send,
    {
        self.busy = true;
        let r = self.conn()?.exec(sql, params).await.map_err(|e| my_error(e, doing))?;
        self.busy = false;
        Ok(r)
    }

    /// Stream the rows of `sql` as text, one at a time, to `each`.
    async fn stream(&mut self, sql: &str, columns: &[RemoteColumn], mut each: impl FnMut(Vec<Option<String>>) -> Result<()>) -> Result<()> {
        let doing = "reading the source";
        self.busy = true;
        let conn = self.conn()?;
        let mut result = conn.query_iter(sql).await.map_err(|e| my_error(e, doing))?;
        while let Some(row) = result.next().await.map_err(|e| my_error(e, doing))? {
            let row: Row = row;
            each(row.unwrap_raw().into_iter().zip(columns).map(|(v, c)| text_of(v, &c.ty)).collect())?;
        }
        result.drop_result().await.map_err(|e| my_error(e, doing))?;
        self.busy = false;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else { return };
        if !self.busy {
            return; // Idle: it says goodbye and closes.
        }
        // Outside the async runtime the library cannot read on in the background: the socket
        // closes now.
        let _ = std::thread::Builder::new().name("mysql-close".into()).spawn(move || drop(conn));
        // A statement that sends nothing yet (a sort, a slow view) would not notice.
        if let (Some(place), Ok(rt)) = (self.place.clone(), tokio::runtime::Handle::try_current()) {
            let opts = self.opts.clone();
            rt.spawn(async move {
                if let Err(e) = tokio::time::timeout(Duration::from_secs(2 * CONNECT_SECONDS), stop(opts, place)).await.unwrap_or_else(|_| Err(anyhow!("no answer in time"))) {
                    tracing::debug!("stopping a MySQL statement: {e:#}");
                }
            });
        }
    }
}

/// End the statement at `place`. Behind a balancer this connection may reach another server,
/// where the same number is another statement: then nothing is stopped, and the source's own
/// time limit ends it.
async fn stop(opts: Opts, place: Place) -> Result<()> {
    let mut conn = dial(opts).await?;
    let at: Option<(String, u64)> = conn.query_first(SERVER_SQL).await?;
    if at.is_some_and(|(server, _)| server == place.server) {
        match conn.query_drop(format!("KILL {}", place.id)).await {
            Ok(()) => {}
            // It ended by itself.
            Err(Error::Server(s)) if s.code == 1094 => {}
            Err(e) => return Err(e.into()),
        }
    }
    conn.disconnect().await?;
    Ok(())
}

// ------------------------------------------------------------------ the client

/// A client of one MySQL or MariaDB database, for reads.
pub struct Client {
    session: Session,
    database: String,
}

impl Client {
    pub async fn new(config: &LakeConfig, secret: Option<&LakeSecret>) -> Result<Client> {
        let LakeConfig::Mysql { database, .. } = config else { bail!("not a MySQL connection") };
        Ok(Client { session: Session::open(options(config, secret).await?).await?, database: database.clone() })
    }

    fn missing(&self, schema: &str, table: &str) -> anyhow::Error {
        crate::auth::not_found(format!("the source has no table or view {schema}.{table} this connection may read"))
    }

    /// The tables and views of the connection's database (at most 1,000).
    pub async fn list(&mut self) -> Result<Vec<SourceEntry>> {
        self.entries(MAX_LISTED).await
    }

    /// The names of all its tables and views, for a query.
    pub async fn table_names(&mut self, schema: &str) -> Result<Vec<String>> {
        if schema != self.database {
            return Ok(vec![]);
        }
        Ok(self.entries(20_000).await?.into_iter().map(|e| e.table).collect())
    }

    async fn entries(&mut self, limit: usize) -> Result<Vec<SourceEntry>> {
        let doing = "listing the source's tables";
        let tables: Vec<(String, String, Option<u64>)> = self
            .session
            .rows(
                &format!("SELECT TABLE_NAME AS a, TABLE_TYPE AS b, TABLE_ROWS AS c FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_TYPE IN ('BASE TABLE', 'SYSTEM VERSIONED', 'VIEW') ORDER BY TABLE_NAME LIMIT {limit}"),
                (self.database.clone(),),
                doing,
            )
            .await?;
        let keys: Vec<(String, String)> = self
            .session
            .rows(
                "SELECT TABLE_NAME AS a, COLUMN_NAME AS b FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA = ? AND CONSTRAINT_NAME = 'PRIMARY' ORDER BY TABLE_NAME, ORDINAL_POSITION",
                (self.database.clone(),),
                doing,
            )
            .await?;
        Ok(entries_of(&self.database, tables, keys))
    }

    /// The columns, types and primary key of a table now.
    pub async fn describe(&mut self, schema: &str, table: &str) -> Result<RemoteTable> {
        if schema != self.database {
            return Err(self.missing(schema, table));
        }
        let doing = "reading the source's catalog";
        // The server may compare names without case; the name as it keeps it is the one used.
        let found: Vec<(String, String)> = self.session.rows("SELECT TABLE_NAME AS a, TABLE_TYPE AS b FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?", (schema, table), doing).await?;
        let Some((name, kind)) = found.into_iter().find(|(n, _)| n == table) else { return Err(self.missing(schema, table)) };
        let columns: Vec<(String, String)> = self.session.rows("SELECT COLUMN_NAME AS a, COLUMN_TYPE AS b FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION", (schema, table), doing).await?;
        let key: Vec<String> = self.session.rows("SELECT COLUMN_NAME AS a FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY'", (schema, table), doing).await?;
        if columns.is_empty() {
            bail!(crate::auth::bad_request(format!("the table {schema}.{table} has no columns this connection may read")));
        }
        Ok(RemoteTable { schema: schema.into(), table: name, view: kind == "VIEW", columns: columns_of(columns, &key) })
    }

    /// The first `limit` rows.
    pub async fn first_rows(&mut self, t: &RemoteTable, limit: usize) -> Result<Vec<Vec<Option<String>>>> {
        let mut out = Vec::new();
        self.session
            .stream(&select_sql(t, Some(limit)), &t.columns, |row| {
                out.push(row);
                Ok(())
            })
            .await?;
        Ok(out)
    }

    pub async fn read(&mut self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let read = self.read_all(&[(t.clone(), out.to_path_buf())]).await?;
        read.into_iter().next().ok_or_else(|| anyhow!("nothing was read"))
    }

    /// Read tables whole, all in one snapshot.
    pub async fn read_all(&mut self, tables: &[(RemoteTable, PathBuf)]) -> Result<Vec<RemoteRead>> {
        let doing = "starting the read";
        self.session.time_limit(READ_SECONDS).await?;
        self.session.set("START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY", doing).await?;
        let at: Vec<String> = self.session.rows("SELECT DATE_FORMAT(UTC_TIMESTAMP(6), '%Y-%m-%dT%H:%i:%s.%fZ')", (), doing).await?;
        let snapshot = at.into_iter().next().unwrap_or_default();
        let mut counts = Vec::new();
        for (t, out) in tables {
            // Too large is said before ten million rows are sent, not after.
            let n: Vec<u64> = self.session.rows(&format!("SELECT COUNT(*) FROM (SELECT 1 FROM {}.{} LIMIT {}) x", qi(&t.schema), qi(&t.table), lake::MAX_ROWS + 1), (), "counting the source's rows").await?;
            if n.first().is_some_and(|n| *n > lake::MAX_ROWS) {
                bail!(crate::auth::bad_request(format!("the table {}.{} has more than {} rows, the most a linked table holds", t.schema, t.table, lake::MAX_ROWS)));
            }
            let mut sink = RowSink::create(&out.with_extension("ndjson"), t.columns.len())?;
            self.session
                .stream(&select_sql(t, None), &t.columns, |row| {
                    sink.push(&row)?;
                    if sink.rows % 1_000 == 0 {
                        super::refreshes::note_rows(sink.rows);
                    }
                    Ok(())
                })
                .await?;
            super::refreshes::note_rows(sink.rows);
            counts.push(sink);
        }
        self.session.set("COMMIT", "ending the read").await?;
        let mut reads = Vec::new();
        for (sink, (t, out)) in counts.into_iter().zip(tables) {
            let rows = finish_read(sink, &out.with_extension("ndjson"), out, &t.columns).await?;
            reads.push(RemoteRead {
                rows,
                source_rows: rows,
                snapshot: snapshot.clone(),
                high_water: None,
                replay: "read in one consistent snapshot, marked by the source's clock and the row count; the source has no time travel".into(),
            });
        }
        Ok(reads)
    }
}

fn entries_of(database: &str, tables: Vec<(String, String, Option<u64>)>, keys: Vec<(String, String)>) -> Vec<SourceEntry> {
    let mut by_table: std::collections::HashMap<String, Vec<String>> = Default::default();
    for (t, c) in keys {
        by_table.entry(t).or_default().push(c);
    }
    tables
        .into_iter()
        .map(|(table, kind, rows)| SourceEntry {
            schema: database.to_string(),
            kind: if kind == "VIEW" { "view" } else { "table" }.into(),
            key: by_table.remove(&table).unwrap_or_default(),
            estimated_rows: rows.and_then(|n| i64::try_from(n).ok()).unwrap_or(-1),
            table,
        })
        .collect()
}

fn columns_of(columns: Vec<(String, String)>, key: &[String]) -> Vec<RemoteColumn> {
    columns
        .into_iter()
        .map(|(name, column_type)| {
            let ty = plain_type(&column_type);
            RemoteColumn { key: key.contains(&name), duck: duck_type(&ty), writable: false, name, ty }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_quoted_whole() {
        assert_eq!(qi("orders"), "`orders`");
        assert_eq!(qi("a`; DROP TABLE x; --"), "`a``; DROP TABLE x; --`");
    }

    #[test]
    fn types_keep_every_value() {
        for (source, plain, duck) in [
            ("tinyint(1)", "tinyint", "TINYINT"),
            ("tinyint(3) unsigned", "tinyint unsigned", "SMALLINT"),
            ("smallint unsigned", "smallint unsigned", "INTEGER"),
            ("mediumint", "mediumint", "INTEGER"),
            ("int(11)", "int", "INTEGER"),
            ("int(10) unsigned zerofill", "int unsigned", "BIGINT"),
            ("bigint", "bigint", "BIGINT"),
            ("bigint unsigned", "bigint unsigned", "DECIMAL(20,0)"),
            ("decimal(12,3)", "decimal(12,3)", "DECIMAL(12,3)"),
            ("decimal(65,30)", "decimal(65,30)", "VARCHAR"),
            ("decimal(10,2) unsigned", "decimal(10,2) unsigned", "DECIMAL(10,2)"),
            ("bit(1)", "bit(1)", "BOOLEAN"),
            ("bit(8)", "bit(8)", "BIGINT"),
            ("bit(64)", "bit(64)", "DECIMAL(20,0)"),
            ("float", "float", "FLOAT"),
            ("double", "double", "DOUBLE"),
            ("date", "date", "DATE"),
            ("datetime(6)", "datetime(6)", "TIMESTAMP"),
            ("timestamp", "timestamp", "TIMESTAMPTZ"),
            ("time(3)", "time(3)", "TIME"),
            ("year(4)", "year", "SMALLINT"),
            ("json", "json", "VARCHAR"),
            ("enum('a,b)','c')", "enum", "VARCHAR"),
            ("set('unsigned','x')", "set", "VARCHAR"),
            ("varchar(20)", "varchar(20)", "VARCHAR"),
            ("varbinary(16)", "varbinary(16)", "VARCHAR"),
            ("uuid", "uuid", "UUID"),
            ("point", "point", "VARCHAR"),
        ] {
            assert_eq!(plain_type(source), plain, "{source}");
            assert_eq!(duck_type(&plain_type(source)), duck, "{source}");
        }
    }

    #[test]
    fn values_arrive_as_text_that_says_all_of_them() {
        assert_eq!(read_expr("n", "bit(8)"), "CAST(t.`n` AS UNSIGNED)");
        assert_eq!(read_expr("f", "float"), "(t.`f` + 0e0)");
        assert_eq!(read_expr("b", "varbinary(16)"), "HEX(t.`b`)");
        assert_eq!(read_expr("p", "point"), "ST_AsText(t.`p`)");
        assert_eq!(read_expr("x", "varchar(9)"), "t.`x`");
        let v = |s: &str| Some(Value::Bytes(s.as_bytes().to_vec()));
        assert_eq!(text_of(v("0000-00-00"), "date"), None, "a zero date is no date");
        assert_eq!(text_of(v("0000-00-00 00:00:00"), "datetime"), None);
        assert_eq!(text_of(v("0000-00-00"), "varchar(20)").as_deref(), Some("0000-00-00"), "text is left alone");
        assert_eq!(text_of(v("2026-12-23 10:00:00"), "timestamp").as_deref(), Some("2026-12-23 10:00:00+00"));
        assert_eq!(text_of(v("2026-12-23 10:00:00"), "datetime").as_deref(), Some("2026-12-23 10:00:00"));
        assert_eq!(text_of(Some(Value::NULL), "int"), None);
        assert_eq!(text_of(Some(Value::Bytes(vec![0x61, 0xff])), "text").as_deref(), Some("a\u{fffd}"));
    }

    #[test]
    fn a_read_names_only_quoted_columns() {
        let t = RemoteTable { schema: "shop".into(), table: "my`orders".into(), view: false, columns: columns_of(vec![("id".into(), "bigint unsigned".into()), ("flag".into(), "bit(1)".into())], &["id".into()]) };
        assert_eq!(select_sql(&t, Some(50)), "SELECT t.`id`, CAST(t.`flag` AS UNSIGNED) FROM `shop`.`my``orders` t LIMIT 50");
        assert_eq!(t.key(), vec![0]);
        assert!(t.columns.iter().all(|c| !c.writable), "nothing is written back");
    }

    #[test]
    fn a_listing_carries_keys_in_order() {
        let e = entries_of(
            "shop",
            vec![("lines".into(), "BASE TABLE".into(), Some(12)), ("totals".into(), "VIEW".into(), None)],
            vec![("lines".into(), "order_id".into()), ("lines".into(), "line".into())],
        );
        assert_eq!((e[0].key.join(","), e[0].kind.as_str(), e[0].estimated_rows), ("order_id,line".into(), "table", 12));
        assert_eq!((e[1].key.len(), e[1].kind.as_str(), e[1].estimated_rows), (0, "view", -1));
    }

    #[test]
    fn errors_say_what_to_do_and_hold_no_password() {
        let server = |code: u16| my_error(Error::Server(mysql_async::ServerError { code, message: "Access denied for user 'r'@'h' (using password: YES)".into(), state: "28000".into() }), "signing in to the source");
        assert!(server(1045).downcast_ref::<crate::auth::Denied>().is_some());
        assert!(server(1040).downcast_ref::<SourceUnavailable>().is_some());
        assert!(my_error(Error::Driver(DriverError::CleartextPluginDisabled), "signing in").to_string().contains("never sent"));
    }
}
