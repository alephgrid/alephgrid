//! In-memory state shared by a workbook's writer and its readers: open views, their
//! materialized permutations, and per-table position indexes.
//!
//! Every cached structure records the table *generation* (`_rf_tables.gen`) it was built
//! from. The generation is read in the same DuckDB snapshot that a reader or writer
//! queries, and a structural change bumps it in the same transaction as the change, so a
//! cache is used only by snapshots it matches. Caches are therefore never "invalidated";
//! they become stale and are rebuilt on next use. Nothing here holds a lock while a query
//! runs, except the per-view lock that stops two readers from sorting the same view twice.
//!
//! ## Positions
//!
//! Display order is the order of `_rf_ord`. A table whose rows were only ever appended is
//! *dense*: row `p` has `_rf_ord = p × ORD_GAP`, so a position is arithmetic and a window
//! is a zone-map-pruned range scan. Otherwise a [`PosIndex`] splits the order into chunks
//! of about [`CHUNK`] rows, each identified by its lowest `_rf_ord`; finding position `p`
//! is a binary search over chunk counts plus one `LIMIT 1 OFFSET k` query inside one
//! chunk. Inserts and deletes update chunk counts; nothing renumbers the table.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use anyhow::{anyhow, bail, Result};
use duckdb::Connection;

use crate::model::{Column, ViewSpec};
use crate::sheets::Sheets;
use crate::sql::ident;
use crate::storage::{self, ORD, ORD_GAP};

/// Target rows per position-index chunk.
pub const CHUNK: u64 = 1 << 16;
/// Most open views per workbook (each may hold a permutation).
pub const MAX_VIEWS: usize = 256;
/// Ids of tables' shared views start here, away from the views clients open; exact in a
/// JavaScript number.
const TABLE_VIEW_IDS: u64 = 1 << 40;
/// Database attached to every connection of a workbook for permutations. It lives in
/// memory, is shared by the writer and readers, and is never persisted.
pub const SCRATCH: &str = "rf_scratch";

/// State shared by [`crate::Workbook`] and its [`crate::Reader`]s.
pub struct Shared {
    pub(crate) catalog: Mutex<Catalog>,
    pub(crate) sheets: Mutex<Sheets>,
    /// Held by the goal seek that runs: one at a time, so that readers stay free for others.
    pub(crate) seeking: Mutex<()>,
    /// How far the solver that runs is, and whether somebody asked it to stop.
    pub(crate) solving: Mutex<Option<crate::solver::Solving>>,
    /// Scratch tables whose last user is gone; dropped by the next operation.
    graveyard: Arc<Mutex<Vec<String>>>,
    scratch_seq: AtomicU64,
    pub(crate) lookups: Mutex<LookupCache>,
    pub(crate) results: crate::results::ResultsStore,
    /// When an export looks whether it needs a sort.
    pub(crate) exports: crate::exportorder::ExportWay,
    /// Values formulas in ordinary cells read from Tables.
    pub(crate) routed: Mutex<crate::formula_route::RouteCache>,
    /// Results of worker (Python) functions (phase 8).
    pub(crate) functions: Arc<crate::external::ResultCache>,
    /// Stored SQL formulas that passed validation since the workbook was opened (SEC.01): a
    /// formula read back from the file is checked again before it reaches a query.
    pub(crate) checked_formulas: Mutex<std::collections::HashSet<String>>,
    /// Stops a running sheet evaluation when set (SEC.07); outside the sheets' lock so a
    /// deadline can reach it while an evaluation holds that lock.
    pub(crate) sheet_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// The sheet model's change count when the writer's open transaction began
    /// ([`NO_TRANSACTION`] while none is open). The writer changes the model in place before
    /// it commits, so a reader that finds the model changed since then waits for the commit
    /// (or the rollback, which reloads the model) on `sheets_settled`: readers never see a
    /// sheet change that may still be taken back.
    sheets_base: AtomicU64,
    sheets_settled: Condvar,
    /// The revision that last changed each Table's data since the workbook was opened.
    data_at: Mutex<HashMap<String, u64>>,
    /// The sorted or filtered Tables whose shown rows formulas in use read, as of the last
    /// change; `None` while one is being made.
    rows_read: Mutex<Option<RowsRead>>,
    /// Tables whose grid waits for [`crate::Workbook::replace_grids`].
    pub(crate) outdated: Mutex<BTreeSet<String>>,
    /// Cells are marked as waiting on the sheets only, because the marks could not be written to
    /// the file (see [`crate::Workbook::doubt_shown_rows`]).
    pub(crate) marks_unsaved: std::sync::atomic::AtomicBool,
}

