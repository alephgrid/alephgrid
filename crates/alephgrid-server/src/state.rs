//! Workbook and space registry.
//!
//! ```text
//! <data-dir>/.control/control.duckdb    organizations, users, spaces, roles, sessions, audit (auth/store.rs)
//! <data-dir>/<workbook-id>/workbook.json  name, space, star, times, summary
//! <data-dir>/<workbook-id>/data.duckdb  tables, formula metadata, IronCalc sheets, revision history
//! <data-dir>/<workbook-id>/.owner.lock  flock held by the live allocation (see runtime/local.rs)
//! <data-dir>/<workbook-id>/owner.json   who holds it, under which epoch
//! <data-dir>/.control/                  runtime specs, allocation records, controller lock
//! <data-dir>/.trash/<workbook-id>/      deleted workbooks (same layout + deleted_at), restorable
//! <data-dir>/.uploads/<workbook>/<random>/<file>  uploads in progress; removed after import or failure
//! <data-dir>/.exports/<workbook>/<random>/<file>  exports being streamed or waiting for their
//!                                                 download; removed once taken or expired
//! <data-dir>/.tmp/<workbook-id>/        DuckDB spill files of a live allocation
//! ```
//!
//! A workbook's data and identity live in its directory; the compute that serves it is an
//! allocation managed by [`crate::runtime::controller::Controller`]. Deleting a workbook
//! blocks new allocations, stops the live one (draining its work) and moves the
//! directory to the trash with one rename. Nothing is removed until the trash is purged.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_core::{Reader, Workbook};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use ts_rs::TS;

use crate::runtime::budget::HostBudget;
use crate::overtime::{Overtime, AGAIN};
use crate::sched::{Class, JobError, Key, Lane, Scheduler, Ticket, Who};
use crate::runtime::controller::{operation_id, Controller, StageHook, StopReason};
use crate::runtime::controller::Admission;
use crate::runtime::{ComputePolicy, ComputeProfile, FailureKind, IsolationClass, OwnershipAssignment, ProviderKind, Reservation, RuntimeFailure, STANDARD};
use crate::ws::Event;

// The data directory's layout: one directory per workbook, named by its id, holding its
// database and its metadata, beside dot-directories the server keeps for itself.
/// A workbook's database file, in its directory.
pub const DB_FILE: &str = "data.duckdb";
/// A workbook's metadata file, in its directory.
pub const META_FILE: &str = "workbook.json";
/// Per-workbook scratch for uploads being staged.
pub const UPLOADS: &str = ".uploads";
/// Per-workbook scratch for exports and snapshots being written.
pub const EXPORTS: &str = ".exports";
/// Online backups.
pub const BACKUPS: &str = ".backups";
/// Deleted workbooks, until purged.
pub const TRASH: &str = ".trash";

/// Whether `dir` is one of the server's own dot-directories rather than a workbook.
pub fn is_hidden(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// DuckDB handle types, re-exported by the engine's dependency.
pub mod duckdb_handles {
    pub use alephgrid_core::duckdb_handles::{InterruptHandle, ProgressHandle};
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
pub struct Summary {
    pub tables: usize,
    pub sheets: usize,
    pub rows: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct WorkbookMeta {
    pub id: String,
    pub name: String,
    pub created_at: u64,
    /// The space that owns the workbook; its roles decide who may use it.
    #[serde(default)]
    pub space: String,
    /// The workspace label of workbooks made before spaces (migrated at startup).
    #[serde(default, rename = "workspace", skip_serializing)]
    #[ts(skip)]
    pub legacy_workspace: Option<String>,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub opened_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub summary: Summary,
    /// Set while the workbook is in the trash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deleted_at: Option<u64>,
    /// Id of the [`crate::runtime::RuntimeSpec`] the workbook was last opened with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runtime_spec: Option<String>,
    /// The compute profile it runs with (7.15); `None` is `standard`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub profile: Option<String>,
    /// Set for a kept copy (a named version, a template), which is in no list of workbooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kept: Option<crate::kept::Kept>,
}

/// What the workbook list shows: metadata plus size on disk.
#[derive(Debug, Clone, Serialize, TS)]
pub struct WorkbookListing {
    #[serde(flatten)]
    pub meta: WorkbookMeta,
    pub size_bytes: u64,
    /// The asking principal's role in the workbook's space (workbook lists).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<crate::auth::SpaceRole>,
    /// Its compute right now (sleeping when closed; normal, not a failure).
    pub compute: crate::runtime::ComputeState,
}

/// A workspace label of an older version, read once by the migration to spaces.
#[derive(Debug, Clone, Deserialize)]
struct LegacyWorkspace {
    id: String,
    name: String,
}

/// Why a handle stopped serving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    Deleted,
    Stopped,
}

impl Closed {
    fn message(self) -> &'static str {
        match self {
            Closed::Deleted => "this workbook was deleted",
            Closed::Stopped => "this workbook was closed on the server; reconnect to reopen it",
        }
    }
}

/// How a named import is stopped: refused at its commit, and interrupted meanwhile.
pub struct JobStop {
    pub import: Arc<alephgrid_core::import::ImportStop>,
    pub cancel: tokio::sync::watch::Sender<bool>,
}

/// See [`WorkbookHandle::name_job`].
pub struct NamedJob {
    handle: Arc<WorkbookHandle>,
    pub stop: Arc<JobStop>,
}

impl Drop for NamedJob {
    fn drop(&mut self) {
        self.handle.named_jobs.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, s)| !Arc::ptr_eq(s, &self.stop));
    }
}

/// A live allocation of one workbook: the writer connection, reader connections that run
/// alongside it, and a control connection for settings. Owned by the controller; sessions
/// and requests hold clones while they use it.
pub struct WorkbookHandle {
    pub id: String,
    pub meta: Mutex<WorkbookMeta>,
    /// Read the progress of, or interrupt, the statement running on the writer; usable
    /// without the engine lock (which that statement holds).
    pub progress: duckdb_handles::ProgressHandle,
    pub interrupt: Arc<duckdb_handles::InterruptHandle>,
    /// Stops a running sheet evaluation (SEC.07).
    sheet_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// The sheets' change count at the last memory estimate (SEC.12).
    sheet_seen: AtomicU64,
    reader_interrupts: Vec<Arc<duckdb_handles::InterruptHandle>>,
    reader_progress: Vec<duckdb_handles::ProgressHandle>,
    /// Orders and bounds the work on this workbook (see `sched.rs`).
    pub sched: Arc<Scheduler>,
    /// Client-chosen id of the long job running now (an import), for progress.
    pub job: Mutex<Option<String>>,
    /// The imports asked for under a client-chosen id, waiting ones included, so that each can
    /// be stopped from the moment its request arrives (see [`WorkbookHandle::name_job`]).
    named_jobs: Mutex<Vec<(String, Arc<JobStop>)>>,
    /// Background recalculations of stored formula results, per table (F.09): the queue
    /// ticket and the channel that cancels it.
    recalcs: Mutex<std::collections::HashMap<String, (u64, tokio::sync::watch::Sender<bool>)>>,
    engine: Mutex<Option<Workbook>>,
    readers: Vec<Mutex<Option<Reader>>>,
    control: Mutex<Option<Reader>>,
    /// What the connections share (see [`WorkbookHandle::shared`]); gone once they are closed.
    shared: Mutex<Option<Arc<alephgrid_core::catalog::Shared>>>,
    closed: Mutex<Option<Closed>>,
    /// Operations running now (writer or readers).
    active: AtomicUsize,
    sessions: AtomicU64,
    /// Leases held now (requests, operations, sessions setting up).
    uses: AtomicUsize,
    /// Background work besides scheduled jobs (computing worker functions); keeps the
    /// allocation from being idle.
    background: AtomicUsize,
    /// Results of worker (Python) functions and the calls still to compute (phase 8).
    pub functions: Arc<alephgrid_core::external::ResultCache>,
    fn_job: Mutex<FnJob>,
    /// Sheet cells whose results are out of date, with their tickets (see `calculate.rs`).
    pub(crate) waiting: tokio::sync::watch::Sender<Vec<(u32, u64)>>,
    /// A replacement of outdated grids is queued or runs (see `calculate.rs`).
    pub(crate) replacing: AtomicBool,
    /// Whether any session has connected to this allocation.
    had_session: AtomicBool,
    last_activity_ms: AtomicU64,
    pub events: broadcast::Sender<Event>,
    pub dir: PathBuf,
    /// The ownership lock; dropping the file releases it.
    lock: Mutex<Option<File>>,
    pub temp_dir: PathBuf,
    pub ownership: OwnershipAssignment,
    /// Where its jobs are counted (9.13); set by the controller once it opened.
    pub metrics: std::sync::OnceLock<Arc<crate::metrics::Metrics>>,
    /// How long a recalculation may take that no request asked for; set like `metrics`.
    pub job_timeout: std::sync::OnceLock<Duration>,
}

/// A use of a live allocation: while any lease is held the workbook is not closed as idle
/// or to make room. Requests hold one from the moment the controller hands out the handle;
/// sessions hold one while they set up and while each operation runs, so an open
/// connection alone does not keep compute running (7.16). Dropping it counts as activity.
pub struct Lease(Arc<WorkbookHandle>);

impl Lease {
    pub fn new(handle: Arc<WorkbookHandle>) -> Lease {
        handle.uses.fetch_add(1, Ordering::SeqCst);
        Lease(handle)
    }

    /// The handle, for keeping after the lease ends (a session).
    pub fn handle(&self) -> Arc<WorkbookHandle> {
        self.0.clone()
    }
}

impl std::ops::Deref for Lease {
    type Target = Arc<WorkbookHandle>;
    fn deref(&self) -> &Arc<WorkbookHandle> {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.uses.fetch_sub(1, Ordering::SeqCst);
        self.0.touch_activity();
    }
}

/// How many workers a runtime runs at once (1 for one that does not say).
fn runtime_workers(runtime: &Arc<dyn alephgrid_core::external::FunctionRuntime>) -> usize {
    runtime.parallelism()
}

/// The background computation of worker functions of one allocation.
#[derive(Default)]
struct FnJob {
    running: bool,
    /// Asked again while running: look for missing calls once more when done.
    again: bool,
    cancel: Arc<AtomicBool>,
}

/// Counts an operation as active for as long as it lives.
struct Active<'a>(&'a WorkbookHandle);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.touch_activity();
    }
}

/// Run `f` on a pooled reader; after it fails or panics, make sure the reader goes back
/// without an open transaction. One left inside an aborted transaction failed every later
/// read on it with "Current transaction is aborted" (nightly pipeline 34).
fn released<T>(r: &Reader, f: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
    struct Release<'a>(&'a Reader, bool);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            if !self.1 && self.0.release() {
                tracing::warn!("a reader came back inside a transaction after a failed operation; it was taken back");
            }
        }
    }
    let mut guard = Release(r, false);
    let out = f(r);
    guard.1 = out.is_ok();
    out
}

impl WorkbookHandle {
    pub fn new(
        meta: WorkbookMeta,
        dir: PathBuf,
        engine: Workbook,
        readers: usize,
        lock: File,
        temp_dir: PathBuf,
        ownership: OwnershipAssignment,
    ) -> Result<WorkbookHandle> {
        let readers: Vec<Reader> = (0..readers).map(|_| engine.reader()).collect::<Result<_>>()?;
        let functions = engine.function_results();
        let control = engine.reader()?;
        let (events, _) = broadcast::channel(256);
        let reader_interrupts: Vec<_> = readers.iter().map(|r| r.interrupt_handle()).collect();
        let sched = Scheduler::new(engine.interrupt_handle(), reader_interrupts.clone(), crate::sched::Limits::default());
        sched.set_sheet_cancel(engine.sheet_cancel());
        let sheet_cancel = engine.sheet_cancel();
        Ok(WorkbookHandle {
            id: meta.id.clone(),
            progress: engine.progress_handle(),
            interrupt: engine.interrupt_handle(),
            sched,
            sheet_cancel,
            sheet_seen: AtomicU64::new(u64::MAX),
            reader_interrupts,
            reader_progress: readers.iter().map(|r| r.progress_handle()).collect(),
            job: Mutex::new(None),
            named_jobs: Mutex::new(Vec::new()),
            recalcs: Mutex::new(Default::default()),
            meta: Mutex::new(meta),
            shared: Mutex::new(Some(engine.shared_state())),
            engine: Mutex::new(Some(engine)),
            readers: readers.into_iter().map(|r| Mutex::new(Some(r))).collect(),
            control: Mutex::new(Some(control)),
            closed: Mutex::new(None),
            active: AtomicUsize::new(0),
            sessions: AtomicU64::new(0),
            uses: AtomicUsize::new(0),
            background: AtomicUsize::new(0),
            functions,
            fn_job: Mutex::new(FnJob::default()),
            waiting: tokio::sync::watch::channel(Vec::new()).0,
            replacing: AtomicBool::new(false),
            had_session: AtomicBool::new(false),
            last_activity_ms: AtomicU64::new(alephgrid_core::storage::now_ms()),
            events,
            dir,
            lock: Mutex::new(Some(lock)),
            temp_dir,
            ownership,
            metrics: std::sync::OnceLock::new(),
            job_timeout: std::sync::OnceLock::new(),
        })
    }

