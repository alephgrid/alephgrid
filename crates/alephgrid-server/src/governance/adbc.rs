//! Tables read through ADBC drivers, and Arrow files people upload (docs/ADBC_AND_ARROW.md).
//!
//! * **A driver is a native library**, so it loads only from the list given when the server
//!   starts (`--adbc-driver NAME=PROTOCOL:PATH`). A connection names a driver on that list; no
//!   request can carry a path. The list is empty unless the operator fills it.
//! * **Settings are fields, not a URI or options**: host, port, database, user, encryption. The
//!   address handed to the driver is put together here, so nothing typed can add an option that
//!   names another host or a file. The host meets the same address rule as a Postgres source's
//!   ([`lake::PostgresReach`]).
//! * **A driver never runs in the server's own process.** `alephgrid arrow-reader` loads it with
//!   an empty environment and a deadline, gets the password on stdin, and leaves a Parquet file.
//!   A driver that crashes ends that process and the one read. Uploaded Arrow files are decoded
//!   by the same process, for the same reason.
//! * **No typed SQL reaches the source.** The only statement sent is `SELECT *` from a table the
//!   driver itself listed; a person's query runs over copies (`sourceread.rs`).
//! * Record batches go to Parquet column by column (`alephgrid_core::arrowio`), and the rest is
//!   the path of every linked table. Nothing is ever written back.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use adbc_core::options::{AdbcVersion, ObjectDepth, OptionConnection, OptionDatabase, OptionValue};
use adbc_core::{Connection as _, Database as _, Driver as _, Statement as _};
use adbc_driver_manager::{ManagedConnection, ManagedDriver};
use alephgrid_core::arrowio;
use anyhow::{anyhow, bail, Context, Result};
use duckdb::arrow::array::{Array, ArrayRef, AsArray, StringArray};
use duckdb::arrow::datatypes::{DataType, Field};
use serde::{Deserialize, Serialize};
use sha2::Digest;

use super::connectors::{RemoteColumn, RemoteRead, RemoteTable};
use super::lake::{self, LakeConfig, LakeSecret};
use super::postgres::SourceEntry;

// ------------------------------------------------------------------ the operator's list

/// How a driver is addressed. Only addresses this server can put together and check itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Postgresql,
    FlightSql,
}

impl Protocol {
    pub fn port(self) -> u16 {
        match self {
            Protocol::Postgresql => 5432,
            Protocol::FlightSql => 443,
        }
    }
}

/// One allowed driver.
#[derive(Debug, Clone, PartialEq)]
pub struct Driver {
    pub name: String,
    pub protocol: Protocol,
    pub library: PathBuf,
}

/// The drivers this server may load: set once by `main`, empty unless the operator named some.
static DRIVERS: RwLock<Vec<Driver>> = RwLock::new(Vec::new());

pub fn allow(drivers: Vec<Driver>) {
    *DRIVERS.write().unwrap_or_else(|e| e.into_inner()) = drivers;
}

pub fn drivers() -> Vec<Driver> {
    DRIVERS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn driver(name: &str) -> Result<Driver> {
    drivers().into_iter().find(|d| d.name == name).ok_or_else(|| crate::auth::bad_request(format!("this server has no ADBC driver named {name:?}; the person running it names the ones it may use")))
}

/// Read the `--adbc-driver` entries: `NAME=PROTOCOL:PATH`, each path an absolute one to a
/// library that is there now.
pub fn parse_drivers(list: &[String]) -> Result<Vec<Driver>> {
    let mut out: Vec<Driver> = Vec::new();
    for entry in list.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        let (name, rest) = entry.split_once('=').with_context(|| format!("--adbc-driver takes NAME=PROTOCOL:PATH, not {entry:?}"))?;
        let (protocol, path) = rest.split_once(':').with_context(|| format!("--adbc-driver takes NAME=PROTOCOL:PATH, not {entry:?}"))?;
        if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            bail!("--adbc-driver: the name {name:?} must be 1 to 40 letters, digits, - or _");
        }
        if out.iter().any(|d| d.name == name) {
            bail!("--adbc-driver names {name:?} twice");
        }
        let protocol = match protocol {
            "postgresql" => Protocol::Postgresql,
            "flight_sql" => Protocol::FlightSql,
            other => bail!("--adbc-driver: the protocol of {name:?} is postgresql or flight_sql, not {other:?}"),
        };
        let library = PathBuf::from(path);
        if !library.is_absolute() || !library.is_file() {
            bail!("--adbc-driver: {name:?} needs the absolute path of a library that exists, not {path:?}");
        }
        out.push(Driver { name: name.into(), protocol, library });
    }
    Ok(out)
}