const NO_TRANSACTION: u64 = u64::MAX;

/// Tables by name, each with the generation and the view that say which rows are shown.
pub(crate) type RowsRead = HashMap<String, (i64, ViewSpec)>;

/// Marks the writer's transaction open for [`Shared::committed_sheets`]; dropping it (after
/// the commit, or after the rollback has reloaded the model) lets waiting readers go on.
pub(crate) struct SheetTransaction(Arc<Shared>);

impl Drop for SheetTransaction {
    fn drop(&mut self) {
        let _sheets = self.0.sheets.lock().unwrap_or_else(|e| e.into_inner());
        self.0.sheets_base.store(NO_TRANSACTION, Ordering::SeqCst);
        self.0.sheets_settled.notify_all();
    }
}

/// Grouped lookup relations built into scratch tables, keyed by their SQL. An entry is valid
/// for the data revisions of the tables its SQL reads.
#[derive(Default)]
pub struct LookupCache {
    entries: HashMap<String, LookupEntry>,
    tick: u64,
}

struct LookupEntry {
    revisions: Vec<(String, u64)>,
    /// None when the result was too large to keep.
    table: Option<Arc<Scratch>>,
    rows: u64,
    used: u64,
}

impl LookupCache {
    /// The scratch table holding `sql`'s rows at `revisions`; `Some(None)` when that result
    /// is known to be too large to keep; `None` when it is not cached.
    pub(crate) fn get(&mut self, sql: &str, revisions: &[(String, u64)]) -> Option<Option<Arc<Scratch>>> {
        self.tick += 1;
        let tick = self.tick;
        let e = self.entries.get_mut(sql).filter(|e| e.revisions == revisions)?;
        e.used = tick;
        Some(e.table.clone())
    }

    /// Keep `table` (`rows` rows of `sql` at `revisions`), dropping least recently used
    /// entries beyond [`crate::limits::LOOKUP_CACHE_ROWS`].
    pub(crate) fn put(&mut self, sql: &str, revisions: Vec<(String, u64)>, table: Option<Arc<Scratch>>, rows: u64) {
        self.tick += 1;
        self.entries.insert(sql.to_string(), LookupEntry { revisions, table, rows, used: self.tick });
        while self.rows() > crate::limits::LOOKUP_CACHE_ROWS {
            let Some(oldest) = self.entries.iter().filter(|(_, e)| e.table.is_some()).min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone()) else { break };
            self.entries.remove(&oldest);
        }
    }

    /// Drop the lookups in Tables that `of` picks by their revisions.
    pub(crate) fn forget(&mut self, of: impl Fn(&[(String, u64)]) -> bool) {
        self.entries.retain(|_, e| !of(&e.revisions));
    }

    /// Rows held by cached lookups.
    pub fn rows(&self) -> u64 {
        self.entries.values().filter(|e| e.table.is_some()).map(|e| e.rows).sum()
    }

    /// Cached lookups holding rows (for tests and diagnostics).
    pub fn len(&self) -> usize {
        self.entries.values().filter(|e| e.table.is_some()).count()
    }

    /// Whether no lookup holds rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Scratch tables of the cached lookups, sorted (for tests).
    pub fn tables(&self) -> Vec<String> {
        let mut out: Vec<String> = self.entries.values().filter_map(|e| e.table.as_ref().map(|t| t.qualified())).collect();
        out.sort();
        out
    }
}

#[derive(Default)]
pub struct Catalog {
    views: HashMap<u64, Arc<ViewEntry>>,
    next_view: u64,
    next_table_view: u64,
    indexes: HashMap<String, Arc<PosIndex>>,
}

pub struct ViewEntry {
    pub id: u64,
    /// The view a table is shown with in its sheet: one per table, the same for everyone. Its
    /// sort and filters are the ones stored with the table (`sheettables.rs`), read in the
    /// snapshot of each use; only the table's name in `spec` is used.
    pub(crate) of_table: bool,
    pub(crate) spec: Mutex<ViewSpec>,
    /// Built on demand, rebuilt when stale or expired. Locked while building. Others get at it
    /// through [`Slot`], which changes it only with [`Slot::put`].
    mat: Mutex<Option<Arc<Materialized>>>,
    /// What is in `mat`, for a change, which must not wait for a build. Locked for a moment only,
    /// and no other lock is taken meanwhile; `mat` may be held by the one who takes it.
    known: Mutex<Known>,
    last_used_ms: AtomicU64,
}