    /// Recalculate the stored formula results of `queued` tables (with their queue tickets,
    /// see `Shared::results_queued`) in the background, one bulk read job each. A newer
    /// request for a table cancels the one still running for it. When a job ends (done,
    /// failed or cancelled) every session gets `table_changed`, so views built on the old
    /// results reopen or show why they are stale.
    pub fn recalculate_later(self: &Arc<Self>, queued: Vec<(String, u64)>, revision: u64, timeout: Duration) {
        static N: AtomicU64 = AtomicU64::new(1);
        for (table, ticket) in queued {
            let (tx, rx) = tokio::sync::watch::channel(false);
            {
                let mut running = self.recalcs.lock().unwrap_or_else(|e| e.into_inner());
                // Tickets are given in order but can arrive here out of it: the newer build
                // reads everything this one would.
                if running.get(&table).is_some_and(|(newer, _)| *newer > ticket) {
                    continue;
                }
                if let Some((_, older)) = running.insert(table.clone(), (ticket, tx)) {
                    let _ = older.send(true);
                }
            }
            let h = self.clone();
            tokio::spawn(async move {
                let job = Job { key: (0, N.fetch_add(1, Ordering::Relaxed)), class: Class::Bulk, deadline: Instant::now() + timeout };
                let t = table.clone();
                let out = h.run(job, Some(rx), None, Work::Read(Box::new(move |r: &Reader| r.recalculate(&t, Some(ticket))))).await;
                {
                    let mut running = h.recalcs.lock().unwrap_or_else(|e| e.into_inner());
                    if running.get(&table).is_some_and(|(k, _)| *k == ticket) {
                        running.remove(&table);
                    }
                }
                match &out {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(e) => {
                        // Cancelled or timed out before it started: say so for this ticket.
                        let why = match e.downcast_ref::<JobError>() { Some(JobError::Cancelled) => "cancelled".to_string(), _ => format!("{e:#}") };
                        let _ = h.shared(|s| s.results_failed(&table, ticket, &why));
                    }
                }
                let _ = h.events.send(Event::TableChanged { table, origin: 0, revision });
            });
        }
    }