/// Refuse settings outside the allowed shapes.
pub fn validate(config: &LakeConfig) -> Result<()> {
    let LakeConfig::Adbc { driver: name, host, database, user, sslmode, .. } = config else { bail!("not an ADBC connection") };
    let d = driver(name)?;
    lake::pg_host_ok(host)?;
    for (value, what) in [(database, "database"), (user, "user")] {
        if !value.is_empty() || d.protocol == Protocol::Postgresql {
            lake::pg_name_ok(value, what)?;
        }
    }
    if !matches!(sslmode.as_str(), "verify-full" | "disable") {
        bail!(crate::auth::bad_request("sslmode is verify-full (TLS with the certificate checked) or disable"));
    }
    Ok(())
}

/// The port a connection goes to: its own, or its driver's usual one.
pub fn port_of(config: &LakeConfig) -> Result<u16> {
    let LakeConfig::Adbc { driver: name, port, .. } = config else { bail!("not an ADBC connection") };
    Ok(if *port == 0 { driver(name)?.protocol.port() } else { *port })
}

// ------------------------------------------------------------------ the server's side

/// What the reader process is asked to do (on its stdin: it holds the password).
#[derive(Serialize, Deserialize)]
#[serde(tag = "job", rename_all = "snake_case")]
enum Job {
    /// Make the Parquet copy of an uploaded Arrow file.
    Arrow { path: PathBuf },
    Adbc { target: Target, action: Action },
}

