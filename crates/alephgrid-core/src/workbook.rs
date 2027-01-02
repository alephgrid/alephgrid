//! A workbook is one DuckDB database file. Every user table carries two hidden columns:
//! `_rf_id`, a stable record id that is never reused, and `_rf_ord`, the display order
//! (see `catalog.rs` for how positions map to it without renumbering).
//!
//! Sorted or filtered views materialize only a permutation `(_rf_pos, _rf_id)` into a
//! scratch database; rows are then fetched by id. Formula columns are plain expressions
//! in the projection, so they are computed only for rows that are actually read.
//!
//! Every change goes through [`Workbook::mutate`]: one transaction holding the change,
//! the next revision and its history entry. Reads can run on [`Reader`] connections at
//! the same time as a change, each in its own snapshot.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, MutexGuard};

use anyhow::{anyhow, bail, Result};
use duckdb::Connection;
use serde_json::Value;

use crate::catalog::{Shared, SCRATCH};
use crate::comesback::Renamed;
use crate::faults;
use crate::formula;
use crate::import::{self, ColumnType, FilePreview, PreviewColumn};
use crate::limits;
use crate::model::*;
use crate::reads::{is_internal, Db};
use crate::roworder::{Asks, Forgetting, OwnOrders, PosIndex};
use crate::sheets::{times, SheetInfo, SheetInput, Sheets};
use crate::sheettables::TableSource;
use crate::sql::{formula_to_sql, id_list, ident, lit, sanitize_table_name};
use crate::sqlpolicy::{self, QueryParam};
use crate::steps::Part;
use crate::storage::{self, HistoryEntry, OpenReport, ID, ORD, ORD_GAP};

/// Runs `back` on the workbook when it goes, also when a panic passes: the server goes on with
/// the same workbook after one.
struct PutBack<'a, F: FnMut(&mut Workbook)> {
    wb: &'a mut Workbook,
    back: F,
}

impl<F: FnMut(&mut Workbook)> Drop for PutBack<'_, F> {
    fn drop(&mut self) {
        (self.back)(self.wb);
    }
}

fn name_on_disk(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

pub struct Workbook {
    pub(crate) conn: Connection,
    pub(crate) shared: Arc<Shared>,
    /// 1 while [`Workbook::mutate`] holds a transaction.
    txn_depth: u32,
    /// Bumped whenever a sheet change was attempted inside the current transaction, so a
    /// rollback knows to reload the sheet model from the file.
    pub(crate) sheet_epoch: u64,
    /// [`Self::sheet_epoch`] when the pivots were last in line with the sheets.
    pub(crate) pivots_epoch: u64,
    /// The pivots the sheet engine knows (see `sheetpivots.rs`).
    pub(crate) pivots: Arc<crate::sheetpivots::Shown>,
    pub(crate) after_commit: Vec<AfterCommit>,
    /// What the change in progress knows of the order of rows (see [`crate::roworder`]).
    pub(crate) own_orders: std::cell::RefCell<OwnOrders>,
    /// Tables changed during the last mutation because of sheet cells they read (see
    /// `links.rs`), and whether their columns changed (type or formula text) too.
    pub(crate) linked: std::collections::BTreeMap<String, bool>,
    /// How often in this change cells brought Tables new values, the last such time of each Table (in lower
    /// case), and the one that each pivot has read (see `sheetpivots.rs`).
    pub(crate) link_rounds: u64,
    pub(crate) linked_at: HashMap<String, u64>,
    pub(crate) pivots_read_at: HashMap<(u32, String), u64>,
    /// Table cells (their values or formulas) or tables' own sheets changed by the last mutation.
    pub(crate) derived_sheets: bool,
    /// Tables changed in the transaction in progress whose table cells are up to date.
    pub(crate) settled: std::collections::BTreeSet<String>,
    /// The views each address-reading table cell was last computed for, by slot; `None` after
    /// opening and after a change that was taken back.
    pub(crate) routed: Option<std::collections::HashMap<u32, u64>>,
    /// The table cells that were on a sheet when the links were last brought up to date, or when the
    /// change in progress began; `None` when that is not known.
    pub(crate) standing: Option<std::collections::BTreeSet<u32>>,
    /// The sheet epoch and the Tables' places when formulas were last searched for ones that
    /// point into a Table.
    pub(crate) searched: Option<(u64, u64)>,
    /// Someone asked to calculate all sheets, or one: its formulas over Tables are worked out from
    /// the rows the next time the links are brought up to date. The next change drops it.
    pub(crate) from_rows: Option<Option<u32>>,
    /// Values of table cells were written since [`Workbook::calculate`] cleared this.
    pub(crate) slots_written: bool,
    /// What the links were last brought up to date with (see `Workbook::sync_links`).
    pub(crate) synced: Option<(u64, u64, u64, String)>,
    /// The change in progress types cells, each checked already: no search is needed.
    pub(crate) typing: bool,
    /// The formulas of calculated columns when the data tables were last judged (see `datatables.rs`).
    pub(crate) columns_judged: Option<u64>,
    /// The change in progress writes the results of data tables (see `datatables.rs`).
    pub(crate) deriving: bool,
    /// Table cells that show an earlier result, with their tickets (see `recalc.rs`).
    pub(crate) waiting: crate::recalc::Waiting,
    /// Whether a Table has a filter whose date is read otherwise than up to 0.6.0, as of the last
    /// time the links were brought up to date (see `links.rs`).
    pub(crate) dates_anew: bool,
    /// See [`Workbook::put_off_results`].
    pub(crate) put_off_above: Option<u64>,
    /// See [`Workbook::plan_sums_plainly`] and [`Workbook::remember_formulas`].
    pub(crate) plainly: bool,
    pub(crate) remembers: bool,
    /// Results stored in a row that made others wait, without a change by anyone between.
    pub(crate) chained: usize,
    /// The change in progress stores results the engine worked out (see `recalc.rs`). Its name does
    /// not tell: the server gives Calculate now, a change like any other, the same one.
    pub(crate) storing: bool,
    /// Calculations asked for by hand that still wait for results (see `calculation.rs`).
    pub(crate) asked: crate::calculation::Asked,
    /// Calculations of the sheets that they took since someone last changed anything. Those within
    /// a Calculate now that came to rest count as one.
    pub(crate) passes: usize,
    /// The change in progress replaces grids (see [`Workbook::replace_grids`]).
    pub(crate) replacing: bool,
    /// The tables' data revisions before the change in progress.
    pub(crate) revisions_before: HashMap<String, u64>,
    /// Values read before the change in progress that hold after it.
    pub(crate) carried: crate::formula_route::Carried,
    /// The sorted or filtered Tables whose shown rows formulas in use read.
    pub(crate) rows_read: crate::catalog::RowsRead,
    /// Those of them noted in the file (see [`Workbook::note_shown_rows`]); `None` without a note.
    pub(crate) shown_rows: Option<std::collections::BTreeSet<String>>,
    /// Tables, in lower case, that were noted when their grids went: the formulas that read their
    /// shown rows are marked as waiting by the next change.
    pub(crate) doubted: std::collections::BTreeSet<String>,
    /// Cells that must wait although the file could not be told so (see
    /// [`Workbook::doubt_shown_rows`]). They are shown as out of date.
    pub(crate) unsaved: std::collections::BTreeSet<u32>,
    /// The check of what an earlier version left ([`crate::mend`]) failed. It is tried again before each
    /// change; until then these slots are not worked out, and nothing notes that the file was checked.
    pub(crate) unmended: Option<std::collections::BTreeSet<u32>>,
    report: OpenReport,
    /// Who changes made without an explicit [`Mutation`] (imports, refreshes) are recorded as.
    pub(crate) actor: Option<String>,
    /// The change in progress: who makes it and the revision it will commit as.
    pub(crate) txn_actor: Option<String>,
    pub(crate) txn_revision: u64,
    /// Where worker (Python) functions run; set by the server (phase 8).
    pub(crate) function_runtime: Option<Arc<dyn crate::external::FunctionRuntime>>,
    /// While a changeset capture runs: where an `UPDATE` or `DELETE` copies the rows it
    /// targets (see `changeset.rs`).
    pub(crate) scope_hook: Option<crate::changeset::ScopeHook>,
    /// While a capture draws the sample of a sampled sign-off (see `sampling.rs`).
    pub(crate) sample_hook: Option<crate::sampling::SampleHook>,
    /// Who writes the change in progress when it is not its actor: the agent that proposed an
    /// applied changeset, with the changeset id (see `provenance.rs`).
    pub(crate) txn_writer: Option<(String, Option<String>)>,
    /// While a capture runs: values written by others that the change overwrites.
    pub(crate) overwrites: Option<Vec<crate::provenance::Overwritten>>,
    /// While a capture runs for a change written back to a linked table's source: the rows
    /// it writes there (see `sources.rs`).
    pub(crate) writeback_hook: Option<crate::sources::WritebackHook>,
    /// The read proof of the change being captured (readproof.rs): its root joins the digest
    /// inputs, and with coverage the capture names rows the change touches but no read
    /// returned.
    pub(crate) read_scope: Option<crate::readproof::ReadScope>,
    /// What the change in progress did, for the undo log (`steps.rs`).
    pub(crate) step: crate::steps::StepDraft,
    /// The client's name for the changes being made, and the agent (with its run) making them.
    pub(crate) step_label: Option<String>,
    pub(crate) agent: Option<(String, Option<String>)>,
    /// The role of who makes the changes (see [`Workbook::with_role`]).
    pub(crate) role: Option<String>,
    /// Changes of rows are held to the rule for connected Tables (see `drafts.rs`).
    pub(crate) guard_sources: bool,
    /// What the history says of the change in progress, when it knows better than the caller.
    pub(crate) txn_summary: Option<String>,
    /// While an import that can be stopped runs (see [`Workbook::stoppable`]).
    pub(crate) stop: Option<Arc<import::ImportStop>>,
    /// What people call the file being read (see [`Workbook::reading_as`]).
    file_name: Option<String>,
}

/// In-memory updates that may only happen once the transaction has committed.
pub(crate) enum AfterCommit {
    RenameTable { from: String, to: String },
    RenameColumn { table: String, from: String, to: String },
    /// Drop references to columns that no longer exist from open views of `table`.
    PruneSpecs(String),
    ForgetTable(String),
}

/// Who asked for a change and how to recognise a retry of it.
#[derive(Debug, Clone, Default)]
pub struct Mutation<'a> {
    /// Client-chosen id. A mutation whose id is already in the history is not applied
    /// again (see [`storage::HISTORY_KEEP`]).
    pub id: Option<&'a str>,
    pub op: &'a str,
    pub actor: Option<&'a str>,
    pub summary: String,
}

/// Outcome of [`Workbook::mutate`].
#[derive(Debug, Clone)]
pub struct Committed {
    pub revision: u64,
    pub result: Value,
    /// True when this was a retry of a mutation already in the history.
    pub replayed: bool,
}

/// Result of copying table data into a sheet, which holds far fewer rows than a table.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
pub struct SheetCopy {
    pub sheet: SheetInfo,
    pub rows_copied: u64,
    /// Rows in the source, when known without running the query to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total_rows: Option<u64>,
    /// True when rows were left out because of `row_limit`.
    pub truncated: bool,
    pub row_limit: u64,
}

/// What an upload would produce, shown before importing.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum UploadPreview {
    Table { preview: FilePreview },
    Sheets { sheets: Vec<SheetInfo>, warnings: Vec<String> },
}

/// What an import produced: a columnar table, or IronCalc sheets for .xlsx files.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Imported {
    Table { table: TableInfo },
    /// `warnings` lists what an .xlsx file contained that sheets do not carry over.
    Sheets { sheets: Vec<SheetInfo>, warnings: Vec<String> },
}

/// A second connection to a workbook for reads. Reads see committed data only, run at the
/// same time as the writer's work, and share open views with it.
pub struct Reader {
    pub(crate) conn: Connection,
    shared: Arc<Shared>,
    /// Whether it keeps hidden formulas back (see [`Reader::hiding`]).
    pub(crate) hiding: std::cell::Cell<crate::sheetlocks::Hiding>,
}

/// For measuring only (`tools/bench/README.md`): with `ALEPHGRID_SQL_PROFILE` set, the engine
/// prints every statement of this connection with its plan and times. Values in the SQL
/// are printed too, so no build that people use has this feature.
#[cfg(all(feature = "sql-profile", not(debug_assertions)))]
compile_error!("the `sql-profile` feature prints the values in every statement: it is for debug builds only and must not be built into a release");

#[cfg(feature = "sql-profile")]
fn profile_statements(conn: &Connection) -> Result<()> {
    if std::env::var_os("ALEPHGRID_SQL_PROFILE").is_some() {
        conn.execute_batch("SET enable_profiling = 'json'; SET profiling_coverage = 'ALL';")?;
    }
    Ok(())
}

impl Workbook {
    /// Open a workbook file, migrating it from an older format if needed (see
    /// `storage.rs`). Fails for files written by a newer format.
    pub fn open(path: &Path) -> Result<Workbook> {
        let (conn, report) = storage::open(path)?;
        Self::init(conn, report)
    }

    /// [`Workbook::open`] with the engine locked down before anything in the file is read
    /// (SEC.01). The server opens every workbook this way.
    pub fn open_locked(path: &Path, lock: &storage::Lockdown) -> Result<Workbook> {
        let (conn, report) = storage::open_with(path, Some(lock))?;
        #[cfg(feature = "sql-profile")]
        profile_statements(&conn)?;
        Self::init(conn, report)
    }

    pub fn open_in_memory() -> Result<Workbook> {
        Self::init(storage::open_in_memory()?, OpenReport::default())
    }

    fn init(conn: Connection, report: OpenReport) -> Result<Workbook> {
        conn.execute_batch(&format!("ATTACH ':memory:' AS {SCRATCH};"))?;
        // Show TIMESTAMPTZ values in UTC so results do not depend on the server's zone.
        let _ = conn.execute_batch("SET TimeZone = 'UTC';");
        // Lets long statements (imports, sorts) report progress to the UI.
        conn.set_query_progress_tracking(true)?;
        crate::functions::check_runtime(&conn, &crate::functions::list(&conn)?)?;
        let sheets = stored_sheets(&conn)?;
        let mut wb = Workbook { conn, shared: Arc::new(Shared::new(sheets)), txn_depth: 0, sheet_epoch: 0, pivots_epoch: 0, pivots: Default::default(), after_commit: vec![], own_orders: Default::default(), linked: Default::default(), link_rounds: 0, linked_at: Default::default(), pivots_read_at: Default::default(), derived_sheets: false, settled: Default::default(), routed: None, standing: None, searched: None, from_rows: None, slots_written: false, synced: None, typing: false, columns_judged: None, deriving: false, waiting: Default::default(), dates_anew: false, put_off_above: None, plainly: true, remembers: true, chained: 0, storing: false, asked: Default::default(), passes: 0, replacing: false, revisions_before: Default::default(), carried: Default::default(), rows_read: Default::default(), shown_rows: Default::default(), doubted: Default::default(), unsaved: Default::default(), unmended: None, report, actor: None, txn_actor: None, txn_revision: 0, function_runtime: None, scope_hook: None, sample_hook: None, txn_writer: None, overwrites: None, writeback_hook: None, read_scope: None, step: Default::default(), step_label: None, agent: None, role: None, guard_sources: false, txn_summary: None, stop: None, file_name: None };
        // Worker functions: unavailable until the server registers a runtime, but their
        // cached results show at once.
        wb.set_function_runtime(None, None)?;
        wb.sheets().follow_clock(crate::clock::zone())?;
        wb.load_waiting();
        let mended = wb.mend_hidden();
        if let Err(e) = &mended {
            eprintln!("alephgrid-core: could not check the formulas on hidden sheets: {e:#}");
        }
        wb.doubt_shown_rows(mended.is_ok());
        Ok(wb)
    }

    /// Set to true to stop the sheet evaluation running for this workbook (SEC.07); the
    /// edit that started it is taken back. Reset at the start of each change.
    pub fn sheet_cancel(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.shared.sheet_cancel.clone()
    }

    /// What opening did (a migration, and where the pre-migration copy is).
    pub fn open_report(&self) -> &OpenReport {
        &self.report
    }