    /// Compute the calls of Python functions, and of SQL functions in sheet cells, this
    /// workbook is missing, in the background (docs/PYTHON_FUNCTIONS.md): batches of at most
    /// [`alephgrid_core::external::BATCH_CALLS`] calls, run by the runtime's isolated
    /// workers with no lock held, each stored only if its version is still the pinned one.
    /// One job per allocation; a request while it runs makes it look again when done.
    pub fn compute_functions_later(self: &Arc<Self>) {
        if (self.functions.runtime_impl().is_none() && !self.functions.has_sql_functions()) || self.is_closing() {
            return;
        }
        let cancel = {
            let mut j = self.fn_job.lock().unwrap();
            if j.running {
                j.again = true;
                return;
            }
            j.running = true;
            j.again = false;
            j.cancel = Arc::new(AtomicBool::new(false));
            j.cancel.clone()
        };
        let h = self.clone();
        h.background.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            loop {
                let done = h.compute_functions(&cancel);
                let stopped = h.is_closing() || cancel.load(Ordering::SeqCst);
                if let (Err(e), false) = (&done, stopped) {
                    // A read that was cancelled is no failure.
                    tracing::warn!(workbook = h.id.as_str(), "computing custom functions: {e:#}");
                }
                // Somebody asked since the last look. After a failure this takes up what was put
                // back; without a new request it does not try again, so it cannot go round for ever.
                let mut j = h.fn_job.lock().unwrap();
                if !std::mem::take(&mut j.again) || stopped {
                    j.running = false;
                    break;
                }
            }
            h.background.fetch_sub(1, Ordering::SeqCst);
            h.touch_activity();
        });
    }

    fn compute_functions(self: &Arc<Self>, cancel: &Arc<AtomicBool>) -> Result<()> {
        use alephgrid_core::external::{check_result, coerce_arguments, CallContext, CallResult, PendingCall, WorkerFailureKind, WorkerJob, BATCH_BYTES, BATCH_CALLS};
        loop {
            if cancel.load(Ordering::SeqCst) || self.is_closing() {
                return Ok(());
            }
            // None without a runtime, or with Python turned off: SQL functions still run.
            let runtime = self.functions.runtime_impl();
            let mut work: Vec<(CallContext, Vec<PendingCall>)> = Vec::new();
            // One scan finds many batches' worth (bounded), not one batch per scan. It reads whole
            // Tables, and people wait for the results: it has the time of a bulk job and can run
            // beside one.
            if runtime.is_some() {
                let scan = ReadFor::server().long().within(self.long_job()).stopped_by(cancel);
                for (_, calls) in self.read_blocking(scan, |r| r.missing_table_calls(BATCH_CALLS * 50))? {
                    work.push((CallContext::Table, calls));
                }
            }
            // Nobody else has these calls once they are taken: after the scan, which can fail.
            let sheet = self.functions.take_pending();
            if !sheet.is_empty() {
                work.insert(0, (CallContext::Sheet, sheet));
            }
            if work.is_empty() {
                let mut j = self.fn_job.lock().unwrap();
                if j.again {
                    j.again = false;
                    continue;
                }
                return Ok(());
            }
            // A small read, but it can have to wait for copies and long queries, and the cells wait
            // with it: it gives up only when they would.
            let patient = ReadFor::server().within(COPY_TIME.saturating_add(self.long_job())).stopped_by(cancel);
            let registry = match self.read_blocking(patient, |r| r.functions()) {
                Ok(r) => r,
                Err(e) => {
                    // Only the sheets' calls are kept in memory; a scan finds those of Tables again.
                    for (_, calls) in work.into_iter().filter(|(context, _)| matches!(context, CallContext::Sheet)) {
                        self.functions.put_back(calls);
                    }
                    return Err(e);
                }
            };
            for (context, calls) in work {
                // Group by version, then cut into batches by count and size.
                let mut groups: std::collections::BTreeMap<(String, u32), Vec<PendingCall>> = Default::default();
                for c in calls {
                    groups.entry((c.function.clone(), c.version)).or_default().push(c);
                }
                for ((name, version), calls) in groups {
                    let Some(v) = registry.iter().find(|f| f.name == name).and_then(|f| f.versions.iter().find(|v| v.version == version)) else { continue };
                    let d = &v.definition;
                    let returns = d.returns.unwrap_or(alephgrid_core::external::ResultType::Text);
                    let sql = d.kind == alephgrid_core::FunctionKind::Sql;
                    if !sql && runtime.is_none() {
                        continue;
                    }
                    let flush = |batch: &mut Vec<PendingCall>| -> Result<bool> {
                        if batch.is_empty() {
                            return Ok(true);
                        }
                        let calls = std::mem::take(batch);
                        let results: Vec<CallResult> = if let (false, Some(runtime)) = (sql, &runtime) {
                            // A table's values are converted here, a sheet's already were.
                            let args: Vec<Result<Vec<_>, CallResult>> = calls.iter().map(|c| coerce_arguments(&name, &d.arguments, &d.argument_types, c.args.clone())).collect();
                            let job = WorkerJob {
                                function: name.clone(),
                                version,
                                source: d.source.clone(),
                                entry: alephgrid_core::functions::python_entry(&name),
                                arguments: d.arguments.clone(),
                                returns,
                                context,
                                calls: args.iter().filter_map(|a| a.as_ref().ok().cloned()).collect(),
                            };
                            let ran = if job.calls.is_empty() { Ok(Vec::new()) } else { runtime.run(&job, cancel) };
                            let mut ran = match ran {
                                Ok(r) => r.into_iter().map(|r| check_result(r, returns, context)).collect::<Vec<_>>(),
                                Err(f) if matches!(f.kind, WorkerFailureKind::Cancelled | WorkerFailureKind::Unavailable) => return Ok(false),
                                // Out of time, memory or output, or a crash: every call of the
                                // batch says why, until it is recalculated.
                                Err(f) => vec![CallResult::error("#CALC!", f.message, true); job.calls.len()],
                            }
                            .into_iter();
                            args.into_iter().map(|a| a.err().or_else(|| ran.next()).unwrap_or_else(|| CallResult::error("#CALC!", "the worker returned too few results", true))).collect()
                        } else {
                            let results = alephgrid_core::functions::run_sql_calls(&registry, &name, &calls, cancel.clone())?;
                            if cancel.load(Ordering::SeqCst) {
                                return Ok(false);
                            }
                            results
                        };
                        let pairs: Vec<(String, CallResult)> = calls.into_iter().map(|c| c.key).zip(results).collect();
                        let stored = self.with_engine(|wb| wb.store_function_results(&name, version, &pairs))?;
                        if stored.applied {
                            // Not stopped by `cancel`: the results are stored, and the event needs it.
                            let revision = self.read_blocking(ReadFor::server(), |r| r.revision()).unwrap_or(0);
                            if stored.sheets {
                                let _ = self.events.send(Event::SheetChanged { sheet: None, origin: 0, revision });
                            }
                            for table in stored.tables {
                                let _ = self.events.send(Event::TableChanged { table, origin: 0, revision });
                            }
                        }
                        Ok(true)
                    };
                    // Cut into batches by count and size.
                    let mut batches: Vec<Vec<PendingCall>> = vec![Vec::new()];
                    let mut bytes = 0;
                    for c in calls {
                        let size = serde_json::to_vec(&c.args).map(|v| v.len()).unwrap_or(0);
                        let last = batches.last().unwrap();
                        if last.len() >= BATCH_CALLS || (bytes + size > BATCH_BYTES && !last.is_empty()) {
                            batches.push(Vec::new());
                            bytes = 0;
                        }
                        bytes += size;
                        batches.last_mut().unwrap().push(c);
                    }
                    // As many at once as the runtime has workers; each stored as it ends.
                    let parallel = runtime.as_ref().filter(|_| !sql).map_or(1, runtime_workers).max(1);
                    for chunk in batches.chunks_mut(parallel) {
                        let outcomes: Vec<Result<bool>> = std::thread::scope(|scope| {
                            let flush = &flush;
                            let handles: Vec<_> = chunk.iter_mut().map(|b| scope.spawn(move || flush(b))).collect();
                            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("a worker thread panicked")))).collect()
                        });
                        for o in outcomes {
                            if !o? {
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
    }

    /// Stop the worker computing functions for this allocation, if one runs.
    pub fn cancel_functions(&self) {
        self.fn_job.lock().unwrap().cancel.store(true, Ordering::SeqCst);
    }

    /// Cancel the running recalculation of `table`'s stored results; false when none runs.
    pub fn cancel_recalculation(&self, table: &str) -> bool {
        let running = self.recalcs.lock().unwrap_or_else(|e| e.into_inner());
        running.iter().find(|(t, _)| t.eq_ignore_ascii_case(table)).is_some_and(|(_, (_, tx))| tx.send(true).is_ok())
    }

    fn check_open(&self) -> Result<()> {
        match *self.closed.lock().unwrap() {
            Some(c) => bail!(c.message()),
            None => Ok(()),
        }
    }

    fn enter(&self) -> Result<Active<'_>> {
        self.check_open()?;
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = Active(self);
        // Closed between the check and the increment: the drain may not have seen us.
        self.check_open()?;
        Ok(guard)
    }

    /// Run `f` with exclusive access to the workbook's writer. Fails once the workbook is
    /// closing, including for operations that were waiting for the lock.
    pub fn with_engine<T>(&self, f: impl FnOnce(&mut Workbook) -> Result<T>) -> Result<T> {
        let _active = self.enter()?;
        let _writing = Writing::begin();
        let mut guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut() {
            Some(wb) => {
                let out = f(wb);
                self.note_waiting(wb);
                out
            }
            None => bail!(self.closed_message()),
        }
    }

    /// Background work begins (or ends): while it runs the workbook is not idle.
    pub(crate) fn keep_open(&self, begins: bool) {
        if begins {
            self.background.fetch_add(1, Ordering::SeqCst);
        } else {
            self.background.fetch_sub(1, Ordering::SeqCst);
            self.touch_activity();
        }
    }

    fn closed_message(&self) -> &'static str {
        self.closed.lock().unwrap().unwrap_or(Closed::Stopped).message()
    }

    /// Run `f` on the reader of `ticket`'s slot. The one place that gives a [`Reader`] of
    /// `readers` away: whoever holds reader k holds slot k, so nothing waits here.
    fn on_reader<T>(&self, ticket: &Ticket, f: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        let _active = self.enter()?;
        let slot = ticket.slot().context("internal: a read without a slot")?;
        let guard = self.readers[slot].lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(r) => released(r, |r| ticket.on_connection(|| f(r))?),
            None => bail!(self.closed_message()),
        }
    }

    /// Read on this thread and wait for it. For threads that may stand still, with or without an
    /// async runtime; a task of the runtime uses [`WorkbookHandle::run`]. `of` says for whom, and
    /// how long it may take, waiting included.
    ///
    /// A read that is stopped is an error, whatever `f` made of it: `f` may have taken the
    /// interrupt for an answer (a key figure without a value, evidence that no longer runs).
    ///
    /// Never call this inside a change: a reader can wait for the writer, so the writer must not
    /// wait for a reader. A change reads on its own connection. Inside another read, only go from
    /// a saved copy to the workbook it was made from (see `kept.rs`).
    pub fn read_blocking<T>(&self, of: ReadFor, f: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        debug_assert!(!Writing::now(), "a change waits for a reader");
        let job = of.job();
        let mut ticket = self.enqueue(&job, Lane::Read)?;
        if let Err(why) = ticket.wait(of.who, job.deadline, of.cancel.as_deref()) {
            self.count_job(job.class, if matches!(why, JobError::Overloaded(_)) { "rejected" } else { why.code() });
            bail!(why);
        }
        let labels = [("class", crate::metrics::class_label(job.class)), ("lane", crate::metrics::lane_label(Lane::Read))];
        if let Some(m) = self.metrics.get() {
            m.observe("alephgrid_job_wait_seconds", &labels, ticket.queued_at().elapsed());
        }
        let ran = Instant::now();
        let time = Overtime::watch(&self.sched, ticket.id(), job.deadline, of.cancel);
        let out = self.on_reader(&ticket, f);
        let stopped = time.end();
        // Only now: the connection is free again.
        drop(ticket);
        if let Some(m) = self.metrics.get() {
            m.observe("alephgrid_job_duration_seconds", &labels, ran.elapsed());
        }
        self.count_job(job.class, match (&stopped, &out) {
            (Some(why), _) => why.code(),
            (None, Ok(_)) => "ok",
            (None, Err(_)) => "failed",
        });
        match stopped {
            Some(why) => Err(why.into()),
            None => out,
        }
    }

    /// Use what the connections share without any of them. Only for what ends at once: the loops
    /// that read people's messages call this, and a message that waited here would keep `cancel`
    /// waiting too. Never the sheets: reading those can wait for a whole change.
    fn shared<T>(&self, f: impl FnOnce(&alephgrid_core::catalog::Shared) -> T) -> Result<T> {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match shared {
            Some(s) => Ok(f(&s)),
            None => bail!(self.closed_message()),
        }
    }

    /// Forget views of a connection. Uses no connection and waits for none. The rows kept for the
    /// views go with the next read, or with [`WorkbookHandle::expire_views`].
    pub fn close_views(&self, views: impl IntoIterator<Item = u64>) {
        let _ = self.shared(|s| views.into_iter().for_each(|v| s.close_view(v)));
    }

    /// Note that the stored results of `table` are to be worked out again; gives the ticket for
    /// [`WorkbookHandle::recalculate_later`]. Uses no connection and waits for none.
    pub fn results_queued(&self, table: &str) -> Result<u64> {
        self.check_open()?;
        self.shared(|s| s.results_queued(table))
    }

    /// How long a job may take that no request asked for.
    fn long_job(&self) -> Duration {
        self.job_timeout.get().copied().unwrap_or(DEFAULT_JOB_TIMEOUT)
    }

    /// Progress of the statement running on a slot.
    pub fn progress_of(&self, lane: Lane, slot: usize) -> alephgrid_core::duckdb_handles::QueryProgress {
        match lane {
            Lane::Write => self.progress.query_progress(),
            Lane::Read => self.reader_progress[slot.min(self.reader_progress.len() - 1)].query_progress(),
        }
    }

    /// Make an import stoppable under `id`, until the last copy of the returned guard is dropped.
    pub fn name_job(self: &Arc<Self>, id: Option<String>) -> Arc<NamedJob> {
        let stop = Arc::new(JobStop { import: Default::default(), cancel: tokio::sync::watch::channel(false).0 });
        if let Some(id) = id {
            self.named_jobs.lock().unwrap().push((id, stop.clone()));
        }
        Arc::new(NamedJob { handle: self.clone(), stop })
    }

    /// Stop the import named `id`, waiting or running, and nothing else. `None`: there is none;
    /// false: it is already being committed.
    pub fn stop_job(&self, id: &str) -> Option<bool> {
        let jobs = self.named_jobs.lock().unwrap();
        let mut found = None;
        for (_, job) in jobs.iter().filter(|(name, _)| name == id) {
            let stopped = job.import.stop();
            if stopped {
                job.cancel.send_replace(true);
            }
            found = Some(found.unwrap_or(false) || stopped);
        }
        // Its request may be gone (the browser was closed), and with it who interrupts it.
        let running = self.job.lock().unwrap();
        if found == Some(true) && running.as_deref() == Some(id) {
            self.interrupt.interrupt();
        }
        found
    }

    /// Run a job through the scheduler: wait for a slot (until `deadline`, or `cancel`),
    /// run `work` on that slot's connection on the blocking pool, interrupt it if the
    /// deadline passes or it is cancelled while running. The slot stays taken until the
    /// work has really finished, even if the caller stops waiting. `progress` is called
    /// about twice a second while a job that reports progress runs.
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        job: Job,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
        progress: Option<Box<dyn Fn(f64) + Send>>,
        work: Work<T>,
    ) -> Result<T> {
        let ticket = self.enqueue(&job, work.lane())?;
        self.run_queued(ticket, job, cancel, progress, work).await
    }

    /// Join the queue now (so requests of one connection keep their order); run later with
    /// [`WorkbookHandle::run_queued`].
    pub fn enqueue(&self, job: &Job, lane: Lane) -> Result<Ticket> {
        self.check_open()?;
        let ticket = self.sched.submit(job.key, lane, job.class);
        if ticket.is_err() {
            self.count_job(job.class, "rejected");
        }
        Ok(ticket?)
    }

    fn count_job(&self, class: Class, outcome: &'static str) {
        if let Some(m) = self.metrics.get() {
            m.inc("alephgrid_jobs_total", &[("class", crate::metrics::class_label(class)), ("outcome", outcome)]);
        }
    }

    pub async fn run_queued<T: Send + 'static>(
        self: &Arc<Self>,
        mut ticket: Ticket,
        job: Job,
        mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
        progress: Option<Box<dyn Fn(f64) + Send>>,
        work: Work<T>,
    ) -> Result<T> {
        let cancelled = |c: &mut Option<tokio::sync::watch::Receiver<bool>>| {
            let mut c = c.clone();
            async move {
                match c.as_mut() {
                    Some(rx) => {
                        while !*rx.borrow() {
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    }
                    None => std::future::pending::<()>().await,
                }
            }
        };
        let lane = work.lane();
        let labels = [("class", crate::metrics::class_label(job.class)), ("lane", crate::metrics::lane_label(lane))];
        let id = ticket.id();
        let slot = tokio::select! {
            slot = ticket.granted() => slot,
            _ = tokio::time::sleep_until(job.deadline.into()) => {
                self.count_job(job.class, "deadline_exceeded");
                bail!(JobError::DeadlineExceeded)
            }
            _ = cancelled(&mut cancel) => {
                self.count_job(job.class, "cancelled");
                bail!(JobError::Cancelled)
            }
        };
        if let Some(m) = self.metrics.get() {
            m.observe("alephgrid_job_wait_seconds", &labels, ticket.queued_at().elapsed());
        }
        let ran = Instant::now();
        let h = self.clone();
        // The job's log span, inside the request or session that started it.
        let span = tracing::info_span!("job", workbook = self.id.as_str(), job = %format_args!("{}.{}", job.key.0, job.key.1), class = ?job.class, lane = ?lane);
        let job_span = span.clone();
        let mut task = tokio::task::spawn_blocking(move || {
            let _span = span.entered();
            // This closure owns the ticket, so the slot is free only after the work is done.
            match work {
                Work::Write(f) => h.with_engine(|wb| ticket.on_connection(|| f(wb))?),
                Work::Read(f) => {
                    let (mut overtaken, mut outdated) = (Vec::new(), false);
                    let out = h.on_reader(&ticket, |r| {
                        let out = f(r);
                        overtaken = r.shared().take_overtaken();
                        outdated = r.shared().grids_are_outdated();
                        out
                    });
                    // Results this read built that a change overtook meanwhile: that change
                    // did not see them, so nobody else recalculates them.
                    if !overtaken.is_empty() {
                        h.recalculate_later(overtaken, 0, h.long_job());
                    }
                    if outdated {
                        h.replace_grids_later();
                    }
                    out
                }
            }
        });
        let mut stopped: Option<JobError> = None;
        let mut tick = tokio::time::interval(AGAIN);
        tick.tick().await;
        let result = loop {
            tokio::select! {
                r = &mut task => break r,
                _ = tokio::time::sleep_until(job.deadline.into()), if stopped.is_none() => {
                    stopped = Some(JobError::DeadlineExceeded);
                    self.sched.interrupt(id);
                }
                _ = cancelled(&mut cancel), if stopped.is_none() => {
                    stopped = Some(JobError::Cancelled);
                    self.sched.interrupt(id);
                }
                _ = tick.tick(), if progress.is_some() || stopped.is_some() => {
                    if stopped.is_some() {
                        // An interrupt that lands between two statements of a job is lost
                        // (the next statement starts afresh), so repeat it until the job ends.
                        self.sched.interrupt(id);
                    } else if let Some(p) = self.progress_of(lane, slot).percentage() {
                        (progress.as_ref().unwrap())(p);
                    }
                }
            }
        };
        if let Some(m) = self.metrics.get() {
            m.observe("alephgrid_job_duration_seconds", &labels, ran.elapsed());
        }
        let outcome = match (&result, &stopped) {
            (Ok(Ok(_)), _) => "ok",
            (_, Some(JobError::Cancelled)) => "cancelled",
            (_, Some(_)) => "deadline_exceeded",
            _ => "failed",
        };
        self.count_job(job.class, outcome);
        // What a panic says is for the log, not for the person who asked.
        let result = result.map_err(|e| {
            job_span.in_scope(|| tracing::error!("job stopped: {e}"));
            anyhow!("internal error: this could not be finished because of a fault in the server; its log has the details")
        })?;
        if let Some(why) = &stopped {
            job_span.in_scope(|| tracing::info!("job stopped: {why}"));
        }
        match (result, stopped) {
            // Stopped (cancel or deadline) and then failed: report why it was stopped. The
            // interrupt may have hit any statement, not only one that says INTERRUPT. A job
            // that finished anyway keeps its result.
            (Err(_), Some(why)) => Err(anyhow::Error::new(why)),
            (r, _) => r.map_err(|e| alephgrid_core::limits::temp_space(e, "this")),
        }
    }

    fn with_control<T>(&self, f: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        let guard = self.control.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(r) => f(r),
            None => bail!(self.closed_message()),
        }
    }

    pub fn is_deleted(&self) -> bool {
        *self.closed.lock().unwrap() == Some(Closed::Deleted)
    }

    pub fn is_closing(&self) -> bool {
        self.closed.lock().unwrap().is_some()
    }

    /// No operation running or waiting and no job (used with the controller's reference count).
    pub fn is_quiet(&self) -> bool {
        self.active.load(Ordering::SeqCst) == 0
            && self.background.load(Ordering::SeqCst) == 0
            && self.job.lock().unwrap().is_none()
            && self.sched.load() == 0
    }

    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    pub fn touch_activity(&self) {
        self.last_activity_ms.store(alephgrid_core::storage::now_ms(), Ordering::Relaxed);
    }

    pub fn last_activity_ms(&self) -> u64 {
        self.last_activity_ms.load(Ordering::Relaxed)
    }

    pub fn uses(&self) -> usize {
        self.uses.load(Ordering::SeqCst)
    }

    /// Take the ownership lock out, still held, before closing (a controlled restart hands
    /// it to the replacement allocation).
    pub fn take_lock(&self) -> Option<File> {
        self.lock.lock().unwrap().take()
    }

    pub fn had_session(&self) -> bool {
        self.had_session.load(Ordering::SeqCst)
    }

    pub fn session_started(&self) {
        self.had_session.store(true, Ordering::SeqCst);
        self.sessions.fetch_add(1, Ordering::SeqCst);
        self.touch_activity();
    }

    pub fn session_ended(&self) {
        self.sessions.fetch_sub(1, Ordering::SeqCst);
        self.touch_activity();
    }

    pub fn sessions(&self) -> u64 {
        self.sessions.load(Ordering::SeqCst)
    }

    /// Refuse new operations from now on.
    pub fn begin_closing(&self, reason: Closed) {
        let mut c = self.closed.lock().unwrap();
        if c.is_none() {
            *c = Some(reason);
        }
        drop(c);
        // A worker computing functions for this allocation is stopped.
        self.fn_job.lock().unwrap().cancel.store(true, Ordering::SeqCst);
    }

    /// Wait for running operations, up to `deadline`; then interrupt what still runs and
    /// wait for it to stop. Finally checkpoint, so the file holds every committed change.
    pub fn drain(&self, deadline: Duration) -> Result<()> {
        let until = std::time::Instant::now() + deadline;
        while self.active() > 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.active() > 0 {
            tracing::warn!(workbook = self.id.as_str(), active = self.active(), "drain deadline passed; interrupting");
            self.sheet_cancel.store(true, Ordering::SeqCst);
            // An interrupt that lands between two statements of a job is lost (the next
            // statement starts afresh), so repeat it until every job has ended, as a cancelled
            // job does; interrupting once could leave the locks below waiting for good.
            let mut next_warning = std::time::Instant::now() + Duration::from_secs(10);
            while self.active() > 0 {
                self.interrupt.interrupt();
                for i in &self.reader_interrupts {
                    i.interrupt();
                }
                std::thread::sleep(Duration::from_millis(50));
                if std::time::Instant::now() >= next_warning {
                    tracing::warn!(workbook = self.id.as_str(), active = self.active(), "still waiting for interrupted jobs to end");
                    next_warning += Duration::from_secs(10);
                }
            }
        }
        let guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(wb) = guard.as_ref() {
            wb.checkpoint().context("checkpoint while draining")?;
        }
        Ok(())
    }

    /// Close every connection and release the ownership lock.
    pub fn close(&self) -> Result<()> {
        self.begin_closing(Closed::Stopped);
        let mut checkpoint = Ok(());
        for slot in &self.readers {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        self.control.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(wb) = self.engine.lock().unwrap_or_else(|e| e.into_inner()).take() {
            checkpoint = wb.checkpoint();
        }
        self.lock.lock().unwrap().take();
        checkpoint
    }

    /// Apply this allocation's share of the host budget to its DuckDB instance.
    pub fn apply_limits(&self, memory: u64, r: &Reservation) -> Result<()> {
        self.with_control(|c| c.configure(&[
            ("memory_limit", format!("{memory}B")),
            ("threads", r.threads.max(1).to_string()),
            ("max_temp_directory_size", format!("{}B", r.temp_disk_bytes.max(1 << 20))),
        ]))
    }

    /// DuckDB's `memory_limit` and `threads` as the instance reports them.
    pub fn limits(&self) -> Result<(String, String)> {
        self.with_control(|c| Ok((c.setting("memory_limit")?, c.setting("threads")?)))
    }

    /// Rough memory the sheet model takes: 8 × its serialized size (IronCalc keeps parsed
    /// formulas, styles and indexes in memory). An estimate for the budget, not a measurement.
    pub fn sheet_memory_estimate(&self) -> u64 {
        self.with_control(|c| {
            let s = c.sheets();
            self.sheet_seen.store(s.changes(), Ordering::SeqCst);
            Ok(s.to_bytes().map(|b| b.len() as u64 * 8).unwrap_or(0))
        })
        .unwrap_or(0)
    }

    /// [`WorkbookHandle::sheet_memory_estimate`] again when the sheets changed since the
    /// last estimate (SEC.12).
    pub fn sheet_estimate_if_changed(&self) -> Option<u64> {
        let changes = self.with_control(|c| Ok(c.sheets().changes())).ok()?;
        (changes != self.sheet_seen.load(Ordering::SeqCst)).then(|| self.sheet_memory_estimate())
    }

    pub fn expire_views(&self, ttl_ms: u64) -> usize {
        let n = self.shared(|s| s.expire_views(ttl_ms)).unwrap_or(0);
        // Also the rows of views that were closed since the last read.
        let _ = self.with_control(|c| {
            c.drop_unused();
            Ok(())
        });
        n
    }

    /// Recompute counts shown on the home screen and bump `updated_at`. For the start of the
    /// program; a task uses [`WorkbookHandle::renew_summary`].
    pub fn refresh_summary(&self) -> Result<()> {
        self.keep_summary(self.read_blocking(ReadFor::server(), summary_of)?)
    }

    /// [`WorkbookHandle::refresh_summary`] without keeping a thread while it waits for a reader.
    pub async fn renew_summary(self: &Arc<Self>) -> Result<()> {
        let summary = self.run(ReadFor::server().job(), None, None, Work::Read(Box::new(summary_of))).await?;
        self.keep_summary_later(summary).await
    }

    /// After a change, in the background: the counts when it changed what there is
    /// (`structural`), and the time of the change in any case.
    pub fn note_change_later(self: &Arc<Self>, structural: bool) {
        let h = self.clone();
        tokio::spawn(async move {
            let noted = if structural {
                h.renew_summary().await
            } else {
                tokio::task::spawn_blocking(move || h.touch(false)).await.unwrap_or_else(|e| Err(e.into()))
            };
            if let Err(e) = noted {
                tracing::warn!("updating workbook metadata: {e:#}");
            }
        });
    }

    /// The revision for a connection that opens. Renews the summary with the same read.
    pub async fn open_at(self: &Arc<Self>) -> Result<u64> {
        let (summary, revision) = self.run(ReadFor::server().job(), None, None, Work::Read(Box::new(|r: &Reader| Ok((summary_of(r), r.revision()?))))).await?;
        if let Ok(summary) = summary {
            let _ = self.keep_summary_later(summary).await;
        }
        Ok(revision)
    }

    async fn keep_summary_later(self: &Arc<Self>, summary: Summary) -> Result<()> {
        let h = self.clone();
        tokio::task::spawn_blocking(move || h.keep_summary(summary)).await?
    }

    fn keep_summary(&self, summary: Summary) -> Result<()> {
        let mut meta = self.meta.lock().unwrap();
        meta.summary = summary;
        meta.updated_at = now();
        write_meta(&self.dir, &meta)
    }

    pub fn touch(&self, opened: bool) -> Result<()> {
        if self.is_closing() {
            return Ok(());
        }
        let mut meta = self.meta.lock().unwrap();
        if opened {
            meta.opened_at = now();
        } else {
            meta.updated_at = now();
        }
        write_meta(&self.dir, &meta)
    }
}