/// The rows of a view, locked: to read, and to replace with [`Slot::put`].
pub(crate) struct Slot<'a> {
    entry: &'a ViewEntry,
    rows: MutexGuard<'a, Option<Arc<Materialized>>>,
}

impl std::ops::Deref for Slot<'_> {
    type Target = Option<Arc<Materialized>>;

    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

#[derive(Default)]
struct Known {
    rows: Option<Arc<Materialized>>,
    /// The latest changes in a row that left rows where they are. Rows read before them and put
    /// in place after them hold for the data after them too.
    still: Option<Still>,
}

/// Changes of cells of one Table that kept its records: rows sorted and filtered by other columns
/// are the same, in the same order, at each data revision of the Table in `from..=to`.
#[derive(Debug, Clone)]
pub(crate) struct Still {
    pub table: String,
    pub gen: i64,
    pub from: u64,
    pub to: u64,
    /// In lower case: the columns set, and those calculated from them.
    pub columns: BTreeSet<String>,
}

impl Still {
    /// Whether `m` holds the rows, in the order, that its filters and sort give at `to`.
    pub(crate) fn holds(&self, m: &Materialized) -> bool {
        let mut goes_by = m.spec.sort.iter().map(|k| &k.column).chain(m.spec.filters.iter().map(|f| &f.column));
        m.perm.is_some()
            && m.gen == self.gen
            && m.spec.table == self.table
            && (self.from.max(1)..=self.to).contains(&m.rows_at.load(Ordering::SeqCst))
            && !goes_by.any(|c| self.columns.contains(&c.to_lowercase()))
    }
}

/// A view as of one table generation.
pub struct Materialized {
    pub gen: i64,
    /// Spec the materialization was built for; a spec change makes it stale too.
    pub spec: ViewSpec,
    /// Which of its filters were read day first (`reads::days_first`); another reading makes it
    /// stale too.
    pub(crate) days_first: Vec<bool>,
    /// The columns shown, in display order.
    pub columns: Vec<Column>,
    pub row_count: u64,
    /// `rf_scratch` table `(_rf_pos, _rf_id)` for sorted or filtered views.
    pub perm: Option<Arc<Scratch>>,
    /// The stored formula results the permutation was built from; its pages read them too,
    /// so order and values agree (flagged when stale).
    pub results: Option<Arc<crate::results::StoredResults>>,
    /// The Table's data revision at which `perm` holds the rows, in the order, that its filters
    /// and sort give. Later the two can differ: a row edited out of a filter stays shown. 0 when
    /// that is not known.
    pub(crate) rows_at: AtomicU64,
    /// The revision of the workbook whose data `perm` was built from; 0 when it was built from
    /// calculated results that were out of date.
    pub(crate) built_at: u64,
}

/// A scratch table, dropped (by [`Shared::sweep`]) when its last reference goes.
pub struct Scratch {
    pub name: String,
    graveyard: Arc<Mutex<Vec<String>>>,
}

impl Scratch {
    pub fn qualified(&self) -> String {
        format!("{SCRATCH}.main.{}", ident(&self.name))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.graveyard.lock().unwrap_or_else(|e| e.into_inner()).push(std::mem::take(&mut self.name));
    }
}

impl Shared {
    /// Results of this workbook's worker (Python) functions.
    pub fn function_results(&self) -> Arc<crate::external::ResultCache> {
        self.functions.clone()
    }

    /// The sheet hook of this workbook's worker functions, for a sheet model loaded again.
    pub(crate) fn external_hook(&self) -> ironcalc::base::external::ExternalHook {
        Arc::new(crate::external::SheetHook(self.functions.clone()))
    }

