//! Reads of a source that are not one whole table: the first rows before anything is added, the
//! result of a query, and files in a bucket. Each comes in as a linked table (`sources.rs`)
//! that is read again whole and is never written back.
//!
//! * **A query never reaches the source.** The person's SQL passes the same policy as every
//!   query of a workbook (`sqlpolicy`: one `SELECT`, no file, network or system functions),
//!   and may name only tables of one schema that the read credential may select. The server
//!   reads those tables with its own statements, all in one snapshot, and the query runs over
//!   the copies in the reader process (`lake::spawn_reader`), which has no network, a memory
//!   limit and a deadline. So a query costs a read of its tables, each up to
//!   [`postgres::MAX_ROWS`] rows.
//! * **Files** are read by the reader process too, with the bucket and prefix of the connection
//!   as the only place it may reach. The list of files read is the marker of the read.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;

use alephgrid_core::SourceLink;

use super::connectors::{self, Fetched, RemoteRead, Source};
use super::lake::{self, LakeConfig, LakeConnection, LakeSecret, ReaderJob};
use super::postgres::{self, SourceEntry};
use super::sources;
use crate::state::Shared;

/// Rows a preview shows.
pub const PREVIEW_ROWS: usize = 50;

/// The first rows of a source's table, files or query, before anything is added.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct SourcePreview {
    pub columns: Vec<SourcePreviewColumn>,
    /// Each value as text; `null` is no value.
    pub rows: Vec<Vec<Option<String>>>,
    /// Why there are no rows to show, when the source has no cheap way to read a few.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct SourcePreviewColumn {
    pub name: String,
    /// The type it gets in the workbook.
    pub sql_type: String,
    /// Its type at the source.
    pub source_type: String,
    /// Part of the source's key.
    pub key: bool,
}

/// Read the first rows of `table`, or of the result of `query`.
pub async fn preview(state: &Shared, workbook: &str, conn: &LakeConnection, subject: Option<&str>, schema: &str, table: &str, query: Option<&str>) -> Result<SourcePreview> {
    if query.is_none() && conn.config.is_postgres() {
        let secret = connectors::secret_of(state, conn).await?;
        let client = postgres::connect_read(&conn.config, secret.as_ref()).await?;
        let t = postgres::describe(&client, schema, table).await?;
        let rows = postgres::first_rows(&client, &t, PREVIEW_ROWS).await?;
        let columns = t.columns.iter().map(|c| SourcePreviewColumn { name: c.name.clone(), sql_type: postgres::duck_type(&c.ty), source_type: c.ty.clone(), key: c.key.is_some() }).collect();
        return Ok(SourcePreview { columns, rows, note: None });
    }
    if query.is_none() && conn.config.is_adbc() {
        let secret = connectors::secret_of(state, conn).await?;
        let file = sources::scratch(state, workbook)?;
        let read = async {
            let t = super::adbc::Client::new(&conn.config, secret.as_ref()).first_rows(schema, table, &file, PREVIEW_ROWS as u64).await?;
            let f = file.clone();
            let rows = tokio::task::spawn_blocking(move || text_rows(&f, PREVIEW_ROWS)).await??;
            let columns = t.columns.into_iter().map(|c| SourcePreviewColumn { name: c.name, sql_type: c.duck, source_type: c.ty, key: c.key }).collect();
            Ok(SourcePreview { columns, rows, note: None })
        }
        .await;
        sources::drop_scratch(&file);
        return read;
    }
    if query.is_none() && !conn.config.is_files() {
        let secret = connectors::secret_of(state, conn).await?;
        let mut src = Source::open(&connectors::Cred::read(Some(state), conn, secret, subject)).await?;
        let t = src.describe(schema, table).await?;
        let first = src.first_rows(&t, PREVIEW_ROWS).await?;
        let columns = t.columns.iter().map(|c| SourcePreviewColumn { name: c.name.clone(), sql_type: c.duck.clone(), source_type: c.ty.clone(), key: c.key }).collect();
        return Ok(match first {
            Some(rows) => SourcePreview { columns, rows, note: None },
            None => SourcePreview { columns, rows: vec![], note: Some("This kind of source shows its columns before you add it, not its rows.".into()) },
        });
    }
    let file = sources::scratch(state, workbook)?;
    let read = async {
        match query {
            Some(sql) => {
                let secret = connectors::secret_of(state, conn).await?;
                run_query(state, conn, secret.as_ref(), schema, sql, PREVIEW_ROWS as u64, &file).await?;
            }
            None => {
                read_files(state, conn, subject, table, PREVIEW_ROWS as u64, &file).await?;
            }
        }
        let f = file.clone();
        tokio::task::spawn_blocking(move || -> Result<SourcePreview> {
            let columns = columns_of(&f)?.into_iter().map(|(name, ty)| SourcePreviewColumn { name, sql_type: ty.clone(), source_type: ty, key: false }).collect();
            Ok(SourcePreview { columns, rows: text_rows(&f, PREVIEW_ROWS)?, note: None })
        })
        .await?
    }
    .await;
    sources::drop_scratch(&file);
    read
}