    /// A new reader connection sharing this workbook's views. Like any reader, it may wait for a
    /// position index that another one is building, also when the writer uses it.
    pub fn reader(&self) -> Result<Reader> {
        let conn = self.conn.try_clone()?;
        #[cfg(feature = "sql-profile")]
        profile_statements(&conn)?;
        let _ = conn.execute_batch("SET TimeZone = 'UTC';");
        conn.set_query_progress_tracking(true)?;
        Ok(Reader { conn, shared: self.shared.clone(), hiding: Default::default() })
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// The same, for use without a connection, while those are busy.
    pub fn shared_state(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// Tables whose stored formula results the committed data has made stale (F.09); the
    /// server recalculates them in the background.
    pub fn stale_results(&self) -> Result<Vec<String>> {
        self.db().stale_results()
    }

    /// Bring a table's stored formula results up to date now (see [`Reader::recalculate`]).
    pub fn recalculate(&self, table: &str) -> Result<bool> {
        self.db().recalculate(table, None)
    }

    /// Whether the last mutation changed sheets as a side effect: values of table cells that
    /// read tables it changed, or the sheet of a table it made or dropped.
    pub fn changed_table_cells(&self) -> bool {
        self.derived_sheets
    }

    /// Whether a mutation's transaction is open.
    pub(crate) fn in_txn(&self) -> bool {
        self.txn_depth > 0
    }

    /// Who the change in progress (or the next one) is recorded as, if known.
    pub fn actor_name(&self) -> Option<String> {
        self.txn_actor.clone().or_else(|| self.actor.clone())
    }

    /// Whether an agent makes the change in progress, or proposed it.
    pub(crate) fn by_an_agent(&self) -> bool {
        self.agent.is_some() || self.txn_writer.is_some()
    }

    pub(crate) fn db(&self) -> Db<'_> {
        let in_txn = self.txn_depth > 0;
        if !in_txn {
            self.shared.sweep(&self.conn);
        }
        Db { conn: &self.conn, shared: &self.shared, in_txn, keep: Default::default(), built: Default::default(), in_snapshot: Default::default(), agent: None, asks: Asks::Writer { own: &self.own_orders, in_change: in_txn } }
    }

    /// Apply DuckDB settings such as `memory_limit` or `threads`.
    pub fn configure(&self, settings: &[(&str, String)]) -> Result<()> {
        for (key, value) in settings {
            self.conn.execute_batch(&format!("SET {key} = {};", lit(value)))?;
        }
        Ok(())
    }

    /// Current value of a DuckDB setting.
    pub fn setting(&self, key: &str) -> Result<String> {
        Ok(self.conn.query_row("SELECT current_setting(?)::VARCHAR", [key], |r| r.get(0))?)
    }

    /// Handle for reading the progress of the statement running on this workbook.
    pub fn progress_handle(&self) -> duckdb::progress::ProgressHandle {
        self.conn.progress_handle()
    }

    /// Handle that interrupts the statement running on this workbook.
    pub fn interrupt_handle(&self) -> Arc<duckdb::InterruptHandle> {
        self.conn.interrupt_handle()
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.conn.execute_batch("CHECKPOINT;")?;
        Ok(())
    }

    /// The last committed revision.
    pub fn revision(&self) -> Result<u64> {
        storage::revision(&self.conn)
    }

    /// History entries after `after`, oldest first.
    pub fn history(&self, after: u64, limit: usize) -> Result<Vec<HistoryEntry>> {
        storage::history(&self.conn, after, limit)
    }

    /// Bind the file to a workbook id the first time, and refuse a file bound to another.
    pub fn bind_identity(&self, workbook_id: &str) -> Result<()> {
        match storage::meta_get(&self.conn, "workbook_id")? {
            Some(stored) if stored != workbook_id => {
                bail!(storage::WrongWorkbook { stored, expected: workbook_id.to_string() })
            }
            Some(_) => Ok(()),
            None => storage::meta_set(&self.conn, "workbook_id", workbook_id),
        }
    }

    /// Bind a copy of a workbook's file to the new workbook it now belongs to.
    pub fn rebind_identity(&self, workbook_id: &str) -> Result<()> {
        storage::meta_set(&self.conn, "workbook_id", workbook_id)?;
        self.checkpoint()
    }

    pub fn identity(&self) -> Result<Option<String>> {
        storage::meta_get(&self.conn, "workbook_id")
    }

    // ------------------------------------------------------------ mutations

    /// Apply a change as one transaction together with the next revision and its history
    /// entry. A mutation id already in the history returns the recorded outcome without
    /// applying anything. `view` names a view the change reads positions from; it is
    /// brought up to date first, because building a permutation writes the scratch
    /// database and a transaction may write only one database.
    pub fn mutate(&mut self, m: Mutation, view: Option<u64>, f: impl FnOnce(&mut Self) -> Result<Value>) -> Result<Committed> {
        if let Some(id) = m.id {
            if let Some((revision, result)) = storage::find_mutation(&self.conn, id, m.actor)? {
                let result = result.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
                return Ok(Committed { revision, result, replayed: true });
            }
        }
        let keep = m.id.is_some();
        let (revision, result) = self.run_mutation(&m, view, f, |v| if keep { Some(v.to_string()) } else { None })?;
        Ok(Committed { revision, result, replayed: false })
    }

    /// Run a public mutation method: inside an outer [`Workbook::mutate`] it is part of
    /// that transaction, otherwise it gets one (and a revision) of its own.
    pub(crate) fn mutating<T>(&mut self, op: &str, view: Option<u64>, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.txn_depth > 0 {
            return f(self);
        }
        let actor = self.actor.clone();
        let m = Mutation { id: None, op, actor: actor.as_deref(), summary: op.to_string() };
        Ok(self.run_mutation(&m, view, f, |_| None)?.1)
    }

    /// Run `f` with changes it makes without a [`Mutation`] (imports, say) attributed to
    /// `actor` in the history.
    pub fn acting_as<T>(&mut self, actor: &str, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut before = self.actor.replace(actor.to_string());
        let held = PutBack { wb: self, back: |wb| std::mem::swap(&mut wb.actor, &mut before) };
        f(held.wb)
    }

    /// Run the import `f`, which `stop` can stop until its first change commits. (An Excel file
    /// takes several changes; stopping between them would leave half of it.)
    pub fn stoppable<T>(&mut self, stop: &Arc<import::ImportStop>, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if stop.stopped() {
            return Err(import::cancelled());
        }
        let mut before = self.stop.replace(stop.clone());
        let held = PutBack { wb: self, back: |wb| std::mem::swap(&mut wb.stop, &mut before) };
        f(held.wb)
    }

    /// Run `f`, which previews or imports a file that people call `name`: the server may keep it
    /// under another name on disk, and nobody is shown that one.
    pub fn reading_as<T>(&mut self, name: &str, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut before = self.file_name.replace(name.to_string());
        let held = PutBack { wb: self, back: |wb| std::mem::swap(&mut wb.file_name, &mut before) };
        f(held.wb)
    }

    /// What people call the file at `path`.
    fn name_of_file(&self, path: &Path) -> String {
        self.file_name.clone().unwrap_or_else(|| name_on_disk(path))
    }

    /// A DuckDB error from reading `path`, as an [`import::ImportProblem`].
    fn import_error(&self, path: &Path, e: impl std::fmt::Display) -> anyhow::Error {
        anyhow!(import::explain_error_in(&e.to_string(), Some((path, &self.name_of_file(path)))))
    }

    pub(crate) fn run_mutation<T>(
        &mut self,
        m: &Mutation,
        view: Option<u64>,
        f: impl FnOnce(&mut Self) -> Result<T>,
        encode: impl FnOnce(&T) -> Option<String>,
    ) -> Result<(u64, T)> {
        // Taken, so that it is never left set for the next change, not even by a panic.
        let calculating = std::mem::take(&mut self.storing);
        if self.txn_depth > 0 {
            bail!("a change is already in progress on this connection");
        }
        if self.unmended.is_some() && m.op != crate::recalc::MARK {
            self.mend_again();
        }
        let unmended = (self.unmended.clone(), self.unsaved.clone());
        self.shared.sweep(&self.conn);
        if let Some(v) = view {
            let entry = self.shared.view(v)?;
            self.db().materialize(&entry)?;
        }
        let _parsed = self.remembers.then(crate::table_formula::Remember::formulas);
        let epoch = self.sheet_epoch;
        self.after_commit.clear();
        *self.own_orders.get_mut() = Default::default();
        self.linked.clear();
        self.link_rounds = 0;
        self.linked_at.clear();
        self.pivots_read_at.clear();
        self.derived_sheets = false;
        self.settled.clear();
        self.synced = None;
        self.from_rows = None;
        self.carried = Default::default();
        self.note_routes()?;
        self.revisions_before = storage::data_revisions(&self.conn)?;
        if !calculating {
            self.passes = 0;
        }
        let marking = m.op == crate::recalc::MARK;
        self.chained = match calculating {
            // New rows for a grid are nobody's result, and can come as often as there are Tables.
            true if self.replacing => self.chained,
            true => self.chained + 1,
            false => 0,
        };
        self.conn.execute_batch("BEGIN TRANSACTION;")?;
        self.txn_depth = 1;
        self.txn_actor = m.actor.map(str::to_string);
        self.txn_revision = match storage::revision(&self.conn) {
            Ok(r) => r + 1,
            Err(e) => {
                self.txn_depth = 0;
                take_back_change(&self.conn);
                return Err(e);
            }
        };
        let rows_read = self.rows_read.clone();
        self.shared.set_rows_read(None);
        self.begin_step();
        self.txn_summary = None;
        // Readers wait for this transaction once it changes the sheet model; the guard is
        // dropped on return, after the commit or after a rollback reloaded the model.
        let _sheets = self.shared.begin_sheet_transaction();
        // SQL changes may not add validation violations (F.12); edits are checked per value.
        let before = if m.op == "sql_change" { crate::tools::all_violations(&self.conn).ok() } else { None };
        // A panic inside the change (a bug reached by stored or typed content) is taken back
        // like a failed change; left to unwind, it would leave this connection inside an open
        // transaction that every later change joins and none commits (audit run-3).
        let mut panicked = false;
        let kept_tabs = self.kept_tabs();
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).unwrap_or_else(|_| {
            panicked = true;
            Err(anyhow!("internal error: the change stopped unexpectedly and was taken back"))
        });
        let ran = ran.and_then(|out| self.expect_tabs(kept_tabs?).map(|_| out));
        // Table cells follow whatever the change did to the tables they read.
        let follow = |wb: &mut Self| if marking { Ok(()) } else { wb.sync_links().and_then(|_| wb.sync_pivots()).and_then(|_| wb.end_asked()) };
        let result = ran
            .and_then(|out| match &before { Some(b) => crate::tools::refuse_new_violations(&self.conn, b).map(|_| out), None => Ok(out) })
            .and_then(|out| follow(self).map(|_| out)).and_then(|out| {
            // A step can put a data table back without writing a cell.
            let sheets_changed = self.sheet_epoch != epoch || self.is_flipping().is_some();
            if sheets_changed || self.columns_changed()? {
                self.settle_data_tables_and_pivots()?;
            }
            if sheets_changed || self.sheets().has_data_tables() {
                self.mark_data_tables();
            }
            self.check_table_locks(m.op)?;
            self.finish_step(m.op)?;
            // Results that no Table reads change no input: not a revision.
            if (calculating || marking) && storage::changing_tables(&self.conn)?.is_empty() {
                self.note_dates_read(self.txn_revision - 1)?;
                return Ok((self.txn_revision - 1, out));
            }
            let encoded = encode(&out);
            let rev = storage::record(&self.conn, m.id, m.op, m.actor, self.txn_summary.as_deref().unwrap_or(&m.summary), encoded.as_deref().unwrap_or(""))?;
            self.note_dates_read(rev)?;
            let changed = storage::data_revisions(&self.conn)?;
            self.shared.data_changed(changed.into_iter().filter(|(_, r)| *r == rev).map(|(t, _)| t), rev);
            faults::check("commit")?;
            if let Some(stop) = &self.stop {
                stop.check_commit()?;
            }
            Ok((rev, out))
        });
        self.txn_depth = 0;
        // From here on a reader's snapshot can show a name for another Table than before.
        let forgetting = (result.is_ok() && !self.after_commit.is_empty()).then(|| self.shared.forgetting());
        let result = result.and_then(|out| match self.conn.execute_batch("COMMIT;") {
            Ok(()) => Ok(out),
            Err(e) => Err(anyhow!(e).context("commit failed")),
        });
        match result {
            Ok(out) => {
                // For tests, to run something here. The change is committed: no fault can fail it.
                let _ = faults::check("committed");
                self.apply_after_commit(forgetting);
                self.share_own_orders();
                // Marking follows no formula: what waits in memory only is for the next change.
                if !marking {
                    self.doubts_settled();
                }
                self.shared.set_rows_read(Some(self.rows_read.clone()));
                let mut carried = std::mem::take(&mut self.carried);
                carried.keep_rows(&self.shared, out.0);
                self.shared.routed.lock().unwrap_or_else(|e| e.into_inner()).keep_carried(&carried, out.0);
                Ok(out)
            }
            Err(e) => {
                take_back_change(&self.conn);
                self.shared.set_rows_read(Some(rows_read.clone()));
                self.rows_read = rows_read;
                (self.unmended, self.unsaved) = unmended;
                self.shown_rows = crate::recalc::shown_rows(&self.conn);
                self.after_commit.clear();
                // The next change reaches the same generations.
                *self.own_orders.get_mut() = Default::default();
                self.routed = None;
                self.standing = None;
                self.searched = None;
                self.synced = None;
                self.pivots = Default::default();
                self.typing = false;
                self.deriving = false;
                // After a panic the sheet model may be half changed whatever its epoch says.
                if self.sheet_epoch != epoch || panicked {
                    // An interrupt meant for the change can still land on this read: read again.
                    match self.load_sheets().or_else(|_| self.load_sheets()) {
                        Ok(s) => *self.shared.sheets.lock().unwrap_or_else(|e| e.into_inner()) = s,
                        Err(re) => eprintln!("alephgrid-core: could not reload sheets after a failed change: {re:#}"),
                    }
                }
                self.load_waiting();
                // Pins and the volatile epoch may have changed in memory: back to the committed ones.
                let runtime = self.function_runtime.clone();
                let disabled = self.shared.functions.disabled.read().unwrap().clone();
                if let Err(re) = self.set_function_runtime(runtime, disabled) {
                    eprintln!("alephgrid-core: could not restore worker functions after a failed change: {re:#}");
                }
                Err(e)
            }
        }
    }

    /// Do `action` once the change in progress has committed. When it takes or moves the name of a
    /// Table, what others know of the order of rows under that name is of no use to the rest of
    /// this change.
    pub(crate) fn once_committed(&mut self, action: AfterCommit) {
        let own = self.own_orders.get_mut();
        match &action {
            AfterCommit::ForgetTable(table) => own.forget(table),
            AfterCommit::RenameTable { from, to } => {
                own.forget(from);
                own.forget(to);
            }
            AfterCommit::RenameColumn { .. } | AfterCommit::PruneSpecs(_) => {}
        }
        self.after_commit.push(action);
    }

    /// What waited for the commit. Until all of it is done, readers see that it is not.
    fn apply_after_commit(&mut self, _forgetting: Option<Forgetting>) {
        for action in std::mem::take(&mut self.after_commit) {
            match action {
                AfterCommit::RenameTable { from, to } => self.shared.rewrite_specs(&from, |s| s.table = to.clone()),
                AfterCommit::RenameColumn { table, from, to } => self.shared.rewrite_specs(&table, |spec| spec.rename_column(&from, &to)),
                AfterCommit::PruneSpecs(table) => {
                    let Ok(cols) = self.db().columns(&table) else { continue };
                    let names: Vec<String> = cols.into_iter().map(|c| c.name).collect();
                    self.shared.rewrite_specs(&table, |spec| {
                        spec.hidden.retain(|h| names.contains(h));
                        spec.sort.retain(|k| names.contains(&k.column));
                        spec.filters.retain(|f| names.contains(&f.column));
                    });
                }
                AfterCommit::ForgetTable(table) => self.shared.forget_table(&table),
            }
        }
    }

    // ---------------------------------------------------------------- tables

    pub fn list_tables(&self) -> Result<Vec<TableInfo>> {
        self.db().list_tables()
    }

    pub(crate) fn table_exists(&self, name: &str) -> Result<bool> {
        self.db().table_exists(name)
    }

    pub(crate) fn unique_table_name(&self, raw: &str) -> Result<String> {
        self.free_table_name(raw, None)
    }

    /// A name made from `raw` that no table has. The catalog takes `Orders` and `orders` for one
    /// name, but regards the capitals of other alphabets, so only those of ASCII are ignored here.
    /// A table being `renamed` is not in the way of its own name in other capitals.
    fn free_table_name(&self, raw: &str, renamed: Option<&str>) -> Result<String> {
        let tables = storage::user_tables(&self.conn)?;
        let taken = |name: &str| tables.iter().any(|t| t == name || t.eq_ignore_ascii_case(name) && renamed != Some(t.as_str()));
        let base = sanitize_table_name(raw);
        let mut name = base.clone();
        let mut i = 2;
        while taken(&name) {
            name = format!("{base}_{i}");
            i += 1;
        }
        Ok(name)
    }

    pub fn table_info(&self, table: &str) -> Result<TableInfo> {
        self.db().table_info(table)
    }

    /// Import a CSV/TSV/Parquet/JSON(L) file as a new table.
    pub fn import_file(&mut self, path: &Path, table_name: Option<&str>) -> Result<TableInfo> {
        self.import_file_with(path, table_name, &[])
    }

    /// Import a CSV/TSV/Parquet/JSON(L) file as a new table, with optional per-column
    /// types. Failures become [`import::ImportProblem`]s that say what to change.
    pub fn import_file_with(&mut self, path: &Path, table_name: Option<&str>, types: &[ColumnType]) -> Result<TableInfo> {
        self.import_file_as(path, table_name, types, &import::ImportOptions::default())
    }