    pub(crate) fn new(mut sheets: Sheets) -> Shared {
        let functions = Arc::new(crate::external::ResultCache::default());
        sheets.set_external(Some(Arc::new(crate::external::SheetHook(functions.clone()))));
        let sheet_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        sheets.set_cancel(sheet_cancel.clone());
        Shared {
            sheet_cancel,
            functions,
            catalog: Mutex::new(Catalog { next_view: 1, ..Default::default() }),
            sheets: Mutex::new(sheets),
            seeking: Mutex::new(()),
            solving: Mutex::new(None),
            graveyard: Arc::new(Mutex::new(Vec::new())),
            scratch_seq: AtomicU64::new(0),
            lookups: Mutex::new(LookupCache::default()),
            results: crate::results::ResultsStore::new(),
            exports: crate::exportorder::ExportWay::new(),
            routed: Mutex::default(),
            checked_formulas: Mutex::new(Default::default()),
            sheets_base: AtomicU64::new(NO_TRANSACTION),
            sheets_settled: Condvar::new(),
            data_at: Mutex::default(),
            rows_read: Mutex::new(Some(Default::default())),
            outdated: Mutex::default(),
            marks_unsaved: Default::default(),
        }
    }

    /// The writer opened a transaction: sheet changes from here on are not committed yet.
    pub(crate) fn begin_sheet_transaction(self: &Arc<Self>) -> SheetTransaction {
        let sheets = self.sheets.lock().unwrap_or_else(|e| e.into_inner());
        self.sheets_base.store(sheets.changes(), Ordering::SeqCst);
        SheetTransaction(self.clone())
    }