fn summary_of(r: &Reader) -> Result<Summary> {
    let tables = r.list_tables()?;
    let sheets = r.sheets().list().len();
    Ok(Summary { tables: tables.len(), sheets, rows: tables.iter().map(|t| t.row_count).sum() })
}

/// Which scheduler queue a job joins and when it must be done.
#[derive(Debug, Clone, Copy)]
pub struct Job {
    pub key: Key,
    pub class: Class,
    pub deadline: std::time::Instant,
}

/// For whom a thread reads, and how long that may take: see [`WorkbookHandle::read_blocking`].
/// It is a short one, like a page that is fetched, unless it is [`ReadFor::long`] or
/// [`ReadFor::bulk`].
#[derive(Debug, Clone)]
pub struct ReadFor {
    who: Who,
    class: Class,
    limit: Duration,
    cancel: Option<Arc<AtomicBool>>,
}

/// For small reads that nobody sends again when they fail: those of the server itself (an event
/// then says revision 0), and the one that opens a workbook's page. Longer than most reads they
/// may have to wait for.
pub const PATIENT: Duration = Duration::from_secs(300);

impl ReadFor {
    fn new(who: Who, limit: Duration) -> ReadFor {
        ReadFor { who, class: Class::Interactive, limit, cancel: None }
    }

    /// A small read that nobody asked for.
    pub fn server() -> ReadFor {
        ReadFor::new(Who::Server, PATIENT)
    }

    /// A person's request, with the time that requests have.
    pub fn person(state: &AppState) -> ReadFor {
        ReadFor::new(Who::Person, state.config.request_timeout)
    }

    /// An agent's request, with the time that requests have.
    pub fn agent(state: &AppState) -> ReadFor {
        ReadFor::new(Who::Agent, state.config.request_timeout)
    }

    /// It may take so much longer: what it does has limits of its own that add up to this.
    pub fn and(mut self, more: Duration) -> ReadFor {
        self.limit = self.limit.saturating_add(more);
        self
    }

    pub fn within(mut self, limit: Duration) -> ReadFor {
        self.limit = limit;
        self
    }

    /// It can take minutes or more, and somebody waits for it: see [`Class::Long`].
    pub fn long(mut self) -> ReadFor {
        self.class = Class::Long;
        self
    }

    /// It can take seconds, and somebody waits for it: see [`Class::Medium`]. Only for reads with
    /// a limit of that size, since a bulk job can have to wait for one more of them.
    pub fn medium(mut self) -> ReadFor {
        self.class = Class::Medium;
        self
    }

    /// Nobody waits for it: it waits its turn among bulk jobs and never takes the last reader.
    pub fn bulk(mut self) -> ReadFor {
        self.class = Class::Bulk;
        self
    }

    /// Stop it, waiting or running, soon after `cancel` is set.
    pub fn stopped_by(mut self, cancel: &Arc<AtomicBool>) -> ReadFor {
        self.cancel = Some(cancel.clone());
        self
    }

    /// The same for [`WorkbookHandle::run`], which takes a cancel of its own.
    pub(crate) fn job(&self) -> Job {
        static N: AtomicU64 = AtomicU64::new(1);
        Job { key: (self.who.session(self.class), N.fetch_add(1, Ordering::Relaxed)), class: self.class, deadline: Instant::now() + self.limit }
    }
}

thread_local! {
    static WRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This thread makes a change ([`WorkbookHandle::with_engine`]), or waits to.
struct Writing(bool);

impl Writing {
    fn begin() -> Writing {
        Writing(WRITING.replace(true))
    }

    fn now() -> bool {
        WRITING.get()
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.set(self.0);
    }
}

pub type WriteFn<T> = Box<dyn FnOnce(&mut Workbook) -> Result<T> + Send>;
pub type ReadFn<T> = Box<dyn FnOnce(&Reader) -> Result<T> + Send>;

/// The work of a job, on the writer or on a reader.
pub enum Work<T> {
    Write(WriteFn<T>),
    Read(ReadFn<T>),
}

impl<T> Work<T> {
    pub fn lane(&self) -> Lane {
        match self {
            Work::Write(_) => Lane::Write,
            Work::Read(_) => Lane::Read,
        }
    }
}

pub const DEFAULT_JOB_TIMEOUT: Duration = Duration::from_secs(3600);

/// How long copying a whole workbook may take (a duplicate, a version, a template, a backup),
/// after the longest job it may wait for. It goes by the size of the file and the speed of the
/// disk, and no setting speaks of it, so this is not a limit to meet: it only ends a copy that
/// hangs. A server that stops does not wait for it (`--shutdown-grace`).
const COPY_TIME: Duration = Duration::from_secs(24 * 3600);

pub struct Config {
    pub data_dir: PathBuf,
    /// Most rows copied from a table or query into a sheet.
    pub sheet_copy_rows: usize,
    /// Sign-in and sessions.
    pub auth: crate::auth::AuthConfig,
    /// Cluster mode (`--cluster-node`): peers told about changes of access.
    pub cluster: Option<crate::cluster::ClusterConfig>,
    /// A control database shared by the nodes of a cluster (`--control-db postgres://…`);
    /// otherwise `.control/control.duckdb`.
    pub control_db: Option<String>,
    /// The Postgres schema of this server's tables in `control_db` (a realm's); `None`: public.
    pub control_schema: Option<String>,
    /// Where proposal notifications go (`--notify-webhook`), if anywhere.
    pub notify_webhook: Option<String>,
    /// Where receipt chain heads are anchored (`--anchor-url`), if anywhere.
    pub anchor_url: Option<String>,
    /// The receipt log (docs/SECURITY.md, "Receipt log"): its origin (`--log-origin`; None:
    /// from the public address), how often a checkpoint is made while receipts arrive
    /// (`--checkpoint-seconds`; zero: only at sign-off) and how often one is sealed with the
    /// long-term signatures (`--seal-minutes`).
    pub log_origin: Option<String>,
    pub checkpoint_every: Duration,
    pub seal_every: Duration,
    /// Witnesses that cosign checkpoints (`--witness`), and how many cosignatures a checkpoint
    /// needs before it is published (`--witness-quorum`).
    pub witnesses: Vec<crate::governance::witness::WitnessConfig>,
    pub witness_quorum: usize,
    /// Public anchors of sealed checkpoints, hash only (`--tsa-url`, `--ots-calendar`).
    pub tsa_url: Option<String>,
    pub ots_calendars: Vec<String>,
    /// How often the server checks its own receipts, log, signatures and anchors
    /// (`--verify-every`; None: never).
    pub verify_every: Option<Duration>,
    /// Rows an agent connection's reads may return per day, unless an owner set its own
    /// (`--agent-read-rows-per-day`); 0: no limit.
    pub agent_read_rows_per_day: u64,
    /// Bytes an agent connection's reads may return per day (`--agent-read-bytes-per-day`); 0: no limit.
    pub agent_read_bytes_per_day: u64,
    /// Default limits of every space (7.07); a space's own override wins.
    pub quota: crate::quota::QuotaLimits,
    pub allow_sql: bool,
    /// The built-in assistant may be used (`--no-assistant` turns it off): nothing is sent to
    /// a model provider without it.
    pub assistant: bool,
    /// Tests: answer instead of the providers, whose addresses are fixed.
    pub assistant_stand_in: Option<Arc<dyn crate::governance::assistant::provider::Provider>>,
    /// Groups of screens the web client shows (`--features`): names from [`FEATURES`].
    pub features: Vec<String>,
    /// Memory shared by every open workbook's DuckDB instance. Defaults to 80% of RAM (or
    /// of the container's limit).
    pub memory_budget: Option<u64>,
    /// DuckDB worker threads shared by every open workbook. Defaults to all cores.
    pub threads: Option<usize>,
    /// Temporary disk for spills and staged uploads. Defaults to 64 GiB.
    pub temp_budget: Option<u64>,
    /// Disk kept back for a full disk (3.T03); 0 turns it off.
    pub disk_reserve: u64,
    /// Smallest memory share a workbook may run with.
    pub min_workbook_memory: u64,
    /// Close workbooks without meaningful activity (requests, running work) after this long;
    /// open connections do not count.
    pub idle_timeout: Duration,
    /// Compute profiles besides `standard` (7.13).
    pub profiles: Vec<crate::runtime::ComputeProfile>,
    /// A Python runtime directory (`alephgrid python-runtime create`); none: Python
    /// functions cannot run (phase 8).
    pub python_runtime: Option<PathBuf>,
    /// `None`: the host's sandbox. `Some(Isolation::None)` only with `--auth local`.
    pub python_isolation: Option<crate::python::Isolation>,
    pub python_limits: crate::python::Limits,
    /// How long a start waits in line for host capacity.
    pub start_queue_timeout: Duration,
    /// When the server is full, a workbook that is open but was not used for this long is closed
    /// to make room for another.
    pub make_room_after: Duration,
    /// Drop sorted/filtered view materializations unused for this long.
    pub view_ttl: Duration,
    /// Time running work gets to finish when a workbook is drained (shutdown, stop).
    pub shutdown_grace: Duration,
    /// Called at each allocation start stage (tests use it to delay or fail starts).
    pub stage_hook: Option<StageHook>,
    /// Largest WebSocket message a client may send.
    pub max_message_bytes: usize,
    /// Largest file upload.
    pub max_upload_bytes: u64,
    /// Largest a workbook's database may grow; operations that add data are refused past
    /// it (deleting stays possible). None: no limit (SEC.11).
    pub max_workbook_bytes: Option<u64>,
    /// Online backups kept (`--backup-keep`; older ones are removed), and the least time
    /// between two made on request (SEC.11).
    pub backups_kept: usize,
    pub backup_interval: Duration,
    /// Where online backups go (`--backup-dir`, absolute); None: `<data-dir>/.backups`.
    pub backup_dir: Option<PathBuf>,
    /// Make an online backup this often (`--backup-every`); None: only on request.
    pub backup_every: Option<Duration>,
    /// Copy every online backup to this S3-compatible bucket (`--backup-s3-*`); None: none.
    pub backup_s3: Option<crate::offsite::S3Target>,
    /// Default and longest time an interactive request may take (waiting included).
    pub request_timeout: Duration,
    /// Default and longest time a bulk job (import, query, sort, copy) may take.
    pub job_timeout: Duration,
    /// A session's unsent replies and events beyond this pause reading its requests.
    pub outbox_pause_bytes: usize,
    /// A session whose unsent data passes this is closed (the client is not reading).
    pub outbox_max_bytes: usize,
    /// A bearer token that may read `GET /metrics` besides instance admins (9.13).
    pub metrics_token: Option<String>,
}

/// The groups `--features` can show; the client's `features.ts` names the same ones. `all`
/// shows every group.
pub const FEATURES: &[&str] = &["review", "governance", "warehouses", "teams"];

/// Read a `--features` list: known names (or `all`), each once, in [`FEATURES`] order.
pub fn parse_features(list: &[String]) -> Result<Vec<String>> {
    let mut on = Vec::new();
    for name in list.iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| !n.is_empty()) {
        if name != "all" && !FEATURES.contains(&name.as_str()) {
            bail!("--features takes all, or some of {}; not {name:?}", FEATURES.join(", "));
        }
        on.push(name);
    }
    let all = on.iter().any(|n| n == "all");
    Ok(FEATURES.iter().filter(|f| all || on.iter().any(|n| n == *f)).map(|f| f.to_string()).collect())
}

/// Default daily read budget of an agent connection: rows (docs/MCP.md).
pub const DEFAULT_AGENT_READ_ROWS: u64 = 1_000_000;
/// Default daily read budget of an agent connection: bytes (1 GB).
pub const DEFAULT_AGENT_READ_BYTES: u64 = 1_000_000_000;