// ------------------------------------------------------------------ a query

/// Check a person's query over the tables `names` of one schema. Returns the statement to run
/// and the tables it reads.
fn check_query(names: &[String], sql: &str) -> Result<(String, Vec<String>)> {
    if sql.len() > 100_000 {
        bail!(crate::auth::bad_request("the query is longer than 100,000 characters"));
    }
    let parser = duckdb::Connection::open_in_memory()?;
    let checked = alephgrid_core::sqlpolicy::check_select(&parser, names, sql).map_err(|e| crate::auth::bad_request(format!("{e:#}").replace("in this workbook", "in this schema")))?;
    if let Some(p) = checked.params.first() {
        bail!(crate::auth::bad_request(format!("write the value itself instead of ${p}: a source's query has no parameters")));
    }
    if checked.sources.is_empty() {
        bail!(crate::auth::bad_request("the query reads none of the source's tables"));
    }
    // Names differ only by case at some sources; a query here could not tell them apart.
    if let Some(t) = checked.sources.iter().find(|t| names.iter().filter(|n| n.eq_ignore_ascii_case(t)).count() > 1) {
        bail!(crate::auth::bad_request(format!("the schema has several tables called {t} that differ only in upper and lower case; read one as a table instead")));
    }
    Ok((checked.sql, checked.sources))
}

/// What reading a query's tables found.
struct QueryRead {
    rows: u64,
    snapshot: String,
    tables: Vec<String>,
    how: &'static str,
}

