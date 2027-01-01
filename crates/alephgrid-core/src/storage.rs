//! On-disk format of a workbook database: the format version, migrations from older
//! versions, the workbook revision and its operation history.
//!
//! Format history:
//! * **1** (phase 1–2): user tables carry a dense `_rf_id` that is also the row position;
//!   inserts and deletes renumber it. No `_rf_meta`.
//! * **2**: `_rf_id` is a stable record id, never reused within its table; display order
//!   is `_rf_ord` (see `catalog.rs`). `_rf_meta` holds the format, the revision and the
//!   workbook id; `_rf_tables` per-table id counters and structure generations;
//!   `_rf_history` one entry per committed mutation.
//! * **3** (phase 4): `_rf_tables.data_rev`, the revision that last changed a table's rows,
//!   columns or formulas; `_rf_queries` / `_rf_query_versions` saved queries with immutable
//!   versions; `_rf_materialized` how a table made from a query was computed.
//!
//! * **4**: immutable function registry and pins in `_rf_meta`, persisted SQL macros
//!   and named sheet LAMBDAs. Older binaries must not mutate these workbooks.
//!
//! * **5**: saved no-code analysis plans, presentation and bounded replacement undo in `_rf_meta`.
//!
//! * **6**: `_rf_columns.language` (`sql` or `sheet`).
//!
//! * **7** (F.09): `_rf_links`, the sheet cells table formulas read, with the place of each
//!   one's anchor in the hidden link sheet and its value as of the last sheet change;
//!   `_rf_table_cells`, the table formulas of sheet cells that read tables.
//!
//! * **8** (7.09): `_rf_undo`, how to take back recent table changes, with copies of the
//!   rows each one touched in hidden `_rf_undo_<revision>_b` / `_a` tables (see `undo.rs`).
//!
//! * **11** (docs/TEAMS.md): `_rf_checks`, tie-out checks every
//!   changeset must pass; `_rf_period_locks`, periods of a table that no change may touch.
//!
//! * **12** (docs/TEAMS.md): `_rf_provenance`, the last writer of each cell a
//!   table change set; `_rf_outcomes`, what happened to what writers wrote (see `provenance.rs`).
//!
//! * **13**: `_rf_sheet_tables`, the sheet each table lives in, with its view, column order and
//!   source (see `sheettables.rs`). Tables of older workbooks each get a new sheet.
//!
//! * **14**: `_rf_steps`, one undo log for tables and sheets (see `steps.rs`), with the values
//!   of deleted columns in hidden `_rf_undo_<step>_c` tables. Table changes of older workbooks
//!   that could be undone still can.
//!
//! Opening an older file keeps a copy of it (`<file>.v<N>.bak`) and migrates it in one
//! transaction. There is no downgrade: the copy is the only way back. Opening a file
//! written by a newer format is refused.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use duckdb::{Connection, OptionalExt};

use crate::faults;
use crate::sheettables::V13_SCHEMA;
use crate::steps::V14_SCHEMA;
use crate::sql::{ident, lit};

/// The format this build writes.
pub const FORMAT: u32 = 14;
/// Spacing of `_rf_ord` values for rows written in order, leaving room for inserts.
pub const ORD_GAP: i64 = 1 << 20;
/// History entries kept; a mutation id older than this many revisions can be applied again.
pub const HISTORY_KEEP: u64 = 10_000;

pub const ID: &str = "_rf_id";
pub const ORD: &str = "_rf_ord";

/// Opening refused because the file needs a newer Alephgrid.
#[derive(Debug, Clone, thiserror::Error)]
#[error("this workbook was written by a newer version of Alephgrid (storage format {found}; this version reads up to {FORMAT}); upgrade Alephgrid to open it")]
pub struct TooNew {
    pub found: u32,
}

/// The file belongs to another workbook (for example a restore into the wrong place).
#[derive(Debug, Clone, thiserror::Error)]
#[error("this database belongs to workbook {stored}, not {expected}")]
pub struct WrongWorkbook {
    pub stored: String,
    pub expected: String,
}

/// What opening did to the file.
#[derive(Debug, Clone, Default)]
pub struct OpenReport {
    /// Format the file had before it was migrated, if it was.
    pub migrated_from: Option<u32>,
    /// Copy of the file as it was before migrating.
    pub backup: Option<PathBuf>,
}

pub(crate) fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        &format!("SELECT count(*) FROM duckdb_tables() WHERE schema_name = 'main' AND database_name = current_database() AND table_name = {}", lit(name)),
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Format of an open database: 0 for a new, empty file.
pub fn format_of(conn: &Connection) -> Result<u32> {
    if table_exists(conn, "_rf_meta")? {
        let v: Option<String> = conn
            .query_row("SELECT value FROM _rf_meta WHERE key = 'format'", [], |r| r.get(0))
            .ok();
        return v.as_deref().unwrap_or("0").parse().context("unreadable storage format");
    }
    if table_exists(conn, "_rf_columns")? || !user_tables(conn)?.is_empty() {
        return Ok(1);
    }
    Ok(0)
}