impl Config {
    /// The configuration of realm `slug` served under `public_url` from `data_dir` (EA.8): the
    /// same limits and runtime as this server, its own data, keys and issuer, no webhooks, and
    /// no identity provider until the realm's admins set one up. In a cluster with a shared
    /// control database, the realm has its own schema there, and its nodes are this cluster's
    /// nodes under `/realms/<slug>`.
    pub fn for_realm(&self, slug: &str, data_dir: PathBuf, public_url: String) -> Config {
        let cluster = self.cluster.as_ref().map(|c| crate::cluster::ClusterConfig {
            node: format!("{}/realms/{slug}", c.node),
            peers: c.peers.iter().map(|p| format!("{}/realms/{slug}", p.trim_end_matches('/'))).collect(),
            trust_file: c.trust_file.clone(),
        });
        let mut auth = self.auth.clone();
        auth.public_url = Some(public_url);
        auth.oidc = None;
        auth.bootstrap = None;
        auth.master_key = alephgrid_auth::KeySource::Default;
        Config {
            data_dir,
            sheet_copy_rows: self.sheet_copy_rows,
            auth,
            cluster,
            control_db: self.control_db.clone(),
            control_schema: self.control_db.as_ref().map(|_| format!("realm_{}", slug.replace('-', "_"))),
            notify_webhook: None,
            anchor_url: None,
            log_origin: None,
            checkpoint_every: self.checkpoint_every,
            seal_every: self.seal_every,
            witnesses: Vec::new(),
            witness_quorum: 0,
            tsa_url: None,
            ots_calendars: Vec::new(),
            verify_every: self.verify_every,
            agent_read_rows_per_day: self.agent_read_rows_per_day,
            agent_read_bytes_per_day: self.agent_read_bytes_per_day,
            quota: self.quota,
            allow_sql: self.allow_sql,
            assistant: self.assistant,
            assistant_stand_in: self.assistant_stand_in.clone(),
            features: self.features.clone(),
            memory_budget: self.memory_budget,
            threads: self.threads,
            temp_budget: self.temp_budget,
            disk_reserve: self.disk_reserve,
            min_workbook_memory: self.min_workbook_memory,
            idle_timeout: self.idle_timeout,
            profiles: self.profiles.clone(),
            python_runtime: self.python_runtime.clone(),
            python_isolation: self.python_isolation.clone(),
            python_limits: self.python_limits,
            start_queue_timeout: self.start_queue_timeout,
            make_room_after: self.make_room_after,
            view_ttl: self.view_ttl,
            shutdown_grace: self.shutdown_grace,
            stage_hook: None,
            max_message_bytes: self.max_message_bytes,
            max_upload_bytes: self.max_upload_bytes,
            max_workbook_bytes: self.max_workbook_bytes,
            backups_kept: self.backups_kept,
            backup_interval: self.backup_interval,
            backup_dir: None,
            backup_every: None,
            backup_s3: None,
            request_timeout: self.request_timeout,
            job_timeout: self.job_timeout,
            outbox_pause_bytes: self.outbox_pause_bytes,
            outbox_max_bytes: self.outbox_max_bytes,
            metrics_token: None,
        }
    }

    pub fn new(data_dir: impl Into<PathBuf>) -> Config {
        Config {
            data_dir: data_dir.into(),
            sheet_copy_rows: crate::ws::SHEET_COPY_ROWS,
            auth: crate::auth::AuthConfig::default(),
            cluster: None,
            control_db: None,
            control_schema: None,
            notify_webhook: None,
            anchor_url: None,
            log_origin: None,
            checkpoint_every: Duration::from_secs(60),
            seal_every: Duration::from_secs(3600),
            witnesses: Vec::new(),
            witness_quorum: 0,
            tsa_url: None,
            ots_calendars: Vec::new(),
            verify_every: Some(Duration::from_secs(3600)),
            agent_read_rows_per_day: DEFAULT_AGENT_READ_ROWS,
            agent_read_bytes_per_day: DEFAULT_AGENT_READ_BYTES,
            quota: crate::quota::QuotaLimits::default(),
            allow_sql: true,
            assistant: true,
            assistant_stand_in: None,
            features: Vec::new(),
            memory_budget: None,
            threads: None,
            temp_budget: None,
            disk_reserve: 32 << 20,
            min_workbook_memory: 256 << 20,
            idle_timeout: Duration::from_secs(600),
            profiles: Vec::new(),
            python_runtime: None,
            python_isolation: None,
            python_limits: crate::python::Limits::default(),
            start_queue_timeout: Duration::from_secs(60),
            make_room_after: crate::runtime::controller::DEFAULT_REST,
            view_ttl: Duration::from_secs(900),
            shutdown_grace: Duration::from_secs(30),
            stage_hook: None,
            max_message_bytes: 16 << 20,
            max_upload_bytes: 100 << 30,
            max_workbook_bytes: None,
            backups_kept: 5,
            backup_interval: Duration::from_secs(60),
            backup_dir: None,
            backup_every: None,
            backup_s3: None,
            request_timeout: Duration::from_secs(30),
            job_timeout: DEFAULT_JOB_TIMEOUT,
            outbox_pause_bytes: 16 << 20,
            outbox_max_bytes: 64 << 20,
            metrics_token: None,
        }
    }
}

/// The directory of one upload and the bytes reserved for it in the server's upload budget.
/// Both go back when the last holder drops it: the request, the job that reads the file, or
/// the list of staged uploads. So a request that is cut off leaves nothing behind.
pub struct UploadFiles {
    pub dir: PathBuf,
    reserved: AtomicU64,
    state: std::sync::Weak<AppState>,
}

impl UploadFiles {
    pub fn new(state: &Shared, dir: PathBuf) -> Arc<UploadFiles> {
        Arc::new(UploadFiles { dir, reserved: AtomicU64::new(0), state: Arc::downgrade(state) })
    }

    /// Reserve `bytes` more, or say how much is left. Expired uploads make room first.
    pub fn reserve(&self, bytes: u64) -> std::result::Result<(), u64> {
        let Some(state) = self.state.upgrade() else { return Err(0) };
        if state.controller.reserve_upload(bytes).is_err() {
            state.expire_uploads();
            state.controller.reserve_upload(bytes)?;
        }
        self.reserved.fetch_add(bytes, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for UploadFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        if let Some(state) = self.state.upgrade() {
            state.controller.release_upload(self.reserved.load(Ordering::SeqCst));
        }
    }
}

impl std::fmt::Debug for UploadFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UploadFiles").field("dir", &self.dir).finish_non_exhaustive()
    }
}

/// A file uploaded for preview, waiting for "Import" or "Cancel".
#[derive(Debug, Clone)]
pub struct Upload {
    pub workbook: String,
    /// The file's name as it was sent; on disk it can have another (names.rs).
    pub name: String,
    pub path: PathBuf,
    pub files: Arc<UploadFiles>,
    pub size_bytes: u64,
    pub touched: std::time::Instant,
    /// An .xlsx preview, parsed once when the file was staged (SEC.08).
    pub preview: Option<alephgrid_core::UploadPreview>,
}

/// Unclaimed uploads are removed after this long.
pub const UPLOAD_TTL: Duration = Duration::from_secs(3600);
/// Exported query results not downloaded within this long are removed.
pub const DOWNLOAD_TTL: Duration = Duration::from_secs(3600);

/// A finished export waiting to be downloaded once.
#[derive(Debug, Clone)]
pub struct Download {
    pub workbook: String,
    pub dir: PathBuf,
    pub path: PathBuf,
    pub file_name: String,
    pub created: std::time::Instant,
}

/// Exports waiting for their download. Each is taken once; the file is removed when it is
/// taken (after streaming), cancelled or expired.
#[derive(Default)]
pub struct Downloads(Mutex<HashMap<String, Download>>);

impl Downloads {
    pub fn register(&self, workbook: &str, dir: PathBuf, path: PathBuf, file_name: &str) -> String {
        let id = new_id();
        let d = Download { workbook: workbook.to_string(), dir, path, file_name: file_name.to_string(), created: std::time::Instant::now() };
        self.0.lock().unwrap().insert(id.clone(), d);
        id
    }

    /// Take a download of `workbook` (it can be taken only once).
    pub fn take(&self, workbook: &str, id: &str) -> Option<Download> {
        let mut map = self.0.lock().unwrap();
        match map.get(id) {
            Some(d) if d.workbook == workbook => map.remove(id),
            _ => None,
        }
    }

    /// Drop a download and its file.
    pub fn discard(&self, id: &str) {
        if let Some(d) = self.0.lock().unwrap().remove(id) {
            let _ = std::fs::remove_dir_all(d.dir);
        }
    }

    /// Remove downloads older than `ttl`; returns how many.
    pub fn expire(&self, ttl: Duration) -> usize {
        let mut map = self.0.lock().unwrap();
        let before = map.len();
        map.retain(|_, d| {
            let keep = d.created.elapsed() < ttl;
            if !keep {
                let _ = std::fs::remove_dir_all(&d.dir);
            }
            keep
        });
        before - map.len()
    }

    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A data directory that another running server holds.
#[derive(Debug, thiserror::Error)]
#[error("another Alephgrid server is using {}; stop it first (one server per data directory)", .0.display())]
pub struct DirInUse(pub PathBuf);

pub struct AppState {
    pub config: Config,
    /// Requests per client to the public receipt page's data (governance/verify.rs).
    pub verify_limiter: crate::governance::verify::Limiter,
    /// Tries of lake connections, per person (`lake::routes`).
    pub lake_tests: crate::governance::verify::Limiter,
    pub uploads: Mutex<HashMap<String, Upload>>,
    /// The write-back reconciler's work under way and its back-off.
    pub settling: Arc<crate::governance::writeback::Settling>,
    pub controller: Controller,
    /// Identities, roles and sessions.
    pub auth: crate::auth::Auth,
    /// Serializes space deletion with workbooks moving into spaces.
    spaces: Mutex<()>,
    /// Held while a version or a template is saved, so their limits hold.
    pub(crate) keeping: Mutex<()>,
    /// Running jobs, starts and measured storage per space (quotas).
    pub quota: crate::quota::Counters,
    next_session: AtomicU64,
    /// Exclusive lock on the data directory: one server per data directory.
    _dir_lock: File,
    pub shutting_down: AtomicBool,
    /// Online backups: one at a time, and when the last one finished (SEC.11).
    pub backup_running: Mutex<()>,
    pub last_backup: Mutex<Option<std::time::Instant>>,
    /// The last online backup attempts and the schedule (`--backup-every`).
    pub backup_status: Mutex<crate::backup::BackupStatus>,
    /// Open WebSocket sessions (for `/api/admin/sessions`).
    pub sessions: Mutex<HashMap<u64, crate::ws::SessionInfo>>,
    /// Exported query results waiting to be downloaded.
    pub downloads: Arc<Downloads>,
    /// Conversations with the built-in assistant.
    pub assistant: crate::governance::assistant::Chats,
    /// The Python runtime workers run in (phase 8), and why there is none when one was
    /// configured but cannot run.
    pub python: Option<Arc<crate::python::PythonRuntime>>,
    pub python_problem: Option<String>,
    /// Lifecycle counters and histograms (`GET /metrics`, 9.13); the controller's.
    pub metrics: Arc<crate::metrics::Metrics>,
    /// When this server started (ms since the epoch).
    pub started_at_ms: u64,
}

pub type Shared = Arc<AppState>;

pub fn now() -> u64 {
    alephgrid_core::storage::now_secs()
}

/// Bytes of a workbook's database (with its write-ahead log).
pub fn database_bytes(workbook_dir: &Path) -> u64 {
    let db = workbook_dir.join(DB_FILE);
    std::fs::metadata(&db).map(|m| m.len()).unwrap_or(0) + std::fs::metadata(db.with_extension("duckdb.wal")).map(|m| m.len()).unwrap_or(0)
}

/// Directories a workbook's database may touch: its upload and export scratch
/// directories and its spill directory. Created here, so DuckDB can resolve them.
pub fn allowed_dirs(data_dir: &Path, workbook: &str, temp: &Path) -> Result<Vec<PathBuf>> {
    let dirs = vec![data_dir.join(UPLOADS).join(workbook), data_dir.join(EXPORTS).join(workbook), temp.to_path_buf()];
    for d in &dirs {
        std::fs::create_dir_all(d)?;
    }
    Ok(dirs)
}

/// Put `file` into the empty directory `dir`: a hard link when both are on one file system
/// (nothing is copied), else a copy. It keeps its own name, or at least its extension
/// ([`crate::names::stored_name`]), so the import picks the right reader. Returns
/// `(staged file, dir)`.
pub fn stage_file(dir: &Path, file: &Path) -> Result<(PathBuf, PathBuf)> {
    let name = file.file_name().ok_or_else(|| anyhow!("{} is not a file", file.display()))?;
    let shown = name.to_string_lossy();
    if crate::names::is_too_long(&shown) {
        bail!(crate::names::TOO_LONG);
    }
    if !file.is_file() {
        bail!("{} is not a file", file.display());
    }
    let staged = match crate::names::stored_name(&shown) {
        std::borrow::Cow::Borrowed(_) => dir.join(name),
        std::borrow::Cow::Owned(other) => dir.join(other),
    };
    if std::fs::hard_link(file, &staged).is_err() {
        if let Err(e) = std::fs::copy(file, &staged) {
            let _ = std::fs::remove_dir_all(dir);
            bail!("reading {}: {e}", file.display());
        }
    }
    Ok((staged, dir.to_path_buf()))
}

/// A new id for a workbook, upload, export or download: 64 random bits from the operating
/// system's source, as 16 hex digits (SEC.14). Ids name directories and one-time downloads,
/// so they must not be guessable.
pub fn new_id() -> String {
    crate::auth::random_id()
}

/// Whether `id` can name a directory. On Windows a device's name cannot; elsewhere a workbook
/// that has one already still opens.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !(cfg!(windows) && crate::names::is_device(id))
}

/// Whether an id that comes from outside, in a backup's manifest, may name a new directory: on
/// no system one that Windows reads as a device.
pub fn valid_new_id(id: &str) -> bool {
    valid_id(id) && !crate::names::is_device(id)
}

pub fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

// ---------------------------------------------------------------- faults

