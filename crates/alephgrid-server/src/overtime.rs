//! Stops reads that a thread makes itself (`WorkbookHandle::read_blocking`) when their time is
//! over or they are cancelled. The thread is inside the statement then and cannot do it. A request
//! has a task of the async runtime for this (`WorkbookHandle::run_queued`); these threads may have
//! no runtime. So one thread of the process watches all of them.
//!
//! It stops a job by its id through the scheduler, which knows whether the job is on its
//! connection ([`Scheduler::interrupt`]). It never holds a connection's own handle.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::sched::{JobError, JobId, Scheduler, LOOK};

/// An interrupt that lands between two statements of a job is lost, so it is sent again this
/// often until the job ends.
pub const AGAIN: Duration = Duration::from_millis(500);

struct Watched {
    sched: Arc<Scheduler>,
    until: Instant,
    cancel: Option<Arc<AtomicBool>>,
    stopped: Option<JobError>,
    /// When to look at it next.
    next: Instant,
}

impl Watched {
    fn look(&mut self, job: JobId, now: Instant) {
        if self.stopped.is_none() {
            if self.cancel.as_ref().is_some_and(|c| c.load(Ordering::SeqCst)) {
                self.stopped = Some(JobError::Cancelled);
            } else if now >= self.until {
                self.stopped = Some(JobError::DeadlineExceeded);
            }
        }
        self.next = match (&self.stopped, &self.cancel) {
            (Some(_), _) => {
                self.sched.interrupt(job);
                now + AGAIN
            }
            (None, Some(_)) => self.until.min(now + LOOK),
            (None, None) => self.until,
        };
    }
}

#[derive(Default)]
struct Reads {
    running: HashMap<JobId, Watched>,
    /// When the thread wakes by itself; `None`: only when it is told.
    wakes: Option<Instant>,
}

#[derive(Default)]
struct Watch {
    reads: Mutex<Reads>,
    told: Condvar,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Reads> {
        self.reads.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run(&self) {
        let mut reads = self.lock();
        loop {
            let now = Instant::now();
            for (job, w) in reads.running.iter_mut().filter(|(_, w)| now >= w.next) {
                w.look(*job, now);
            }
            let wakes = reads.running.values().map(|w| w.next).min();
            reads.wakes = wakes;
            reads = match wakes {
                Some(t) => self.told.wait_timeout(reads, t.saturating_duration_since(now)).unwrap_or_else(|e| e.into_inner()).0,
                None => self.told.wait(reads).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

fn watch() -> &'static Watch {
    static WATCH: OnceLock<&'static Watch> = OnceLock::new();
    WATCH.get_or_init(|| {
        let watch: &'static Watch = Box::leak(Box::new(Watch::default()));
        std::thread::Builder::new().name("overtime".into()).spawn(move || watch.run()).expect("a thread that stops reads in time");
        watch
    })
}

/// A read being watched, until this is dropped.
pub struct Overtime(JobId);

impl Overtime {
    /// Stop `job` at `until`, or soon after `cancel` is set.
    pub fn watch(sched: &Arc<Scheduler>, job: JobId, until: Instant, cancel: Option<Arc<AtomicBool>>) -> Overtime {
        let now = Instant::now();
        let next = if cancel.is_some() { until.min(now + LOOK) } else { until };
        let watch = watch();
        let mut reads = watch.lock();
        reads.running.insert(job, Watched { sched: sched.clone(), until, cancel, stopped: None, next });
        // Most reads end long before the thread would look at them: it is not woken for those.
        if reads.wakes.is_none_or(|t| next < t) {
            watch.told.notify_one();
        }
        Overtime(job)
    }

    /// The read ended. Why it was stopped, if it was.
    pub fn end(self) -> Option<JobError> {
        let reads = watch().lock();
        let stopped = reads.running.get(&self.0).and_then(|w| w.stopped.clone());
        // Before `self` goes, which takes the lock again.
        drop(reads);
        stopped
    }
}

impl Drop for Overtime {
    fn drop(&mut self) {
        watch().lock().running.remove(&self.0);
    }
}