    /// [`Workbook::import_file_with`], reading the file as `options` say.
    pub fn import_file_as(&mut self, path: &Path, table_name: Option<&str>, types: &[ColumnType], options: &import::ImportOptions) -> Result<TableInfo> {
        if Self::is_xlsx(path) {
            bail!("use import_any for .xlsx and .ods files (they become sheets)");
        }
        self.check_type_overrides(path, types, options)?;
        let select = import::file_select(&self.db(), path, types, options).map_err(|e| self.import_error(path, e))?;
        let name = self.unique_table_name(table_name.filter(|n| !n.trim().is_empty()).unwrap_or(&import::suggested_name(&self.name_of_file(path))))?;
        // Asked before the change begins, because a failed statement inside it would end it. Two
        // places import inside a larger change: the first read of a linked Table (`link_source`)
        // and an agent's proposal from a read of a data lake (`ChangeOp::ImportFile`). There the
        // server wrote the file itself.
        let numbered = import::numbered_select(&self.conn, path, types, options);
        let alone = self.txn_depth == 0;
        let import = |wb: &mut Self, numbered: Option<&str>| {
            wb.mutating("import", None, |wb| {
                faults::check("import")?;
                wb.create_table_from_select(&name, &select, numbered).map_err(|e| wb.import_error(path, e))?;
                wb.place_new_table(&name, &TableSource::file(wb.name_of_file(path)))?;
                wb.table_info(&name)
            })
        };
        let mut done = import(self, numbered.as_deref());
        // Every thread writes out its own part of the table, and the file does not tell how large
        // that is: text that repeats is in it once. The failed change is taken back by now, so a
        // new one can read the file with one thread. Inside a larger change that is not possible,
        // because the larger change has failed too: there it stays a refusal.
        if alone && numbered.is_some() && done.as_ref().is_err_and(import::out_of_memory) {
            let stopped = self.stop.as_ref().is_some_and(|s| s.stopped());
            if !stopped && !self.table_exists(&name).unwrap_or(true) {
                eprintln!("alephgrid-core: an import with every thread ran out of memory, so it is tried once more with one thread");
                done = import(self, None);
            }
        }
        done.map_err(|e| self.with_misfits(e, path, types, options))
    }

    /// The refusal of a file, with every value that does not fit the type of the refused column.
    fn with_misfits(&self, mut e: anyhow::Error, path: &Path, types: &[ColumnType], options: &import::ImportOptions) -> anyhow::Error {
        let Some(p) = e.downcast_mut::<import::ImportProblem>() else { return e };
        let (Some(column), Some(value)) = (p.column.clone(), p.value.clone()) else { return e };
        let chosen = types.iter().find(|t| t.name == column).map(|t| t.sql_type.clone());
        let target = chosen.or_else(|| {
            let found = import::reader_select_with(path, &[], options).ok()?;
            self.db().describe(&found).ok()?.into_iter().find(|c| c.name == column).map(|c| c.sql_type)
        });
        p.misfits = target.and_then(|t| import::misfits(&self.conn, path, &column, &t, &value, types, options));
        e
    }

    /// Detected columns and the first rows of a file, as they would be imported.
    pub fn preview_file(&self, path: &Path, types: &[ColumnType]) -> Result<FilePreview> {
        self.preview_file_as(path, types, &import::ImportOptions::default())
    }

    /// [`Workbook::preview_file`], reading the file as `options` say.
    pub fn preview_file_as(&self, path: &Path, types: &[ColumnType], options: &import::ImportOptions) -> Result<FilePreview> {
        let db = self.db();
        let found = import::file_select(&db, path, &[], options).map_err(|e| self.import_error(path, e))?;
        let detected = db.describe(&found).map_err(|e| self.import_error(path, e))?;
        self.check_type_overrides(path, types, options)?;
        let changes = |c: &Column, detected: &str| -> Option<import::TypeChanges> {
            if detected == c.sql_type {
                return None;
            }
            let sql = import::changed_values(&found, &c.name, detected, &c.sql_type)?;
            // A file that cannot be read to its end is refused by the import, not here.
            let (count, from, to, rows): (i64, Option<String>, Option<String>, i64) = self.conn.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
            let more = rows as u64 > import::CHECKED_ROWS;
            (count > 0).then(|| import::TypeChanges { count: count as u64, of_first: more.then_some(import::CHECKED_ROWS), from: from.unwrap_or_default(), to: to.unwrap_or_default() })
        };
        let select = if types.is_empty() { found.clone() } else { import::file_select(&db, path, types, options).map_err(|e| self.import_error(path, e))? };
        let rows = db.run_preview(&select, import::PREVIEW_ROWS).map_err(|e| self.with_misfits(self.import_error(path, e), path, types, options))?;
        let columns = rows
            .columns
            .iter()
            .map(|c| {
                let i = detected.iter().position(|d| d.name == c.name);
                PreviewColumn {
                    changes: i.and_then(|i| changes(c, &detected[i].sql_type)),
                    name: c.name.clone(),
                    sql_type: c.sql_type.clone(),
                    kind: c.kind,
                    detected: i.map(|i| detected[i].sql_type.clone()).unwrap_or_else(|| c.sql_type.clone()),
                }
            })
            .collect();
        Ok(FilePreview {
            format: import::format_label(path).to_string(),
            suggested_name: import::suggested_name(&self.name_of_file(path)),
            columns,
            rows: rows.rows,
            type_choices: import::TYPE_CHOICES.iter().map(|t| t.to_string()).collect(),
            guessed_decimal: import::guessed_decimal(path, options).map(Into::into),
        })
    }

    fn check_type_overrides(&self, path: &Path, types: &[ColumnType], options: &import::ImportOptions) -> Result<()> {
        if types.is_empty() {
            return Ok(());
        }
        let detected = self.db().describe(&import::reader_select_with(path, &[], options)?).map_err(|e| self.import_error(path, e))?;
        for t in types {
            if !detected.iter().any(|c| c.name == t.name) {
                bail!("the file has no column {:?}", t.name);
            }
        }
        Ok(())
    }

    /// The sheets an .xlsx upload would add, without a workbook: the server runs this off
    /// the workbook's writer (SEC.08).
    pub fn preview_xlsx_file(path: &Path) -> Result<UploadPreview> {
        if crate::ods::is_ods(path) {
            let file = crate::ods::as_xlsx(path)?;
            let (sheets, mut warnings) = Sheets::preview_xlsx(&file.path)?;
            warnings.splice(0..0, file.notes);
            return Ok(UploadPreview::Sheets { sheets, warnings });
        }
        let (sheets, warnings) = Sheets::preview_xlsx(path)?;
        Ok(UploadPreview::Sheets { sheets, warnings })
    }

    /// Whether an upload is a file of sheets, .xlsx or .ods (previewed and imported into sheets).
    pub fn is_xlsx(path: &Path) -> bool {
        path.to_string_lossy().to_ascii_lowercase().ends_with(".xlsx") || crate::ods::is_ods(path)
    }

    /// Preview any supported upload: a table preview, or the sheets an .xlsx would add.
    pub fn preview_any(&self, path: &Path, types: &[ColumnType]) -> Result<UploadPreview> {
        self.preview_any_as(path, types, &import::ImportOptions::default())
    }

    /// [`Workbook::preview_any`], reading the file as `options` say. An .xlsx always lists all
    /// of its sheets: they are what is chosen from.
    pub fn preview_any_as(&self, path: &Path, types: &[ColumnType], options: &import::ImportOptions) -> Result<UploadPreview> {
        if Self::is_xlsx(path) {
            Self::preview_xlsx_file(path)
        } else {
            Ok(UploadPreview::Table { preview: self.preview_file_as(path, types, options)? })
        }
    }

    /// Materialize any SELECT as a new table (e.g. a group-by or a join).
    pub fn create_table_from_query(&mut self, name: &str, sql: &str) -> Result<TableInfo> {
        self.create_table_from_query_with(name, sql, &[], None)
    }

    /// Materialize a user query as a new table and record how it was computed (see
    /// [`Workbook::materialized`]), optionally as a version of a saved query.
    pub fn create_table_from_query_with(
        &mut self,
        name: &str,
        sql: &str,
        params: &[QueryParam],
        origin: Option<(&str, u64)>,
    ) -> Result<TableInfo> {
        let name = self.unique_table_name(name)?;
        let checked = self.db().check(sql)?;
        sqlpolicy::validate_params(&checked.params, params)?;
        self.mutating("create_table_from_query", None, |wb| {
            let q = wb.db().expand_query(&checked)?;
            let columns: Vec<String> = wb.db().describe_query(&q, params)?.into_iter().map(|c| c.name).collect();
            let labels = crate::labels::of_result(&wb.db(), &checked.sql, &q.sources, &columns)?;
            wb.create_table_from_user_query(&name, &q, params)?;
            wb.label_new_columns(&name, &labels)?;
            crate::queries::record_materialized(&wb.conn, &name, sql, params, &q.sources, origin)?;
            wb.place_new_table(&name, &TableSource::query())?;
            wb.table_info(&name)
        })
    }

    /// New table from a checked user query, keeping its row order (see
    /// [`Workbook::create_table_from_select`]).
    pub(crate) fn create_table_from_user_query(&mut self, name: &str, q: &crate::reads::Expanded, params: &[QueryParam]) -> Result<u64> {
        let cols = self.db().describe_query(q, params)?;
        // The query starts on the second line: the lines that errors name are counted from there.
        let sql = self.create_by_window(name, &cols, &format!("\n{}\n", q.sql));
        let mut stmt = self.conn.prepare(&sql).map_err(|e| crate::reads::user_error(e.into(), q.lines_before + 1))?;
        sqlpolicy::bind(&mut stmt, params)?;
        stmt.raw_execute().map_err(|e| crate::reads::user_error(e.into(), q.lines_before + 1))?;
        let rows = self.db().count_rows(name)?;
        storage::register_table(&self.conn, name, rows as i64)?;
        Ok(rows)
    }

    /// ` RENAME (…)` after a `*`, for source columns that use an internal name; else nothing.
    fn renamed_internals(&self, cols: &[Column]) -> String {
        let renames: Vec<String> = cols
            .iter()
            .filter(|c| is_internal(&c.name))
            .map(|c| format!("{} AS {}", ident(&c.name), ident(&self.free_name(cols, c.name.trim_start_matches('_')))))
            .collect();
        if renames.is_empty() { String::new() } else { format!(" RENAME ({})", renames.join(", ")) }
    }

    /// The statement that makes the table `name` from `numbered`, a SELECT of the columns `cols`
    /// and of `number`, the place of each row from 0. Id and order key both come from `number`,
    /// which no column of `cols` is called: a column of the source that is called like an id
    /// would be taken before the id itself.
    fn create_numbered(&self, name: &str, cols: &[Column], numbered: &str, number: &str) -> String {
        let (n, renamed) = (ident(number), self.renamed_internals(cols));
        format!("CREATE TABLE {} AS SELECT {n}::BIGINT AS {ID}, {n}::BIGINT * {ORD_GAP} AS {ORD}, * EXCLUDE ({n}){renamed} FROM ({numbered});", ident(name))
    }

    /// [`Workbook::create_numbered`] for any SELECT: a streaming row_number() keeps its order.
    fn create_by_window(&self, name: &str, cols: &[Column], select: &str) -> String {
        let number = self.free_name(cols, "_rf_n");
        self.create_numbered(name, cols, &format!("SELECT (row_number() OVER () - 1)::BIGINT AS {}, * FROM ({select})", ident(&number)), &number)
    }