/// Server-side fault injection for in-process tests, shared by all threads (requests run
/// on the blocking pool). Like the engine's, it can only be armed from Rust code. An armed
/// point can be scoped to paths containing a string, so parallel tests (each with its own
/// data directory) do not trip each other's faults.
static FAULTS: Mutex<Vec<(&'static str, Option<String>, u32)>> = Mutex::new(Vec::new());

/// Arm `point` only for operations on paths containing `scope` (a data directory, say).
pub fn arm_fault_in(point: &'static str, scope: &Path, times: u32) {
    FAULTS.lock().unwrap().push((point, Some(scope.to_string_lossy().to_string()), times));
}

pub fn fault(point: &'static str) -> Result<()> {
    fault_at(point, Path::new(""))
}

/// Fails if `point` is armed for `path`, simulating a full disk.
pub fn fault_at(point: &'static str, path: &Path) -> Result<()> {
    let p = path.to_string_lossy();
    let mut f = FAULTS.lock().unwrap();
    if let Some(e) = f.iter_mut().find(|(pt, scope, n)| *pt == point && *n > 0 && scope.as_ref().is_none_or(|s| p.contains(s.as_str()))) {
        e.2 -= 1;
        bail!(std::io::Error::other(format!("injected fault at {point}: no space left on device")));
    }
    Ok(())
}

impl AppState {
    pub fn new(config: Config) -> Result<Shared> {
        crate::tls::install();
        // On Windows a folder on a drive's root lets every user change what is in it, so one
        // made here is the current user's alone, and so is everything inside it.
        #[cfg(windows)]
        alephgrid_auth::private::create_dir(&std::fs::DirBuilder::new(), &config.data_dir)
            .with_context(|| format!("creating data dir {}", config.data_dir.display()))?;
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating data dir {}", config.data_dir.display()))?;
        let control = config.data_dir.join(".control");
        std::fs::create_dir_all(&control)?;
        let dir_lock = File::create(control.join("controller.lock"))?;
        // The lock can stay held for a moment after its server let go: by a server that is
        // still exiting, or by a child process forked in the same process (a Python worker),
        // which holds a copy of every open file until it starts its program. Wait briefly
        // before deciding another server is running.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match dir_lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(DirInUse(config.data_dir.clone()).into()),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        // Leftovers of uploads/exports interrupted by a crash; never user data.
        for scratch in [UPLOADS, EXPORTS] {
            let dir = config.data_dir.join(scratch);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).with_context(|| format!("cleaning {}", dir.display()))?;
            }
        }
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) as u64;
        let budget = HostBudget {
            memory_bytes: config.memory_budget.unwrap_or_else(|| crate::runtime::budget::host_memory() / 10 * 8),
            threads: config.threads.map(|t| t as u64).unwrap_or(cores).max(1),
            temp_disk_bytes: config.temp_budget.unwrap_or(64 << 30),
        };
        let policy = ComputePolicy {
            id: "standard".into(),
            min_memory_bytes: config.min_workbook_memory,
            max_memory_bytes: None,
            isolation: IsolationClass::SharedProcess,
            idle_timeout_ms: config.idle_timeout.as_millis() as u64,
            providers: vec![ProviderKind::Local],
            profiles: std::iter::once(crate::runtime::ComputeProfile::standard()).chain(config.profiles.iter().cloned()).collect(),
            queue_timeout_ms: config.start_queue_timeout.as_millis() as u64,
            python: config.python_runtime.as_ref().map(|_| config.python_limits),
        };
        let (python, python_problem) = match &config.python_runtime {
            None => (None, None),
            Some(dir) => {
                if config.python_isolation == Some(crate::python::Isolation::None) && config.auth.mode != crate::auth::AuthMode::Local {
                    bail!("--python-isolation none runs Python without a sandbox and is allowed only with --auth local");
                }
                let scratch = config.data_dir.join(".python");
                let _ = std::fs::remove_dir_all(&scratch);
                match crate::python::PythonRuntime::load(dir, config.python_isolation.clone(), config.python_limits, &scratch) {
                    Ok(rt) => {
                        tracing::info!(runtime = rt.manifest.id(), python = rt.manifest.python, isolation = rt.isolation.name(), "Python functions run in isolated workers");
                        (Some(Arc::new(rt)), None)
                    }
                    Err(e) => {
                        tracing::warn!("Python functions cannot run: {e:#}");
                        (None, Some(format!("Python functions cannot run on this server: {e:#}")))
                    }
                }
            }
        };
        let python_id = python.as_ref().map(|p| p.manifest.id());
        let mut controller = Controller::with_spec(&config.data_dir, budget, policy, config.stage_hook.clone(), crate::runtime::RuntimeSpec::current().with_python(python_id.as_deref()))?;
        controller.function_runtime = python.clone().map(|p| p as Arc<dyn alephgrid_core::external::FunctionRuntime>);
        controller.drain_grace = config.shutdown_grace;
        controller.rest = config.make_room_after;
        controller.job_timeout = config.job_timeout;
        let metrics = controller.metrics.clone();
        // Before reconciling, which writes records: on a full disk the reserve is given back.
        controller.disk_reserve = crate::reserve::DiskReserve::new(&control, config.disk_reserve);
        let fixed = controller.reconcile()?;
        if config.disk_reserve > 0 && !controller.disk_reserve.ensure() {
            tracing::warn!(
                "too little free disk to keep the {} MiB reserve for a full disk; it is created once there is room",
                config.disk_reserve >> 20
            );
        }
        if !fixed.is_empty() {
            tracing::info!("marked {} from a previous run as lost", alephgrid_core::words::counted(fixed.len() as u64, "allocation"));
        }
        let store = match &config.control_db {
            Some(url) => crate::auth::Store::open_shared(url, config.control_schema.as_deref(), &control, Some(&config.data_dir.join("extensions")), &config.auth.master_key)?,
            // The control database is copied into backups: it may write into --backup-dir too.
            None => crate::auth::Store::open_keyed(&control.join("control.duckdb"), config.backup_dir.as_slice(), &config.auth.master_key)?,
        };
        if let Some(dir) = &config.backup_dir {
            std::fs::create_dir_all(dir).with_context(|| format!("creating the backup directory {}", dir.display()))?;
        }
        let backup_status = crate::backup::BackupStatus::new(&config);
        migrate_to_spaces(&config.data_dir, &store)?;
        let mut auth = crate::auth::Auth::new(config.auth.clone(), store)?;
        // A key rotation that stopped half way is finished (or undone) before the keys load.
        crate::governance::signing::finish_pending(&control, &auth.store)?;
        let mut ledger = crate::governance::ledger::Ledger::open(&control)?;
        let fallback = ledger.origin().to_string();
        ledger.set_origin(crate::governance::tlog::resolve_origin(&auth.store, config.log_origin.as_deref(), config.auth.public_url.as_deref(), &fallback)?);
        ledger.set_previous(crate::governance::signing::previous(&auth.store)?);
        // The receipt log covers every receipt, including those written before it existed.
        let covered = crate::governance::tlog::catch_up(&auth.store)?;
        if covered > 0 {
            tracing::info!("the receipt log now covers {}", alephgrid_core::words::counted(covered as u64, "earlier receipt"));
        }
        // Cover receipts written before post-quantum signatures existed (EA.14.7).
        if let Some(r) = ledger.anchor_history(&auth.store)? {
            tracing::info!("receipt history up to entry {} is now covered by an ML-DSA signature (entry {})", r.seq.saturating_sub(1), r.seq);
        }
        auth.ledger = Some(ledger);
        auth.wid = Some(crate::governance::broker::Wid::open(&control)?);
        auth.tickets = Some(crate::auth::tickets::Tickets::open(&control)?);
        if config.auth.mode == crate::auth::AuthMode::Local && !config.auth.trust_loopback {
            auth.local = Some(crate::auth::local::LocalAuth::new(&control)?);
        }
        Ok(Arc::new(AppState {
            config,
            verify_limiter: Default::default(),
            lake_tests: Default::default(),
            uploads: open_uploads(),
            settling: Default::default(),
            controller,
            auth,
            spaces: Mutex::new(()),
            keeping: Mutex::new(()),
            quota: crate::quota::Counters::default(),
            next_session: AtomicU64::new(1),
            _dir_lock: dir_lock,
            shutting_down: AtomicBool::new(false),
            backup_running: Mutex::new(()),
            last_backup: Mutex::new(None),
            backup_status: Mutex::new(backup_status),
            sessions: Mutex::new(HashMap::new()),
            downloads: Arc::new(Downloads::default()),
            assistant: Default::default(),
            python,
            python_problem,
            metrics,
            started_at_ms: alephgrid_core::storage::now_ms(),
        }))
    }

    pub fn next_session_id(&self) -> u64 {
        self.next_session.fetch_add(1, Ordering::Relaxed)
    }

    pub fn workbook_dir(&self, id: &str) -> PathBuf {
        self.config.data_dir.join(id)
    }

    fn trash_dir(&self) -> PathBuf {
        self.config.data_dir.join(TRASH)
    }

    /// Register a staged upload.
    pub fn add_upload(&self, upload: Upload) -> String {
        self.expire_uploads();
        let id = new_id();
        self.uploads.lock().unwrap().insert(id.clone(), upload);
        id
    }

    /// Drop uploads nobody claimed within [`UPLOAD_TTL`]: on a timer, and before an upload is
    /// refused for want of room. One that a job is reading stays.
    pub fn expire_uploads(&self) {
        let old = |u: &Upload| u.touched.elapsed() >= UPLOAD_TTL && Arc::strong_count(&u.files) == 1;
        let expired: Vec<Upload> = {
            let mut uploads = self.uploads.lock().unwrap();
            let ids: Vec<String> = uploads.iter().filter(|(_, u)| old(u)).map(|(id, _)| id.clone()).collect();
            ids.iter().filter_map(|id| uploads.remove(id)).collect()
        };
        // Their files are removed here, outside the lock.
        drop(expired);
    }

    /// Refuse adding data to a workbook at its size limit (SEC.11).
    pub fn check_workbook_size(&self, id: &str) -> Result<()> {
        let Some(limit) = self.config.max_workbook_bytes else { return Ok(()) };
        let size = database_bytes(&self.workbook_dir(id));
        if size >= limit {
            bail!(alephgrid_core::limits::TooLarge(format!(
                "this workbook holds {} MiB, its limit is {} MiB; delete tables or rows first, or ask an admin to raise the limit",
                size >> 20,
                limit >> 20
            )));
        }
        Ok(())
    }

    /// Refuse a compressed table whose expanded size does not fit in the space's storage or
    /// under the workbook size limit. A file sent as it is was charged for as it arrived; a
    /// compressed one was charged for its small form only. Reads the file, up to what fits.
    pub fn check_expanded(&self, id: &str, space: &str, path: &Path) -> Result<()> {
        let quota = self.limits(space)?.storage_bytes;
        let used = quota.map(|_| self.storage_used(space)).transpose()?.unwrap_or(0);
        let size = database_bytes(&self.workbook_dir(id));
        let in_space = quota.map(|q| q.saturating_sub(used));
        let in_workbook = self.config.max_workbook_bytes.map(|m| m.saturating_sub(size));
        let Some(room) = in_space.into_iter().chain(in_workbook).min() else { return Ok(()) };
        let Some(bytes) = alephgrid_core::import::expanded_size(path, room)?.filter(|b| *b > room) else { return Ok(()) };
        if in_space.is_some_and(|r| bytes > r) {
            crate::quota::check_storage(used, bytes, quota)?;
        }
        bail!(alephgrid_core::limits::TooLarge(format!(
            "this file expands to more than the {} MiB this workbook has left; import a smaller part, or ask an admin to raise the limit",
            room >> 20
        )))
    }

    /// A staged upload of `workbook`, marked as used now.
    pub fn upload(&self, workbook: &str, id: &str) -> Result<Upload> {
        let mut uploads = self.uploads.lock().unwrap();
        match uploads.get_mut(id) {
            Some(u) if u.workbook == workbook && u.path.exists() => {
                u.touched = std::time::Instant::now();
                Ok(u.clone())
            }
            _ => bail!("this upload has expired or was already imported; choose the file again"),
        }
    }

    pub fn remove_upload(&self, id: &str) {
        let removed = self.uploads.lock().unwrap().remove(id);
        drop(removed);
    }

    /// A fresh private directory for one request under `.uploads/<workbook>` or
    /// `.exports/<workbook>`: the only places that workbook's database may read or write
    /// files (see [`allowed_dirs`]).
    pub fn scratch_dir(&self, kind: &str, workbook: &str) -> Result<PathBuf> {
        let dir = self.workbook_scratch(kind, workbook).join(new_id());
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn workbook_scratch(&self, kind: &str, workbook: &str) -> PathBuf {
        self.config.data_dir.join(kind).join(workbook)
    }

    /// Stage a file named on the command line (`alephgrid file.csv`) the way an upload is
    /// staged: the server, not the engine, reads it, into a fresh directory under the
    /// workbook's upload directory, the only place its engine may read files. The engine then
    /// imports it from there; external access stays off. Returns the staged file and its
    /// directory (remove the directory once the import is done).
    pub fn stage_local_file(&self, workbook: &str, file: &Path) -> Result<(PathBuf, PathBuf)> {
        stage_file(&self.scratch_dir(UPLOADS, workbook)?, file)
    }


    // ------------------------------------------------------------- workbooks

    /// The live workbooks, without the kept copies.
    pub fn list(&self) -> Result<Vec<WorkbookListing>> {
        let mut all = self.list_all()?;
        all.retain(|w| w.meta.kept.is_none());
        Ok(all)
    }

    /// [`AppState::list`] with the kept copies: for backups and sizes.
    pub fn list_all(&self) -> Result<Vec<WorkbookListing>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.config.data_dir)? {
            let dir = entry?.path();
            if is_hidden(&dir) {
                continue;
            }
            let Ok(mut meta) = read_meta(&dir) else { continue };
            if let Some(h) = self.controller.handle(&meta.id) {
                meta = h.meta.lock().unwrap().clone();
            }
            let compute = self.controller.compute_state(&meta.id);
            out.push(WorkbookListing { size_bytes: dir_size(&dir), meta, role: None, compute });
        }
        out.sort_by_key(|w| std::cmp::Reverse(w.meta.opened_at.max(w.meta.created_at)));
        Ok(out)
    }

    /// Create a workbook in `space` (the caller checked the principal may).
    pub fn create(&self, name: &str, space: &str) -> Result<Lease> {
        if self.auth.store.space(space)?.is_none() {
            bail!(crate::auth::not_found("space not found"));
        }
        self.check_new_workbook(space, 0)?;
        // A new workbook opens at once: refuse before making it rather than leave it closed.
        let limits = self.limits(space)?;
        self.controller.check_admission(&Admission {
            space: space.to_string(),
            open_workbooks: limits.open_workbooks,
            compute_memory_bytes: limits.compute_memory_bytes,
            profile: crate::runtime::ComputeProfile::standard(),
            note: None,
            python_off: None,
        })?;
        let id = new_id();
        let dir = self.workbook_dir(&id);
        std::fs::create_dir_all(&dir)?;
        let t = now();
        let meta = WorkbookMeta {
            id: id.clone(),
            name: name.trim().to_string(),
            created_at: t,
            space: space.to_string(),
            legacy_workspace: None,
            starred: false,
            opened_at: t,
            updated_at: t,
            summary: Summary::default(),
            deleted_at: None,
            runtime_spec: None,
            profile: None,
            kept: None,
        };
        write_meta(&dir, &meta)?;
        self.place_local(&id);
        self.get(&id)
    }

    /// Record that a workbook lives on this node, so the other nodes of a cluster that share
    /// the control database send its requests here (checklist 11.03).
    pub fn place_local(&self, id: &str) {
        if let (Some(c), Some(_)) = (&self.config.cluster, &self.config.control_db) {
            if let Err(e) = self.auth.store.place(id, &c.node) {
                tracing::warn!("cluster: could not record workbook {id} on this node: {e:#}");
            }
        }
    }

    /// Forget that a workbook lives here (it was purged).
    pub fn unplace_local(&self, id: &str) {
        if let (Some(c), Some(_)) = (&self.config.cluster, &self.config.control_db) {
            let _ = self.auth.store.unplace(id, &c.node);
        }
    }

    /// The live handle of a workbook, starting an allocation for it if needed.
    pub fn get(&self, id: &str) -> Result<Lease> {
        self.get_with(id, &operation_id("open"))
    }

    /// [`AppState::get`] under a caller-chosen operation id.
    pub fn get_with(&self, id: &str, operation: &str) -> Result<Lease> {
        self.check_workbook(id)?;
        let admit = || self.admission(id, None).map_err(|e| RuntimeFailure::new(FailureKind::StartupFailed, format!("{e:#}")));
        Ok(self.controller.ensure(id, operation, &admit)?)
    }

    fn check_workbook(&self, id: &str) -> Result<()> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            bail!("the server is shutting down");
        }
        if !self.workbook_dir(id).join(META_FILE).exists() {
            bail!("workbook {id} not found");
        }
        Ok(())
    }

    /// What a start of `id` is admitted under (7.13): its space's compute quotas and its
    /// profile (`profile`, or the one it keeps), if the server still defines it and the
    /// space is still granted it; otherwise `standard`, with a note saying why.
    pub fn admission(&self, id: &str, profile: Option<&str>) -> Result<Admission> {
        let meta = read_meta(&self.workbook_dir(id))?;
        let limits = self.limits(&meta.space)?;
        let wanted = profile.map(str::to_string).or(meta.profile).unwrap_or_else(|| STANDARD.to_string());
        let (profile, note) = self.entitled_profile(&meta.space, &wanted)?;
        let python_off = self.python_off(&meta.space)?;
        Ok(Admission { space: meta.space, open_workbooks: limits.open_workbooks, compute_memory_bytes: limits.compute_memory_bytes, profile, note, python_off })
    }

    /// Why Python functions may not run for workbooks of `space`, if so.
    pub fn python_off(&self, space: &str) -> Result<Option<String>> {
        if let Some(problem) = &self.python_problem {
            return Ok(Some(problem.clone()));
        }
        Ok(match self.auth.store.space(space)? {
            Some(s) if !s.python => Some("Python functions are turned off for this space".to_string()),
            _ => None,
        })
    }

    /// A space's Python setting changed: apply it to its open workbooks at once (running
    /// work stops and its results are not stored, 8.10).
    pub fn python_policy_changed(&self, space: &str) {
        let off = self.python_off(space).unwrap_or_else(|e| Some(format!("{e:#}")));
        for id in self.controller.live() {
            if self.workbook_space(&id).ok().as_deref() != Some(space) {
                continue;
            }
            if let Some(h) = self.controller.handle(&id) {
                if off.is_some() {
                    h.cancel_functions();
                }
                let runtime = self.controller.function_runtime.clone();
                let off = off.clone();
                if let Err(e) = h.with_engine(move |wb| wb.set_function_runtime(runtime, off)) {
                    tracing::warn!(workbook = id.as_str(), "applying the Python setting: {e:#}");
                }
                let _ = h.events.send(crate::ws::Event::SheetChanged { sheet: None, origin: 0, revision: 0 });
                h.compute_functions_later();
            }
        }
    }

    fn entitled_profile(&self, space: &str, wanted: &str) -> Result<(ComputeProfile, Option<String>)> {
        if wanted == STANDARD {
            return Ok((ComputeProfile::standard(), None));
        }
        Ok(match self.controller.policy.profile(wanted) {
            None => (ComputeProfile::standard(), Some(format!("the {wanted} profile is no longer offered by this server; it runs with standard"))),
            Some(_) if !self.auth.store.space_profiles(space)?.iter().any(|p| p == wanted) => {
                (ComputeProfile::standard(), Some(format!("the {wanted} profile is no longer granted to this space; it runs with standard")))
            }
            Some(p) => (p.clone(), None),
        })
    }

    /// Run `id` with `profile` from now on (7.15): a controlled restart if it is open, else
    /// recorded and opened. The caller checked the principal may choose it.
    pub fn restart(&self, id: &str, operation: &str, profile: Option<&str>) -> Result<Lease> {
        self.check_workbook(id)?;
        let previous = self.admission(id, None)?;
        let wanted = profile.map(str::to_string).unwrap_or_else(|| previous.profile.id.clone());
        let adm = self.admission(id, Some(&wanted))?;
        if adm.profile.id != wanted {
            return Err(crate::auth::refused(adm.note.clone().unwrap_or_else(|| format!("the {wanted} profile is not available"))));
        }
        Ok(self.controller.restart(id, operation, adm, previous)?)
    }

    /// Change metadata without opening the workbook's database.
    pub(crate) fn edit_meta(&self, id: &str, f: impl FnOnce(&mut WorkbookMeta) -> Result<()>) -> Result<WorkbookMeta> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        if let Some(h) = self.controller.handle(id) {
            let mut meta = h.meta.lock().unwrap();
            f(&mut meta)?;
            write_meta(&h.dir, &meta)?;
            return Ok(meta.clone());
        }
        let dir = self.workbook_dir(id);
        let mut meta = read_meta(&dir)?;
        f(&mut meta)?;
        write_meta(&dir, &meta)?;
        Ok(meta)
    }

    /// Apply a partial update (name, space, starred); the caller checked the principal may.
    pub fn update(&self, id: &str, patch: WorkbookPatch) -> Result<WorkbookMeta> {
        let _guard = self.spaces.lock().unwrap();
        if let Some(space) = &patch.space {
            if self.auth.store.space(space)?.is_none() {
                bail!(crate::auth::not_found("space not found"));
            }
            if self.workbook_space(id)? != *space {
                self.check_new_workbook(space, dir_size(&self.workbook_dir(id)))?;
            }
        }
        let moved = patch.space.is_some();
        let out = self.edit_meta(id, |meta| {
            if let Some(name) = patch.name {
                let name = name.trim();
                if name.is_empty() {
                    bail!("name cannot be empty");
                }
                meta.name = name.to_string();
            }
            if let Some(space) = patch.space {
                meta.space = space;
            }
            if let Some(starred) = patch.starred {
                meta.starred = starred;
            }
            Ok(())
        });
        if moved {
            // Connections to it now answer to the roles of its new space, and its compute
            // counts against that space's quotas.
            if let Ok(meta) = &out {
                self.controller.moved(id, &meta.space);
                self.move_versions(id, &meta.space);
            }
            self.auth.bump();
        }
        out
    }

    /// Copy workbook `id`'s database (open as `handle`) to `target` from one snapshot and
    /// return its revision. The database may only write its own scratch directories (4.07):
    /// copy there, then move the file to `target` (copied when `target` is on another file
    /// system, such as a `--backup-dir` volume). `of` says for whom; see [`COPY_TIME`].
    pub(crate) fn snapshot_to(&self, handle: &WorkbookHandle, id: &str, target: &Path, of: ReadFor) -> Result<u64> {
        let scratch = self.scratch_dir(EXPORTS, id)?;
        let staged = scratch.join(DB_FILE);
        let of = of.within(COPY_TIME.saturating_add(self.config.job_timeout));
        let copied = handle.read_blocking(of, |r| r.backup_to(&staged)).and_then(|rev| {
            if std::fs::rename(&staged, target).is_err() {
                alephgrid_core::storage::copy_durably(&staged, target)?;
            }
            Ok(rev)
        });
        let _ = std::fs::remove_dir_all(&scratch);
        copied
    }

    /// Copy a workbook (tables, formulas, sheets and history) into a new one, from one
    /// snapshot while the source keeps working.
    pub fn duplicate(&self, id: &str) -> Result<WorkbookMeta> {
        let space = self.get(id)?.meta.lock().unwrap().space.clone();
        self.check_new_workbook(&space, dir_size(&self.workbook_dir(id)))?;
        self.copy_of(id, |src, _| WorkbookMeta { name: format!("Copy of {}", src.name), kept: None, ..src })
    }

    /// A new workbook with everything `id` holds now; `named` turns its data into the copy's.
    /// The caller checked the limits.
    pub(crate) fn copy_of(&self, id: &str, named: impl FnOnce(WorkbookMeta, u64) -> WorkbookMeta) -> Result<WorkbookMeta> {
        let src = self.get(id)?;
        let src_meta = src.meta.lock().unwrap().clone();
        let new = new_id();
        let dir = self.workbook_dir(&new);
        std::fs::create_dir_all(&dir)?;
        let copied = (|| -> Result<u64> {
            let target = dir.join(DB_FILE);
            let revision = self.snapshot_to(&src, id, &target, ReadFor::person(self).long())?;
            // The copy is a new workbook: bind it to its own id.
            Workbook::open_locked(&target, &alephgrid_core::storage::Lockdown::default())?.rebind_identity(&new)?;
            Ok(revision)
        })();
        let revision = match copied {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let (t, changed) = (now(), src_meta.updated_at);
        let meta = WorkbookMeta { id: new.clone(), created_at: t, opened_at: t, updated_at: t, starred: false, deleted_at: None, ..named(src_meta, revision) };
        write_meta(&dir, &meta)?;
        crate::preview::copy(&self.workbook_dir(id), changed, &dir, t);
        self.place_local(&new);
        Ok(meta)
    }

    /// Move a workbook to the trash. Connected clients receive `workbook_deleted`.
    pub fn delete(&self, id: &str) -> Result<()> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        let dir = self.workbook_dir(id);
        if !dir.join(META_FILE).exists() {
            bail!("workbook {id} not found");
        }
        if !self.controller.block(id) {
            bail!("workbook {id} is already being deleted");
        }
        let result = self
            .controller
            .stop(id, &operation_id("delete"), StopReason::Deleted)
            .and_then(|_| self.move_to_trash(id, &dir));
        self.controller.unblock(id);
        result
    }

    /// Close a workbook and move its directory (live or in the trash) out of this server's
    /// data directory into `to/<id>` (moving an organization to another realm, EA.8.3).
    /// Returns whether it was in the trash.
    pub fn move_workbook_out(&self, id: &str, to: &Path) -> Result<bool> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        let (dir, trashed) = if self.workbook_dir(id).join(META_FILE).exists() { (self.workbook_dir(id), false) } else { (self.trash_dir().join(id), true) };
        if !dir.join(META_FILE).exists() {
            bail!("workbook {id} not found");
        }
        if !self.controller.block(id) {
            bail!("workbook {id} is busy being deleted or moved");
        }
        let result = (|| -> Result<()> {
            if !trashed {
                self.controller.stop(id, &operation_id("move"), StopReason::Deleted)?;
            }
            std::fs::create_dir_all(to)?;
            std::fs::rename(&dir, to.join(id)).with_context(|| format!("moving workbook {id}"))?;
            crate::kept::carry_out(self, id, &to.join(id))
        })();
        self.controller.unblock(id);
        self.unplace_local(id);
        result.map(|_| trashed)
    }

    /// Take in a workbook directory moved from another realm (see
    /// [`AppState::move_workbook_out`]).
    pub fn adopt_workbook(&self, from: &Path, id: &str, trashed: bool) -> Result<()> {
        let target = if trashed { self.trash_dir().join(id) } else { self.workbook_dir(id) };
        if target.exists() {
            bail!("a workbook with id {id} already exists here");
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(from, &target).with_context(|| format!("adopting workbook {id}"))?;
        self.place_local(id);
        crate::kept::carry_in(self, &target)
    }

    fn move_to_trash(&self, id: &str, dir: &Path) -> Result<()> {
        let trash = self.trash_dir();
        std::fs::create_dir_all(&trash)?;
        let target = trash.join(id);
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        let mut meta = read_meta(dir)?;
        meta.deleted_at = Some(now());
        write_meta(dir, &meta)?;
        std::fs::rename(dir, &target).with_context(|| format!("moving workbook {id} to the trash"))?;
        Ok(())
    }

    pub fn trash(&self) -> Result<Vec<WorkbookListing>> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.trash_dir()) else { return Ok(out) };
        for entry in entries {
            let dir = entry?.path();
            let Ok(meta) = read_meta(&dir) else { continue };
            out.push(WorkbookListing { size_bytes: dir_size(&dir), meta, role: None, compute: crate::runtime::ComputeState::Sleeping });
        }
        out.sort_by_key(|w| std::cmp::Reverse(w.meta.deleted_at));
        Ok(out)
    }

    /// Move a workbook back out of the trash.
    pub fn restore(&self, id: &str) -> Result<WorkbookMeta> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        let from = self.trash_dir().join(id);
        let to = self.workbook_dir(id);
        if !from.join(META_FILE).exists() {
            bail!("workbook {id} is not in the trash");
        }
        if to.exists() {
            bail!("a workbook with id {id} already exists");
        }
        let mut meta = read_meta(&from)?;
        if self.auth.store.space(&meta.space)?.is_none() {
            bail!("the space of workbook {id} no longer exists");
        }
        let limit = self.limits(&meta.space)?.workbooks;
        let count = self.list()?.into_iter().filter(|w| w.meta.space == meta.space).count() as u64;
        crate::quota::check_workbooks(count, limit)?;
        meta.deleted_at = None;
        write_meta(&from, &meta)?;
        std::fs::rename(&from, &to)?;
        self.place_local(id);
        Ok(meta)
    }

    /// Permanently remove one trashed workbook, or the whole trash with `None`.
    pub fn purge(&self, id: Option<&str>) -> Result<()> {
        match id {
            Some(id) => {
                if !valid_id(id) {
                    bail!("invalid workbook id");
                }
                let dir = self.trash_dir().join(id);
                if !dir.exists() {
                    bail!("workbook {id} is not in the trash");
                }
                std::fs::remove_dir_all(dir)?;
                self.unplace_local(id);
                self.forget_versions_of(id);
            }
            None => {
                if self.trash_dir().exists() {
                    let mut gone = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(self.trash_dir()) {
                        for e in entries.flatten() {
                            let id = e.file_name().to_string_lossy().to_string();
                            self.unplace_local(&id);
                            gone.push(id);
                        }
                    }
                    std::fs::remove_dir_all(self.trash_dir())?;
                    for id in gone {
                        self.forget_versions_of(&id);
                    }
                }
            }
        }
        Ok(())
    }

    /// Refuse new requests from now on (shutdown has begun).
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    /// Stop every allocation: drain, checkpoint, close, release locks (shutdown).
    pub fn checkpoint_all(&self) {
        self.begin_shutdown();
        self.controller.shutdown();
        self.auth.close_audit();
    }

    // ---------------------------------------------------------------- spaces

    /// The name of a workbook (live, closed or in the trash), if it exists.
    pub fn workbook_name(&self, id: &str) -> Option<String> {
        if !valid_id(id) {
            return None;
        }
        if let Some(h) = self.controller.handle(id) {
            return Some(h.meta.lock().unwrap().name.clone());
        }
        let dir = self.workbook_dir(id);
        let meta = if dir.join(META_FILE).exists() { read_meta(&dir) } else { read_meta(&self.trash_dir().join(id)) };
        meta.ok().map(|m| m.name)
    }

    /// Whether the workbook is in the trash or deleted (on this node, unless other nodes hold
    /// workbooks too).
    pub fn workbook_is_gone(&self, id: &str) -> bool {
        if !valid_id(id) || self.workbook_dir(id).join(META_FILE).exists() {
            return false;
        }
        self.trash_dir().join(id).exists() || self.config.cluster.is_none()
    }

    /// The space a workbook (live, closed or in the trash) belongs to.
    pub fn workbook_space(&self, id: &str) -> Result<String> {
        if !valid_id(id) {
            bail!("invalid workbook id");
        }
        // A version is where its workbook is now.
        if let Some(of) = self.kept(id).and_then(|k| k.version_of).filter(|of| of != id && valid_id(of)) {
            return self.workbook_space(&of);
        }
        if let Some(h) = self.controller.handle(id) {
            return Ok(h.meta.lock().unwrap().space.clone());
        }
        let dir = self.workbook_dir(id);
        let meta = if dir.join(META_FILE).exists() { read_meta(&dir) } else { read_meta(&self.trash_dir().join(id)) };
        meta.map(|m| m.space).map_err(|_| anyhow!("workbook {id} not found"))
    }

    /// Whether the workbook exists and is not in the trash.
    pub fn workbook_is_here(&self, id: &str) -> bool {
        valid_id(id) && self.workbook_dir(id).join(META_FILE).exists()
    }

    /// The space of a workbook, if `p` may do `cap` there. A workbook in a space `p` cannot
    /// see is "not found", like one that does not exist.
    pub fn require_workbook(&self, p: &crate::auth::Principal, id: &str, cap: crate::auth::Cap) -> Result<(crate::auth::Space, crate::auth::SpaceRole)> {
        let missing = || crate::auth::not_found(format!("workbook {id} not found"));
        let space = self.workbook_space(id).map_err(|_| missing())?;
        if let Some(kept) = self.kept(id) {
            // A saved copy is only read, by whom it is for.
            let (space, role) = self.auth.require_space(p, &space, crate::auth::Cap::View).map_err(|_| missing())?;
            let role = self.role_in_kept(p, &kept, role, cap)?;
            return Ok((space, role));
        }
        match self.auth.require_space(p, &space, cap) {
            Err(e) if matches!(e.downcast_ref::<crate::auth::Denied>(), Some(crate::auth::Denied::NotFound(_))) => Err(missing()),
            other => other,
        }
    }

    /// Create a space in `org`; `owner` (a user id) becomes its owner.
    pub fn create_space(&self, org: &str, name: &str, owner: Option<&str>) -> Result<crate::auth::Space> {
        let name = name.trim();
        if name.is_empty() {
            bail!("name cannot be empty");
        }
        if self.auth.store.org(org)?.is_none() {
            bail!(crate::auth::not_found("organization not found"));
        }
        let space = self.auth.store.txn(|c| {
            let s = crate::auth::Store::create_space(c, &crate::auth::random_id(), org, name)?;
            if let Some(u) = owner {
                crate::auth::Store::set_space_member(c, &s.id, crate::auth::MemberKind::User, u, crate::auth::SpaceRole::Owner)?;
            }
            Ok(s)
        })?;
        self.auth.bump();
        Ok(space)
    }

    /// Delete an empty space. Refused while it holds workbooks, in the trash included.
    pub fn delete_space(&self, id: &str) -> Result<()> {
        let _guard = self.spaces.lock().unwrap();
        let live = self.list()?.into_iter().filter(|w| w.meta.space == id).count();
        let trashed = self.trash()?.into_iter().filter(|w| w.meta.space == id).count();
        if live + trashed > 0 {
            return Err(crate::auth::bad_request(format!(
                "this space still holds {} and {trashed} in the trash; move or delete them first",
                alephgrid_core::words::counted(live as u64, "workbook")
            )));
        }
        // Their own templates that people saved from its workbooks go with it.
        self.forget_templates_of(id)?;
        self.auth.store.delete_space(id)?;
        self.auth.bump();
        Ok(())
    }
}