/// Run `sql` over tables of `schema` into `out` (Parquet), at most `limit` rows.
async fn run_query(state: &Shared, conn: &LakeConnection, secret: Option<&LakeSecret>, schema: &str, sql: &str, limit: u64, out: &Path) -> Result<QueryRead> {
    if !state.config.allow_sql {
        bail!(crate::auth::forbidden("run SQL: it is turned off on this server"));
    }
    let dir = out.parent().ok_or_else(|| anyhow!("no directory"))?;
    let copy = |i: usize| dir.join(format!("t{i}.parquet"));
    let (checked, used, snapshot, how) = if conn.config.is_adbc() {
        let client = super::adbc::Client::new(&conn.config, secret);
        let names: Vec<String> = client.list().await?.into_iter().filter(|t| t.schema == schema).map(|t| t.table).collect();
        let (checked, used) = check_query(&names, sql)?;
        let mut marks = Vec::new();
        for (i, name) in used.iter().enumerate() {
            let t = client.describe(schema, name).await?;
            marks.push(client.read(&t, &copy(i)).await?.snapshot);
        }
        (checked, used, marks.join(" "), "read one after another, not in one snapshot")
    } else if conn.config.is_postgres() {
        let mut client = postgres::connect_read(&conn.config, secret).await?;
        let names = postgres::table_names(&client, schema).await?;
        let (checked, used) = check_query(&names, sql)?;
        let mut tables = Vec::new();
        for (i, name) in used.iter().enumerate() {
            tables.push((postgres::describe(&client, schema, name).await?, copy(i)));
        }
        let reads = postgres::read_tables(&mut client, &tables).await?;
        (checked, used, reads.first().map(|r| r.snapshot.clone()).unwrap_or_default(), "read in one snapshot; the source has no time travel")
    } else if let Some(mut src) = Source::database(&conn.config, secret).await? {
        let names = src.table_names(schema).await?;
        let (checked, used) = check_query(&names, sql)?;
        let mut tables = Vec::new();
        for (i, name) in used.iter().enumerate() {
            tables.push((src.describe(schema, name).await?, copy(i)));
        }
        let reads = src.read_together(&tables).await?;
        (checked, used, reads.first().map(|r| r.snapshot.clone()).unwrap_or_default(), "read in one snapshot; the source has no time travel")
    } else {
        bail!(crate::auth::bad_request("this kind of connection takes no query; read a table instead"));
    };
    let job = ReaderJob {
        jti: crate::auth::random_id(),
        config: conn.config.clone(),
        secret: None,
        action: "derive".into(),
        source: None,
        snapshot: None,
        sql: Some(checked),
        out: Some(out.to_path_buf()),
        extension_dir: None,
        limit,
        masks: vec![],
        mask_key: None,
        tables: used.iter().cloned().enumerate().map(|(i, name)| (name, copy(i))).collect(),
    };
    let reply = lake::spawn_reader(&job).await?;
    Ok(QueryRead { rows: reply.rows, snapshot, tables: used, how })
}

/// The result of a query as a first read of a link (`sources::link`).
pub async fn fetch_query(state: &Shared, conn: &LakeConnection, secret: Option<&LakeSecret>, schema: &str, sql: &str, out: &Path) -> Result<Fetched> {
    let read = run_query(state, conn, secret, schema, sql, lake::MAX_ROWS + 1, out).await?;
    check_rows(read.rows, "the query's result")?;
    Ok(Fetched {
        kind: conn.config.kind(),
        schema: schema.to_string(),
        source_table: "query".into(),
        view: true,
        columns: described(out).await?,
        snapshot: read.snapshot,
        high_water: None,
        source_rows: read.rows,
        replay: format!("a query over {}, {}", read.tables.join(", "), read.how),
    })
}

// ------------------------------------------------------------------ files

/// The files of a bucket connection a person can bring in, folder by folder.
pub async fn list_files(state: &Shared, conn: &LakeConnection, subject: Option<&str>) -> Result<Vec<SourceEntry>> {
    let (config, secret) = lake::credentials_for(state, conn, subject.map(str::to_string)).await?;
    let reply = lake::run_job(&file_job(state, config, secret, "list")).await?;
    Ok(file_entries(&conn.config, &reply.listing.unwrap_or_default()))
}

fn file_job(state: &Shared, config: LakeConfig, secret: Option<LakeSecret>, action: &str) -> ReaderJob {
    ReaderJob {
        jti: crate::auth::random_id(),
        config,
        secret,
        action: action.into(),
        source: None,
        snapshot: None,
        sql: None,
        out: None,
        extension_dir: Some(state.config.data_dir.join("extensions")),
        limit: 0,
        masks: vec![],
        mask_key: None,
        tables: vec![],
    }
}