    /// The sheet model as last committed, for readers: while the writer's open transaction
    /// has changed it, wait until that transaction commits or is taken back.
    pub(crate) fn committed_sheets(&self) -> MutexGuard<'_, Sheets> {
        let sheets = self.sheets.lock().unwrap_or_else(|e| e.into_inner());
        let mut sheets = self
            .sheets_settled
            .wait_while(sheets, |s| {
                let base = self.sheets_base.load(Ordering::SeqCst);
                base != NO_TRANSACTION && s.changes() != base
            })
            .unwrap_or_else(|e| e.into_inner());
        sheets.veil = Default::default();
        sheets
    }

    /// [`Self::committed_sheets`] without waiting for the writer: `None` when its open transaction
    /// has changed the sheets, or when someone holds them for longer than `within`. Others hold them
    /// for a moment all the time (a grid being shown), which is no reason to give up.
    pub(crate) fn try_committed_sheets(&self, within: std::time::Duration) -> Option<MutexGuard<'_, Sheets>> {
        let started = std::time::Instant::now();
        let mut sheets = loop {
            match self.sheets.try_lock() {
                Ok(s) => break s,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) if started.elapsed() < within => std::thread::sleep(std::time::Duration::from_millis(1)),
                Err(std::sync::TryLockError::WouldBlock) => return None,
            }
        };
        let base = self.sheets_base.load(Ordering::SeqCst);
        if base != NO_TRANSACTION && sheets.changes() != base {
            return None;
        }
        sheets.veil = Default::default();
        Some(sheets)
    }

    fn catalog(&self) -> std::sync::MutexGuard<'_, Catalog> {
        self.catalog.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn new_scratch(&self, prefix: &str) -> Scratch {
        let n = self.scratch_seq.fetch_add(1, Ordering::Relaxed);
        Scratch { name: format!("{prefix}_{n}"), graveyard: self.graveyard.clone() }
    }

    /// Drop scratch tables nobody uses any more. Must run outside a transaction that
    /// writes the workbook (a transaction writes to one database only).
    pub(crate) fn sweep(&self, conn: &Connection) {
        let names: Vec<String> = std::mem::take(&mut *self.graveyard.lock().unwrap_or_else(|e| e.into_inner()));
        for name in names {
            let _ = conn.execute_batch(&format!("DROP TABLE IF EXISTS {SCRATCH}.main.{};", ident(&name)));
        }
    }

    pub(crate) fn register_view(&self, spec: ViewSpec) -> Result<Arc<ViewEntry>> {
        let mut c = self.catalog();
        if c.views.values().filter(|v| !v.of_table).count() >= MAX_VIEWS {
            bail!("too many open views in this workbook (max {MAX_VIEWS}); close some tabs and try again");
        }
        let id = c.next_view;
        c.next_view += 1;
        let entry = Arc::new(ViewEntry {
            id,
            of_table: false,
            spec: Mutex::new(spec),
            mat: Mutex::new(None),
            known: Mutex::default(),
            last_used_ms: AtomicU64::new(storage::now_ms()),
        });
        c.views.insert(id, entry.clone());
        Ok(entry)
    }

    /// The shared view of `table`, made on first use. It lives as long as the table does and
    /// does not count towards [`MAX_VIEWS`]; its permutation expires like any other's.
    pub(crate) fn table_view(&self, table: &str) -> Arc<ViewEntry> {
        let mut c = self.catalog();
        let named = |v: &ViewEntry| v.of_table && v.spec.lock().unwrap_or_else(|e| e.into_inner()).table == table;
        if let Some(v) = c.views.values().find(|v| named(v)) {
            return v.clone();
        }
        let id = TABLE_VIEW_IDS + c.next_table_view;
        c.next_table_view += 1;
        let entry = Arc::new(ViewEntry {
            id,
            of_table: true,
            spec: Mutex::new(ViewSpec { table: table.to_string(), ..Default::default() }),
            mat: Mutex::new(None),
            known: Mutex::default(),
            last_used_ms: AtomicU64::new(storage::now_ms()),
        });
        c.views.insert(id, entry.clone());
        entry
    }

    pub(crate) fn view(&self, id: u64) -> Result<Arc<ViewEntry>> {
        let v = self.catalog().views.get(&id).cloned().ok_or_else(|| anyhow!("unknown view {id}"))?;
        v.last_used_ms.store(storage::now_ms(), Ordering::Relaxed);
        Ok(v)
    }

    /// Close a view; a table's shared view stays, others may be using it.
    pub(crate) fn remove_view(&self, id: u64) -> Option<Arc<ViewEntry>> {
        let mut c = self.catalog();
        if c.views.get(&id).is_some_and(|v| v.of_table) {
            return None;
        }
        c.views.remove(&id)
    }

    /// Close a view without a connection. The next read on any connection drops its rows, or
    /// [`crate::Reader::drop_unused`]. Waits for no statement and no change.
    pub fn close_view(&self, id: u64) {
        self.remove_view(id);
    }

    pub(crate) fn views(&self) -> Vec<Arc<ViewEntry>> {
        self.catalog().views.values().cloned().collect()
    }

    /// Revision `revision` changed the data of `tables`. Said before it commits: too early keeps
    /// rows a little longer (see [`Shared::expire_views`]), too late could drop them.
    pub(crate) fn data_changed(&self, tables: impl Iterator<Item = String>, revision: u64) {
        self.data_at.lock().unwrap_or_else(|e| e.into_inner()).extend(tables.map(|t| (t, revision)));
    }

    pub(crate) fn set_rows_read(&self, tables: Option<RowsRead>) {
        *self.rows_read.lock().unwrap_or_else(|e| e.into_inner()) = tables;
    }

    /// Whether a formula in use reads the rows shown as `m` has them. They cannot be shown again
    /// once the Table or its view has changed.
    pub(crate) fn rows_are_read(&self, m: &Materialized) -> bool {
        let read = self.rows_read.lock().unwrap_or_else(|e| e.into_inner());
        read.as_ref().is_none_or(|r| r.get(&m.spec.table).is_some_and(|(gen, view)| *gen == m.gen && *view == m.spec))
    }

    /// Whether the grid of a Table was built from calculated results that newer ones replaced,
    /// and formulas read its rows. Whoever runs reads must ask after each one, and have the
    /// writer call [`crate::Workbook::replace_grids`]: nothing else builds those rows again.
    pub fn grids_are_outdated(&self) -> bool {
        !self.outdated.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Whether the rows built for a Table's own view may be others than its filters and sort
    /// give now.
    fn may_differ(&self, m: &Materialized) -> bool {
        match m.rows_at.load(Ordering::SeqCst) {
            // By a calculated column, which can change with other Tables.
            0 => true,
            at => self.data_at.lock().unwrap_or_else(|e| e.into_inner()).get(&m.spec.table).is_some_and(|r| *r > at),
        }
    }

    /// Drop the materializations of views not used for `idle_ms`; they are rebuilt from
    /// their spec on next use. Returns how many were dropped. A Table's own view stays while
    /// a formula on a sheet reads the rows it shows and building it again could show others:
    /// nothing would tell the formula.
    pub fn expire_views(&self, idle_ms: u64) -> usize {
        let now = storage::now_ms();
        let mut n = 0;
        for v in self.views() {
            if now.saturating_sub(v.last_used_ms.load(Ordering::Relaxed)) >= idle_ms {
                if let Some(mut m) = v.try_slot() {
                    if v.of_table && m.as_ref().is_some_and(|m| m.perm.is_some() && self.rows_are_read(m) && self.may_differ(m)) {
                        continue;
                    }
                    if m.put(None).is_some() {
                        n += 1;
                    }
                }
            }
        }
        n
    }

    /// Rows held by materialized permutations (an estimate of scratch memory / 16 bytes).
    #[cfg(test)]
    pub fn materialized_rows(&self) -> u64 {
        self.views()
            .iter()
            .filter_map(|v| v.mat.try_lock().ok().and_then(|m| m.as_ref().filter(|m| m.perm.is_some()).map(|m| m.row_count)))
            .sum()
    }

    pub(crate) fn cached_index(&self, table: &str, gen: i64) -> Option<Arc<PosIndex>> {
        self.catalog().indexes.get(table).filter(|i| i.gen == gen).cloned()
    }

    pub(crate) fn store_index(&self, table: &str, index: PosIndex) {
        self.catalog().indexes.insert(table.to_string(), Arc::new(index));
    }

    pub(crate) fn forget_table(&self, table: &str) {
        self.forget_results(table);
        let mut c = self.catalog();
        c.indexes.remove(table);
        c.views.retain(|_, v| v.spec.lock().unwrap_or_else(|e| e.into_inner()).table != table);
    }

    /// Apply `f` to the spec of every open view of `table` (after a rename).
    pub(crate) fn rewrite_specs(&self, table: &str, mut f: impl FnMut(&mut ViewSpec)) {
        for v in self.views() {
            let mut spec = v.spec.lock().unwrap_or_else(|e| e.into_inner());
            if spec.table == table {
                f(&mut spec);
            }
        }
        if let Some(i) = self.catalog().indexes.remove(table) {
            drop(i);
        }
    }
}