    /// New table from a SELECT, keeping its row order. Source columns that use an internal
    /// name are renamed rather than dropped. `numbered` is the same SELECT with one more column,
    /// [`import::FILE_ROW`], that holds the place of each row from 0. With it no window is needed,
    /// which would put the whole statement on one thread.
    pub(crate) fn create_table_from_select(&mut self, name: &str, select: &str, numbered: Option<&str>) -> Result<()> {
        let cols = self.db().describe(select)?;
        // A file may have a column of that name itself. Then the reader cannot add its own.
        let own = cols.iter().any(|c| c.name.eq_ignore_ascii_case(import::FILE_ROW));
        if let Some(numbered) = numbered.filter(|_| !own) {
            self.conn.execute_batch(&self.create_numbered(name, &cols, numbered, import::FILE_ROW))?;
            let t = ident(name);
            let (rows, first, last): (i64, Option<i64>, Option<i64>) =
                self.conn.query_row(&format!("SELECT count(*), min({ID}), max({ID}) FROM main.{t}"), [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            // Each file counts its own rows from 0 without holes, so these three tell.
            if rows == 0 || (first == Some(0) && last == Some(rows - 1)) {
                return storage::register_table(&self.conn, name, rows);
            }
            eprintln!("alephgrid-core: the row numbers of an imported file do not run from 0 without holes, so its rows are read again and counted");
            self.conn.execute_batch(&format!("DROP TABLE main.{t};"))?;
        }
        self.conn.execute_batch(&self.create_by_window(name, &cols, select))?;
        let rows = self.db().count_rows(name)?;
        storage::register_table(&self.conn, name, rows as i64)
    }

    fn free_name(&self, cols: &[Column], base: &str) -> String {
        let mut name = base.to_string();
        let mut i = 2;
        while cols.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            name = format!("{base}_{i}");
            i += 1;
        }
        name
    }

    /// Generate a synthetic flights table, handy for trying big-data behaviour.
    pub fn create_demo_table(&mut self, rows: u64) -> Result<TableInfo> {
        let rows = rows.min(limits::MAX_DEMO_ROWS);
        let name = self.unique_table_name("flights")?;
        self.mutating("create_demo_table", None, |wb| {
            let airports = "['ATL','DFW','DEN','ORD','LAX','JFK','LAS','MCO','MIA','CLT','SEA','PHX','EWR','SFO','IAH','BOS','FLL','MSP','LGA','DTW']";
            wb.conn.execute_batch(&format!(
                "CREATE TABLE {table} AS
                 SELECT i::BIGINT AS {ID}, (i * {ORD_GAP})::BIGINT AS {ORD},
                   (DATE '2022-01-01' + CAST((i * 1096) // {rows} AS INTEGER)) AS flight_date,
                   (['WN','WN','WN','WN','DL','DL','DL','DL','AA','AA','AA','UA','UA','UA','B6','B6','AS','AS','NK','F9'])[1 + (hash(i) % 20)::INTEGER] AS carrier,
                   carrier || CAST(100 + hash(i + 23) % 4900 AS VARCHAR) AS flight_number,
                   ({airports})[1 + (hash(i * 2 + 1) % 20)::INTEGER] AS origin,
                   ({airports})[1 + (hash(i * 3 + 7) % 20)::INTEGER] AS dest,
                   (pow((hash(i + 11) % 1000) / 1000.0, 5) * 180)::INTEGER - 15 + ((ascii(carrier) * 5 + ascii(carrier[2])) % 13)::INTEGER AS dep_delay_min,
                   (200 + hash(i + 5) % 2500)::INTEGER AS distance_mi,
                   round(49 + (hash(i + 3) % 45000) / 100.0, 2) AS fare_usd,
                   (hash(i + 17) % 100) < 2 AS cancelled
                 FROM range({rows}) t(i);",
                table = ident(&name),
            ))?;
            storage::register_table(&wb.conn, &name, rows as i64)?;
            wb.place_new_table(&name, &TableSource::default())?;
            wb.table_info(&name)
        })
    }

    /// Refuse to take a table away that formulas elsewhere read.
    pub(crate) fn refuse_table_in_use(&self, table: &str) -> Result<()> {
        let users: Vec<String> = self.db().cross_users(table, None)?.into_iter().filter(|u| !matches!(u, crate::tableuse::Use::Own(_))).map(|u| u.to_string()).collect();
        if !users.is_empty() {
            bail!("{table:?} is read by formula column{} {}; change or delete {} first",
                if users.len() == 1 { "" } else { "s" }, users.join(", "), if users.len() == 1 { "it" } else { "them" });
        }
        Ok(())
    }

    pub fn drop_table(&mut self, table: &str) -> Result<()> {
        if !self.table_exists(table)? {
            bail!("unknown table {table:?}");
        }
        self.refuse_table_in_use(table)?;
        self.expect_table_unlocked(table)?;
        // Period locks: a table with locked rows stays (locks.rs).
        self.refuse_schema_change(table, "dropped with the table")?;
        self.mutating("drop_table", None, |wb| {
            wb.conn.execute("DELETE FROM _rf_views WHERE table_name = ?", duckdb::params![table])?;
            wb.conn.execute_batch(&format!(
                "DROP TABLE {}; DELETE FROM _rf_columns WHERE table_name = {};",
                ident(table),
                lit(table)
            ))?;
            storage::forget_table(&wb.conn, table)?;
            crate::labels::forget_table(&wb.conn, table)?;
            wb.block_step("a deleted table cannot be brought back");
            crate::sources::forget_table(&wb.conn, table)?;
            crate::tablelook::forget_table(&wb.conn, table)?;
            wb.remove_table_home(table)?;
            wb.once_committed(AfterCommit::ForgetTable(table.to_string()));
            Ok(())
        })
    }

    pub fn rename_table(&mut self, table: &str, new_name: &str) -> Result<String> {
        if !self.table_exists(table)? {
            bail!("unknown table {table:?}");
        }
        let new_name = self.free_table_name(new_name, Some(table))?;
        let mut rewritten = Vec::new();
        for (t, name, f) in self.all_sheet_formulas()? {
            if let Some(updated) = crate::table_formula::rename_table(&f, table, &new_name).map_err(|e| anyhow!("formula error: {e}"))? {
                rewritten.push((t, name, updated));
            }
        }
        let read_by_cells = storage::table_cells(&self.conn)?.iter().any(|c| crate::links::tables_read(&c.formula).contains(&table.to_lowercase()));
        if (!rewritten.is_empty() || read_by_cells) && !crate::table_formula::valid_table_name(&new_name) {
            bail!("formulas refer to {table:?}, so its new name can only use letters, digits, _ and . (not {new_name:?})");
        }
        self.mutating("rename_table", None, |wb| {
            wb.conn.execute_batch(&format!(
                "ALTER TABLE {} RENAME TO {}; UPDATE _rf_columns SET table_name = {} WHERE table_name = {};",
                ident(table),
                ident(&new_name),
                lit(&new_name),
                lit(table)
            ))?;
            for (t, name, updated) in &rewritten {
                let t = if t == table { new_name.as_str() } else { t.as_str() };
                wb.conn.execute("UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?", duckdb::params![updated, t, name])?;
            }
            wb.rewrite_table_cells(|f| crate::table_formula::rename_table(f, table, &new_name).map_err(|e| anyhow!("formula error: {e}")))?;
            wb.kept_texts_follow(&Renamed::Table { from: table, to: &new_name })?;
            storage::rename_table(&wb.conn, table, &new_name)?;
            crate::steps::rename_table(&wb.conn, table, &new_name, wb.is_flipping())?;
            wb.note_part(Part::RenameTable { table: new_name.clone(), from: table.to_string(), to: new_name.clone() });
            crate::labels::rename_table(&wb.conn, table, &new_name)?;
            // Period locks follow the table (locks.rs).
            wb.locks_follow_table(table, &new_name)?;
            crate::sources::rename_table(&wb.conn, table, &new_name)?;
            crate::sheetcharts::rename_table(&wb.conn, table, &new_name)?;
            crate::sheetpivots::rename_table(&wb.conn, table, &new_name)?;
            crate::tablelook::rename_table(&wb.conn, table, &new_name)?;
            crate::slicers::rename_table(&wb.conn, table, &new_name)?;
            wb.rewrite_saved_views(table, |spec, _| {
                spec.table = new_name.clone();
                Ok(())
            })?;
            wb.once_committed(AfterCommit::RenameTable { from: table.to_string(), to: new_name.clone() });
            Ok(new_name)
        })
    }

    /// Rename a table, and with it the sheet that carries its name, as one step. Refused as a
    /// whole when the sheet cannot have the name.
    pub fn rename_table_and_sheet(&mut self, table: &str, new_name: &str) -> Result<String> {
        self.mutating("rename_table", None, |wb| {
            let sheet = wb.sheets().list().iter().find(|s| s.name == table).map(|s| s.index);
            let next = wb.rename_table(table, new_name)?;
            if let Some(sheet) = sheet.filter(|_| next != table) {
                wb.with_sheets(|s| s.rename(sheet, &next))?;
                wb.rule_formulas_renamed(table, &next)?;
            }
            Ok(next)
        })
    }

    // --------------------------------------------------------------- columns

    pub fn columns(&self, table: &str) -> Result<Vec<Column>> {
        self.db().columns(table)
    }

    pub(crate) fn formulas(&self, table: &str) -> Result<Vec<(String, String)>> {
        self.db().formulas(table)
    }

    pub(crate) fn base_select(&self, table: &str) -> Result<String> {
        self.db().base_select(table)
    }

    pub fn add_column(&mut self, table: &str, name: &str, sql_type: &str) -> Result<()> {
        self.ensure_new_column(table, name, None)?;
        let ty = sql_type.trim();
        // One of the types an import override may name, never an expression (SEC.10).
        if !import::valid_override_type(ty) {
            bail!("invalid column type {sql_type:?}");
        }
        // Period locks: the locked rows keep their columns (locks.rs).
        self.refuse_schema_change(table, "added to")?;
        self.mutating("add_column", None, |wb| {
            wb.make_table_room(table)?;
            wb.conn.execute_batch(&format!("ALTER TABLE {} ADD COLUMN {} {ty};", ident(table), ident(name)))?;
            wb.check_table_room(table)?;
            wb.note_part(Part::Column { table: table.to_string(), name: name.to_string(), now: name.to_string(), added: true, sql_type: Some(ty.to_string()), formula: None, order: Vec::new() });
            storage::update_table(&wb.conn, table, None, None)
        })
    }

    /// Add a formula column. The formula is a DuckDB expression; `[Col]` refers to a column.
    pub fn add_formula_column(&mut self, table: &str, name: &str, formula: &str) -> Result<()> {
        self.add_formula_column_as(table, name, formula, FormulaLanguage::Sql)
    }

    /// Add a formula column in either language. A spreadsheet formula (see
    /// docs/TABLE_FORMULAS.md) is compiled against the table's current columns first.
    pub fn add_formula_column_as(&mut self, table: &str, name: &str, formula: &str, language: FormulaLanguage) -> Result<()> {
        self.ensure_new_column(table, name, None)?;
        self.check_formula(table, name, formula, language)?;
        let part = Part::Column { table: table.to_string(), name: name.to_string(), now: name.to_string(), added: true, sql_type: None, formula: Some((formula.to_string(), language)), order: Vec::new() };
        let language = match language { FormulaLanguage::Sql => "sql", FormulaLanguage::Sheet => "sheet" };
        self.mutating("add_formula_column", None, |wb| {
            wb.make_table_room(table)?;
            wb.note_part(part);
            wb.conn.execute(
                "INSERT INTO _rf_columns (table_name, name, formula, position, language) VALUES (?, ?, ?, (SELECT coalesce(max(position) + 1, 0) FROM _rf_columns WHERE table_name = ?), ?)",
                duckdb::params![table, name, formula, table, language],
            )?;
            wb.sync_links()?;
            wb.db().describe(&wb.base_select(table)?).map_err(|e| anyhow!("formula error: {e}"))?;
            wb.check_table_room(table)?;
            storage::update_table(&wb.conn, table, None, None)
        })
    }

    /// Validate a formula for new column `name` against the table as it is now (before any change).
    fn check_formula(&self, table: &str, name: &str, formula: &str, language: FormulaLanguage) -> Result<()> {
        match language {
            FormulaLanguage::Sql => {
                formula::analyze(&self.conn, formula)?;
                let cache = self.shared.functions.clone();
                if let Some(name) = crate::external::mentions_worker(formula, &cache) {
                    if crate::external::parse_column_call(formula, |n| cache.is_worker_function(n)).is_none() {
                        bail!("a column calls a Python function as its whole formula, like ={name}([column]); use another column for the rest of the expression");
                    }
                }
                let probe = format!("SELECT ({}) AS v FROM ({}) LIMIT 1", formula_to_sql(formula), self.base_select(table)?);
                self.conn.execute_batch(&probe).map_err(|e| anyhow!("formula error: {e}"))?;
            }
            FormulaLanguage::Sheet => self.db().check_sheet_formula(table, formula, name)?,
        }
        Ok(())
    }

    fn language_of(&self, table: &str, name: &str) -> Result<FormulaLanguage> {
        Ok(if self.db().sheet_formulas(table)?.contains(name) { FormulaLanguage::Sheet } else { FormulaLanguage::Sql })
    }

    fn formula_references(&self, table: &str, name: &str, formula: &str, column: &str) -> Result<bool> {
        Ok(match self.language_of(table, name)? {
            FormulaLanguage::Sql => formula::references(&self.conn, formula, column)?,
            FormulaLanguage::Sheet => crate::table_formula::referenced_columns(formula)
                .map_err(|e| anyhow!("formula error: {e}"))?
                .iter()
                .any(|(n, _)| formula::same_name(n, column)),
        })
    }

    /// The language a formula column is written in (the server gates SQL ones, SEC.10).
    pub fn formula_language(&self, table: &str, name: &str) -> Result<FormulaLanguage> {
        self.language_of(table, name)
    }

    pub fn update_formula(&mut self, table: &str, name: &str, formula: &str) -> Result<()> {
        if !self.formulas(table)?.iter().any(|(n, _)| n == name) {
            bail!("{name:?} is not a formula column");
        }
        let language = self.language_of(table, name)?;
        if language == FormulaLanguage::Sql {
            formula::analyze(&self.conn, formula)?;
        } else {
            // Compile against the other columns: a formula cannot read itself.
            self.db().check_sheet_formula(table, formula, name)?;
        }
        let before = self.formulas(table)?.into_iter().find(|(n, _)| n == name).map(|(_, f)| f).unwrap_or_default();
        self.mutating("update_formula", None, |wb| {
            if before != formula {
                wb.note_part(Part::Formula { table: table.to_string(), column: name.to_string(), before, after: formula.to_string() });
            }
            wb.conn.execute(
                "UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?",
                duckdb::params![formula, table, name],
            )?;
            wb.sync_links()?;
            wb.db().describe(&wb.base_select(table)?).map_err(|e| anyhow!("formula error: {e}"))?;
            storage::update_table(&wb.conn, table, None, None)
        })
    }

    /// See [`Db::all_sheet_formulas`].
    pub(crate) fn all_sheet_formulas(&self) -> Result<Vec<(String, String, String)>> {
        self.db().all_sheet_formulas()
    }

    /// Formula columns of `table`, other than `column` itself, that reference `column`.
    fn dependents(&self, table: &str, column: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for (name, f) in self.formulas(table)? {
            if !formula::same_name(&name, column) && self.formula_references(table, &name, &f, column)? {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// Delete a column. Fails, without changing anything, while formula columns use it.
    pub fn drop_column(&mut self, table: &str, name: &str) -> Result<()> {
        if !self.columns(table)?.iter().any(|c| c.name == name) {
            bail!("unknown column {name:?}");
        }
        let mut users: Vec<String> = self.dependents(table, name)?.into_iter().map(|u| format!("{u:?}")).collect();
        for u in self.db().cross_users(table, Some(name))? {
            let u = u.to_string();
            if !users.contains(&u) { users.push(u); }
        }
        if !users.is_empty() {
            bail!("{name:?} is used by formula column{} {}; change or delete {} first",
                if users.len() == 1 { "" } else { "s" },
                users.join(", "),
                if users.len() == 1 { "it" } else { "them" });
        }
        let in_views: Vec<String> = self
            .saved_views(Some(table))?
            .into_iter()
            .filter(|v| v.spec.sort.iter().any(|k| k.column == name) || v.spec.filters.iter().any(|f| f.column == name))
            .map(|v| format!("{:?}", v.name))
            .collect();
        if !in_views.is_empty() {
            bail!("{name:?} sorts or filters the saved view{} {}; change or delete {} first",
                if in_views.len() == 1 { "" } else { "s" }, in_views.join(", "), if in_views.len() == 1 { "it" } else { "them" });
        }
        let text = self.formulas(table)?.into_iter().find(|(n, _)| n == name).map(|(_, f)| f);
        let is_formula = text.is_some();
        let formula = match text {
            Some(f) => Some((f, self.language_of(table, name)?)),
            None => None,
        };
        let sql_type = self.columns(table)?.into_iter().find(|c| c.name == name).map(|c| c.sql_type).filter(|_| !is_formula);
        let home = self.sheet_table(table)?;
        if !is_formula {
            // Period locks: the locked rows keep their columns (locks.rs).
            self.refuse_schema_change(table, "removed")?;
        }
        self.mutating("drop_column", None, |wb| {
            wb.note_dropped_column(table, name, sql_type, formula, home)?;
            wb.rewrite_saved_views(table, |spec, widths| {
                spec.hidden.retain(|h| h != name);
                widths.remove(name);
                Ok(())
            })?;
            if is_formula {
                wb.conn.execute("DELETE FROM _rf_columns WHERE table_name = ? AND name = ?", duckdb::params![table, name])?;
                wb.sync_links()?;
            } else {
                wb.conn.execute_batch(&format!("ALTER TABLE {} DROP COLUMN {};", ident(table), ident(name)))?;
            }
            crate::sheettables::forget_column(&wb.conn, table, name)?;
            crate::labels::column_gone(&wb.conn, table, name)?;
            wb.log_column_gone(table, name)?;
            faults::check("drop_column")?;
            wb.db().describe(&wb.base_select(table)?)?;
            storage::update_table(&wb.conn, table, None, None)?;
            wb.once_committed(AfterCommit::PruneSpecs(table.to_string()));
            Ok(())
        })
    }

    /// Record how to bring back a column that is about to be deleted: its values, its place
    /// and its part in the table's view.
    fn note_dropped_column(&mut self, table: &str, name: &str, sql_type: Option<String>, formula: Option<(String, FormulaLanguage)>, home: Option<crate::SheetTable>) -> Result<()> {
        if self.is_flipping().is_some() {
            return Ok(());
        }
        if let Some(home) = home {
            let mut after = home.view.clone();
            after.sort.retain(|k| k.column != name);
            after.filters.retain(|f| f.column != name);
            after.hidden.retain(|h| h != name);
            if after != home.view {
                self.note_part(Part::View { table: table.to_string(), before: home.view, after });
            }
            let rest = home.columns.iter().filter(|c| *c != name).cloned().collect();
            self.note_part(Part::Order { table: table.to_string(), before: home.columns, after: rest });
        }
        if formula.is_none() {
            match self.keep_column(self.txn_revision, table, name)? {
                Some(rows) => self.note_kept(rows),
                None => self.block_step(format!("{name:?} had too many values to keep")),
            }
        }
        self.note_part(Part::Column { table: table.to_string(), name: name.to_string(), now: name.to_string(), added: false, sql_type, formula, order: Vec::new() });
        Ok(())
    }

    /// Rename a column and rewrite every formula that refers to it, atomically.
    pub fn rename_column(&mut self, table: &str, name: &str, new_name: &str) -> Result<()> {
        let new_name = new_name.trim();
        if !self.columns(table)?.iter().any(|c| c.name == name) {
            bail!("unknown column {name:?}");
        }
        self.ensure_new_column(table, new_name, Some(name))?;
        if name == new_name {
            return Ok(());
        }
        let formulas = self.formulas(table)?;
        let is_formula = formulas.iter().any(|(n, _)| n == name);
        let mut rewritten = Vec::new();
        for (fname, f) in &formulas {
            let updated = match self.language_of(table, fname)? {
                FormulaLanguage::Sql => formula::rename_reference(&self.conn, f, name, new_name)?,
                FormulaLanguage::Sheet => crate::table_formula::rename_column(f, name, new_name).map_err(|e| anyhow!("formula error: {e}"))?,
            };
            if let Some(updated) = updated {
                rewritten.push((fname.clone(), updated));
            }
        }
        // Whole-column references `table[name]`, in any table's spreadsheet formulas.
        let mut elsewhere = Vec::new();
        for (t, fname, f) in self.all_sheet_formulas()? {
            let current = if t == table { rewritten.iter().find(|(n, _)| *n == fname).map(|(_, u)| u.clone()).unwrap_or(f) } else { f };
            if let Some(updated) = crate::table_formula::rename_table_column(&current, table, name, new_name).map_err(|e| anyhow!("formula error: {e}"))? {
                if t == table {
                    rewritten.retain(|(n, _)| *n != fname);
                    rewritten.push((fname, updated));
                } else {
                    elsewhere.push((t, fname, updated));
                }
            }
        }
        self.mutating("rename_column", None, |wb| {
            if is_formula {
                wb.conn.execute(
                    "UPDATE _rf_columns SET name = ? WHERE table_name = ? AND name = ?",
                    duckdb::params![new_name, table, name],
                )?;
            } else {
                wb.conn.execute_batch(&format!(
                    "ALTER TABLE {} RENAME COLUMN {} TO {};",
                    ident(table),
                    ident(name),
                    ident(new_name)
                ))?;
            }
            for (fname, updated) in &rewritten {
                let fname = if fname == name { new_name } else { fname.as_str() };
                wb.conn.execute(
                    "UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?",
                    duckdb::params![updated, table, fname],
                )?;
            }
            for (t, fname, updated) in &elsewhere {
                wb.conn.execute("UPDATE _rf_columns SET formula = ? WHERE table_name = ? AND name = ?", duckdb::params![updated, t, fname])?;
            }
            wb.rewrite_table_cells(|f| crate::table_formula::rename_table_column(f, table, name, new_name).map_err(|e| anyhow!("formula error: {e}")))?;
            wb.kept_texts_follow(&Renamed::Column { table, from: name, to: new_name })?;
            crate::labels::rename_column(&wb.conn, table, name, new_name)?;
            crate::sources::rename_column(&wb.conn, table, name, new_name)?;
            crate::sheetcharts::rename_column(&wb.conn, table, name, new_name)?;
            crate::sheetpivots::rename_column(&wb.conn, table, name, new_name)?;
            crate::provenance::rename_column(&wb.conn, table, name, new_name)?;
            crate::sheettables::rename_column(&wb.conn, table, name, new_name)?;
            wb.log_column(table, name, new_name)?;
            wb.note_part(Part::Rename { table: table.to_string(), from: name.to_string(), to: new_name.to_string(), now: new_name.to_string() });
            // A lock on the renamed date column follows it (locks.rs).
            wb.locks_follow_column(table, name, new_name)?;
            wb.rewrite_saved_views(table, |spec, widths| {
                spec.rename_column(name, new_name);
                if let Some(w) = widths.remove(name) {
                    widths.insert(new_name.to_string(), w);
                }
                Ok(())
            })?;
            faults::check("rename_column")?;
            wb.db().describe(&wb.base_select(table)?).map_err(|e| anyhow!("rename would break a formula: {e}"))?;
            storage::update_table(&wb.conn, table, None, None)?;
            wb.once_committed(AfterCommit::RenameColumn { table: table.to_string(), from: name.to_string(), to: new_name.to_string() });
            Ok(())
        })
    }

    fn ensure_new_column(&self, table: &str, name: &str, renaming: Option<&str>) -> Result<()> {
        if name.trim().is_empty() || is_internal(&name.to_ascii_lowercase()) {
            bail!("invalid column name");
        }
        let clash = self
            .columns(table)?
            .iter()
            .any(|c| formula::same_name(&c.name, name) && Some(c.name.as_str()) != renaming);
        if clash {
            bail!("column {name:?} already exists");
        }
        Ok(())
    }

    // ----------------------------------------------------------- saved views

    /// Saved views, of one table or of all tables, by name.
    pub fn saved_views(&self, table: Option<&str>) -> Result<Vec<SavedView>> {
        self.db().saved_views(table)
    }

    /// Create a saved view, or update the one with `id`. The spec must be valid (columns
    /// exist) and names are unique per table.
    pub fn save_view(
        &mut self,
        id: Option<&str>,
        name: &str,
        spec: ViewSpec,
        widths: std::collections::BTreeMap<String, f64>,
    ) -> Result<SavedView> {
        let name = name.trim();
        if name.is_empty() {
            bail!("a view needs a name");
        }
        self.db().validate_spec(&spec)?;
        let clash = self
            .saved_views(Some(&spec.table))?
            .into_iter()
            .any(|v| v.name.to_lowercase() == name.to_lowercase() && Some(v.id.as_str()) != id);
        if clash {
            bail!("a view named {name:?} already exists for this table");
        }
        let id = match id {
            Some(id) => {
                if !self.saved_views(None)?.iter().any(|v| v.id == id) {
                    bail!("unknown saved view {id}");
                }
                id.to_string()
            }
            None => format!("v{:x}{:04x}", storage::now_secs(), self.saved_views(None)?.len()),
        };
        let view = SavedView { id: id.clone(), name: name.to_string(), spec, widths, updated_at: storage::now_secs() };
        self.mutating("save_view", None, |wb| {
            wb.conn.execute("DELETE FROM _rf_views WHERE id = ?", [&view.id])?;
            wb.conn.execute(
                "INSERT INTO _rf_views VALUES (?, ?, ?, ?, ?, ?)",
                duckdb::params![
                    view.id,
                    view.name,
                    view.spec.table,
                    serde_json::to_string(&view.spec)?,
                    serde_json::to_string(&view.widths)?,
                    view.updated_at as i64
                ],
            )?;
            Ok(view)
        })
    }

    pub fn rename_saved_view(&mut self, id: &str, name: &str) -> Result<SavedView> {
        let v = self.saved_views(None)?.into_iter().find(|v| v.id == id).ok_or_else(|| anyhow!("unknown saved view {id}"))?;
        self.save_view(Some(id), name, v.spec, v.widths)
    }

    pub fn delete_saved_view(&mut self, id: &str) -> Result<()> {
        self.mutating("delete_saved_view", None, |wb| {
            let n = wb.conn.execute("DELETE FROM _rf_views WHERE id = ?", duckdb::params![id])?;
            if n == 0 {
                bail!("unknown saved view {id}");
            }
            Ok(())
        })
    }

    /// Apply `f` to every saved view of `table` (inside the caller's transaction).
    fn rewrite_saved_views(
        &self,
        table: &str,
        mut f: impl FnMut(&mut ViewSpec, &mut std::collections::BTreeMap<String, f64>) -> Result<()>,
    ) -> Result<()> {
        for mut v in self.saved_views(Some(table))? {
            f(&mut v.spec, &mut v.widths)?;
            self.conn.execute(
                "UPDATE _rf_views SET table_name = ?, spec = ?, widths = ? WHERE id = ?",
                duckdb::params![v.spec.table, serde_json::to_string(&v.spec)?, serde_json::to_string(&v.widths)?, v.id],
            )?;
        }
        Ok(())
    }

    // ----------------------------------------------------------------- views

    pub fn open_view(&mut self, spec: ViewSpec) -> Result<ViewInfo> {
        open_view(&self.db(), spec)
    }

    pub fn update_view(&mut self, id: u64, spec: ViewSpec) -> Result<ViewInfo> {
        update_view(&self.db(), id, spec)
    }

    pub fn close_view(&mut self, id: u64) {
        self.shared.remove_view(id);
        if self.txn_depth == 0 {
            self.shared.sweep(&self.conn);
        }
    }

    pub fn view_info(&self, id: u64) -> Result<ViewInfo> {
        self.db().view_info(id)
    }

    pub fn fetch(&self, id: u64, row_start: u64, row_count: u64) -> Result<RowBlock> {
        self.db().fetch(id, row_start, row_count, 0, None)
    }

    /// Count/sum/avg/min/max of a column over view rows `[start, end)`.
    pub fn stats(&self, id: u64, column: &str, start: u64, end: u64) -> Result<Stats> {
        self.db().stats(id, column, start, end)
    }

    /// Find text in a view (see [`Db::find_in_view`]).
    #[allow(clippy::too_many_arguments)]
    pub fn find_in_view(&self, id: u64, text: &str, match_case: bool, from: u64, backwards: bool, count: bool, within: &crate::FindWithin) -> Result<FindResult> {
        self.db().find_in_view(id, text, match_case, from, backwards, count, within)
    }

    /// Distinct values of a column with their counts (see [`Db::column_values`]).
    pub fn column_values(&self, spec: &ViewSpec, column: &str, search: &str, limit: usize) -> Result<ColumnValues> {
        self.db().column_values(spec, column, search, limit)
    }

    /// A SELECT over the rows a view spec shows (see [`Db::view_sql`]).
    pub fn view_sql(&self, spec: &ViewSpec) -> Result<String> {
        self.db().view_sql(spec)
    }

    /// Check the cached position index of `table` against its data (tests).
    #[cfg(test)]
    pub fn verify_index(&self, table: &str) -> Result<bool> {
        let index = self.db().index(table)?;
        index.verify(&self.conn, table)?;
        Ok(index.is_dense())
    }

    // ----------------------------------------------------------------- edits

    /// Apply cell edits as one transaction. Typing below the last row appends rows (in the
    /// same transaction). Every value is validated before anything changes; repeated
    /// cells in one batch keep the last value; an empty batch changes nothing.
    pub fn edit(&mut self, id: u64, edits: &[CellEdit]) -> Result<EditOutcome> {
        if edits.len() > limits::MAX_EDIT_CELLS {
            bail!(limits::TooLarge(format!("too many cells in one edit ({}; the limit is {})", edits.len(), limits::MAX_EDIT_CELLS)));
        }
        if edits.is_empty() {
            // Nothing to write: no transaction, so no new revision or history entry.
            let entry = self.shared.view(id)?;
            let table = self.db().materialize(&entry)?.spec.table.clone();
            return Ok(EditOutcome { table, cells_changed: 0, rows_appended: 0, first_appended: None });
        }
        self.mutating("edit", Some(id), |wb| wb.edit_in_txn(id, edits))
    }

    /// How dates that are typed into a column of a Table are read: day first, and with a time.
    /// `None` when it holds no dates.
    pub(crate) fn dates_in(&self, table: &str, column: &Column) -> Result<Option<(bool, bool)>> {
        Ok(match column.kind {
            Kind::Date | Kind::Datetime => Some((crate::analysis::shows_day_first(&self.conn, table, &column.name)?, column.kind == Kind::Datetime)),
            _ => None,
        })
    }

    /// `edits` with the dates that were typed (`4/1/27`) as the database reads them. What is no
    /// date stays as it is, and is refused with the other values.
    pub(crate) fn typed_dates<'a>(&self, table: &str, columns: &[Column], edits: &'a [CellEdit]) -> Result<Cow<'a, [CellEdit]>> {
        let mut day_first: HashMap<&str, Option<(bool, bool)>> = HashMap::new();
        let mut out = Cow::Borrowed(edits);
        for (i, e) in edits.iter().enumerate() {
            let Some(text) = e.value.as_deref().filter(|v| !v.is_empty()) else { continue };
            let read = match day_first.get(e.column.as_str()) {
                Some(r) => *r,
                None => {
                    let r = match columns.iter().find(|c| c.name == e.column) {
                        Some(c) => self.dates_in(table, c)?,
                        None => None,
                    };
                    day_first.insert(&e.column, r);
                    r
                }
            };
            if let Some(date) = read.and_then(|(day_first, time)| times::table_date(text, day_first, time)).filter(|d| d != text) {
                out.to_mut()[i].value = Some(date);
            }
        }
        Ok(out)
    }

    fn edit_in_txn(&mut self, id: u64, edits: &[CellEdit]) -> Result<EditOutcome> {
        let entry = self.shared.view(id)?;
        let m = self.db().materialize(&entry)?;
        let table = m.spec.table.clone();
        let by_name: HashMap<String, Column> = m.columns.iter().map(|c| (c.name.clone(), c.clone())).collect();
        for e in edits {
            let col = by_name.get(&e.column).ok_or_else(|| {
                anyhow!(Conflict::moved(format!("unknown column {:?} (it may have been renamed, removed or hidden since you read it); nothing was changed", e.column)))
            })?;
            if col.is_computed() {
                bail!("{:?} is a formula column; edit its formula instead", col.name);
            }
        }
        let edits = &*self.typed_dates(&table, &m.columns, edits)?;
        // Where each cell goes: an existing record, or an appended row (by position).
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        enum Target {
            Record(i64),
            Position(u64),
        }
        let target = |e: &CellEdit| match e.record {
            Some(r) => Target::Record(r),
            None => Target::Position(e.row),
        };
        // Last write wins for repeated cells; keep first-seen order otherwise. A repeated
        // cell is checked against the base of its first edit (what the user first saw).
        let mut cells: Vec<(Target, &str, Option<&str>)> = Vec::new();
        let mut bases: Vec<(Target, &str, &Value)> = Vec::new();
        let mut seen: HashMap<(Target, &str), usize> = HashMap::new();
        for e in edits {
            let value = e.value.as_deref().filter(|s| !s.is_empty());
            let t = target(e);
            match seen.get(&(t, e.column.as_str())) {
                Some(&i) => cells[i].2 = value,
                None => {
                    seen.insert((t, e.column.as_str()), cells.len());
                    cells.push((t, e.column.as_str(), value));
                    if let Some(b) = &e.base {
                        bases.push((t, e.column.as_str(), b));
                    }
                }
            }
        }
        // A connected Table with write-back keeps what is typed until it is sent (drafts.rs).
        let drafting = self.drafting(&table)?;
        let max_row = cells.iter().filter_map(|c| if let Target::Position(p) = c.0 { Some(p) } else { None }).max();
        let appended = match max_row {
            Some(_) if drafting.is_some() => 0,
            Some(r) if r >= m.row_count => {
                if m.perm.is_some() {
                    bail!("clear sorting and filters to add rows");
                }
                let n = r + 1 - m.row_count;
                if n > limits::MAX_INSERT_ROWS {
                    bail!(limits::TooLarge(format!("that edit would add {n} rows; the limit is {}", limits::MAX_INSERT_ROWS)));
                }
                n
            }
            _ => 0,
        };

        // Validate every value before touching the table, rules (F.12) included.
        let rules = crate::tools::validations(&self.conn, &table)?;
        let mut by_column: HashMap<&str, Vec<(Target, Option<&str>)>> = HashMap::new();
        for (t, column, value) in &cells {
            by_column.entry(column).or_default().push((*t, *value));
        }
        for (column, values) in &by_column {
            let col = &by_name[*column];
            for (_, v) in values {
                crate::tools::check_value(&rules, column, *v)?;
            }
            for value in values.iter().filter_map(|(_, v)| *v) {
                crate::wire::check_exact_input(col, value).map_err(|e| anyhow!(e))?;
                // The database would read `13/1/27` as a day of the year 13. A date was read above.
                if matches!(col.kind, Kind::Date | Kind::Datetime) && (!times::year_first(value) || times::table_date(value, false, col.kind == Kind::Datetime).is_none()) {
                    bail!("{value:?} is not {}, which {:?} holds", crate::wire::type_words(&col.sql_type), col.name);
                }
            }
            let texts: Vec<String> = values.iter().filter_map(|(_, v)| v.map(lit)).collect();
            if texts.is_empty() {
                continue;
            }
            let bad: Option<String> = self
                .conn
                .query_row(
                    &format!(
                        "SELECT val FROM (VALUES ({})) v(val) WHERE TRY_CAST(val AS {}) IS NULL LIMIT 1",
                        texts.join("),("),
                        col.sql_type
                    ),
                    [],
                    |r| r.get(0),
                )
                .ok();
            if let Some(bad) = bad {
                // Whole numbers and decimals were checked digit by digit above: only the size is wrong.
                if col.kind == Kind::Int || crate::wire::decimal_scale(&col.sql_type).is_some() {
                    bail!("{bad:?} is outside the range of numbers {:?} holds", col.name);
                }
                bail!("{bad:?} is not {}, which {:?} holds", crate::wire::type_words(&col.sql_type), col.name);
            }
        }

        // Targets -> record ids. Positions inside the view are mapped in contiguous runs.
        let mut positions: Vec<u64> = cells
            .iter()
            .filter_map(|c| if let Target::Position(p) = c.0 { Some(p) } else { None })
            .filter(|&p| p < m.row_count)
            .collect();
        positions.sort_unstable();
        positions.dedup();
        let mut pos_to_id: HashMap<u64, i64> = HashMap::new();
        let mut i = 0;
        while i < positions.len() {
            let mut j = i;
            while j + 1 < positions.len() && positions[j + 1] == positions[j] + 1 {
                j += 1;
            }
            let ids = self.db().ids_for_range(&m, positions[i], positions[j] + 1)?;
            if ids.len() as u64 != positions[j] + 1 - positions[i] {
                bail!("the table changed while the edit was prepared; try again");
            }
            for (k, rid) in ids.into_iter().enumerate() {
                pos_to_id.insert(positions[i] + k as u64, rid);
            }
            i = j + 1;
        }
        let records: BTreeSet<i64> = cells.iter().filter_map(|c| if let Target::Record(r) = c.0 { Some(r) } else { None }).filter(|r| drafting.is_none() || *r >= 0).collect();
        if !records.is_empty() {
            let list = id_list(&records);
            let found: i64 =
                self.conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {ID} IN ({list})", ident(&table)), [], |r| r.get(0))?;
            if found as usize != records.len() {
                bail!(Conflict::moved("a row being edited was deleted by someone else; nothing was changed"));
            }
        }
        if let Some(link) = drafting {
            use crate::drafts::DraftTarget;
            let at = |t: Target| match t {
                Target::Record(r) => DraftTarget::Record(r),
                Target::Position(p) if p < m.row_count => DraftTarget::Record(pos_to_id[&p]),
                Target::Position(p) => DraftTarget::Below(p - m.row_count),
            };
            let cells: Vec<_> = cells.iter().map(|(t, c, v)| (at(*t), *c, *v)).collect();
            let bases: Vec<_> = bases.iter().map(|(t, c, b)| (at(*t), *c, *b)).collect();
            let (cells_changed, first_appended, rows_appended) = self.draft_cells(&link, &by_name, &cells, &bases)?;
            return Ok(EditOutcome { table, cells_changed, rows_appended, first_appended });
        }
        // Cells someone else changed since the user saw them: refuse rather than overwrite.
        // One query per column, comparing in the column's own type.
        let mut checks: HashMap<&str, Vec<String>> = HashMap::new();
        for (t, column, base) in &bases {
            let rid = match *t {
                Target::Record(r) => r,
                Target::Position(p) if p < m.row_count => pos_to_id[&p],
                // A new row has nothing to compare with.
                Target::Position(_) => continue,
            };
            checks.entry(column).or_default().push(format!("({rid}, {})", base_literal(base)));
        }
        let mut conflicts: Vec<String> = Vec::new();
        for (column, rows) in &checks {
            let col = &by_name[*column];
            let changed: Vec<i64> = self
                .conn
                .prepare(&format!(
                    "SELECT v.id FROM (VALUES {}) v(id, base) JOIN main.{t} ON {t}.{ID} = v.id
                     WHERE {t}.{c} IS DISTINCT FROM TRY_CAST(v.base AS {ty}) ORDER BY v.id LIMIT 5",
                    rows.join(","),
                    t = ident(&table),
                    c = ident(&col.name),
                    ty = col.sql_type,
                ))?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            if !changed.is_empty() {
                conflicts.push(format!("{:?} of record{} {}", col.name, if changed.len() == 1 { "" } else { "s" }, changed.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")));
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            bail!(Conflict::values(format!("someone else changed {} since you started editing; nothing was changed", conflicts.join("; "))));
        }
        // Appended rows get new ids and order keys after the last row.
        let meta = storage::table_meta(&self.conn, &table)?;
        let end = if appended > 0 { Some(self.db().end_of(&table, &meta, m.row_count)?) } else { None };
        for k in 0..appended {
            pos_to_id.insert(m.row_count + k, meta.next_id + k as i64);
        }
        let rid_of = |t: Target| -> Result<i64> {
            match t {
                Target::Record(r) => Ok(r),
                Target::Position(p) => pos_to_id.get(&p).copied().ok_or_else(|| anyhow!("row {p} is outside the view")),
            }
        };
        let mut updates: Vec<String> = Vec::new();
        for (column, values) in &by_column {
            let col = &by_name[*column];
            let mut rows = Vec::with_capacity(values.len());
            for (t, val) in values {
                rows.push(format!("({}, {})", rid_of(*t)?, val.map(lit).unwrap_or_else(|| "NULL::VARCHAR".into())));
            }
            updates.push(format!(
                "UPDATE {t} SET {c} = CAST(v.val AS {ty}) FROM (VALUES {}) v(id, val) WHERE {t}.{ID} = v.id;",
                rows.join(","),
                t = ident(&table),
                c = ident(&col.name),
                ty = col.sql_type,
            ));
        }
        let cells_changed = cells.len();
        // Undo (7.09): the existing rows it sets cells of, before and after; new rows count
        // as inserted.
        let mut undo_cells: crate::undo::Cells = Default::default();
        let mut touched: BTreeSet<i64> = BTreeSet::new();
        for (column, values) in &by_column {
            let mut ids = Vec::new();
            for (t, _) in values {
                let existing = match *t {
                    Target::Record(_) => true,
                    Target::Position(p) => p < m.row_count,
                };
                if existing {
                    let rid = rid_of(*t)?;
                    ids.push(rid);
                    touched.insert(rid);
                }
            }
            ids.sort_unstable();
            ids.dedup();
            undo_cells.insert(column.to_string(), Some(ids));
        }
        let in_ids = |ids: &BTreeSet<i64>| if ids.is_empty() { "false".to_string() } else { format!("{ID} IN ({})", id_list(ids)) };
        let capture = self.undo_begin(&table, &in_ids(&touched))?;
        storage::touch_table(&self.conn, &table)?;
        if let Some(end) = end {
            self.conn.execute_batch(&format!(
                "INSERT INTO {} ({ID}, {ORD}) SELECT {} + i, {} + i * {ORD_GAP} FROM range({appended}) t(i);",
                ident(&table),
                meta.next_id,
                end.first_key
            ))?;
            storage::update_table(&self.conn, &table, Some(meta.next_id + appended as i64), None)?;
            self.db().appended(&table, end, appended)?;
        }
        for sql in &updates {
            faults::check("edit")?;
            self.conn.execute_batch(sql)?;
        }
        let after = match appended {
            0 => in_ids(&touched),
            n => format!("({}) OR ({ID} >= {} AND {ID} < {})", in_ids(&touched), meta.next_id, meta.next_id + n as i64),
        };
        self.undo_finish(&table, capture, &after, undo_cells)?;
        Ok(EditOutcome { table, cells_changed, rows_appended: appended, first_appended: (appended > 0).then_some(meta.next_id) })
    }

    /// Refuse with [`Conflict`] unless view `id`'s table still has structure generation
    /// `generation` (see [`ViewInfo::generation`]): positions the caller read at another
    /// generation may now name other rows.
    pub fn expect_generation(&self, id: u64, generation: i64) -> Result<()> {
        let table = self.shared.view(id)?.spec().table;
        let now = storage::table_meta(&self.conn, &table)?.gen;
        if now != generation {
            bail!(Conflict::moved(format!("rows of {table:?} were inserted, deleted or reordered since you read them; refresh and try again")));
        }
        Ok(())
    }

    /// Refuse a change that addresses rows of view `id` by position unless they were read under
    /// its table's current sort and filters. Only a table's shared view needs this: a view a
    /// client opened is changed by that client alone.
    pub fn expect_view_rev(&self, id: u64, view_rev: Option<u64>) -> Result<()> {
        let entry = self.shared.view(id)?;
        if !entry.of_table {
            return Ok(());
        }
        let table = entry.spec().table;
        let now = self.sheet_table(&table)?.ok_or_else(|| anyhow!("unknown table {table:?}"))?.view_rev;
        match view_rev {
            None => bail!("rows of a shared view are addressed with the view_rev they were read at"),
            Some(r) if r != now => bail!(Conflict::moved(format!("the sort or filters of {table:?} changed since you read these rows; refresh and try again"))),
            Some(_) => Ok(()),
        }
    }

    /// Refuse a change that names existing rows of view `id` by position when that is not safe:
    /// a sorted or filtered shared view is built again after a while, from the values the rows
    /// have then, and its positions may name other records without any change to announce.
    pub fn expect_fixed_positions(&self, id: u64) -> Result<()> {
        let entry = self.shared.view(id)?;
        if entry.of_table {
            let table = entry.spec().table;
            let view = self.sheet_table(&table)?.ok_or_else(|| anyhow!("unknown table {table:?}"))?.view;
            if !view.sort.is_empty() || !view.filters.is_empty() {
                bail!(Conflict::moved(format!("{table:?} is sorted or filtered, so its rows are named by record, not by position; refresh and try again (to add rows, clear the sort and the filters first)")));
            }
        }
        Ok(())
    }

    /// Insert `count` empty rows before view position `at` (clamped to the end). Only on
    /// unsorted, unfiltered views. No other row's id or data changes.
    pub fn insert_rows(&mut self, id: u64, at: u64, count: u64) -> Result<String> {
        if count > limits::MAX_INSERT_ROWS {
            bail!(limits::TooLarge(format!("cannot insert {count} rows at once; the limit is {}", limits::MAX_INSERT_ROWS)));
        }
        self.mutating("insert_rows", Some(id), |wb| wb.insert_in_txn(id, at, count))
    }

    fn insert_in_txn(&mut self, id: u64, at: u64, count: u64) -> Result<String> {
        let table = self.shared.view(id)?.spec().table;
        if let Some(link) = self.drafting(&table)? {
            self.draft_new_rows(&link, count)?;
            return Ok(table);
        }
        let next_id = storage::table_meta(&self.conn, &table)?.next_id;
        let capture = if count > 0 { self.undo_begin(&table, "false")? } else { None };
        let out = self.insert_rows_raw(id, at, count)?;
        self.undo_finish(&table, capture, &format!("{ID} >= {next_id} AND {ID} < {}", next_id + count as i64), Default::default())?;
        Ok(out)
    }

    fn insert_rows_raw(&mut self, id: u64, at: u64, count: u64) -> Result<String> {
        let entry = self.shared.view(id)?;
        let m = self.db().materialize(&entry)?;
        if m.perm.is_some() {
            bail!("clear sorting and filters to insert rows");
        }
        let table = m.spec.table.clone();
        if count == 0 {
            return Ok(table);
        }
        let t = ident(&table);
        let meta = storage::table_meta(&self.conn, &table)?;
        let rows = m.row_count;
        let at = at.min(rows);
        let k = count as i64;
        let next_id = meta.next_id;
        if at == rows {
            let end = self.db().end_of(&table, &meta, rows)?;
            self.conn.execute_batch(&format!(
                "INSERT INTO {t} ({ID}, {ORD}) SELECT {next_id} + i, {} + i * {ORD_GAP} FROM range({count}) r(i);",
                end.first_key
            ))?;
            storage::update_table(&self.conn, &table, Some(next_id + k), None)?;
            self.db().appended(&table, end, count)?;
            return Ok(table);
        }
        let index = self.db().index(&table)?;
        let next = index.ord_at(&self.conn, &table, at)?;
        let lo = if at > 0 { index.ord_at(&self.conn, &table, at - 1)? } else { next.saturating_sub((k + 1).saturating_mul(ORD_GAP)) };
        if (next as i128 - lo as i128) > k as i128 {
            // Spread the new keys evenly in the gap: lo < key_i < next.
            let ords: Vec<i64> = (0..k).map(|i| (lo as i128 + (next as i128 - lo as i128) * (i as i128 + 1) / (k as i128 + 1)) as i64).collect();
            self.conn.execute_batch(&format!(
                "INSERT INTO {t} ({ID}, {ORD})
                 SELECT {next_id} + i, ({lo}::HUGEINT + ({next}::HUGEINT - {lo}) * (i + 1) // {})::BIGINT FROM range({count}) r(i);",
                k + 1
            ))?;
            storage::update_table(&self.conn, &table, Some(next_id + k), Some(false))?;
            self.db().keep_index(&table, index.inserted(&ords))?;
        } else {
            self.rebalance_insert(&table, &index, at, count, next_id)?;
            storage::update_table(&self.conn, &table, Some(next_id + k), Some(false))?;
            // The window's keys moved across chunk boundaries; the index is rebuilt on next use.
        }
        Ok(table)
    }

    /// No room between two neighbours: re-spread the keys of a window around `at` (growing
    /// it until the new rows fit) and give the new rows their slots in it. Only the
    /// window's order keys change.
    fn rebalance_insert(&mut self, table: &str, index: &PosIndex, at: u64, count: u64, next_id: i64) -> Result<()> {
        let t = ident(table);
        let rows = index.rows();
        let mut w = count.max(16);
        loop {
            let a = at.saturating_sub(w);
            let b = at.saturating_add(w).min(rows);
            let needed = (b - a) as i128 + count as i128;
            let first = index.ord_at(&self.conn, table, a)? as i128;
            let last = index.ord_at(&self.conn, table, b - 1)? as i128;
            let lo = if a > 0 { index.ord_at(&self.conn, table, a - 1)? as i128 } else { first - (needed + 1) * ORD_GAP as i128 };
            let hi = if b < rows { index.ord_at(&self.conn, table, b)? as i128 } else { last + (needed + 1) * ORD_GAP as i128 };
            let whole = a == 0 && b == rows;
            if hi - lo > needed || whole {
                if hi - lo <= needed || lo < i64::MIN as i128 || hi > i64::MAX as i128 {
                    bail!("cannot place {count} more rows here; the table's order keys are exhausted");
                }
                let before = (at - a) as i64;
                let slot = |s: &str| format!("({lo}::HUGEINT + ({hi}::HUGEINT - {lo}) * ({s} + 1) // {})::BIGINT", needed + 1);
                self.conn.execute_batch(&format!(
                    "UPDATE {t} SET {ORD} = {} FROM (
                        SELECT {ID} AS rid, row_number() OVER (ORDER BY {ORD}) - 1 AS rn FROM {t} WHERE {ORD} BETWEEN {first} AND {last}
                     ) w WHERE {t}.{ID} = w.rid;
                     INSERT INTO {t} ({ID}, {ORD}) SELECT {next_id} + i, {} FROM range({count}) r(i);",
                    slot(&format!("(w.rn + CASE WHEN w.rn >= {before} THEN {count} ELSE 0 END)")),
                    slot(&format!("({before} + i)")),
                ))?;
                return Ok(());
            }
            w = w.saturating_mul(2);
        }
    }

    /// Delete view rows `[start, start + count)`. Other rows keep their ids and data.
    pub fn delete_rows(&mut self, id: u64, start: u64, count: u64) -> Result<String> {
        self.mutating("delete_rows", Some(id), |wb| {
            let entry = wb.shared.view(id)?;
            let m = wb.db().materialize(&entry)?;
            let table = m.spec.table.clone();
            let end = start.saturating_add(count).min(m.row_count);
            if start >= end {
                return Ok(table);
            }
            if let Some(link) = wb.drafting(&table)? {
                if end - start > crate::drafts::MAX_DRAFTS {
                    bail!(limits::TooLarge(format!("at most {} rows can wait to be deleted", crate::drafts::MAX_DRAFTS)));
                }
                let ids = wb.db().ids_for_range(&m, start, end)?;
                wb.draft_deletes(&link, &ids)?;
                return Ok(table);
            }
            // Read the index before deleting: built inside this transaction afterwards, it
            // would already reflect the delete.
            let index = if m.perm.is_none() { Some(wb.db().index(&table)?) } else { None };
            let cond = wb.db().range_condition(&m, start, end)?;
            let capture = wb.undo_begin(&table, &cond)?;
            let n = wb.conn.execute(&format!("DELETE FROM main.{} WHERE {cond}", ident(&table)), [])?;
            wb.undo_finish(&table, capture, "false", Default::default())?;
            if n as u64 != end - start {
                bail!("expected to delete {} rows, found {n}; nothing was changed", end - start);
            }
            if let Some(index) = index {
                let after = index.deleted(start, end);
                storage::update_table(&wb.conn, &table, None, Some(after.is_dense()))?;
                wb.db().keep_index(&table, after)?;
            } else {
                storage::update_table(&wb.conn, &table, None, Some(false))?;
            }
            Ok(table)
        })
    }

    /// Delete the records `ids` of view `id`'s table, wherever they are now; all of them or
    /// none. `start` is the view position the first was read at: when the records still are
    /// one run from there, the positions of the rest need no new index. Without an index at hand
    /// none is built to find that out.
    pub fn delete_records(&mut self, id: u64, start: u64, ids: &[i64]) -> Result<String> {
        if ids.len() as u64 > crate::area::MAX_AREA_CELLS {
            bail!(limits::TooLarge(format!("at most {} records can be deleted by name at once", crate::area::MAX_AREA_CELLS)));
        }
        self.mutating("delete_rows", Some(id), |wb| {
            let entry = wb.shared.view(id)?;
            let m = wb.db().materialize(&entry)?;
            let table = m.spec.table.clone();
            let wanted: BTreeSet<i64> = ids.iter().copied().collect();
            if wanted.is_empty() {
                return Ok(table);
            }
            if let Some(link) = wb.drafting(&table)? {
                wb.draft_deletes(&link, ids)?;
                return Ok(table);
            }
            let end = start.saturating_add(ids.len() as u64);
            if m.perm.is_none() && end <= m.row_count && wb.db().has_index(&table)? && wb.db().ids_for_range(&m, start, end)? == ids {
                return wb.delete_rows(id, start, ids.len() as u64);
            }
            let cond = format!("{ID} IN ({})", id_list(&wanted));
            let capture = wb.undo_begin(&table, &cond)?;
            let n = wb.conn.execute(&format!("DELETE FROM main.{} WHERE {cond}", ident(&table)), [])?;
            if n != wanted.len() {
                bail!(Conflict::moved("a row being deleted was already deleted by someone else; nothing was changed"));
            }
            wb.undo_finish(&table, capture, "false", Default::default())?;
            // The position index is built again on next use.
            storage::update_table(&wb.conn, &table, None, Some(false))?;
            Ok(table)
        })
    }

    // ---------------------------------------------------------------- sheets

    /// Import any supported file; `.xlsx` becomes IronCalc sheets, the rest a table.
    pub fn import_any(&mut self, path: &Path, table_name: Option<&str>) -> Result<Imported> {
        self.import_any_with(path, table_name, &[])
    }

    pub fn import_any_with(&mut self, path: &Path, table_name: Option<&str>, types: &[ColumnType]) -> Result<Imported> {
        self.import_any_as(path, table_name, types, &import::ImportOptions::default())
    }

    /// [`Workbook::import_any_with`], reading the file as `options` say.
    pub fn import_any_as(&mut self, path: &Path, table_name: Option<&str>, types: &[ColumnType], options: &import::ImportOptions) -> Result<Imported> {
        if crate::ods::is_ods(path) {
            options.check(path)?;
            let file = crate::ods::as_xlsx(path)?;
            let made = self.import_any_as(&file.path, table_name, types, options)?;
            return Ok(match made {
                Imported::Sheets { sheets, mut warnings } => { warnings.splice(0..0, file.notes); Imported::Sheets { sheets, warnings } }
                other => other,
            });
        }
        if Self::is_xlsx(path) {
            options.check(path)?;
            let (sheets, mut warnings) = self.with_sheets(|s| s.import_xlsx_sheets(path, options.sheets.as_deref()))?;
            // A file exported here with its tables: those sheets become tables again, with
            // their calculated columns' formulas (xlsx.rs).
            let names = Sheets::names_in_xlsx(path, options.sheets.as_deref())?;
            // Hidden sheets are not among `sheets`. Only an import that takes the file's sheets as
            // they are has them, and there each stands at its place in the file.
            let copied = names.len() == sheets.len();
            let made: Vec<(String, u32)> = names.into_iter().enumerate().map(|(at, n)| (n, if copied { sheets[at].index } else { at as u32 })).collect();
            let (notes, later) = self.read_xlsx_parts(path, &made)?;
            warnings.extend(notes);
            warnings.extend(self.keep_book_links(&made)?);
            let (restored, tables) = self.restore_tables_from_xlsx()?;
            let finished = self.finish_xlsx_import(later, &tables)?;
            let sheets = if restored.is_empty() {
                sheets
            } else {
                warnings.extend(restored);
                // A sheet that is a table again is still a sheet of the file: it keeps its name.
                let now = self.sheets().list();
                now.into_iter().filter(|n| sheets.iter().any(|s| s.name == n.name)).collect()
            };
            warnings.extend(finished);
            Ok(Imported::Sheets { sheets, warnings })
        } else {
            Ok(Imported::Table { table: self.import_file_as(path, table_name, types, options)? })
        }
    }

    /// The sheet model, for reading.
    pub fn sheets(&self) -> MutexGuard<'_, Sheets> {
        let mut sheets = self.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
        sheets.veil = Default::default();
        sheets
    }

    /// Run a change on the sheet model and persist it in the same transaction as the
    /// revision. If the change fails part-way, or anything later in the transaction fails,
    /// the model is reloaded from the file, so memory never runs ahead of what is durable
    /// What it did becomes part of the change's undo step (`steps.rs`).
    pub fn with_sheets<T>(&mut self, f: impl FnOnce(&mut Sheets) -> Result<T>) -> Result<T> {
        self.mutating("sheets", None, |wb| {
            if !wb.sheets().areas_known {
                // The first change after the workbook was opened: what moves depends on where the Tables are.
                let places = crate::formula_route::Places::load(&wb.db())?;
                wb.sheets().set_table_areas(places.areas(), places.area_names());
            }
            let (result, change, copied, names, carried) = {
                let mut sheets = wb.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
                sheets.veil = Default::default();
                let before = sheets.changes();
                let names = sheets.every_sheet();
                sheets.begin(wb.txn_revision);
                let result = f(&mut sheets);
                sheets.finish();
                // Table cells made by copying one (fill, drag fill, paste): stored below, in
                // this change, under the slots their references already name.
                let copied = sheets.take_copied_table_cells();
                let change = (sheets.changes() != before).then(|| sheets.take_step());
                (result, change, copied, names, sheets.take_carried())
            };
            let changed = change.is_some();
            if changed {
                wb.sheet_epoch += 1;
            }
            let out = result?;
            if let Some(change) = change {
                let lines = change.diffs.lines();
                if !change.replaced {
                    if !wb.deriving {
                        wb.check_locks(&change.diffs, &lines)?;
                        wb.check_data_tables(&change.diffs, &lines)?;
                    }
                    wb.check_pivot_cells(&change.diffs.cells(), &lines)?;
                } else {
                    wb.check_locks_of_all()?;
                    crate::sheetpivots::forget_all(&wb.conn)?;
                }
                let replaced = change.replaced;
                wb.note_sheet_change(change);
                wb.things_follow(&lines)?;
                // Sheets of another file have ids of their own: labels stay with their names.
                if replaced {
                    crate::labelpast::replaced(&wb.conn)?;
                } else {
                    let moves = lines.iter().map(crate::sheetlabels::LabelMove::lines).chain(carried).collect();
                    wb.labels_follow(&names, moves)?;
                }
            }
            for (slot, formula) in &copied {
                storage::insert_table_cell(&wb.conn, *slot, formula)?;
                // Its text is that of the cell it was copied from, which has not followed yet either.
                if let Some(standing) = &mut wb.standing {
                    standing.insert(*slot);
                }
            }
            if changed {
                wb.check_table_sheets(&wb.sheets())?;
                // A new sheet model (after deleting all sheets or importing XLSX) must
                // receive the registry's exact pins. Registry pins take precedence over imported definitions.
                let functions = crate::functions::list(&wb.conn)?;
                {
                    let mut sheets = wb.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
                    if !sheets.list().is_empty() {
                        for f in functions {
                            let v = f.versions.iter().find(|v| v.version == f.pinned).ok_or_else(|| anyhow!("missing function version"))?;
                            if v.definition.kind == crate::FunctionKind::Formula && !sheets.has_function_definition(&v.definition) {
                                sheets.install_function(&v.definition)?;
                            }
                        }
                    }
                }
                wb.save_sheets()?;
                wb.sync_links()?;
            }
            Ok(out)
        })
    }

    /// Read the sheet model from the file again, inside a change that replaced it there.
    pub(crate) fn replace_sheets(&mut self) -> Result<()> {
        let mut sheets = self.load_sheets()?;
        for f in crate::functions::list(&self.conn)? {
            let v = f.versions.iter().find(|v| v.version == f.pinned).ok_or_else(|| anyhow!("missing function version"))?;
            if v.definition.kind == crate::FunctionKind::Formula && !sheets.list().is_empty() && !sheets.has_function_definition(&v.definition) {
                sheets.install_function(&v.definition)?;
            }
        }
        self.sheet_epoch += 1;
        self.routed = None;
        self.standing = None;
        self.searched = None;
        self.synced = None;
        self.pivots = Default::default();
        {
            let mut now = self.shared.sheets.lock().unwrap_or_else(|e| e.into_inner());
            sheets.continue_from(&now, self.txn_revision);
            *now = sheets;
        }
        self.save_sheets()
    }

    fn load_sheets(&self) -> Result<Sheets> {
        let mut sheets = stored_sheets(&self.conn)?;
        sheets.set_external(Some(self.shared.external_hook()));
        sheets.set_cancel(self.shared.sheet_cancel.clone());
        Ok(sheets)
    }

    /// Write the model (inside the caller's transaction).
    pub(crate) fn save_sheets(&self) -> Result<()> {
        // Locks follow their cells: no formula tells one that is hidden where it is now.
        let hidden = crate::sheetlocks::hidden_formulas(&self.conn)?;
        self.sheets().set_hidden_formulas(hidden);
        store_sheets(&self.conn, &self.sheets())
    }

    /// Largest number of data rows copied into a sheet with `columns` columns: at most
    /// `max_rows`, and within the cell budget of one sheet edit.
    pub fn sheet_copy_limit(columns: usize, max_rows: usize) -> usize {
        let budget = crate::sheets::MAX_BULK_CELLS / columns.max(1);
        max_rows.min(budget.saturating_sub(1)).max(1)
    }

    /// Run a query and copy its first rows (with a header row) into a new sheet. See
    /// [`Workbook::sheet_copy_limit`]; the result says whether rows were left out.
    ///
    /// Sheets use Excel semantics (IEEE doubles, 15 significant digits). Numbers that a
    /// double cannot hold exactly, such as integers beyond 2^53 or long decimals, are
    /// written as text so their digits are kept; text values always stay text.
    pub fn create_sheet_from_query(&mut self, name: &str, sql: &str, max_rows: usize) -> Result<SheetCopy> {
        self.create_sheet_from_query_with(name, sql, &[], max_rows, true)
    }

    /// As [`Workbook::create_sheet_from_query`], with parameters. Unless `allow_truncation`,
    /// a result with more rows than fit fails with [`limits::TooLarge`] and creates nothing,
    /// so nothing is dropped without the user having agreed to it.
    pub fn create_sheet_from_query_with(
        &mut self,
        name: &str,
        sql: &str,
        params: &[QueryParam],
        max_rows: usize,
        allow_truncation: bool,
    ) -> Result<SheetCopy> {
        let db = self.db();
        let checked = db.check(sql)?;
        sqlpolicy::validate_params(&checked.params, params)?;
        let q = db.expand_query(&checked)?;
        let columns: Vec<String> = db.describe_query(&q, params)?.into_iter().map(|c| c.name).collect();
        let labels = crate::labels::of_result(&db, &checked.sql, &q.sources, &columns)?;
        let labels: Vec<_> = columns.iter().zip(labels).filter(|(c, _)| !is_internal(c)).map(|(_, l)| l).collect();
        let limit = Self::sheet_copy_limit(labels.len(), max_rows);
        let preview = db.run_bounded_query(&q, params, limit, false)?;
        if preview.truncated && !allow_truncation {
            bail!(limits::TooLarge(format!(
                "the result has more than {limit} rows, and a sheet copy holds at most {limit} rows of it; create a table to keep every row, or confirm copying only the first {limit}"
            )));
        }
        self.write_sheet(name, preview, None, limit, &labels)
    }

    /// Copy the first rows of a table view (respecting its sort and filters) into a new sheet.
    pub fn sheet_from_view(&mut self, id: u64, name: &str, max_rows: usize) -> Result<SheetCopy> {
        let db = self.db();
        let (preview, total, limit, spec) = db.with_view(id, |m| {
            let limit = Self::sheet_copy_limit(m.columns.len(), max_rows);
            let select = db.view_select(m, Some(limit))?;
            Ok((db.run_select(&select, limit)?, m.row_count, limit, m.spec.clone()))
        })?;
        let columns: Vec<String> = preview.columns.iter().map(|c| c.name.clone()).collect();
        let labels = crate::labels::of_view(&db, &spec, &columns)?;
        self.write_sheet(name, preview, Some(total), limit, &labels)
    }

    /// What to write for a result's names and rows, from cell row 1 and `left` on; the flag says
    /// that it stays text. `dates`: as days the sheet counts with, instead of text.
    pub(crate) fn cells_of(preview: &QueryPreview, left: u32, dates: bool) -> Vec<(SheetInput, bool)> {
        let mut inputs: Vec<(SheetInput, bool)> = preview
            .columns
            .iter()
            .enumerate()
            .map(|(c, col)| (SheetInput { row: 0, column: left + c as u32, value: col.name.clone(), base: None }, true))
            .collect();
        for (r, row) in preview.rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let kind = preview.columns[c].kind;
                let (value, text) = match v {
                    Value::Null => continue,
                    Value::String(s) if kind.is_numeric() && fits_double(s) => (s.clone(), false),
                    Value::String(s) if dates && matches!(kind, crate::Kind::Date | crate::Kind::Datetime) => (s.clone(), false),
                    Value::String(s) => (crate::sheets::literal_text(s), true),
                    Value::Bool(b) => (if *b { "TRUE" } else { "FALSE" }.to_string(), false),
                    other => (other.to_string(), false),
                };
                inputs.push((SheetInput { row: r as u32 + 1, column: left + c as u32, value, base: None }, text));
            }
        }
        inputs
    }

    fn write_sheet(&mut self, name: &str, preview: QueryPreview, total: Option<u64>, limit: usize, labels: &[Option<(crate::Label, crate::Mask)>]) -> Result<SheetCopy> {
        let inputs = Self::cells_of(&preview, 0, false);
        let rows_copied = preview.rows.len() as u64;
        let truncated = preview.truncated || total.is_some_and(|t| t > rows_copied);
        let sheet = self.mutating("sheets", None, |wb| {
            let sheet = wb.with_sheets(|s| {
                let sheet = s.create(name)?;
                s.set_values(sheet.index, &inputs)?;
                s.info(sheet.index)
            })?;
            // The names in the first row stay readable.
            let area = |c: usize| crate::sheets::CellArea { row: 1, column: c as u32, rows: rows_copied.max(1) as u32, columns: 1 };
            for (c, label) in labels.iter().enumerate() {
                wb.carry_label(*label, sheet.index, &area(c), "copied from masked columns")?;
            }
            Ok(sheet)
        })?;
        Ok(SheetCopy { sheet, rows_copied, total_rows: total, truncated, row_limit: limit as u64 })
    }

    /// Turn a sheet's used range into a columnar table (first row = header), reading every
    /// row and keeping cell types (see [`Sheets::typed_columns`]).
    pub fn sheet_to_table(&mut self, index: u32, name: &str) -> Result<TableInfo> {
        let columns = self.sheets().typed_columns(index)?;
        let table = self.unique_table_name(name)?;
        let used = { let info = self.sheets().info(index)?; crate::sheets::CellArea { row: 0, column: 0, rows: info.rows, columns: info.columns } };
        let labels = self.labels_of_columns(index, &used)?;
        self.mutating("sheet_to_table", None, |wb| {
            wb.table_of_columns(&table, &columns)?;
            wb.label_new_columns(&table, &labels)?;
            wb.place_new_table(&table, &TableSource::default())?;
            wb.table_info(&table)
        })
    }

    /// Make table `table` of typed columns, inside the caller's transaction. It has no sheet yet.
    pub(crate) fn table_of_columns(&mut self, table: &str, columns: &[crate::sheets::TypedColumn]) -> Result<()> {
        let rows = columns.first().map(|c| c.values.len()).unwrap_or(0);
        let stage = format!("_rf_stage_{}", std::process::id());
        let stage_cols: Vec<String> = (0..columns.len()).map(|i| format!("c{i} VARCHAR")).collect();
        let casts: Vec<String> = columns
            .iter()
            .enumerate()
            .map(|(i, c)| format!("CAST(c{i} AS {}) AS {}", c.sql_type, ident(&c.name)))
            .collect();
        self.conn.execute_batch(&format!(
            "CREATE OR REPLACE TEMP TABLE {} ({ID} BIGINT, {});",
            ident(&stage),
            stage_cols.join(", ")
        ))?;
        {
            let mut appender = self.conn.appender(&stage)?;
            for r in 0..rows {
                let mut row: Vec<duckdb::types::Value> = vec![duckdb::types::Value::BigInt(r as i64)];
                for c in columns {
                    row.push(match &c.values[r] {
                        Some(v) => duckdb::types::Value::Text(v.clone()),
                        None => duckdb::types::Value::Null,
                    });
                }
                appender.append_row(duckdb::appender_params_from_iter(row))?;
            }
            appender.flush()?;
        }
        faults::check("sheet_to_table")?;
        self.conn.execute_batch(&format!(
            "CREATE TABLE {} AS SELECT {ID}, {ID} * {ORD_GAP} AS {ORD}, {} FROM {} ORDER BY {ID}; DROP TABLE {};",
            ident(table),
            casts.join(", "),
            ident(&stage),
            ident(&stage)
        ))?;
        storage::register_table(&self.conn, table, rows as i64)
    }

    // ---------------------------------------------------------- SQL & export

    /// Run a read-only query and return the first `limit` rows.
    pub fn preview_query(&self, sql: &str, limit: usize) -> Result<QueryPreview> {
        self.db().preview_query(sql, limit)
    }

    /// Run a user query with parameters: its first rows, timing, revision and sources.
    pub fn run_query(&self, sql: &str, params: &[QueryParam], limit: usize) -> Result<QueryResult> {
        self.db().run_query(sql, params, limit)
    }

    /// The plan of a read-only user query (M.01).
    pub fn explain_query(&self, sql: &str) -> Result<String> {
        self.db().explain_query(sql)
    }

    /// Write a user query's complete result to a file; returns (rows, revision read).
    pub fn export_query(&self, sql: &str, params: &[QueryParam], path: &Path, format: ExportFormat) -> Result<(u64, u64)> {
        self.db().export_query(sql, params, path, format)
    }

    /// Every user table with its columns.
    pub fn schema(&self) -> Result<Vec<TableSchema>> {
        self.db().schema()
    }

    /// Close the database to the outside world: no files or URLs other than under
    /// `allowed` (the workbook's own scratch directories), no extension installs or loads.
    /// Once applied it cannot be undone from SQL, or at all while the database is open.
    pub fn restrict_access(&self, allowed: &[&Path]) -> Result<()> {
        let lock = storage::Lockdown { allowed: allowed.iter().map(|p| p.to_path_buf()).collect(), settings: vec![] };
        self.conn.execute_batch(&format!(
            "SET allowed_directories = {};
             SET autoinstall_known_extensions = false;
             SET autoload_known_extensions = false;
             SET allow_community_extensions = false;
             SET enable_external_access = false;",
            lock.allowed_list()
        ))?;
        Ok(())
    }

    /// Whether the engine refuses files, URLs and extensions outside its allowed directories.
    pub fn is_locked_down(&self) -> Result<bool> {
        Ok(self.setting("enable_external_access")? == "false"
            && self.setting("autoload_known_extensions")? == "false"
            && self.setting("autoinstall_known_extensions")? == "false")
    }

    /// Run SQL directly, bypassing the policy (tests inspect internals with it).
    #[cfg(test)]
    pub(crate) fn raw_query(&self, sql: &str) -> Result<Vec<Vec<duckdb::types::Value>>> {
        let mut stmt = self.conn.prepare(sql)?;
        let n = stmt.column_count();
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push((0..n).map(|i| r.get(i)).collect::<Result<_, _>>()?);
        }
        Ok(out)
    }

    /// Write a view (respecting its sort and filters) to a file.
    pub fn export_view(&self, id: u64, path: &Path, format: ExportFormat) -> Result<()> {
        self.db().export_view(id, path, format)
    }

    /// Materialize a view's current rows as a new table (a snapshot: later changes to the
    /// source do not reach it).
    pub fn table_from_view(&mut self, id: u64, name: &str) -> Result<TableInfo> {
        let name = self.unique_table_name(name)?;
        self.mutating("table_from_view", Some(id), |wb| {
            let entry = wb.shared.view(id)?;
            let m = wb.db().materialize(&entry)?;
            let select = wb.db().view_select(&m, None)?;
            wb.create_table_from_select(&name, &select, None)?;
            let columns: Vec<String> = wb.columns(&name)?.into_iter().map(|c| c.name).collect();
            let labels = crate::labels::of_view(&wb.db(), &m.spec, &columns)?;
            wb.label_new_columns(&name, &labels)?;
            wb.place_new_table(&name, &TableSource::default())?;
            wb.table_info(&name)
        })
    }

    pub fn export_table(&self, table: &str, path: &Path, format: ExportFormat) -> Result<()> {
        self.db().export_table(table, path, format)
    }
}

fn open_view(db: &Db, spec: ViewSpec) -> Result<ViewInfo> {
    db.validate_spec(&spec)?;
    db.expect_dates(&spec, &[])?;
    register_view(db, spec)
}

fn register_view(db: &Db, spec: ViewSpec) -> Result<ViewInfo> {
    let entry = db.shared.register_view(spec)?;
    match db.view_info(entry.id) {
        Ok(info) => Ok(info),
        Err(e) => {
            db.shared.remove_view(entry.id);
            Err(e)
        }
    }
}

fn update_view(db: &Db, id: u64, spec: ViewSpec) -> Result<ViewInfo> {
    let entry = db.shared.view(id)?;
    if entry.of_table {
        bail!("this is the view everyone sees the table with; change it with table_view_set");
    }
    db.validate_spec(&spec)?;
    let had = entry.spec.lock().unwrap_or_else(|e| e.into_inner()).filters.clone();
    db.expect_dates(&spec, &had)?;
    *entry.spec.lock().unwrap_or_else(|e| e.into_inner()) = spec;
    db.view_info(id)
}

impl Reader {
    /// Write a table's rows to a Parquet file (publishing to a lake, backlog E9).
    pub fn export_table_parquet(&self, table: &str, path: &std::path::Path) -> Result<()> {
        self.db().export_table(table, path, crate::ExportFormat::Parquet)
    }
}

impl Reader {
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn db_for_reports(&self) -> Db<'_> {
        self.db()
    }

    pub fn analyze(&self,spec:&crate::AnalysisSpec)->Result<crate::AnalysisResult>{crate::analysis::analyze(&self.db(),spec)}
    pub fn analyses(&self)->Result<Vec<crate::SavedAnalysis>>{crate::analysis::analyses(&self.conn)}
    pub fn presentation(&self,table:&str)->Result<crate::Presentation>{crate::analysis::presentation(&self.db(),table)}
    pub fn replace_preview(&self,spec:&crate::ReplaceSpec)->Result<crate::ReplacePreview>{crate::analysis::replace_preview(&self.db(),spec)}

    /// Apply DuckDB settings; settings such as `memory_limit` and `threads` belong to the
    /// database instance, so this changes them for the writer and every reader.
    pub fn configure(&self, settings: &[(&str, String)]) -> Result<()> {
        for (key, value) in settings {
            self.conn.execute_batch(&format!("SET {key} = {};", lit(value)))?;
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<String> {
        Ok(self.conn.query_row("SELECT current_setting(?)::VARCHAR", [key], |r| r.get(0))?)
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub(crate) fn db(&self) -> Db<'_> {
        self.shared.sweep(&self.conn);
        Db { conn: &self.conn, shared: &self.shared, in_txn: false, keep: Default::default(), built: Default::default(), in_snapshot: Default::default(), agent: None, asks: Asks::Reader { seen: Default::default() } }
    }

    pub fn list_tables(&self) -> Result<Vec<TableInfo>> {
        self.db().list_tables()
    }

    /// Build a table's stored formula results from one snapshot and install them when
    /// complete; `ticket` from [`Shared::results_queued`]. Interruptible: an interrupted or
    /// failed build installs nothing. `Ok(false)` when they were already fresh.
    pub fn recalculate(&self, table: &str, ticket: Option<u64>) -> Result<bool> {
        self.db().recalculate(table, ticket)
    }

    /// Check a formula as if typed into a sheet cell: the sheet engine's parse, or for a
    /// formula that reads tables, whether it compiles as a table cell.
    pub fn check_sheet_formula(&self, sheet: u32, row: u32, column: u32, formula: &str) -> Result<Option<crate::sheets::FormulaProblem>> {
        let db = self.db();
        db.snapshot(|| match crate::links::table_cell_problem(&db, sheet, row, column, formula)? {
            Some(result) => Ok(result.err()),
            None => self.sheets().check_formula(sheet, row, column, formula),
        })
    }

    pub fn open_view(&self, spec: ViewSpec) -> Result<ViewInfo> {
        open_view(&self.db(), spec)
    }

    /// [`Self::open_view`] for a view that was open before, to download it: a filter on text that
    /// is no date any more, because the column is shown otherwise now, is not refused.
    pub fn open_view_again(&self, spec: ViewSpec) -> Result<ViewInfo> {
        self.db().validate_spec(&spec)?;
        register_view(&self.db(), spec)
    }

    pub fn update_view(&self, id: u64, spec: ViewSpec) -> Result<ViewInfo> {
        update_view(&self.db(), id, spec)
    }

    pub fn close_view(&self, id: u64) {
        self.shared.remove_view(id);
        self.drop_unused();
    }

    /// Drop the rows kept for views that are gone (see [`Shared::close_view`]).
    pub fn drop_unused(&self) {
        self.shared.sweep(&self.conn);
    }

    pub fn view_info(&self, id: u64) -> Result<ViewInfo> {
        self.db().view_info(id)
    }

    pub fn fetch(&self, id: u64, row_start: u64, row_count: u64, column_start: u32, column_count: Option<u32>) -> Result<RowBlock> {
        self.db().fetch(id, row_start, row_count, column_start, column_count)
    }

    pub fn stats(&self, id: u64, column: &str, start: u64, end: u64) -> Result<Stats> {
        self.db().stats(id, column, start, end)
    }

    pub fn columns(&self, table: &str) -> Result<Vec<Column>> {
        self.db().columns(table)
    }

    pub fn column_values(&self, spec: &ViewSpec, column: &str, search: &str, limit: usize) -> Result<ColumnValues> {
        self.db().column_values(spec, column, search, limit)
    }

    pub fn view_sql(&self, spec: &ViewSpec) -> Result<String> {
        self.db().view_sql(spec)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn find_in_view(&self, id: u64, text: &str, match_case: bool, from: u64, backwards: bool, count: bool, within: &crate::FindWithin) -> Result<FindResult> {
        self.db().find_in_view(id, text, match_case, from, backwards, count, within)
    }

    pub fn preview_query(&self, sql: &str, limit: usize) -> Result<QueryPreview> {
        self.db().preview_query(sql, limit)
    }

    pub fn run_query(&self, sql: &str, params: &[QueryParam], limit: usize) -> Result<QueryResult> {
        self.db().run_query(sql, params, limit)
    }

    /// The plan of a read-only user query (M.01).
    pub fn explain_query(&self, sql: &str) -> Result<String> {
        self.db().explain_query(sql)
    }

    pub fn export_query(&self, sql: &str, params: &[QueryParam], path: &Path, format: ExportFormat) -> Result<(u64, u64)> {
        self.db().export_query(sql, params, path, format)
    }

    pub fn schema(&self) -> Result<Vec<TableSchema>> {
        self.db().schema()
    }

    pub fn saved_queries(&self) -> Result<Vec<SavedQuery>> {
        crate::queries::saved_queries(&self.db())
    }

    pub fn query_versions(&self, id: &str) -> Result<Vec<QueryVersion>> {
        crate::queries::versions(&self.db(), id)
    }

    pub fn materialized(&self) -> Result<Vec<MaterializedTable>> {
        crate::queries::materialized(&self.db())
    }

    pub fn saved_views(&self, table: Option<&str>) -> Result<Vec<SavedView>> {
        self.db().saved_views(table)
    }

    pub fn export_view(&self, id: u64, path: &Path, format: ExportFormat) -> Result<()> {
        self.db().export_view(id, path, format)
    }

    pub fn revision(&self) -> Result<u64> {
        storage::revision(&self.conn)
    }

    pub fn history(&self, after: u64, limit: usize) -> Result<Vec<HistoryEntry>> {
        storage::history(&self.conn, after, limit)
    }

    /// The sheet model as committed: a sheet change the writer has not committed yet is
    /// waited for, never shown (it may still be taken back).
    ///
    /// For someone who does not see hidden formulas, the model shows their values instead.
    pub fn sheets(&self) -> MutexGuard<'_, Sheets> {
        let veil = self.veils();
        let mut sheets = self.shared.committed_sheets();
        sheets.veil = veil;
        sheets
    }

    pub fn interrupt_handle(&self) -> Arc<duckdb::InterruptHandle> {
        self.conn.interrupt_handle()
    }

    /// Leave no transaction open on this connection; true when one was open (and is now
    /// taken back). The server calls this when a reader goes back to its pool after an
    /// operation failed or panicked: a reader left inside an aborted transaction fails
    /// every later read with "Current transaction is aborted".
    pub fn release(&self) -> bool {
        take_back(&self.conn).unwrap_or(false)
    }

    pub fn progress_handle(&self) -> duckdb::progress::ProgressHandle {
        self.conn.progress_handle()
    }

    /// Copy the whole workbook database into a new file at `path`, from one snapshot,
    /// while the writer keeps working. Returns the revision the copy holds.
    pub fn backup_to(&self, path: &Path) -> Result<u64> {
        backup_to(&self.conn, path)
    }
}

/// End the transaction open on `conn` and take back what it did; false when none was open.
///
/// A stop is sent again and again until its job has ended, so an interrupt can hit the ROLLBACK as
/// well. It is a statement like any other: stopped before it did anything, it leaves the
/// transaction open, and every later statement fails with "Current transaction is aborted". So it
/// is tried again. Outside a transaction it fails with "no transaction is active".
pub(crate) fn take_back(conn: &Connection) -> Result<bool> {
    // The change may have stopped while its sums were planned without the optimizer (see
    // `formula_route::Plainly`).
    let optimize_again = || crate::formula_route::optimize(conn);
    let mut tries = 0;
    loop {
        let Err(e) = faults::check("rollback").and_then(|_| Ok(conn.execute_batch("ROLLBACK;")?)) else {
            optimize_again();
            return Ok(true);
        };
        if e.to_string().contains("no transaction is active") {
            optimize_again();
            return Ok(false);
        }
        tries += 1;
        if tries == 20 {
            return Err(e);
        }
    }
}

/// [`take_back`] after a failed change on the writer's connection. Its own error goes to the log:
/// the caller reports why the change failed.
pub(crate) fn take_back_change(conn: &Connection) {
    if let Err(e) = take_back(conn) {
        eprintln!("alephgrid-core: could not take back a failed change; the workbook takes no changes until it is opened again: {e:#}");
    }
}

/// Names of copies being made: two of one workbook can start in the same millisecond.
static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn backup_to(conn: &Connection, path: &Path) -> Result<u64> {
    backup_as(conn, path, &format!("rf_backup_{}", COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)))
}

/// `COPY FROM DATABASE` runs in one transaction, so the copy is one consistent revision.
///
/// When this returns, the file holds the whole copy and the engine does not write to it again.
/// `DETACH` alone does not give that. While another connection's transaction uses the copy, it
/// returns with the copy still in the `.wal`, and the engine writes the copy out when that
/// transaction ends, whatever the file is by then; if that fails, so does the transaction (#166).
/// A transaction uses every attached database once it lists the tables, as changes do. So the
/// copy is attached hidden, which such lists skip, and written out before it is detached.
pub(crate) fn backup_as(conn: &Connection, path: &Path, alias: &str) -> Result<u64> {
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    conn.execute_batch(&format!("ATTACH {} AS {} (HIDDEN true);", lit(&path.to_string_lossy()), ident(alias)))?;
    let result = (|| -> Result<u64> {
        conn.execute_batch("BEGIN TRANSACTION;")?;
        let out = (|| -> Result<u64> {
            let revision = storage::revision(conn)?;
            let db: String = conn.query_row("SELECT current_database()", [], |r| r.get(0))?;
            faults::check("backup")?;
            conn.execute_batch(&format!("COPY FROM DATABASE {} TO {};", ident(&db), ident(alias)))?;
            Ok(revision)
        })();
        let revision = match out {
            Ok(r) => match conn.execute_batch("COMMIT;") {
                Ok(()) => r,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    return Err(e.into());
                }
            },
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        };
        faults::check("backup_copied")?;
        conn.execute_batch(&format!("CHECKPOINT {};", ident(alias)))?;
        Ok(revision)
    })();
    let detached = conn.execute_batch(&format!("DETACH {};", ident(alias)));
    let revision = result?;
    detached?;
    let mut wal = path.as_os_str().to_owned();
    wal.push(".wal");
    if Path::new(&wal).exists() {
        bail!("the copy {} is not complete: the engine left a part of it in its log", path.display());
    }
    #[cfg(windows)]
    crate::storage::sync_when_closed(path)?;
    #[cfg(not(windows))]
    if let Ok(f) = crate::storage::open_to_sync(path) {
        f.sync_all()?;
    }
    Ok(revision)
}

impl Workbook {
    /// See [`Reader::backup_to`]; on the writer's connection (it waits for nothing, but the
    /// writer is busy while it runs).
    pub fn backup_to(&self, path: &Path) -> Result<u64> {
        if self.txn_depth > 0 {
            bail!("cannot back up inside a change");
        }
        backup_to(&self.conn, path)
    }
}

/// Can this exact decimal text become a spreadsheet number without losing digits?
/// Spreadsheets keep 15 significant digits.
pub(crate) fn fits_double(text: &str) -> bool {
    let digits: String = text.trim_start_matches(['+', '-']).chars().filter(|c| *c != '.').collect();
    let significant = digits.trim_start_matches('0').trim_end_matches('0');
    text.chars().all(|c| c.is_ascii_digit() || "+-.".contains(c)) && significant.len() <= 15
}

/// The sheet model as the file holds it, with its table cells' formulas and layouts.
pub(crate) fn stored_sheets(conn: &Connection) -> Result<Sheets> {
    let bytes: Option<Vec<u8>> = conn.query_row("SELECT data FROM _rf_sheets LIMIT 1", [], |r| r.get(0)).ok();
    let mut sheets = Sheets::from_bytes(bytes)?;
    let cells = storage::table_cells(conn)?;
    sheets.set_refusals(crate::links::refusals(&cells));
    sheets.set_table_cells(cells.into_iter().map(|c| (c.slot, c.formula)).collect());
    sheets.set_waiting(crate::recalc::waiting(conn)?.into_keys().collect());
    sheets.set_pivots(std::sync::Arc::new(crate::sheetpivots::load(conn, &Default::default())?).hook());
    let layouts = storage::meta_get(conn, SHEET_LAYOUTS)?.and_then(|v| serde_json::from_str(&v).ok());
    sheets.set_layouts(layouts, storage::revision(conn)?);
    sheets.restore_calculation(crate::calculation::stored(conn)?);
    sheets.restore_hidden_formulas(crate::sheetlocks::hidden_formulas(conn)?);
    sheets.keep_ids(sheet_ids_used(conn)?);
    Ok(sheets)
}

/// The highest id a sheet of this file ever had, as stored. A file from before this was kept
/// says it by what it still holds of sheets that are gone.
fn sheet_ids_used(conn: &Connection) -> Result<u32> {
    if let Some(used) = storage::meta_get(conn, SHEET_IDS)?.and_then(|v| v.parse().ok()) {
        return Ok(used);
    }
    let mut parts = vec!["SELECT max(TRY_CAST(regexp_extract(key, '^(sheet_[a-z_]+|pivot_body):([0-9]+)', 2) AS BIGINT)) AS id FROM _rf_meta"];
    for (table, part) in [
        ("_rf_comments", "SELECT max(sheet) FROM _rf_comments"),
        ("_rf_regions", "SELECT max(sheet) FROM _rf_regions"),
        ("_rf_steps", "SELECT max(TRY_CAST(id AS BIGINT)) FROM (SELECT unnest(regexp_extract_all(regexp_extract(sheets, '\"tabs\":\\[([0-9,]*)\\]', 1), '[0-9]+')) AS id FROM _rf_steps)"),
    ] {
        if storage::table_exists(conn, table)? {
            parts.push(part);
        }
    }
    let used: Option<i64> = storage::one(conn, &format!("SELECT max(id) FROM ({})", parts.join(" UNION ALL ")), [], |r| r.get(0))?;
    Ok(used.and_then(|n| u32::try_from(n).ok()).unwrap_or(0))
}

/// Write the sheet model and its layouts (inside the caller's transaction).
pub(crate) fn store_sheets(conn: &Connection, sheets: &Sheets) -> Result<()> {
    storage::meta_set(conn, SHEET_LAYOUTS, &serde_json::to_string(sheets.layouts())?)?;
    storage::meta_set(conn, SHEET_IDS, &sheets.ids_used().to_string())?;
    crate::calculation::store(conn, &sheets.calculation())?;
    conn.execute_batch("DELETE FROM _rf_sheets;")?;
    if let Some(bytes) = sheets.to_bytes() {
        faults::check("save_sheets")?;
        conn.execute("INSERT INTO _rf_sheets VALUES (?)", duckdb::params![bytes])?;
    }
    Ok(())
}

/// `_rf_meta` key of the sheets' layouts (see [`SheetInfo::layout`]).
const SHEET_LAYOUTS: &str = "sheet_layouts";
/// `_rf_meta` key of the highest id a sheet ever had. Not named `sheet_…`: putting an earlier
/// version back (`versions.rs`) must not lower it.
const SHEET_IDS: &str = "ids_of_sheets";

/// SQL text literal of an edit's base value as fetched (see [`wire`](crate::wire)), cast
/// to the column's type when compared.
pub(crate) fn base_literal(v: &Value) -> String {
    match v {
        Value::Null => "NULL::VARCHAR".into(),
        Value::String(s) => lit(s),
        Value::Bool(b) => lit(if *b { "true" } else { "false" }),
        Value::Number(n) => lit(&n.to_string()),
        other => lit(&other.to_string()),
    }
}