pub fn user_tables(conn: &Connection) -> Result<Vec<String>> {
    Ok(conn
        .prepare(
            "SELECT table_name FROM duckdb_tables()
             WHERE schema_name = 'main' AND database_name = current_database() AND NOT temporary
               AND NOT starts_with(table_name, '_rf_')
             ORDER BY table_name",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

const BASE_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_columns (table_name VARCHAR, name VARCHAR, formula VARCHAR, position INTEGER, language VARCHAR NOT NULL DEFAULT 'sql');
    CREATE TABLE IF NOT EXISTS _rf_sheets (data BLOB);
    CREATE TABLE IF NOT EXISTS _rf_views (
        id VARCHAR PRIMARY KEY, name VARCHAR, table_name VARCHAR, spec VARCHAR, widths VARCHAR, updated_at BIGINT
    );";

/// Tables added in format 2. No primary keys: DuckDB checks unique constraints eagerly
/// inside a transaction, which would refuse a delete followed by a re-insert of a key.
const V2_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_meta (key VARCHAR NOT NULL, value VARCHAR);
    CREATE TABLE IF NOT EXISTS _rf_tables (
        table_name VARCHAR NOT NULL, next_id BIGINT NOT NULL, dense BOOLEAN NOT NULL, gen BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS _rf_history (
        revision BIGINT NOT NULL, mutation_id VARCHAR, op VARCHAR NOT NULL, actor VARCHAR,
        at_ms BIGINT NOT NULL, summary VARCHAR, result VARCHAR
    );";

/// Added in format 3. `data_rev = -1` marks a table changed by the transaction in progress;
/// [`record`] stamps it with the new revision.
const V3_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_queries (
        id VARCHAR NOT NULL, name VARCHAR NOT NULL, kind VARCHAR NOT NULL, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS _rf_query_versions (
        query_id VARCHAR NOT NULL, version BIGINT NOT NULL, sql VARCHAR NOT NULL, params VARCHAR NOT NULL,
        created_at BIGINT NOT NULL, revision BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS _rf_materialized (
        table_name VARCHAR NOT NULL, query_id VARCHAR, query_version BIGINT, sql VARCHAR NOT NULL, params VARCHAR NOT NULL,
        sources VARCHAR NOT NULL, revision BIGINT NOT NULL, own_rev BIGINT NOT NULL, refreshed_at BIGINT NOT NULL
    );";

/// Added in format 7. `_rf_links` has one row per sheet cell that table formulas read: `anchor` is its row
/// in the hidden link sheet (see `sheets/links.rs`), `row`/`col` count from 1, and the value
/// is the cell's as of the transaction that last saved the sheets: `kind` is `blank`,
/// `number` (`num`), `text`, `bool` or `error` (`text` holds the value or the error code).
/// `_rf_table_cells` has one row per table cell ever entered: its result slot (a row of
/// the link sheet's column B, never reused, so undo and redo find their formula again), the
/// table formula, and its last computed value in the same encoding (`kind` NULL: never
/// computed).
const V7_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_links (
        anchor INTEGER NOT NULL, sheet VARCHAR NOT NULL, row INTEGER NOT NULL, col INTEGER NOT NULL,
        kind VARCHAR NOT NULL, num DOUBLE, text VARCHAR
    );
    CREATE TABLE IF NOT EXISTS _rf_table_cells (
        slot INTEGER NOT NULL, formula VARCHAR NOT NULL, kind VARCHAR, num DOUBLE, text VARCHAR
    );";

/// Added in format 8: one row per undoable table change (see `undo.rs`). `before_rows` and
/// `after_rows` name the tables holding the rows it touched as they were before and after
/// it; `cells` is a JSON object of the columns whose values it set, each with the records
/// (`null`: every row in both copies).
use crate::external::V9_SCHEMA;

pub(crate) const V8_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS _rf_undo (
        revision BIGINT NOT NULL, table_name VARCHAR NOT NULL, actor VARCHAR, kind VARCHAR NOT NULL,
        undoes BIGINT, undone_by BIGINT, before_rows VARCHAR NOT NULL, after_rows VARCHAR NOT NULL, cells VARCHAR NOT NULL
    );";

/// How the engine is closed to the outside world from the moment a workbook file is opened
/// (SEC.01): a file can carry views and macros, so nothing in it may run with the engine's
/// permissive defaults. No files or URLs other than under `allowed`, no extension installs
/// or loads, plus engine `settings` such as `temp_directory`.
#[derive(Debug, Clone, Default)]
pub struct Lockdown {
    pub allowed: Vec<PathBuf>,
    pub settings: Vec<(String, String)>,
}

impl Lockdown {
    /// The `allowed_directories` list as a SQL list literal.
    pub fn allowed_list(&self) -> String {
        let dirs: Vec<String> = self
            .allowed
            .iter()
            .map(|p| {
                let mut s = p.to_string_lossy().to_string();
                if !s.ends_with(std::path::MAIN_SEPARATOR) {
                    s.push(std::path::MAIN_SEPARATOR);
                }
                lit(&s)
            })
            .collect();
        format!("[{}]", dirs.join(", "))
    }

    fn config(&self) -> Result<duckdb::Config> {
        let mut c = no_extensions()?
            .with("allow_community_extensions", "false")?
            // Files are written on the threads of the statement. With threads of its own for
            // that, DuckDB before 2.0.1 can wait forever when a COPY fails or is interrupted:
            // it holds a lock while it waits for a write that needs the same lock
            // (duckdb/duckdb#27398). Remove this with an engine of 2.0.1 or later.
            .with("async_threads", "0")?;
        for (k, v) in &self.settings {
            c = c.with(k, v)?;
        }
        if self.allowed.is_empty() {
            c = c.enable_external_access(false)?;
        }
        Ok(c)
    }
}

/// Without this the engine looks for an extension on the internet when a statement names something it does
/// not know, as `SET TimeZone` does, and waits 30 seconds and more when no answer comes.
pub(crate) fn no_extensions() -> Result<duckdb::Config> {
    Ok(duckdb::Config::default().enable_autoload_extension(false)?)
}

fn connect(path: &Path, lock: Option<&Lockdown>) -> Result<Connection> {
    let Some(l) = lock else {
        return Connection::open_with_flags(path, no_extensions()?).with_context(|| format!("opening workbook {}", path.display()));
    };
    let conn = Connection::open_with_flags(path, l.config()?).with_context(|| format!("opening workbook {}", path.display()))?;
    // The engine cannot take a directory list as a startup option: the very first statements
    // on the connection, before anything stored in the file is read, close it instead.
    if !l.allowed.is_empty() {
        conn.execute_batch(&format!("SET allowed_directories = {}; SET enable_external_access = false;", l.allowed_list()))?;
    }
    Ok(conn)
}

/// A connection to any database file (not only a workbook) with the engine locked down
/// before the file is read: see [`Lockdown`].
pub fn connect_locked(path: &Path, lock: &Lockdown) -> Result<Connection> {
    connect(path, Some(lock))
}

/// Bring a database at `path` to [`FORMAT`], copying it first when it is migrated.
/// Returns the open connection.
pub fn open(path: &Path) -> Result<(Connection, OpenReport)> {
    open_with(path, None)
}

/// [`open`] with the engine locked down before the file is read (see [`Lockdown`]).
pub fn open_with(path: &Path, lock: Option<&Lockdown>) -> Result<(Connection, OpenReport)> {
    let conn = connect(path, lock)?;
    conn.set_prepared_statement_cache_capacity(KEPT_STATEMENTS);
    let found = format_of(&conn)?;
    if found > FORMAT {
        bail!(TooNew { found });
    }
    if found == FORMAT {
        return Ok((conn, OpenReport::default()));
    }
    if found == 0 {
        create_fresh(&conn)?;
        return Ok((conn, OpenReport::default()));
    }
    // Fold the WAL into the file and close it, so the copy is a complete database.
    conn.execute_batch("CHECKPOINT;")?;
    drop(conn);
    let backup = backup_path(path, found);
    copy_durably(path, &backup)?;
    let conn = connect(path, lock)?;
    migrate(&conn, found)?;
    conn.execute_batch("CHECKPOINT;")?;
    Ok((conn, OpenReport { migrated_from: Some(found), backup: Some(backup) }))
}

pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory_with_flags(no_extensions()?)?;
    create_fresh(&conn)?;
    Ok(conn)
}

fn backup_path(path: &Path, version: u32) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".v{version}.bak"));
    path.with_file_name(name)
}

/// Copy through a temporary name and rename, syncing the file and its directory, so a
/// crash leaves either no copy or a complete one.
pub fn copy_durably(from: &Path, to: &Path) -> Result<()> {
    let tmp = to.with_extension("partial");
    std::fs::copy(from, &tmp).with_context(|| format!("copying {} to {}", from.display(), tmp.display()))?;
    open_to_sync(&tmp)?.sync_all()?;
    std::fs::rename(&tmp, to)?;
    if let Some(dir) = to.parent() {
        sync_dir(dir);
    }
    Ok(())
}

/// `path`, opened so that it can be synced: Windows syncs only files open for writing.
pub fn open_to_sync(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    return std::fs::OpenOptions::new().write(true).open(path);
    #[cfg(not(windows))]
    std::fs::File::open(path)
}

/// Sync the database file `path` once the engine has let go of it. The engine opens a database
/// so that nobody else can on Windows, and a change that runs meanwhile can keep a detached one
/// open for a moment: wait for it, so that the file is on disk and can be opened after this.
#[cfg(windows)]
pub fn sync_when_closed(path: &Path) -> Result<()> {
    const SHARING_VIOLATION: i32 = 32;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match open_to_sync(path) {
            Ok(f) => return f.sync_all().with_context(|| format!("syncing {}", path.display())),
            Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(e).with_context(|| format!("syncing {}", path.display())),
        }
    }
}

/// Make a rename or new file in `dir` durable. Best effort: not every platform can
/// open a directory for syncing.
pub fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Format 10: changesets, proposals of agents that people decide on (crate::changeset).
const V10_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _rf_changesets(
    id VARCHAR PRIMARY KEY, op VARCHAR NOT NULL, title VARCHAR NOT NULL, rationale VARCHAR NOT NULL DEFAULT '',
    proposer VARCHAR NOT NULL, run VARCHAR, effect VARCHAR NOT NULL, taint VARCHAR NOT NULL DEFAULT '[]',
    state VARCHAR NOT NULL, reason VARCHAR, decided_by VARCHAR, decided_at BIGINT, applied_revision BIGINT,
    supersedes VARCHAR, operation_id VARCHAR, created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS _rf_regions(
    id VARCHAR PRIMARY KEY, sheet BIGINT NOT NULL, anchor_row BIGINT NOT NULL, anchor_col BIGINT NOT NULL,
    relation VARCHAR NOT NULL, view VARCHAR NOT NULL DEFAULT 'null', overlay VARCHAR NOT NULL DEFAULT '{}', created_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS _rf_descriptions(
    _rf_id VARCHAR PRIMARY KEY, _rf_ord BIGINT NOT NULL DEFAULT 0, table_name VARCHAR NOT NULL, column_name VARCHAR,
    description VARCHAR NOT NULL, source VARCHAR NOT NULL, author VARCHAR NOT NULL, updated_at BIGINT NOT NULL);
";

/// Format 11: workbook controls of governed changes (crate::checks, crate::locks). No primary
/// keys (see [`V2_SCHEMA`]).
const V11_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _rf_checks(
    id VARCHAR NOT NULL, name VARCHAR NOT NULL, sql VARCHAR NOT NULL, description VARCHAR NOT NULL DEFAULT '',
    author VARCHAR NOT NULL, created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS _rf_period_locks(
    id VARCHAR NOT NULL, table_name VARCHAR NOT NULL, date_column VARCHAR NOT NULL, through DATE NOT NULL,
    rows BIGINT NOT NULL, digest VARCHAR NOT NULL, note VARCHAR NOT NULL DEFAULT '', author VARCHAR NOT NULL, created_at BIGINT NOT NULL);
";

/// Format 12: who wrote each cell and what happened to it (crate::provenance). No primary keys
/// (see [`V2_SCHEMA`]).
const V12_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _rf_provenance(
    table_name VARCHAR NOT NULL, row_id BIGINT NOT NULL, column_name VARCHAR NOT NULL, writer VARCHAR NOT NULL,
    changeset VARCHAR, at_ms BIGINT NOT NULL, revision BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS _rf_outcomes(
    revision BIGINT NOT NULL, at_ms BIGINT NOT NULL, writer VARCHAR NOT NULL, changeset VARCHAR, table_name VARCHAR NOT NULL,
    column_name VARCHAR NOT NULL, outcome VARCHAR NOT NULL, cells BIGINT NOT NULL, prev_revision BIGINT, prev_at_ms BIGINT);
";

fn create_fresh(conn: &Connection) -> Result<()> {
    conn.execute_batch(&format!(
        "BEGIN TRANSACTION; {BASE_SCHEMA} {V2_SCHEMA} {V3_SCHEMA} {V7_SCHEMA} {V8_SCHEMA} {V9_SCHEMA} {V10_SCHEMA} {V11_SCHEMA} {V12_SCHEMA} {V13_SCHEMA} {V14_SCHEMA}
         ALTER TABLE _rf_tables ADD COLUMN data_rev BIGINT NOT NULL DEFAULT 0;
         INSERT INTO _rf_meta VALUES ('format', '{FORMAT}'), ('revision', '0');
         COMMIT;"
    ))?;
    Ok(())
}

/// Migrate from `from` to [`FORMAT`] in one transaction.
fn migrate(conn: &Connection, from: u32) -> Result<()> {
    conn.execute_batch("BEGIN TRANSACTION;")?;
    let result = (|| -> Result<()> {
        if from < 2 {
            migrate_v1_to_v2(conn)?;
        }
        if from < 3 {
            migrate_v2_to_v3(conn)?;
        }
        if from < 4 { meta_set(conn, "format", "4")?; }
        if from < 5 { meta_set(conn, "format", "5")?; }
        if from < 6 {
            // Formula columns record their language: DuckDB SQL (all older ones) or spreadsheet syntax.
            let has: i64 = conn.query_row(
                "SELECT count(*) FROM duckdb_columns() WHERE table_name = '_rf_columns' AND column_name = 'language' AND database_name = current_database()",
                [],
                |r| r.get(0),
            )?;
            if has == 0 {
                conn.execute_batch("ALTER TABLE _rf_columns ADD COLUMN language VARCHAR NOT NULL DEFAULT 'sql';")?;
            }
            meta_set(conn, "format", "6")?;
        }
        if from < 7 {
            conn.execute_batch(V7_SCHEMA)?;
            meta_set(conn, "format", "7")?;
        }
        if from < 8 {
            conn.execute_batch(V8_SCHEMA)?;
            meta_set(conn, "format", "8")?;
        }
        if from < 9 {
            conn.execute_batch(V9_SCHEMA)?;
            meta_set(conn, "format", "9")?;
        }
        if from < 10 {
            conn.execute_batch(V10_SCHEMA)?;
            meta_set(conn, "format", "10")?;
        }
        if from < 11 {
            conn.execute_batch(V11_SCHEMA)?;
            meta_set(conn, "format", "11")?;
        }
        if from < 12 {
            conn.execute_batch(V12_SCHEMA)?;
            meta_set(conn, "format", "12")?;
        }
        if from < 13 {
            crate::sheettables::migrate(conn)?;
            meta_set(conn, "format", "13")?;
        }
        if from < 14 {
            crate::steps::migrate(conn)?;
            meta_set(conn, "format", "14")?;
        }
        faults::check("migrate")?;
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT;")?,
        Err(e) => {
            conn.execute_batch("ROLLBACK;")?;
            return Err(e.context(format!("migrating workbook from storage format {from} to {FORMAT}")));
        }
    }
    Ok(())
}

/// Format 1 ids were dense positions in display order, so the order key is the id
/// spread by [`ORD_GAP`] and the next id is the row count.
fn migrate_v1_to_v2(conn: &Connection) -> Result<()> {
    conn.execute_batch(BASE_SCHEMA)?;
    conn.execute_batch(V2_SCHEMA)?;
    for table in user_tables(conn)? {
        let t = ident(&table);
        conn.execute_batch(&format!("ALTER TABLE {t} ADD COLUMN {ORD} BIGINT; UPDATE {t} SET {ORD} = {ID} * {ORD_GAP};"))?;
        let (count, max): (i64, Option<i64>) =
            conn.query_row(&format!("SELECT count(*), max({ID}) FROM {t}"), [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let next = max.map(|m| m + 1).unwrap_or(0).max(count);
        let dense = max.map(|m| m + 1).unwrap_or(0) == count;
        conn.execute(
            "INSERT INTO _rf_tables VALUES (?, ?, ?, 0)",
            duckdb::params![table, next, dense],
        )?;
    }
    conn.execute_batch("INSERT INTO _rf_meta VALUES ('format', '2'), ('revision', '0');")?;
    Ok(())
}

/// Tables existing before format 3 count as last changed at the current revision.
fn migrate_v2_to_v3(conn: &Connection) -> Result<()> {
    conn.execute_batch(V3_SCHEMA)?;
    let rev = revision(conn)? as i64;
    conn.execute_batch(&format!("ALTER TABLE _rf_tables ADD COLUMN data_rev BIGINT NOT NULL DEFAULT {rev};"))?;
    meta_set(conn, "format", &FORMAT.to_string())
}

// ------------------------------------------------------------------ metadata

/// Statements kept per connection for [`one`] and [`run`].
const KEPT_STATEMENTS: usize = 64;

/// One row of a statement every change asks. The statement is kept: DuckDB plans one that reads
/// tables when it is prepared and again when it runs, and this leaves out the first. (It never
/// runs an old plan over tables: it marks such statements to be planned at each run.)
pub(crate) fn one<T>(conn: &Connection, sql: &str, params: impl duckdb::Params, f: impl FnOnce(&duckdb::Row<'_>) -> duckdb::Result<T>) -> duckdb::Result<T> {
    conn.prepare_cached(sql)?.query_row(params, f)
}

/// Run a statement every change runs, kept as in [`one`].
pub(crate) fn run(conn: &Connection, sql: &str, params: impl duckdb::Params) -> duckdb::Result<usize> {
    conn.prepare_cached(sql)?.execute(params)
}

pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    // Only "no such row" is None; any other failure (an interrupt) must not be swallowed,
    // or the caller's transaction is left aborted behind its back.
    Ok(one(conn, "SELECT value FROM _rf_meta WHERE key = ?", [key], |r| r.get(0)).optional()?)
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    let n = run(conn, "UPDATE _rf_meta SET value = ? WHERE key = ?", duckdb::params![value, key])?;
    if n == 0 {
        conn.execute("INSERT INTO _rf_meta VALUES (?, ?)", duckdb::params![key, value])?;
    }
    Ok(())
}

pub fn revision(conn: &Connection) -> Result<u64> {
    Ok(meta_get(conn, "revision")?.as_deref().unwrap_or("0").parse()?)
}

/// Per-table counters, read in the caller's snapshot.
#[derive(Debug, Clone, Copy)]
pub struct TableMeta {
    pub next_id: i64,
    /// Every row's `_rf_ord` is its position × [`ORD_GAP`].
    pub dense: bool,
    /// Bumped by every change of row positions or columns; caches built from an older
    /// generation are stale.
    pub gen: i64,
}

pub fn table_meta(conn: &Connection, table: &str) -> Result<TableMeta> {
    conn.query_row(
        "SELECT next_id, dense, gen FROM _rf_tables WHERE table_name = ?",
        [table],
        |r| Ok(TableMeta { next_id: r.get(0)?, dense: r.get(1)?, gen: r.get(2)? }),
    )
    .with_context(|| format!("no metadata for table {table:?}"))
}

pub fn register_table(conn: &Connection, table: &str, rows: i64) -> Result<()> {
    conn.execute("DELETE FROM _rf_tables WHERE table_name = ?", [table])?;
    conn.execute("INSERT INTO _rf_tables (table_name, next_id, dense, gen, data_rev) VALUES (?, ?, true, 0, -1)", duckdb::params![table, rows])?;
    Ok(())
}

/// Mark a table's data as changed by the transaction in progress (see [`record`]).
pub fn touch_table(conn: &Connection, table: &str) -> Result<()> {
    conn.execute("UPDATE _rf_tables SET data_rev = -1 WHERE table_name = ?", [table])?;
    Ok(())
}

/// The revision that last changed each table's data, by table name.
/// Tables the transaction in progress changed (see [`touch_table`]), as named.
pub fn changing_tables(conn: &Connection) -> Result<Vec<String>> {
    Ok(conn.prepare("SELECT table_name FROM _rf_tables WHERE data_rev = -1")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

pub fn data_revisions(conn: &Connection) -> Result<std::collections::HashMap<String, u64>> {
    Ok(conn
        .prepare_cached("SELECT table_name, data_rev FROM _rf_tables")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64)))?
        .collect::<Result<_, _>>()?)
}

/// A sheet cell table formulas read, with its value as last saved (see [`V7_SCHEMA`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub anchor: u32,
    pub cell: crate::table_formula::CellRef,
    pub value: crate::table_formula::CellValue,
}

pub fn links(conn: &Connection) -> Result<Vec<Link>> {
    use crate::table_formula::CellRef;
    let mut stmt = conn.prepare("SELECT anchor, sheet, row, col, kind, num, text FROM _rf_links ORDER BY anchor")?;
    let rows = stmt.query_map([], |r| {
        let kind: String = r.get(4)?;
        Ok(Link {
            anchor: r.get::<_, i32>(0)? as u32,
            cell: CellRef { sheet: r.get(1)?, row: r.get::<_, i32>(2)? as u32, column: r.get::<_, i32>(3)? as u32 },
            value: decode_value(&kind, r.get(5)?, r.get(6)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn decode_value(kind: &str, num: Option<f64>, text: Option<String>) -> crate::table_formula::CellValue {
    use crate::table_formula::CellValue;
    match kind {
        "number" => CellValue::Number(num.unwrap_or(0.0)),
        "text" => CellValue::Text(text.unwrap_or_default()),
        "bool" => CellValue::Bool(num.unwrap_or(0.0) != 0.0),
        "refused" => CellValue::Refused(text.unwrap_or_default()),
        "formula" => {
            // `digest|content` (see `formula_route.rs`).
            let text = text.unwrap_or_default();
            let (inputs, content) = text.split_once('|').unwrap_or(("0", ""));
            CellValue::Formula { content: content.to_string(), inputs: inputs.parse().unwrap_or(0) }
        }
        "error" => CellValue::Error(text.unwrap_or_else(|| "#REF!".into())),
        "array" => {
            let rows: Vec<Vec<serde_json::Value>> = text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            CellValue::Array(rows.into_iter().map(|r| r.into_iter().map(|x| {
                decode_value(x[0].as_str().unwrap_or("blank"), x[1].as_f64(), x[2].as_str().map(str::to_string))
            }).collect()).collect())
        }
        _ => CellValue::Blank,
    }
}

fn encode_value(v: &crate::table_formula::CellValue) -> (&'static str, Option<f64>, Option<String>) {
    use crate::table_formula::CellValue;
    match v {
        CellValue::Blank => ("blank", None, None),
        CellValue::Number(n) => ("number", Some(*n), None),
        CellValue::Text(t) => ("text", None, Some(t.clone())),
        CellValue::Bool(b) => ("bool", Some(if *b { 1.0 } else { 0.0 }), None),
        CellValue::Error(e) => ("error", None, Some(e.clone())),
        CellValue::Refused(why) => ("refused", None, Some(why.clone())),
        CellValue::Formula { content, inputs } => ("formula", None, Some(format!("{inputs}|{content}"))),
        // Rows of [kind, value] pairs.
        CellValue::Array(rows) => {
            let json: Vec<Vec<serde_json::Value>> = rows.iter().map(|r| r.iter().map(|v| {
                let (k, n, t) = encode_value(v);
                serde_json::json!([k, n, t])
            }).collect()).collect();
            ("array", None, Some(serde_json::Value::from(json.into_iter().map(serde_json::Value::from).collect::<Vec<_>>()).to_string()))
        }
    }
}

/// A sheet cell that reads tables (see [`V7_SCHEMA`]).
#[derive(Debug, Clone, PartialEq)]
pub struct TableCell {
    pub slot: u32,
    pub formula: String,
    pub value: Option<crate::table_formula::CellValue>,
}

pub fn table_cells(conn: &Connection) -> Result<Vec<TableCell>> {
    let mut stmt = conn.prepare("SELECT slot, formula, kind, num, text FROM _rf_table_cells ORDER BY slot")?;
    let rows = stmt.query_map([], |r| {
        let kind: Option<String> = r.get(2)?;
        Ok(TableCell { slot: r.get::<_, i32>(0)? as u32, formula: r.get(1)?, value: kind.map(|k| decode_value(&k, r.get(3).ok().flatten(), r.get(4).ok().flatten())) })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A new table cell's slot.
pub fn add_table_cell(conn: &Connection, formula: &str) -> Result<u32> {
    let slot: i32 = conn.query_row("SELECT coalesce(max(slot), 0) + 1 FROM _rf_table_cells", [], |r| r.get(0))?;
    conn.execute("INSERT INTO _rf_table_cells (slot, formula) VALUES (?, ?)", duckdb::params![slot, formula])?;
    Ok(slot as u32)
}

/// A table cell under a slot chosen by the sheet engine (a copied table cell).
pub fn insert_table_cell(conn: &Connection, slot: u32, formula: &str) -> Result<()> {
    conn.execute("INSERT INTO _rf_table_cells (slot, formula) VALUES (?, ?)", duckdb::params![slot as i32, formula])?;
    Ok(())
}

pub fn set_table_cell_formula(conn: &Connection, slot: u32, formula: &str) -> Result<()> {
    conn.execute("UPDATE _rf_table_cells SET formula = ? WHERE slot = ?", duckdb::params![formula, slot as i32])?;
    Ok(())
}

/// Forget a table cell's result, so that it is worked out again when the cell comes back.
pub fn clear_table_cell_value(conn: &Connection, slot: u32) -> Result<()> {
    conn.execute("UPDATE _rf_table_cells SET kind = NULL, num = NULL, text = NULL WHERE slot = ?", [slot as i32])?;
    Ok(())
}

pub fn set_table_cell_value(conn: &Connection, slot: u32, value: &crate::table_formula::CellValue) -> Result<()> {
    let (kind, num, text) = encode_value(value);
    conn.execute("UPDATE _rf_table_cells SET kind = ?, num = ?, text = ? WHERE slot = ?", duckdb::params![kind, num, text.as_deref(), slot as i32])?;
    Ok(())
}

/// [`set_table_cell_value`] for many cells: a statement for each would take most of a change.
pub fn set_table_cell_values(conn: &Connection, values: &[(u32, crate::table_formula::CellValue)]) -> Result<()> {
    for some in values.chunks(500) {
        let mut params: Vec<Box<dyn duckdb::ToSql>> = Vec::with_capacity(some.len() * 4);
        for (slot, value) in some {
            let (kind, num, text) = encode_value(value);
            params.push(Box::new(*slot as i32));
            params.push(Box::new(kind));
            params.push(Box::new(num));
            params.push(Box::new(text));
        }
        let rows = vec!["(?::INTEGER, ?::VARCHAR, ?::DOUBLE, ?::VARCHAR)"; some.len()].join(", ");
        let sql = format!("UPDATE _rf_table_cells SET kind = v.kind, num = v.num, text = v.text FROM (VALUES {rows}) v(slot, kind, num, text) WHERE _rf_table_cells.slot = v.slot");
        conn.prepare_cached(&sql)?.execute(duckdb::params_from_iter(params.iter().map(|p| p.as_ref())))?;
    }
    Ok(())
}

pub fn link_value(conn: &Connection, cell: &crate::table_formula::CellRef) -> Result<Option<crate::table_formula::CellValue>> {
    // Few rows; compare names as the sheet engine does (Unicode, case-insensitive).
    Ok(links(conn)?.into_iter().find(|l| l.cell.same(cell)).map(|l| l.value))
}

/// Replace every link row (inside the caller's transaction).
pub fn set_links(conn: &Connection, links: &[Link]) -> Result<()> {
    conn.execute_batch("DELETE FROM _rf_links;")?;
    let mut stmt = conn.prepare("INSERT INTO _rf_links VALUES (?, ?, ?, ?, ?, ?, ?)")?;
    for l in links {
        let (kind, num, text) = encode_value(&l.value);
        stmt.execute(duckdb::params![l.anchor as i32, l.cell.sheet, l.cell.row as i32, l.cell.column as i32, kind, num, text.as_deref()])?;
    }
    Ok(())
}

/// Record a structural change: new id counter and density, generation + 1.
pub fn update_table(conn: &Connection, table: &str, next_id: Option<i64>, dense: Option<bool>) -> Result<()> {
    let n = conn.execute(
        "UPDATE _rf_tables SET next_id = coalesce(?, next_id), dense = coalesce(?, dense), gen = gen + 1, data_rev = -1 WHERE table_name = ?",
        duckdb::params![next_id, dense, table],
    )?;
    if n != 1 {
        bail!("no metadata for table {table:?}");
    }
    Ok(())
}

pub fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    // A rename does not change the rows; materializations that read the old name see it gone.
    conn.execute("UPDATE _rf_tables SET table_name = ?, gen = gen + 1 WHERE table_name = ?", duckdb::params![to, from])?;
    conn.execute("UPDATE _rf_materialized SET table_name = ? WHERE table_name = ?", duckdb::params![to, from])?;
    conn.execute("UPDATE _rf_undo SET table_name = ? WHERE table_name = ?", duckdb::params![to, from])?;
    crate::sheettables::rename_table(conn, from, to)?;
    crate::provenance::rename_table(conn, from, to)?;
    Ok(())
}

pub fn forget_table(conn: &Connection, table: &str) -> Result<()> {
    conn.execute("DELETE FROM _rf_tables WHERE table_name = ?", [table])?;
    conn.execute("DELETE FROM _rf_materialized WHERE table_name = ?", [table])?;
    conn.execute("DELETE FROM _rf_undo WHERE table_name = ?", [table])?;
    crate::steps::forget_table(conn, table)?;
    crate::provenance::forget(conn, table)?;
    crate::undo::drop_unused(conn)?;
    Ok(())
}

// ------------------------------------------------------------------- history

/// One committed mutation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
pub struct HistoryEntry {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mutation_id: Option<String>,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub actor: Option<String>,
    pub at_ms: u64,
    /// Short description of the change, at most [`SUMMARY_BYTES`] bytes.
    pub summary: String,
    /// Present for table changes that can be taken back (see `undo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub undo: Option<crate::undo::UndoState>,
    /// The step of the undo log this change made, undid or redid, while it is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<HistoryStep>,
}

/// The undo step a history entry belongs to (see `steps`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
pub struct HistoryStep {
    #[ts(type = "number")]
    pub step: u64,
    pub label: String,
    /// The step is in force now.
    pub done: bool,
    /// This entry is the latest that made, undid or redid it: offer to undo (`done`) or redo
    /// the step here.
    pub current: bool,
    /// Why it cannot be undone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
}

pub const SUMMARY_BYTES: usize = 512;
/// Results longer than this are not kept for replay; a replay then returns `null`.
pub const RESULT_BYTES: usize = 64 * 1024;

/// The revision and result recorded for `mutation_id` by `actor`, if it is in the history.
/// Ids are scoped to their actor (backlog EA.2.9): one principal reusing another's id gets
/// its own change applied, never the other's recorded outcome.
pub fn find_mutation(conn: &Connection, mutation_id: &str, actor: Option<&str>) -> Result<Option<(u64, Option<String>)>> {
    Ok(conn
        .query_row(
            "SELECT revision, result FROM _rf_history WHERE mutation_id = ? AND actor IS NOT DISTINCT FROM ? ORDER BY revision DESC LIMIT 1",
            duckdb::params![mutation_id, actor],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?)
}

/// Append a history entry for the next revision and bump the revision; the caller's
/// transaction makes this atomic with the change itself.
pub fn record(conn: &Connection, mutation_id: Option<&str>, op: &str, actor: Option<&str>, summary: &str, result: &str) -> Result<u64> {
    let next = revision(conn)? + 1;
    let summary = truncate(summary, SUMMARY_BYTES);
    let result = (result.len() <= RESULT_BYTES).then_some(result);
    faults::check("history")?;
    run(
        conn,
        "INSERT INTO _rf_history VALUES (?, ?, ?, ?, ?, ?, ?)",
        duckdb::params![next as i64, mutation_id, op, actor, now_ms() as i64, summary, result],
    )?;
    meta_set(conn, "revision", &next.to_string())?;
    crate::recalc::keep_shown_note(conn, next)?;
    // Stamp what this transaction changed with its revision.
    run(conn, "UPDATE _rf_tables SET data_rev = ? WHERE data_rev = -1", [next as i64])?;
    run(conn, "UPDATE _rf_materialized SET revision = ? WHERE revision = -1", [next as i64])?;
    run(conn, "UPDATE _rf_materialized SET own_rev = ? WHERE own_rev = -1", [next as i64])?;
    run(conn, "UPDATE _rf_query_versions SET revision = ? WHERE revision = -1", [next as i64])?;
    if next > HISTORY_KEEP {
        conn.execute("DELETE FROM _rf_history WHERE revision <= ?", [(next - HISTORY_KEEP) as i64])?;
        // Outcomes the server has not read by then are dropped with the history (provenance.rs).
        conn.execute("DELETE FROM _rf_outcomes WHERE revision <= ?", [(next - HISTORY_KEEP) as i64])?;
    }
    Ok(next)
}

pub fn history(conn: &Connection, after: u64, limit: usize) -> Result<Vec<HistoryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT h.revision, h.mutation_id, h.op, h.actor, h.at_ms, h.summary, u.table_name, u.kind, u.undoes, u.undone_by
         FROM _rf_history h LEFT JOIN _rf_undo u ON u.revision = h.revision
         WHERE h.revision > ? ORDER BY h.revision LIMIT ?",
    )?;
    let rows = stmt.query_map(duckdb::params![after as i64, limit as i64], |r| {
        let undo = match (r.get::<_, Option<String>>(6)?, r.get::<_, Option<String>>(7)?) {
            (Some(table), Some(kind)) => Some(crate::undo::UndoState {
                table,
                kind: crate::undo::UndoKind::parse(&kind),
                undoes: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                undone_by: r.get::<_, Option<i64>>(9)?.map(|v| v as u64),
            }),
            _ => None,
        };
        Ok(HistoryEntry {
            revision: r.get::<_, i64>(0)? as u64,
            mutation_id: r.get(1)?,
            op: r.get(2)?,
            actor: r.get(3)?,
            at_ms: r.get::<_, i64>(4)? as u64,
            summary: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            undo,
            step: None,
        })
    })?;
    let mut entries: Vec<HistoryEntry> = rows.collect::<Result<_, _>>()?;
    let mut steps = crate::steps::by_revision(conn, after)?;
    for e in &mut entries {
        e.step = steps.remove(&e.revision);
    }
    Ok(entries)
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use crate::tests::TempWb;
    use crate::Workbook;

    /// `SET TimeZone` at every opening and for every reader made the engine ask the internet for an
    /// extension, and a case of a test could wait 30 seconds for the answer.
    #[test]
    fn no_way_of_opening_a_workbook_looks_for_extensions() {
        let file = TempWb::new();
        for (wb, how) in [(&file.wb, "a file"), (&Workbook::open_in_memory().unwrap(), "in memory")] {
            let reader = wb.reader().unwrap();
            for conn in [&wb.conn, &reader.conn] {
                let (load, install): (String, String) = conn
                    .query_row("SELECT current_setting('autoload_known_extensions')::VARCHAR, current_setting('autoinstall_known_extensions')::VARCHAR", [], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap();
                assert_eq!((load.as_str(), install.as_str()), ("false", "false"), "{how}");
            }
        }
    }
}