impl ViewEntry {
    pub fn spec(&self) -> ViewSpec {
        self.spec.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The rows in place now. While others are being built these are still the ones before.
    pub(crate) fn rows(&self) -> Option<Arc<Materialized>> {
        self.known().rows.clone()
    }

    /// Lock the rows. Waits while others are being built.
    pub(crate) fn slot(&self) -> Slot<'_> {
        Slot { entry: self, rows: self.mat.lock().unwrap_or_else(|e| e.into_inner()) }
    }

    /// Lock the rows, unless someone else has.
    pub(crate) fn try_slot(&self) -> Option<Slot<'_>> {
        Some(Slot { entry: self, rows: self.mat.try_lock().ok()? })
    }

    /// A change that left rows alone was committed: note it for the rows in place, and for those
    /// that are being built from the data before it.
    pub(crate) fn stayed(&self, mut s: Still) {
        let mut known = self.known();
        if let Some(m) = known.rows.as_ref().filter(|m| s.holds(m)) {
            m.rows_at.store(s.to, Ordering::SeqCst);
        }
        if let Some(before) = known.still.take().filter(|b| b.gen == s.gen && b.table == s.table && b.to == s.from) {
            s.from = before.from;
            s.columns.extend(before.columns);
        }
        known.still = Some(s);
    }
}

impl Slot<'_> {
    /// Put rows in place, or none. Gives the ones before.
    pub(crate) fn put(&mut self, rows: Option<Arc<Materialized>>) -> Option<Arc<Materialized>> {
        let mut known = self.entry.known();
        if let (Some(m), Some(s)) = (&rows, &known.still) {
            if s.holds(m) {
                m.rows_at.store(s.to, Ordering::SeqCst);
            }
        }
        known.rows = rows.clone();
        std::mem::replace(&mut *self.rows, rows)
    }

    /// Rows are about to be read, from the data as it is now or later: what earlier changes left
    /// alone says nothing about them.
    pub(crate) fn reads_anew(&mut self) {
        self.entry.known().still = None;
    }
}

// ---------------------------------------------------------------- PosIndex

/// Positions → `_rf_ord` for one table generation.
#[derive(Debug, Clone)]
pub struct PosIndex {
    pub gen: i64,
    pub rows: u64,
    kind: IndexKind,
}

#[derive(Debug, Clone)]
enum IndexKind {
    Dense,
    /// `lo` ascending; chunk `i` holds the rows with `lo[i] <= _rf_ord < lo[i + 1]`.
    /// The first `lo` is `i64::MIN`, so every possible order key falls in some chunk.
    Chunks { lo: Vec<i64>, count: Vec<u64>, start: Vec<u64> },
}

impl PosIndex {
    pub fn dense(gen: i64, rows: u64) -> PosIndex {
        PosIndex { gen, rows, kind: IndexKind::Dense }
    }

    pub fn is_dense(&self) -> bool {
        matches!(self.kind, IndexKind::Dense)
    }