/// A listing of `s3://bucket/prefix…` addresses as entries: each folder with several files as
/// one table (`folder/*.parquet`), then each file. Paths are relative to the connection's
/// prefix, as the reader takes them.
pub fn file_entries(config: &LakeConfig, listing: &Value) -> Vec<SourceEntry> {
    let LakeConfig::S3 { bucket, prefix, .. } = config else { return vec![] };
    let root = format!("s3://{bucket}/{prefix}");
    // The reader takes plain paths only (lake::ident_ok); another file could not be read.
    let plain = |p: &str| !p.is_empty() && p.len() <= 512 && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=".contains(c));
    let files: Vec<&str> = listing.as_array().into_iter().flatten().filter_map(|f| f.as_str()?.strip_prefix(root.as_str())).filter(|p| plain(p)).collect();
    let mut folders: std::collections::BTreeMap<&str, usize> = Default::default();
    for f in &files {
        *folders.entry(f.rfind('/').map(|i| &f[..=i]).unwrap_or("")).or_default() += 1;
    }
    let entry = |table: String, kind: &str| SourceEntry { schema: bucket.clone(), table, kind: kind.into(), key: vec![], estimated_rows: -1 };
    folders
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(folder, _)| entry(format!("{folder}*.parquet"), "folder"))
        .chain(files.iter().map(|f| entry(f.to_string(), "file")))
        .collect()
}

/// Read `path` (a file or a pattern under the connection's prefix) into `out`. Returns the rows
/// and the marker of the files read.
async fn read_files(state: &Shared, conn: &LakeConnection, subject: Option<&str>, path: &str, limit: u64, out: &Path) -> Result<(u64, String)> {
    // Labels mask an agent's reads of this connection. A copy in a workbook would lose them.
    let (s, id) = (state.clone(), conn.id.clone());
    let labelled = tokio::task::spawn_blocking(move || super::lakelabels::labels(&s.auth.store, &id)).await??;
    if !labelled.is_empty() {
        bail!(crate::auth::conflict("columns of this connection have labels, and a table in the workbook would not keep them; remove the labels first"));
    }
    if path.trim().is_empty() {
        bail!(crate::auth::bad_request("name a file, or a folder as folder/*.parquet"));
    }
    let (config, secret) = lake::credentials_for(state, conn, subject.map(str::to_string)).await?;
    let job = ReaderJob { source: Some(path.to_string()), out: Some(out.to_path_buf()), limit, ..file_job(state, config, secret, "query") };
    let reply = lake::run_job(&job).await?;
    Ok((reply.rows, reply.snapshot.unwrap_or_default()))
}

/// Files as a first read of a link.
pub async fn fetch_files(state: &Shared, conn: &LakeConnection, subject: Option<&str>, path: &str, out: &Path) -> Result<Fetched> {
    let LakeConfig::S3 { bucket, .. } = &conn.config else { bail!("not a connection to files") };
    // The reader stops at its own limit, so that many rows may not be all of them.
    let (rows, snapshot) = read_files(state, conn, subject, path, lake::MAX_ROWS, out).await?;
    check_rows(rows + 1, path)?;
    Ok(Fetched {
        kind: conn.config.kind(),
        schema: bucket.clone(),
        source_table: path.to_string(),
        view: true,
        columns: described(out).await?,
        snapshot,
        high_water: None,
        source_rows: rows,
        replay: "pinned by the list of files read, with their sizes and dates; changed files are not kept".into(),
    })
}

// ------------------------------------------------------------------ both

fn check_rows(rows: u64, what: &str) -> Result<()> {
    if rows > lake::MAX_ROWS {
        bail!(crate::auth::bad_request(format!("{what} has more rows than a linked table holds ({}); read less of it", lake::MAX_ROWS)));
    }
    Ok(())
}

/// Read a link of this module again, whole, into `out`.
pub async fn again(state: &Shared, conn: &LakeConnection, link: &SourceLink, subject: Option<&str>, out: &Path) -> Result<RemoteRead> {
    let f = match &link.query {
        Some(sql) => {
            let secret = connectors::secret_of(state, conn).await?;
            fetch_query(state, conn, secret.as_ref(), &link.schema, sql, out).await?
        }
        None => fetch_files(state, conn, subject, &link.source_table, out).await?,
    };
    let then: Vec<(&str, &str)> = link.columns.iter().map(|c| (c.source.as_str(), c.source_type.as_str())).collect();
    let now: Vec<(&str, &str)> = f.columns.iter().map(|(n, t, _)| (n.as_str(), t.as_str())).collect();
    if then != now {
        bail!(crate::auth::conflict(format!("the columns of {} changed since it was linked; add it again to bring the new shape in", link.qualified())));
    }
    Ok(RemoteRead { rows: f.source_rows, source_rows: f.source_rows, snapshot: f.snapshot, high_water: None, replay: f.replay })
}

