//! Formulas over Tables, worked out after the change that made them out of date
//! (`alephgrid_core::recalc`). One task per open workbook: it reads every waiting result in
//! one background job beside the writer, stores them in a short write, and tells the
//! sessions. When a later change asks for all of them again, the running read is stopped.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use alephgrid_core::recalc::{StoredCells, READ_WITHIN_CHANGE};
use alephgrid_core::{Reader, Workbook};
use tokio::sync::watch;

use crate::sched::{Class, JobError};
use crate::state::{Job, ReadFor, WorkbookHandle, Work};
use crate::ws::Event;

/// How long one round may read before its cells say that it took too long.
const LIMIT: Duration = Duration::from_secs(600);
/// Changes made in quick succession are answered together.
const PAUSE: Duration = Duration::from_millis(30);

/// The cells that wait, with the revision each has waited since.
type Tickets = Vec<(u32, u64)>;

fn job(class: Class) -> Job {
    static N: AtomicU64 = AtomicU64::new(1 << 40);
    Job { key: (0, N.fetch_add(1, Ordering::Relaxed)), class, deadline: Instant::now() + LIMIT }
}

/// Background work: until this is dropped, by a panic too, the workbook is not idle.
struct Busy(Arc<WorkbookHandle>);

impl Busy {
    fn new(h: &Arc<WorkbookHandle>) -> Busy {
        h.keep_open(true);
        Busy(h.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.keep_open(false);
    }
}

/// The one replacement of grids a workbook has queued. The next can be queued once this is
/// dropped: with its job, whether that ran, failed or was refused.
struct Replacing(Arc<WorkbookHandle>);

impl Drop for Replacing {
    fn drop(&mut self) {
        self.0.replacing.store(false, Ordering::SeqCst);
    }
}

impl WorkbookHandle {
    /// From now on changes put off results that take a long read, and a task works them out.
    /// Without an async runtime (a command-line tool) changes keep doing it themselves.
    pub fn calculate_in_background(self: &Arc<Self>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let waiting = self.waiting.subscribe();
        runtime.spawn(calculate(Arc::downgrade(self), waiting));
        // Also notes what was waiting when the workbook was closed.
        // Results that an older version saved wait too, where it read a filter's date otherwise.
        match self.with_engine(|wb| {
            wb.put_off_results(Some(READ_WITHIN_CHANGE));
            wb.renew_filter_dates()
        }) {
            Ok(true) => {
                let handle = Arc::downgrade(self);
                runtime.spawn(async move {
                    let Some(h) = handle.upgrade() else { return };
                    let _busy = Busy::new(&h);
                    if let Err(e) = h.calculate_pivots().await {
                        tracing::warn!(workbook = h.id.as_str(), "calculating pivot tables after opening: {e:#}");
                    }
                });
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(workbook = self.id.as_str(), "calculating formulas in the background: {e:#}"),
        }
    }

    /// After anything the writer did: who waits now. Called with the engine lock held, so the
    /// events keep the order of the changes.
    pub(crate) fn note_waiting(&self, wb: &Workbook) {
        let now = wb.waiting_tickets();
        self.waiting.send_if_modified(|had| {
            if *had == now {
                return false;
            }
            let (before, waiting) = (had.len(), now.len());
            *had = now;
            if waiting != before {
                let _ = self.events.send(Event::Calculating { waiting, changed: false });
            }
            true
        });
    }

    async fn calculate_pivots(self: &Arc<Self>) -> anyhow::Result<()> {
        self.store(|wb| wb.calculate_pivots()).await?;
        // Someone may have the sheet open already: where its pivots are can have changed.
        let revision = self.run(ReadFor::server().job(), None, None, Work::Read(Box::new(|r: &Reader| r.revision()))).await?;
        let _ = self.events.send(Event::SheetChanged { sheet: None, origin: 0, revision });
        Ok(())
    }

    /// Have the writer replace grids that newer results outdated (see
    /// [`Workbook::replace_grids`]); clients read those Tables again. Every read of such a grid
    /// asks for it, and one job replaces them all, so no more than one is queued.
    pub(crate) fn replace_grids_later(self: &Arc<Self>) {
        if self.replacing.swap(true, Ordering::SeqCst) {
            return;
        }
        let (h, replacing) = (self.clone(), Replacing(self.clone()));
        tokio::spawn(async move {
            let (events, again) = (h.events.clone(), h.clone());
            let replaced = h.store(move |wb| {
                let replaced = wb.replace_grids();
                drop(replacing);
                // A read that found another one while this ran did not ask.
                if replaced.is_ok() && wb.shared().grids_are_outdated() {
                    again.replace_grids_later();
                }
                let (done, tables) = replaced?;
                let revision = wb.revision()?;
                for table in tables {
                    let _ = events.send(Event::TableChanged { table, origin: 0, revision });
                }
                Ok(done)
            }).await;
            if let Err(e) = replaced {
                // The next read of the grid asks again.
                tracing::warn!(workbook = h.id.as_str(), "building the rows of a filtered Table again: {e:#}");
            }
        });
    }

    async fn store(self: &Arc<Self>, f: impl FnOnce(&mut Workbook) -> anyhow::Result<StoredCells> + Send + 'static) -> anyhow::Result<()> {
        let events = self.events.clone();
        let work = Work::Write(Box::new(move |wb: &mut Workbook| {
            let done = f(wb)?;
            if let Some(revision) = done.revision {
                for (table, restructured) in wb.changed_tables(revision).unwrap_or_default() {
                    let _ = events.send(if restructured { Event::TableChanged { table, origin: 0, revision } } else { Event::CellsChanged { table, origin: 0, revision } });
                }
                let _ = events.send(Event::SheetChanged { sheet: None, origin: 0, revision });
            }
            let _ = events.send(Event::Calculating { waiting: done.waiting, changed: done.cells });
            Ok(())
        }));
        self.run(job(Class::Interactive), None, None, work).await
    }
}

async fn calculate(handle: Weak<WorkbookHandle>, mut waiting: watch::Receiver<Tickets>) {
    loop {
        if waiting.borrow_and_update().is_empty() {
            // Ends when the workbook is closed.
            if waiting.changed().await.is_err() {
                return;
            }
            continue;
        }
        tokio::time::sleep(PAUSE).await;
        let asked = waiting.borrow_and_update().clone();
        let Some(h) = handle.upgrade() else { return };
        if h.is_closing() {
            return;
        }
        if asked.is_empty() {
            continue;
        }
        let _busy = Busy::new(&h);
        let (stop, stopped) = watch::channel(false);
        let read = h.run(job(Class::Bulk), Some(stopped), None, Work::Read(Box::new(|r: &Reader| r.waiting_results())));
        tokio::pin!(read);
        let out = loop {
            tokio::select! {
                out = &mut read => break out,
                changed = waiting.changed() => {
                    // Stopped only when most of what it asked for is not wanted any more: under
                    // steady typing the results of other formulas arrive all the same, and the
                    // few left after an undo do not wait for a thousand that are gone.
                    let now: std::collections::HashSet<(u32, u64)> = waiting.borrow_and_update().iter().copied().collect();
                    let wanted = asked.iter().filter(|t| now.contains(t)).count();
                    if changed.is_err() || wanted * 2 < asked.len() {
                        let _ = stop.send(true);
                        break read.await;
                    }
                }
            }
        };
        let done = match out {
            Ok(None) => Ok(()),
            Ok(Some(results)) => h.store(move |wb| wb.store_results(results)).await,
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            let why = e.downcast_ref::<JobError>();
            if h.is_closing() {
                return;
            }
            match why {
                Some(JobError::Cancelled) => {}
                Some(JobError::Overloaded(_)) => tokio::time::sleep(Duration::from_secs(1)).await,
                _ => {
                    // The cells say why, rather than show an old number for good.
                    let why = if why.is_some() { "it took too long".to_string() } else { format!("{e:#}") };
                    tracing::warn!(workbook = h.id.as_str(), "calculating formulas over tables: {why}");
                    if let Err(e) = h.store(move |wb| wb.fail_results(&asked, &why)).await {
                        tracing::warn!(workbook = h.id.as_str(), "storing why formulas have no result: {e:#}");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        }
    }
}