#[derive(Serialize, Deserialize)]
struct Target {
    library: PathBuf,
    protocol: Protocol,
    host: String,
    /// The address `host` had when it was checked. The Postgres driver connects to this one.
    address: IpAddr,
    port: u16,
    database: String,
    user: String,
    password: Option<String>,
    tls: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    List,
    /// Read a table: at most `limit` rows into `out`, or only its columns without it.
    Read { schema: String, table: String, out: Option<PathBuf>, limit: u64 },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Reply {
    error: Option<String>,
    #[serde(default)]
    tables: Vec<Listed>,
    #[serde(default)]
    columns: Vec<Column>,
    #[serde(default)]
    rows: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Listed {
    schema: String,
    table: String,
    view: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Column {
    name: String,
    /// The source's type, or the Arrow type when the driver does not say.
    ty: String,
    /// The type in the workbook.
    duck: String,
}

async fn run(job: &Job) -> Result<Reply> {
    let text = lake::run_child("arrow-reader", vec![], serde_json::to_vec(job)?).await?;
    let reply: Reply = serde_json::from_str(&text).context("the reader stopped before it answered")?;
    match reply.error {
        Some(e) => bail!(crate::auth::bad_request(e)),
        None => Ok(reply),
    }
}

/// Make the Parquet copy of an uploaded Arrow file in the reader process, where a damaged or
/// hostile file can end only that process. The engine then reads the copy.
pub async fn copy_arrow_file(path: &Path) -> Result<()> {
    run(&Job::Arrow { path: path.to_path_buf() }).await.map(|_| ())
}

/// One ADBC connection, for reads.
pub struct Client {
    config: LakeConfig,
    password: Option<String>,
}

impl Client {
    pub fn new(config: &LakeConfig, secret: Option<&LakeSecret>) -> Client {
        Client { config: config.clone(), password: secret.and_then(|s| s.secret.clone()) }
    }

    /// The settings with the driver's library, and the host's address checked now.
    async fn target(&self) -> Result<Target> {
        validate(&self.config)?;
        let LakeConfig::Adbc { driver: name, host, database, user, sslmode, .. } = &self.config else { bail!("not an ADBC connection") };
        let (d, port, tls) = (driver(name)?, port_of(&self.config)?, sslmode != "disable");
        let h = host.clone();
        let address = tokio::task::spawn_blocking(move || lake::reachable(&h, port, tls)).await??;
        Ok(Target { library: d.library, protocol: d.protocol, host: host.clone(), address, port, database: database.clone(), user: user.clone(), password: self.password.clone(), tls })
    }

    async fn ask(&self, action: Action) -> Result<Reply> {
        run(&Job::Adbc { target: self.target().await?, action }).await
    }

    pub async fn list(&self) -> Result<Vec<SourceEntry>> {
        let r = self.ask(Action::List).await?;
        Ok(r.tables.into_iter().map(|t| SourceEntry { schema: t.schema, table: t.table, kind: if t.view { "view" } else { "table" }.into(), key: vec![], estimated_rows: -1 }).collect())
    }

    fn table(schema: &str, table: &str, r: Reply) -> RemoteTable {
        RemoteTable {
            schema: schema.into(),
            table: table.into(),
            view: r.tables.first().is_some_and(|t| t.view),
            columns: r.columns.into_iter().map(|c| RemoteColumn { name: c.name, ty: c.ty, key: false, writable: false, duck: c.duck }).collect(),
        }
    }

    pub async fn describe(&self, schema: &str, table: &str) -> Result<RemoteTable> {
        let r = self.ask(Action::Read { schema: schema.into(), table: table.into(), out: None, limit: 0 }).await?;
        Ok(Self::table(schema, table, r))
    }

    /// The first `limit` rows, into `out`.
    pub async fn first_rows(&self, schema: &str, table: &str, out: &Path, limit: u64) -> Result<RemoteTable> {
        let r = self.ask(Action::Read { schema: schema.into(), table: table.into(), out: Some(out.into()), limit }).await?;
        Ok(Self::table(schema, table, r))
    }

    pub async fn read(&self, t: &RemoteTable, out: &Path) -> Result<RemoteRead> {
        let r = self.ask(Action::Read { schema: t.schema.clone(), table: t.table.clone(), out: Some(out.into()), limit: lake::MAX_ROWS + 1 }).await?;
        if r.rows > lake::MAX_ROWS {
            bail!(crate::auth::bad_request(format!("{} has more rows than a linked table holds ({}); read less of it", t.table, lake::MAX_ROWS)));
        }
        // The table was described a moment earlier, over another connection.
        if !t.columns.iter().map(|c| (&c.name, &c.ty)).eq(r.columns.iter().map(|c| (&c.name, &c.ty))) {
            bail!(crate::auth::conflict(format!("the columns of {} changed while it was read; try again", t.table)));
        }
        let f = out.to_path_buf();
        let snapshot = tokio::task::spawn_blocking(move || -> Result<String> {
            let mut h = sha2::Sha256::new();
            std::io::copy(&mut std::fs::File::open(f)?, &mut h)?;
            Ok(format!("sha256:{:x}", h.finalize()))
        })
        .await??;
        Ok(RemoteRead {
            rows: r.rows,
            source_rows: r.rows,
            snapshot,
            high_water: None,
            replay: "an ADBC read is marked by the digest of the rows it brought; the source is not asked to keep them".into(),
        })
    }
}

// ------------------------------------------------------------------ the reader's side

/// `alephgrid arrow-reader`: read one job from stdin, answer on stdout, exit.
pub fn reader_main() -> Result<()> {
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let job: Job = serde_json::from_str(&input).context("the reader job")?;
    let reply = match &job {
        Job::Arrow { path } => {
            bound_memory();
            arrowio::parquet_copy(path).map(|_| Reply::default()).map_err(|e| format!("{e:#}"))
        }
        Job::Adbc { target, action } => in_scratch(|dir| act(target, action, dir)).map_err(|e| without_password(&format!("{e:#}"), target.password.as_deref())),
    };
    let reply = reply.unwrap_or_else(|e| Reply { error: Some(e), ..Default::default() });
    // On a line of its own, whatever a driver printed before.
    println!("\n{}", serde_json::to_string(&reply)?);
    Ok(())
}

/// A file can claim to hold far more than it does; past this the reader fails, not the machine.
fn bound_memory() {
    #[cfg(target_os = "linux")]
    unsafe {
        let most = libc::rlimit { rlim_cur: 8 << 30, rlim_max: 8 << 30 };
        libc::setrlimit(libc::RLIMIT_AS, &most);
    }
}

/// Run `f` with a directory only this user can open, removed afterwards.
fn in_scratch<T>(f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let dir = std::env::temp_dir().join(format!("alephgrid-reader-{}", crate::auth::random_id()));
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    alephgrid_auth::private::create_dir(&b, &dir)?;
    let out = f(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// A driver's message, without the password it may quote from its address.
fn without_password(message: &str, password: Option<&str>) -> String {
    match password.filter(|p| !p.is_empty()) {
        Some(p) => message.replace(p, "…").replace(&encoded(p), "…"),
        None => message.to_string(),
    }
}

/// `s` with everything but letters, digits, `-`, `_`, `.` and `~` percent-encoded.
fn encoded(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn driver_error(what: &str) -> impl Fn(adbc_core::error::Error) -> anyhow::Error + '_ {
    move |e| anyhow!("{what}: {}", e.message.trim())
}

/// The address and options for the driver's database.
fn address(t: &Target, certificates: Option<&Path>) -> Vec<(OptionDatabase, OptionValue)> {
    let host = if t.host.parse::<std::net::Ipv6Addr>().is_ok() { format!("[{}]", t.host) } else { t.host.clone() };
    match t.protocol {
        Protocol::Postgresql => {
            let mut uri = format!("postgresql://{}", encoded(&t.user));
            if let Some(p) = &t.password {
                uri.push_str(&format!(":{}", encoded(p)));
            }
            // `hostaddr`: the address that was checked, not what the name stands for now.
            uri.push_str(&format!(
                "@{host}:{}/{}?hostaddr={}&connect_timeout=30&application_name=alephgrid&gssencmode=disable&passfile=%2Fdev%2Fnull&options={}&sslmode={}",
                t.port,
                encoded(&t.database),
                encoded(&t.address.to_string()),
                encoded("-c default_transaction_read_only=on"),
                if t.tls { "verify-full" } else { "disable" },
            ));
            if let Some(c) = certificates {
                uri.push_str(&format!("&sslrootcert={}", encoded(&c.to_string_lossy())));
            }
            // This driver takes the user and the password only in its address.
            vec![(OptionDatabase::Uri, uri.into())]
        }
        Protocol::FlightSql => {
            let mut v = vec![(OptionDatabase::Uri, format!("{}://{host}:{}", if t.tls { "grpc+tls" } else { "grpc+tcp" }, t.port).into())];
            if !t.user.is_empty() {
                v.push((OptionDatabase::Username, t.user.as_str().into()));
            }
            if let Some(p) = &t.password {
                v.push((OptionDatabase::Password, p.as_str().into()));
            }
            v
        }
    }
}

/// The system's certificate authorities as a PEM file: a driver's own TLS library may look for
/// them where they are not.
fn system_certificates(dir: &Path) -> Result<PathBuf> {
    use base64::Engine;
    let mut pem = String::new();
    for c in rustls_native_certs::load_native_certs().certs {
        let text = base64::engine::general_purpose::STANDARD.encode(&c);
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        for line in text.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line)?);
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
    }
    let file = dir.join("roots.pem");
    std::fs::write(&file, pem)?;
    Ok(file)
}

fn connect(t: &Target, dir: &Path) -> Result<ManagedConnection> {
    let load = |v| ManagedDriver::load_dynamic_from_filename(&t.library, None, v);
    let mut driver = load(AdbcVersion::V110).or_else(|_| load(AdbcVersion::V100)).map_err(driver_error("The driver could not be loaded"))?;
    let certificates = if t.tls && t.protocol == Protocol::Postgresql { Some(system_certificates(dir)?) } else { None };
    let failed = driver_error("The source could not be reached");
    let database = driver.new_database_with_opts(address(t, certificates.as_deref())).map_err(&failed)?;
    let mut options: Vec<(OptionConnection, OptionValue)> = Vec::new();
    if t.protocol == Protocol::FlightSql && !t.database.is_empty() {
        options.push((OptionConnection::CurrentCatalog, t.database.as_str().into()));
    }
    database.new_connection_with_opts(options).map_err(&failed)
}

fn act(t: &Target, action: &Action, dir: &Path) -> Result<Reply> {
    let mut conn = connect(t, dir)?;
    let catalog = Some(t.database.as_str()).filter(|d| !d.is_empty());
    let Action::Read { schema, table, out, limit } = action else {
        return Ok(Reply { tables: tables(&conn, catalog, None)?, ..Default::default() });
    };
    // Only a table the driver lists, by its exact name, is ever put into a statement.
    let found = tables(&conn, catalog, Some(table))?.into_iter().find(|x| &x.schema == schema && &x.table == table).ok_or_else(|| anyhow!("The source has no table {schema}.{table} that this connection can see."))?;
    let quoted = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let name = if schema.is_empty() { quoted(table) } else { format!("{}.{}", quoted(schema), quoted(table)) };
    let failed = driver_error("The table could not be read");
    let mut statement = conn.new_statement().map_err(&failed)?;
    statement.set_sql_query(format!("SELECT * FROM {name}")).map_err(&failed)?;
    let batches = statement.execute().map_err(&failed)?;
    let types: Vec<String> = batches.schema().fields().iter().map(|f| source_type(f)).collect();
    let file = out.clone().unwrap_or_else(|| dir.join("columns.parquet"));
    let written = arrowio::to_parquet(batches, &file, Some(*limit), exact_numbers)?;
    let kept = super::sourceread::columns_of(&file)?;
    let columns = written.columns.into_iter().zip(types).zip(kept).map(|(((name, _), ty), (_, duck))| Column { name, ty, duck }).collect();
    Ok(Reply { error: None, tables: vec![found], columns, rows: written.rows })
}

/// The source's own name for a column's type, when the driver passes it on.
fn source_type(f: &Field) -> String {
    match f.data_type() {
        DataType::List(of) | DataType::LargeList(of) => format!("{}[]", source_type(of)),
        ty => f.metadata().get("ADBC:postgresql:typname").cloned().unwrap_or_else(|| ty.to_string()),
    }
}

/// The Postgres driver brings `numeric` as text, because Arrow has no number without a fixed
/// size. It is kept as `DOUBLE`, as the built-in Postgres source keeps it.
fn exact_numbers(f: &Field) -> Option<DataType> {
    (f.data_type() == &DataType::Utf8 && source_type(f) == "numeric").then_some(DataType::Float64)
}

/// Tables and views the driver lists in one catalog (the only one, when none is named).
/// `named` narrows the driver's own search; it is a pattern there, so callers compare names.
fn tables(conn: &ManagedConnection, catalog: Option<&str>, named: Option<&str>) -> Result<Vec<Listed>> {
    let batches = conn.get_objects(ObjectDepth::Tables, catalog, None, named, None, None).map_err(driver_error("The tables could not be listed"))?;
    let mut out = Vec::new();
    let mut catalogs = std::collections::BTreeSet::new();
    for b in batches {
        let b = b?;
        let names = texts(b.column(0))?;
        for (i, schemas) in lists(b.column(1))? {
            let schemas = schemas.as_struct_opt().ok_or_else(unexpected)?;
            let schema_names = texts(schemas.column(0))?;
            for (j, found) in lists(schemas.column(1))? {
                let schema = if schema_names.is_null(j) { "" } else { schema_names.value(j) };
                let found = found.as_struct_opt().ok_or_else(unexpected)?;
                let (table_names, kinds) = (texts(found.column(0))?, texts(found.column(1))?);
                for k in 0..found.len() {
                    let kind = if kinds.is_null(k) { "table".into() } else { kinds.value(k).to_lowercase() };
                    let own = matches!(schema.to_lowercase().as_str(), "pg_catalog" | "information_schema" | "pg_toast");
                    if own || kind.contains("toast") || kind.contains("system") || !(kind.contains("table") || kind.contains("view")) {
                        continue;
                    }
                    catalogs.insert(if names.is_null(i) { String::new() } else { names.value(i).to_string() });
                    out.push(Listed { schema: schema.into(), table: table_names.value(k).into(), view: kind.contains("view") });
                }
            }
        }
    }
    if catalogs.len() > 1 {
        bail!("The source has several catalogs ({}). Give one as the connection's database.", catalogs.into_iter().take(10).collect::<Vec<_>>().join(", "));
    }
    out.sort_by(|a, b| (&a.schema, &a.table).cmp(&(&b.schema, &b.table)));
    Ok(out)
}

fn unexpected() -> anyhow::Error {
    anyhow!("the driver listed its tables in a shape this server does not know")
}

fn texts(a: &ArrayRef) -> Result<StringArray> {
    let a = duckdb::arrow::compute::cast(a, &DataType::Utf8)?;
    Ok(a.as_string_opt::<i32>().ok_or_else(unexpected)?.clone())
}

/// Each list of a list column that has one, with its row.
fn lists(a: &ArrayRef) -> Result<Vec<(usize, ArrayRef)>> {
    let l = a.as_list_opt::<i32>().ok_or_else(unexpected)?;
    Ok((0..l.len()).filter(|i| !l.is_null(*i)).map(|i| (i, l.value(i))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(protocol: Protocol) -> Target {
        Target { library: "/x".into(), protocol, host: "db.example.com".into(), address: "203.0.113.7".parse().unwrap(), port: 5433, database: "app".into(), user: "reader".into(), password: Some("p@ss/w?rd&host=evil".into()), tls: true }
    }

    fn uri(t: &Target) -> String {
        match address(t, Some(Path::new("/tmp/r.pem"))).remove(0).1 {
            OptionValue::String(s) => s,
            _ => panic!("an address is text"),
        }
    }

    #[test]
    fn the_operators_list_is_read_strictly() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("libdriver.so");
        std::fs::write(&lib, "").unwrap();
        let p = lib.display();
        let ok = parse_drivers(&[format!("main=postgresql:{p}"), format!("lake=flight_sql:{p}"), String::new()]).unwrap();
        assert_eq!(ok.iter().map(|d| (d.name.as_str(), d.protocol)).collect::<Vec<_>>(), [("main", Protocol::Postgresql), ("lake", Protocol::FlightSql)]);
        for bad in [format!("{p}"), format!("main={p}"), format!("main=sqlite:{p}"), "main=postgresql:libdriver.so".into(), "main=postgresql:/no/such/lib.so".into(), format!("a b=postgresql:{p}"), format!("=postgresql:{p}")] {
            assert!(parse_drivers(std::slice::from_ref(&bad)).is_err(), "{bad}");
        }
        assert!(parse_drivers(&[format!("a=postgresql:{p}"), format!("a=postgresql:{p}")]).is_err());
        assert!(parse_drivers(&[]).unwrap().is_empty());
    }

    #[test]
    fn a_password_adds_no_options_to_the_address() {
        let u = uri(&target(Protocol::Postgresql));
        assert!(u.starts_with("postgresql://reader:p%40ss%2Fw%3Frd%26host%3Devil@db.example.com:5433/app?hostaddr=203.0.113.7&"), "{u}");
        assert!(u.contains("&sslmode=verify-full&sslrootcert=%2Ftmp%2Fr.pem") && u.contains("default_transaction_read_only%3Don"));
        assert_eq!(uri(&target(Protocol::FlightSql)), "grpc+tls://db.example.com:5433");
        let e = without_password("could not open p@ss/w?rd&host=evil or p%40ss%2Fw%3Frd%26host%3Devil", Some("p@ss/w?rd&host=evil"));
        assert_eq!(e, "could not open … or …");
    }

    #[test]
    fn settings_carry_no_path_and_name_a_driver_on_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("libdriver.so");
        std::fs::write(&lib, "").unwrap();
        allow(vec![Driver { name: "main".into(), protocol: Protocol::Postgresql, library: lib.clone() }]);
        let config = |change: &[(&str, &str)]| -> LakeConfig {
            let mut v = serde_json::json!({ "kind": "adbc", "driver": "main", "host": "db.example.com", "database": "app", "user": "reader" });
            for (k, x) in change {
                v[*k] = (*x).into();
            }
            serde_json::from_value(v).unwrap()
        };
        assert!(validate(&config(&[])).is_ok());
        assert_eq!(port_of(&config(&[])).unwrap(), 5432);
        let path = lib.to_string_lossy().to_string();
        for bad in [("driver", path.as_str()), ("driver", "other"), ("host", "a,b"), ("host", "a?host=b"), ("host", "u@h"), ("host", "/var/run"), ("database", "app?host=b"), ("database", ""), ("user", ""), ("sslmode", "prefer")] {
            assert!(validate(&config(&[bad])).is_err(), "{bad:?}");
        }
        // A setting nobody asked for is not kept.
        let v = serde_json::to_value(config(&[("library", "/tmp/evil.so"), ("uri", "file:///etc")])).unwrap();
        assert!(v.get("library").is_none() && v.get("uri").is_none());
        assert!(!config(&[]).is_postgres() && config(&[]).is_linked());
        allow(vec![]);
        assert!(validate(&config(&[])).is_err(), "off when the list is empty");
    }
}