/// An in-memory engine that can read only the directory of `file`.
fn reader_of(file: &Path) -> Result<duckdb::Connection> {
    let conn = duckdb::Connection::open_in_memory()?;
    let dir = file.parent().ok_or_else(|| anyhow!("no directory"))?;
    conn.execute_batch(&format!(
        "SET allowed_directories = [{}]; SET enable_external_access = false; SET autoinstall_known_extensions = false; SET autoload_known_extensions = false;",
        alephgrid_core::sql::lit(&dir.to_string_lossy())
    ))?;
    let _ = conn.execute_batch("SET TimeZone = 'UTC';");
    Ok(conn)
}

/// Whether no two rows of a Parquet file share the values of `names`, and none is empty.
pub(super) fn distinct(file: &Path, names: &[String]) -> Result<bool> {
    let cols: Vec<String> = names.iter().map(|n| alephgrid_core::sql::ident(n)).collect();
    let empty: Vec<String> = cols.iter().map(|c| format!("{c} IS NULL")).collect();
    let from = format!("read_parquet({})", alephgrid_core::sql::lit(&file.to_string_lossy()));
    let bad: bool = reader_of(file)?.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM {from} WHERE {}) OR EXISTS (SELECT 1 FROM {from} GROUP BY {} HAVING count(*) > 1)", empty.join(" OR "), cols.join(", ")),
        [],
        |r| r.get(0),
    )?;
    Ok(!bad)
}