/// Make every workbook belong to a space (7.01). Run at every start; does nothing once done.
///
/// * The first start creates the default organization and its `General` space.
/// * Each workspace of `workspaces.json` becomes a space of the default organization with
///   the same id, so workbooks keep their grouping.
/// * A workbook (live or trashed) without a known space joins its former workspace's space,
///   or `General`.
/// * `workspaces.json` is then renamed into `.control/`, so the migration is not repeated
///   and the original stays for inspection.
///
/// Every step can be repeated, so a crash midway is finished by the next start.
pub fn migrate_to_spaces(data_dir: &Path, store: &crate::auth::Store) -> Result<()> {
    use crate::auth::Store;
    let org = match store.setting("default_org")? {
        Some(o) => o,
        None => store.txn(|c| {
            let o = Store::create_org(c, &crate::auth::random_id(), "Default organization")?;
            Store::set_setting(c, "default_org", &o.id)?;
            Ok(o.id)
        })?,
    };
    let legacy_path = data_dir.join("workspaces.json");
    // A list of workspace names: anything large is not one (SEC.14).
    if std::fs::metadata(&legacy_path).is_ok_and(|m| m.len() > 1 << 20) {
        bail!("workspaces.json is larger than 1 MiB; it is not a workspace list");
    }
    let legacy: Vec<LegacyWorkspace> = match std::fs::read(&legacy_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("reading workspaces.json")?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let unique = |c: &duckdb::Connection, base: &str| -> Result<String> {
        for n in 1.. {
            let name = if n == 1 { base.to_string() } else { format!("{base} ({n})") };
            let taken: i64 = c.query_row("SELECT count(*) FROM spaces WHERE org_id = ? AND lower(name) = lower(?)", duckdb::params![org, name], |r| r.get(0))?;
            if taken == 0 {
                return Ok(name);
            }
        }
        unreachable!()
    };
    store.txn(|c| {
        for w in &legacy {
            if valid_id(&w.id) && Store::space_in(c, &w.id)?.is_none() {
                let name = unique(c, if w.name.trim().is_empty() { "Workspace" } else { w.name.trim() })?;
                Store::create_space(c, &w.id, &org, &name)?;
            }
        }
        Ok(())
    })?;
    let general = match store.setting("default_space")?.filter(|s| store.space(s).ok().flatten().is_some()) {
        Some(s) => s,
        None => store.txn(|c| {
            let name = unique(c, "General")?;
            let s = Store::create_space(c, &crate::auth::random_id(), &org, &name)?;
            Store::set_setting(c, "default_space", &s.id)?;
            Ok(s.id)
        })?,
    };
    let mut moved = 0;
    for parent in [data_dir.to_path_buf(), data_dir.join(TRASH)] {
        let Ok(entries) = std::fs::read_dir(&parent) else { continue };
        for e in entries {
            let dir = e?.path();
            if (is_hidden(&dir) && parent == data_dir) || !dir.join(META_FILE).exists() {
                continue;
            }
            // A workbook whose workbook.json does not match its directory stays unplaced (and
            // unopenable) rather than stopping the server (SEC.02).
            let Ok(mut meta) = read_meta(&dir) else {
                tracing::warn!("skipping {}: its workbook.json does not name it", dir.display());
                continue;
            };
            if !meta.space.is_empty() && store.space(&meta.space)?.is_some() {
                continue;
            }
            let from = meta.legacy_workspace.take().filter(|w| store.space(w).ok().flatten().is_some());
            meta.space = from.unwrap_or_else(|| general.clone());
            write_meta(&dir, &meta)?;
            moved += 1;
        }
    }
    if legacy_path.exists() {
        std::fs::rename(&legacy_path, data_dir.join(".control").join("workspaces.json.migrated"))?;
        alephgrid_core::storage::sync_dir(data_dir);
        tracing::info!(target: "alephgrid", "migrated {} to spaces", alephgrid_core::words::counted(legacy.len() as u64, "workspace"));
    }
    if moved > 0 {
        tracing::info!(target: "alephgrid", "placed {} into spaces", alephgrid_core::words::counted(moved as u64, "workbook"));
    }
    Ok(())
}

/// Background work: close idle workbooks, drop unused view materializations. Runs until
/// the returned task is aborted.
pub fn start_janitor(state: &Shared) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    let tick = (state.config.idle_timeout.min(state.config.view_ttl) / 4).clamp(Duration::from_millis(50), Duration::from_secs(30));
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            if state.shutting_down.load(Ordering::SeqCst) {
                break;
            }
            let s = state.clone();
            let ttl = s.config.view_ttl.as_millis() as u64;
            let _ = tokio::task::spawn_blocking(move || {
                let evicted = s.controller.evict_idle();
                if !evicted.is_empty() {
                    tracing::info!("closed {}", alephgrid_core::words::counted(evicted.len() as u64, "idle workbook"));
                }
                s.controller.expire_views(ttl);
                s.controller.disk_reserve.ensure();
                s.controller.refresh_sheet_estimates();
                s.downloads.expire(DOWNLOAD_TTL);
                s.expire_uploads();
            })
            .await;
        }
    })
}