    /// Read the chunk boundaries of `table` with one ordered scan of `_rf_ord`.
    pub fn build(conn: &Connection, table: &str, gen: i64, dense: bool) -> Result<PosIndex> {
        let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(table)), [], |r| r.get(0))?;
        let rows = rows as u64;
        if dense {
            return Ok(PosIndex::dense(gen, rows));
        }
        let mut lo: Vec<i64> = conn
            .prepare(&format!(
                "SELECT {ORD} FROM (SELECT {ORD}, row_number() OVER (ORDER BY {ORD}) - 1 AS rn FROM main.{})
                 WHERE rn % {CHUNK} = 0 ORDER BY {ORD}",
                ident(table)
            ))?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        if lo.is_empty() {
            lo.push(i64::MIN);
        }
        lo[0] = i64::MIN;
        let n = lo.len() as u64;
        let mut count = vec![CHUNK; lo.len()];
        if let Some(last) = count.last_mut() {
            *last = rows - CHUNK * (n - 1);
        }
        let mut index = PosIndex { gen, rows, kind: IndexKind::Chunks { lo, count, start: vec![] } };
        index.recount();
        Ok(index)
    }

    fn recount(&mut self) {
        if let IndexKind::Chunks { count, start, lo } = &mut self.kind {
            // Drop empty chunks, keeping the first boundary at i64::MIN.
            let mut i = 0;
            while i < count.len() {
                if count[i] == 0 && count.len() > 1 {
                    count.remove(i);
                    lo.remove(i);
                } else {
                    i += 1;
                }
            }
            lo[0] = i64::MIN;
            start.clear();
            let mut s = 0;
            for c in count.iter() {
                start.push(s);
                s += c;
            }
            self.rows = s;
        }
    }

    /// Chunk boundaries for a dense table, computed without reading it.
    fn to_chunks(&self) -> PosIndex {
        match &self.kind {
            IndexKind::Chunks { .. } => self.clone(),
            IndexKind::Dense => {
                let n = self.rows.div_ceil(CHUNK).max(1);
                let lo: Vec<i64> = (0..n).map(|i| if i == 0 { i64::MIN } else { (i * CHUNK) as i64 * ORD_GAP }).collect();
                let count: Vec<u64> = (0..n).map(|i| CHUNK.min(self.rows.saturating_sub(i * CHUNK))).collect();
                let mut out = PosIndex { gen: self.gen, rows: self.rows, kind: IndexKind::Chunks { lo, count, start: vec![] } };
                out.recount();
                out
            }
        }
    }

    /// `_rf_ord` of the row at `pos` (< rows).
    pub fn ord_at(&self, conn: &Connection, table: &str, pos: u64) -> Result<i64> {
        if pos >= self.rows {
            bail!("row {pos} is outside the table ({} rows)", self.rows);
        }
        match &self.kind {
            IndexKind::Dense => Ok(pos as i64 * ORD_GAP),
            IndexKind::Chunks { lo, start, .. } => {
                let i = start.partition_point(|&s| s <= pos) - 1;
                let offset = pos - start[i];
                let upper = lo.get(i + 1).map(|hi| format!(" AND {ORD} < {hi}")).unwrap_or_default();
                let ord: Option<i64> = conn
                    .query_row(
                        &format!(
                            "SELECT {ORD} FROM main.{} WHERE {ORD} >= {}{upper} ORDER BY {ORD} LIMIT 1 OFFSET {offset}",
                            ident(table),
                            lo[i]
                        ),
                        [],
                        |r| r.get(0),
                    )
                    .ok();
                ord.ok_or_else(|| anyhow!("position index of {table:?} is out of date"))
            }
        }
    }

    /// The position of the row whose order key is `ord`: how many rows stand before it.
    pub fn position(&self, conn: &Connection, table: &str, ord: i64) -> Result<u64> {
        match &self.kind {
            IndexKind::Dense => Ok((ord / ORD_GAP).max(0) as u64),
            IndexKind::Chunks { lo, start, .. } => {
                let i = lo.partition_point(|&l| l <= ord) - 1;
                let before: i64 = conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {ORD} >= {} AND {ORD} < {ord}", ident(table), lo[i]), [], |r| r.get(0))?;
                Ok(start[i] + before as u64)
            }
        }
    }

    /// Inclusive `_rf_ord` bounds of positions `[start, end)`, or `None` if empty.
    pub fn ord_bounds(&self, conn: &Connection, table: &str, start: u64, end: u64) -> Result<Option<(i64, i64)>> {
        let end = end.min(self.rows);
        if start >= end {
            return Ok(None);
        }
        Ok(Some((self.ord_at(conn, table, start)?, self.ord_at(conn, table, end - 1)?)))
    }

    /// SQL condition selecting positions `[start, end)`.
    pub fn range_condition(&self, conn: &Connection, table: &str, start: u64, end: u64) -> Result<String> {
        Ok(match self.ord_bounds(conn, table, start, end)? {
            Some((lo, hi)) => format!("{ORD} BETWEEN {lo} AND {hi}"),
            None => "FALSE".into(),
        })
    }

    /// The index after appending `n` rows at the end.
    pub fn appended(&self, n: u64) -> PosIndex {
        let mut out = self.clone();
        match &mut out.kind {
            IndexKind::Dense => out.rows += n,
            IndexKind::Chunks { count, .. } => {
                *count.last_mut().unwrap() += n;
                out.recount();
            }
        }
        out
    }

    /// The index after inserting rows with order keys `ords` (no other row's key changed).
    /// Each key is counted in the chunk whose range holds it: a boundary can lie between
    /// two neighbours when the row that defined it was deleted.
    pub fn inserted(&self, ords: &[i64]) -> PosIndex {
        let mut out = self.to_chunks();
        if let IndexKind::Chunks { lo, count, .. } = &mut out.kind {
            for &o in ords {
                let i = lo.partition_point(|&l| l <= o) - 1;
                count[i] += 1;
            }
        }
        out.recount();
        out
    }

    /// The index after deleting positions `[start, end)`. A dense table stays dense when
    /// the deleted rows were its last ones.
    pub fn deleted(&self, start: u64, end: u64) -> PosIndex {
        let end = end.min(self.rows);
        if self.is_dense() && end == self.rows {
            return PosIndex::dense(self.gen, start);
        }
        let mut out = self.to_chunks();
        if let IndexKind::Chunks { count, start: starts, .. } = &mut out.kind {
            for i in 0..count.len() {
                let (s, e) = (starts[i], starts[i] + count[i]);
                let overlap = e.min(end).saturating_sub(s.max(start));
                count[i] -= overlap;
            }
        }
        out.recount();
        out
    }

    /// Split chunks that grew beyond `4 × CHUNK` rows, so `OFFSET` scans stay short.
    pub fn split_large(mut self, conn: &Connection, table: &str) -> Result<PosIndex> {
        loop {
            let IndexKind::Chunks { count, .. } = &self.kind else { return Ok(self) };
            let Some(i) = count.iter().position(|&c| c > 4 * CHUNK) else { return Ok(self) };
            let (pos, half) = match &self.kind {
                IndexKind::Chunks { start, count, .. } => (start[i] + count[i] / 2, count[i] / 2),
                _ => unreachable!(),
            };
            let ord = self.ord_at(conn, table, pos)?;
            if let IndexKind::Chunks { lo, count, .. } = &mut self.kind {
                let rest = count[i] - half;
                count[i] = half;
                lo.insert(i + 1, ord);
                count.insert(i + 1, rest);
            }
            self.recount();
        }
    }

    /// Check the index against the table (tests only): every chunk count, and that the
    /// dense invariant holds.
    pub fn verify(&self, conn: &Connection, table: &str) -> Result<()> {
        let t = ident(table);
        match &self.kind {
            IndexKind::Dense => {
                let bad: i64 = conn.query_row(
                    &format!("SELECT count(*) FROM (SELECT {ORD}, row_number() OVER (ORDER BY {ORD}) - 1 AS rn FROM main.{t}) WHERE {ORD} <> rn * {ORD_GAP}"),
                    [],
                    |r| r.get(0),
                )?;
                if bad != 0 {
                    bail!("{bad} rows break the dense order of {table}");
                }
            }
            IndexKind::Chunks { lo, count, .. } => {
                for i in 0..lo.len() {
                    let upper = lo.get(i + 1).map(|hi| format!(" AND {ORD} < {hi}")).unwrap_or_default();
                    let n: i64 = conn.query_row(&format!("SELECT count(*) FROM main.{t} WHERE {ORD} >= {}{upper}", lo[i]), [], |r| r.get(0))?;
                    if n as u64 != count[i] {
                        bail!("chunk {i} of {table} holds {n} rows, index says {}", count[i]);
                    }
                }
            }
        }
        Ok(())
    }
}