/// `(name, type)` of each column of a Parquet file.
pub(crate) fn columns_of(file: &Path) -> Result<Vec<(String, String)>> {
    let conn = reader_of(file)?;
    let mut s = conn.prepare(&format!("SELECT column_name, column_type FROM (DESCRIBE SELECT * FROM read_parquet({}))", alephgrid_core::sql::lit(&file.to_string_lossy())))?;
    let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// The first rows of a Parquet file, each value as text.
fn text_rows(file: &Path, limit: usize) -> Result<Vec<Vec<Option<String>>>> {
    let width = columns_of(file)?.len();
    let conn = reader_of(file)?;
    let mut s = conn.prepare(&format!("SELECT CAST(COLUMNS(*) AS VARCHAR) FROM read_parquet({}) LIMIT {limit}", alephgrid_core::sql::lit(&file.to_string_lossy())))?;
    let r = s.query_map([], |r| (0..width).map(|i| r.get::<_, Option<String>>(i)).collect::<duckdb::Result<Vec<_>>>())?;
    Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
}

/// The columns of a read, for its link: no key, since nothing says one is unique.
async fn described(out: &Path) -> Result<Vec<(String, String, bool)>> {
    let f = out.to_path_buf();
    let columns = tokio::task::spawn_blocking(move || columns_of(&f)).await?.context("reading the columns of the read")?;
    Ok(columns.into_iter().map(|(n, t)| (n, t, false)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_reads_only_the_schemas_own_tables() {
        let names: Vec<String> = ["orders", "Customers", "users", "Users"].map(String::from).to_vec();
        let (sql, used) = check_query(&names, "SELECT c.name, sum(o.total) FROM orders o JOIN customers c ON c.id = o.customer GROUP BY 1; ").unwrap();
        assert!(!sql.ends_with(';'));
        assert_eq!(used, ["Customers", "orders"]);
        for (bad, why) in [
            ("SELECT * FROM secrets", "no table named"),
            ("SELECT * FROM pg_catalog.pg_authid", "outside"),
            ("SELECT * FROM read_csv('/etc/passwd')", "read_csv"),
            ("SELECT * FROM '/etc/passwd'", "no table named"),
            ("DELETE FROM orders", "DELETE"),
            ("SELECT 1 FROM orders; SELECT 2", "one statement"),
            ("SELECT * FROM orders WHERE id = $id", "$id"),
            ("SELECT 1", "none of the source's tables"),
            ("SELECT * FROM users", "upper and lower case"),
            ("COPY orders TO '/tmp/x'", ""),
        ] {
            let e = check_query(&names, bad).unwrap_err().to_string();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    /// The reader runs a query over a read's own files and can reach nothing else.
    #[test]
    fn a_query_runs_over_copies_in_a_closed_engine() {
        let dir = tempfile::tempdir().unwrap();
        let (orders, out) = (dir.path().join("t0.parquet"), dir.path().join("source.parquet"));
        let c = duckdb::Connection::open_in_memory().unwrap();
        c.execute_batch(&format!("COPY (SELECT i AS id, i % 3 AS kind, i * 1.5 AS total FROM range(100) t(i)) TO '{}' (FORMAT parquet)", orders.display())).unwrap();
        let job = |sql: &str, limit: u64| ReaderJob {
            jti: "j".into(),
            config: serde_json::from_value(serde_json::json!({ "kind": "postgres", "host": "db.example.com", "database": "d", "user": "u" })).unwrap(),
            secret: None,
            action: "derive".into(),
            source: None,
            snapshot: None,
            sql: Some(sql.into()),
            out: Some(out.clone()),
            extension_dir: None,
            limit,
            masks: vec![],
            mask_key: None,
            tables: vec![("orders".into(), orders.clone())],
        };
        let r = lake::run_reader_job(&job("SELECT kind, count(*) AS n FROM orders GROUP BY kind ORDER BY kind -- by kind", 10));
        assert!(r.ok, "{:?}", r.error);
        assert_eq!(r.rows, 3);
        assert_eq!(columns_of(&out).unwrap().iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["kind", "n"]);
        assert_eq!(text_rows(&out, 2).unwrap(), [[Some("0".to_string()), Some("34".into())], [Some("1".into()), Some("33".into())]]);
        assert_eq!(lake::run_reader_job(&job("SELECT * FROM orders", 7)).rows, 7, "at most the limit");
        // Past the policy, the engine still refuses what is outside the read's directory.
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("x.csv");
        std::fs::write(&secret, "a\n1\n").unwrap();
        let r = lake::run_reader_job(&job(&format!("SELECT * FROM read_csv('{}')", secret.display()), 10));
        assert!(!r.ok, "reached {}", secret.display());
        assert!(!lake::run_reader_job(&job("SELECT * FROM read_csv('https://example.com/x.csv')", 10)).ok);
    }

    #[test]
    fn a_buckets_files_are_offered_by_folder_and_file() {
        let config: LakeConfig = serde_json::from_value(serde_json::json!({ "kind": "s3", "region": "us-east-1", "bucket": "data", "prefix": "events/", "auth": "static" })).unwrap();
        let listing = serde_json::json!(["s3://data/events/a.parquet", "s3://data/events/day=1/x.parquet", "s3://data/events/day=1/y.parquet", "s3://data/events/od'd.parquet", "s3://other/z.parquet"]);
        let found = file_entries(&config, &listing);
        assert_eq!(found.iter().map(|e| (e.table.as_str(), e.kind.as_str())).collect::<Vec<_>>(), [
            ("day=1/*.parquet", "folder"), ("a.parquet", "file"), ("day=1/x.parquet", "file"), ("day=1/y.parquet", "file"),
        ]);
        assert!(found.iter().all(|e| e.schema == "data"));
        assert!(check_rows(lake::MAX_ROWS, "x").is_ok() && check_rows(lake::MAX_ROWS + 1, "x").is_err());
    }
}