fn open_uploads() -> Mutex<HashMap<String, Upload>> {
    Mutex::new(HashMap::new())
}

#[derive(Debug, Default, Deserialize, TS)]
#[ts(optional_fields)]
pub struct WorkbookPatch {
    pub name: Option<String>,
    /// Move the workbook into this space.
    pub space: Option<String>,
    pub starred: Option<bool>,
}

pub fn read_meta(dir: &Path) -> Result<WorkbookMeta> {
    let id = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let bytes = std::fs::read(dir.join(META_FILE)).with_context(|| format!("workbook {id} not found"))?;
    let meta: WorkbookMeta = serde_json::from_slice(&bytes)?;
    // The id is the workbook's filesystem key: it must be the directory's own name (SEC.02).
    if !valid_id(&meta.id) || meta.id != id {
        bail!("workbook {id}'s workbook.json names a different workbook ({:?})", meta.id);
    }
    Ok(meta)
}

pub fn write_meta(dir: &Path, meta: &WorkbookMeta) -> Result<()> {
    crate::runtime::write_durably(&dir.join(META_FILE), &serde_json::to_vec_pretty(meta)?)
}

#[cfg(test)]
mod staging_tests {
    #[test]
    fn issue_335_a_new_id_is_not_a_device() {
        for id in ["con", "NUL", "com1", "lpt9"] {
            assert!(!super::valid_new_id(id), "{id}");
            assert_eq!(super::valid_id(id), cfg!(not(windows)), "{id}: one that is there stays usable where it was made");
        }
        for id in ["9f86d081884c7d65", "abc123", "console", "com0", "a_b-c"] {
            assert!(super::valid_new_id(id) && super::valid_id(id), "{id}");
        }
        for id in ["", "..", "a/b", "a.b", "con.csv", &"a".repeat(65)] {
            assert!(!super::valid_new_id(id) && !super::valid_id(id), "{id}");
        }
    }

    #[test]
    fn a_file_from_the_command_line_is_staged_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("orders.csv");
        std::fs::write(&src, "a,b\n1,2\n").unwrap();
        let scratch = dir.path().join(".uploads").join("wb").join("x");
        std::fs::create_dir_all(&scratch).unwrap();
        let (staged, d) = super::stage_file(&scratch, &src).unwrap();
        assert_eq!(staged, scratch.join("orders.csv"));
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "a,b\n1,2\n");
        std::fs::remove_dir_all(&d).unwrap();
        assert!(src.exists(), "removing the staged copy leaves the original");
        std::fs::create_dir_all(&scratch).unwrap();
        assert!(super::stage_file(&scratch, dir.path()).is_err(), "a directory is not a file");
    }
}
