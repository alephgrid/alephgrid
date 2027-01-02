//! Per-workbook job scheduling (3.01).
//!
//! Every job belongs to one of two lanes:
//! * **write**: one slot (the writer connection); changes run one at a time.
//! * **read**: one slot per reader connection. Bulk reads (sorts, queries, exports) may
//!   use all slots but one, so bulk reads alone never take the last reader from an
//!   interactive read (a fetch), and no read ever waits for a write.
//!
//! Within a lane, interactive jobs go first; bulk jobs that waited longer than [`AGING`]
//! go before them, so neither class starves. Within a class, sessions take turns
//! (round-robin), so one session flooding the queue cannot hold back another.
//!
//! **Every read on a reader connection has a slot here**: a request's
//! (`WorkbookHandle::run`), and a read that a thread of the server makes and waits for
//! (`WorkbookHandle::read_blocking`, [`Who`]). Who holds reader k holds slot k. The queue of its
//! workbook is never full for the second kind.
//!
//! Some of those reads are longer. They take minutes ([`Class::Long`]: copies of a workbook, the
//! search for missing function results) or seconds ([`Class::Medium`]: key figures, the evidence
//! of a change). Somebody waits for them, so they take turns with interactive reads and can start
//! beside a bulk job. But no bulk job starts beside one, which would take the last reader.
//!
//! They must not keep bulk jobs out one after the other. So while an aged bulk job waits, one
//! starts only if it is not what keeps that job out: a read of minutes beside running bulk jobs,
//! a read of seconds beside those or a read of minutes. When what ran beside it ends, the aged job
//! waits for that read and for no later one. Two such reads, or one beside a bulk job, can still
//! take both readers.
//!
//! The scheduler only grants slots; the caller runs the job and releases its slot.
//! Queues are bounded per workbook and per session. A job can be withdrawn while it waits
//! (cancel, deadline, disconnect) and interrupted while it runs. An interrupt names one job by
//! its [`JobId`], which no other job ever has. It is sent under the scheduler lock, and only while
//! that job says that it is on its connection ([`Ticket::on_connection`]), so it can never hit
//! another job. A job that is stopped before that does not begin.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::Thread;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::state::duckdb_handles::InterruptHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Interactive,
    Bulk,
    /// A read that can take minutes or more and that somebody waits for. No request of a
    /// connection has it, nor [`Class::Medium`].
    Long,
    /// The same, but it takes seconds: it may also start beside a [`Class::Long`] one that keeps
    /// bulk jobs out anyway.
    Medium,
}

/// A bulk job waiting this long goes before interactive ones.
pub const AGING: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Jobs waiting or running in one workbook.
    pub per_workbook: usize,
    /// Jobs waiting or running for one session.
    pub per_session: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { per_workbook: 256, per_session: 32 }
    }
}

/// `(session, request id)`; sessions number their own requests.
pub type Key = (u64, u64);

/// One job of this process. Requests choose their [`Key`], and two can choose the same.
pub type JobId = u64;

/// For whom the server reads (`ReadFor`). Each has turns of its own, and others for its reads of
/// minutes and of seconds, so that none of those stands before a shorter one. None of them counts
/// for the limits of a workbook's queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// Nobody asked: opening, summaries, functions, backups.
    Server,
    /// A person's request over HTTP.
    Person,
    /// An agent's tool call, and the checks before its change.
    Agent,
}

impl Who {
    pub(crate) fn session(self, class: Class) -> u64 {
        let turns = match class {
            Class::Interactive | Class::Bulk => 0,
            Class::Medium => 3,
            Class::Long => 6,
        };
        OWN_READS.start + self as u64 + turns
    }
}

/// The sessions of [`Who`]. Connections count up from 1 and never get here.
const OWN_READS: std::ops::Range<u64> = u64::MAX - 9..u64::MAX;

/// Threads of the blocking pool (512) that may wait for a slot for people, and as many for
/// agents, in all workbooks. A job that was given a slot needs a thread of that pool to run and
/// to give the slot back. If waiting threads had them all, everyone would wait until the first
/// gives up; so these two together leave 128.
///
/// Counted: [`Ticket::wait`] for a person or an agent, and an agent's computing read for as long
/// as it runs (it keeps one thread beside the one that reads). Not counted and never refused: the
/// server's own reads. They run on threads of their own or keep none while they wait, but for a
/// backup, which has one.
pub const STANDING_ROOM: usize = 192;

/// A thread that waits for a slot.
pub(crate) struct Standing(Option<&'static AtomicUsize>);

impl Standing {
    pub(crate) fn begin(who: Who) -> Result<Standing, JobError> {
        static PEOPLE: AtomicUsize = AtomicUsize::new(0);
        static AGENTS: AtomicUsize = AtomicUsize::new(0);
        let count = match who {
            Who::Server => return Ok(Standing(None)),
            Who::Person => &PEOPLE,
            Who::Agent => &AGENTS,
        };
        let before = count.fetch_add(1, Ordering::SeqCst);
        // Made first: dropping it takes the refused one off again.
        let standing = Standing(Some(count));
        if before >= STANDING_ROOM {
            return Err(JobError::Overloaded(format!("this server is busy ({before} reads waiting); try again shortly")));
        }
        Ok(standing)
    }
}

impl Drop for Standing {
    fn drop(&mut self) {
        if let Some(count) = self.0 {
            count.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// How often a thread that waits for a slot looks whether it was cancelled.
pub(crate) const LOOK: Duration = Duration::from_millis(100);

/// Why a job did not run (or stopped).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    #[error("{0}")]
    Overloaded(String),
    #[error("the request did not finish within its deadline")]
    DeadlineExceeded,
    #[error("cancelled")]
    Cancelled,
}

impl JobError {
    pub fn code(&self) -> &'static str {
        match self {
            JobError::Overloaded(_) => "overloaded",
            JobError::DeadlineExceeded => "deadline_exceeded",
            JobError::Cancelled => "cancelled",
        }
    }
}

struct Waiting {
    id: JobId,
    class: Class,
    since: Instant,
    grant: oneshot::Sender<usize>,
    /// The thread that stands in [`Ticket::wait`] for it.
    stands: Option<Thread>,
}

struct Running {
    id: JobId,
    class: Class,
    /// It uses the connection of its slot now.
    on_connection: bool,
    /// Stopped before it used the connection: it does not begin.
    stopped: bool,
}

struct LaneState {
    /// Waiting jobs, per session, in arrival order: bulk jobs ([1]) and all others ([0]).
    queues: [BTreeMap<u64, VecDeque<Waiting>>; 2],
    /// Session served last per class (round-robin cursor).
    last: [u64; 2],
    /// What each slot runs now.
    slots: Vec<Option<Running>>,
    interrupts: Vec<Arc<InterruptHandle>>,
    /// Slots bulk jobs may hold at once.
    bulk_slots: usize,
}

impl LaneState {
    fn new(interrupts: Vec<Arc<InterruptHandle>>) -> LaneState {
        let n = interrupts.len();
        LaneState {
            queues: [BTreeMap::new(), BTreeMap::new()],
            last: [0, 0],
            slots: (0..n).map(|_| None).collect(),
            interrupts,
            bulk_slots: if n > 1 { n - 1 } else { n },
        }
    }

    fn waiting(&self) -> usize {
        self.queues.iter().flat_map(|q| q.values()).map(|d| d.len()).sum()
    }

    fn running_class(&self, is: impl Fn(Class) -> bool) -> usize {
        self.slots.iter().flatten().filter(|r| is(r.class)).count()
    }

    fn slot_of(&self, id: JobId) -> Option<usize> {
        self.slots.iter().position(|s| s.as_ref().is_some_and(|r| r.id == id))
    }

    fn running(&mut self, id: JobId) -> Option<&mut Running> {
        self.slots.iter_mut().flatten().find(|r| r.id == id)
    }

    /// Next job by the rules above, removed from its queue.
    fn next(&mut self) -> Option<Waiting> {
        // Reads of minutes and of seconds count: a bulk job beside one would take the last slot.
        let bulk_ok = self.running_class(|c| c != Class::Interactive) < self.bulk_slots;
        let oldest_bulk = self.queues[1].values().filter_map(|d| d.front()).map(|w| w.since).min();
        let aged = oldest_bulk.is_some_and(|t| t.elapsed() >= AGING);
        let (long, medium) = (self.may_start(Class::Long, aged), self.may_start(Class::Medium, aged));
        let may = |class: Class| match class {
            Class::Interactive | Class::Bulk => true,
            Class::Long => long,
            Class::Medium => medium,
        };
        let order: &[usize] = if aged && bulk_ok { &[1, 0] } else if bulk_ok { &[0, 1] } else { &[0] };
        for &c in order {
            if let Some(w) = self.pop_round_robin(c, may) {
                return Some(w);
            }
        }
        None
    }

    /// Whether a read of minutes or of seconds may start, when an `aged` bulk job waits or not.
    /// While jobs that take longer than it hold all slots that bulk jobs may have, it takes
    /// nothing from the one that waits. Otherwise reads like it keep that job out, and another
    /// would prolong that.
    fn may_start(&self, class: Class, aged: bool) -> bool {
        !aged || self.running_class(|c| c == Class::Bulk || (class == Class::Medium && c == Class::Long)) >= self.bulk_slots
    }

    /// The next job of a queue that `may` start.
    fn pop_round_robin(&mut self, class: usize, may: impl Fn(Class) -> bool) -> Option<Waiting> {
        let q = &mut self.queues[class];
        let after = self.last[class];
        // Reads that may not start have sessions of their own, so nothing else waits behind one.
        let ready = |d: &VecDeque<Waiting>| d.front().is_some_and(|w| may(w.class));
        let session = q.range((Bound::Excluded(after), Bound::Unbounded)).find(|(_, d)| ready(d)).or_else(|| q.iter().find(|(_, d)| ready(d))).map(|(s, _)| *s)?;
        let d = q.get_mut(&session)?;
        let w = d.pop_front();
        if d.is_empty() {
            q.remove(&session);
        }
        self.last[class] = session;
        w
    }
}

struct Inner {
    read: LaneState,
    write: LaneState,
    per_session: BTreeMap<u64, usize>,
    total: usize,
    /// How many of `total` no limit counts ([`Who`]).
    unlimited: usize,
}

impl Inner {
    fn lane(&mut self, lane: Lane) -> &mut LaneState {
        match lane {
            Lane::Read => &mut self.read,
            Lane::Write => &mut self.write,
        }
    }
}

pub struct Scheduler {
    inner: Mutex<Inner>,
    limits: Limits,
    /// Stops a sheet evaluation running on the writer lane (SEC.07); DuckDB's interrupt
    /// does not reach it.
    sheet_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

/// A job's place in the scheduler. Dropping it withdraws the job or frees its slot.
pub struct Ticket {
    sched: Arc<Scheduler>,
    id: JobId,
    key: Key,
    lane: Lane,
    grant: Option<oneshot::Receiver<usize>>,
    slot: Option<usize>,
    done: bool,
    queued_at: Instant,
}

impl Scheduler {
    pub fn new(writer: Arc<InterruptHandle>, readers: Vec<Arc<InterruptHandle>>, limits: Limits) -> Arc<Scheduler> {
        Arc::new(Scheduler {
            inner: Mutex::new(Inner {
                read: LaneState::new(readers),
                write: LaneState::new(vec![writer]),
                per_session: BTreeMap::new(),
                total: 0,
                unlimited: 0,
            }),
            limits,
            sheet_cancel: Mutex::new(None),
        })
    }

    /// Interrupting the writer also sets `flag` (see [`Scheduler::interrupt`]).
    pub fn set_sheet_cancel(&self, flag: Arc<AtomicBool>) {
        *self.sheet_cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(flag);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queue a job. Fails at once when the workbook's or the session's queue is full, except for
    /// a session of [`Who`].
    pub fn submit(self: &Arc<Self>, key: Key, lane: Lane, class: Class) -> Result<Ticket, JobError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let limited = !OWN_READS.contains(&key.0);
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.lock();
            let requests = inner.total - inner.unlimited;
            if limited && requests >= self.limits.per_workbook {
                return Err(JobError::Overloaded(format!(
                    "this workbook is busy ({requests} requests waiting or running); try again shortly"
                )));
            }
            let mine = inner.per_session.get(&key.0).copied().unwrap_or(0);
            if limited && mine >= self.limits.per_session {
                return Err(JobError::Overloaded(format!(
                    "too many requests in flight from this connection ({mine}); wait for replies before sending more"
                )));
            }
            inner.total += 1;
            inner.unlimited += usize::from(!limited);
            *inner.per_session.entry(key.0).or_default() += 1;
            let ci = usize::from(class == Class::Bulk);
            inner.lane(lane).queues[ci].entry(key.0).or_default().push_back(Waiting { id, class, since: Instant::now(), grant: tx, stands: None });
            self.pump(&mut inner, lane);
        }
        Ok(Ticket { sched: self.clone(), id, key, lane, grant: Some(rx), slot: None, done: false, queued_at: Instant::now() })
    }

    fn pump(&self, inner: &mut Inner, lane: Lane) {
        let l = inner.lane(lane);
        while let Some(free) = l.slots.iter().position(|s| s.is_none()) {
            let Some(w) = l.next() else { break };
            l.slots[free] = Some(Running { id: w.id, class: w.class, on_connection: false, stopped: false });
            if w.grant.send(free).is_err() {
                // Withdrawn just now: give the slot to the next job.
                l.slots[free] = None;
            } else if let Some(thread) = w.stands {
                thread.unpark();
            }
        }
    }

    fn finish(&self, id: JobId, key: Key, lane: Lane) {
        let mut inner = self.lock();
        let l = inner.lane(lane);
        if let Some(s) = l.slot_of(id) {
            l.slots[s] = None;
        } else {
            // Still waiting: withdrawn.
            for q in l.queues.iter_mut() {
                if let Some(d) = q.get_mut(&key.0) {
                    d.retain(|w| w.id != id);
                }
                q.retain(|_, d| !d.is_empty());
            }
        }
        inner.total = inner.total.saturating_sub(1);
        if OWN_READS.contains(&key.0) {
            inner.unlimited = inner.unlimited.saturating_sub(1);
        }
        if let Some(n) = inner.per_session.get_mut(&key.0) {
            *n -= 1;
            if *n == 0 {
                inner.per_session.remove(&key.0);
            }
        }
        self.pump(&mut inner, lane);
    }

    /// Stop job `id` if it has a slot: interrupt its statement if it is on its connection now,
    /// and keep it from beginning if it is not there yet. False: it waits for a slot, or ended.
    pub fn interrupt(&self, id: JobId) -> bool {
        let mut inner = self.lock();
        for lane in [Lane::Read, Lane::Write] {
            let l = inner.lane(lane);
            let Some(s) = l.slot_of(id) else { continue };
            match l.slots[s].as_mut() {
                Some(r) if !r.on_connection => r.stopped = true,
                _ => {
                    l.interrupts[s].interrupt();
                    if lane == Lane::Write {
                        if let Some(f) = self.sheet_cancel.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                            f.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
            return true;
        }
        false
    }

    /// Jobs waiting or running.
    pub fn load(&self) -> usize {
        self.lock().total
    }

    pub fn waiting(&self) -> (usize, usize) {
        let inner = self.lock();
        (inner.read.waiting(), inner.write.waiting())
    }
}

impl Ticket {
    /// Wait for a slot. Returns its index (0 for the writer, the reader index otherwise).
    pub async fn granted(&mut self) -> usize {
        if let Some(s) = self.slot {
            return s;
        }
        let rx = self.grant.take().expect("granted twice");
        // The sender lives in the queue until a slot is granted or the ticket is dropped.
        let slot = rx.await.expect("scheduler dropped a waiting job");
        self.slot = Some(slot);
        slot
    }

    /// [`Ticket::granted`] for a thread that may stand still. It needs no async runtime. Gives up
    /// at `until`, soon after `cancel` is set, and at once when `who` has no [`STANDING_ROOM`].
    pub fn wait(&mut self, who: Who, until: Instant, cancel: Option<&AtomicBool>) -> Result<usize, JobError> {
        let mut standing = None;
        loop {
            {
                let mut inner = self.sched.lock();
                let l = inner.lane(self.lane);
                if let Some(s) = l.slot_of(self.id) {
                    self.slot = Some(s);
                    return Ok(s);
                }
                // Said under the lock: a slot given from here on wakes this thread.
                if let Some(w) = l.queues.iter_mut().filter_map(|q| q.get_mut(&self.key.0)).flatten().find(|w| w.id == self.id) {
                    w.stands = Some(std::thread::current());
                }
            }
            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                return Err(JobError::Cancelled);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(JobError::DeadlineExceeded);
            }
            if standing.is_none() {
                standing = Some(Standing::begin(who)?);
            }
            // It can wake for nothing, and then looks again.
            std::thread::park_timeout(if cancel.is_some() { left.min(LOOK) } else { left });
        }
    }

    /// Run `f`, which uses the connection of this job's slot. Only meanwhile does
    /// [`Scheduler::interrupt`] reach the connection, so call this with the connection in hand
    /// and nothing else to wait for. An error: the job was stopped before, and `f` did not run.
    pub fn on_connection<T>(&self, f: impl FnOnce() -> T) -> Result<T, JobError> {
        struct Off<'a>(&'a Ticket);
        impl Drop for Off<'_> {
            fn drop(&mut self) {
                if let Some(r) = self.0.sched.lock().lane(self.0.lane).running(self.0.id) {
                    r.on_connection = false;
                }
            }
        }
        match self.sched.lock().lane(self.lane).running(self.id) {
            Some(r) if !r.stopped => r.on_connection = true,
            // Without a slot it has no connection to use.
            _ => return Err(JobError::Cancelled),
        }
        let _off = Off(self);
        Ok(f())
    }

    /// The slot it was given, once it was.
    pub fn slot(&self) -> Option<usize> {
        self.slot
    }

    pub fn id(&self) -> JobId {
        self.id
    }

    pub fn key(&self) -> Key {
        self.key
    }

    pub fn lane(&self) -> Lane {
        self.lane
    }

    /// When the job joined the queue.
    pub fn queued_at(&self) -> Instant {
        self.queued_at
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.done {
            self.done = true;
            self.sched.finish(self.id, self.key, self.lane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handles(n: usize) -> Vec<Arc<InterruptHandle>> {
        // Interrupt handles of real (in-memory) connections.
        (0..n).map(|_| duckdb::Connection::open_in_memory().unwrap().interrupt_handle()).collect()
    }

    fn sched(readers: usize, limits: Limits) -> Arc<Scheduler> {
        Scheduler::new(handles(1).pop().unwrap(), handles(readers), limits)
    }

    fn try_granted(t: &mut Ticket) -> Option<usize> {
        if t.slot.is_some() {
            return t.slot;
        }
        match t.grant.as_mut().unwrap().try_recv() {
            Ok(s) => {
                t.slot = Some(s);
                t.grant = None;
                Some(s)
            }
            Err(_) => None,
        }
    }

    #[test]
    fn writes_run_one_at_a_time_in_order_per_session() {
        let s = sched(2, Limits::default());
        let mut a = s.submit((1, 1), Lane::Write, Class::Interactive).unwrap();
        let mut b = s.submit((1, 2), Lane::Write, Class::Interactive).unwrap();
        assert_eq!(try_granted(&mut a), Some(0));
        assert_eq!(try_granted(&mut b), None);
        drop(a);
        assert_eq!(try_granted(&mut b), Some(0));
    }

    #[test]
    fn interactive_reads_always_find_a_reader_while_bulk_reads_run() {
        let s = sched(2, Limits::default());
        let mut bulk1 = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        let mut bulk2 = s.submit((2, 1), Lane::Read, Class::Bulk).unwrap();
        let mut fetch = s.submit((3, 1), Lane::Read, Class::Interactive).unwrap();
        assert!(try_granted(&mut bulk1).is_some());
        assert_eq!(try_granted(&mut bulk2), None, "bulk reads may hold all readers but one");
        assert!(try_granted(&mut fetch).is_some(), "the reserved reader serves the fetch");
        // And a write never waits for reads.
        let mut w = s.submit((4, 1), Lane::Write, Class::Bulk).unwrap();
        assert_eq!(try_granted(&mut w), Some(0));
    }

    #[test]
    fn sessions_take_turns_and_bulk_jobs_age() {
        let s = sched(1, Limits::default());
        let mut running = s.submit((9, 0), Lane::Write, Class::Interactive).unwrap();
        assert!(try_granted(&mut running).is_some());
        // Session 1 floods; session 2 sends one request.
        let mut flood: Vec<Ticket> = (1..=5).map(|i| s.submit((1, i), Lane::Write, Class::Interactive).unwrap()).collect();
        let mut light = s.submit((2, 1), Lane::Write, Class::Interactive).unwrap();
        drop(running);
        assert!(try_granted(&mut flood[0]).is_some());
        drop(flood.remove(0));
        assert!(try_granted(&mut light).is_some(), "session 2's request runs second, not sixth");
        drop(light);
        // A bulk job waiting longer than AGING goes before newer interactive jobs.
        let mut bulk = s.submit((3, 1), Lane::Write, Class::Bulk).unwrap();
        {
            let mut inner = s.lock();
            for d in inner.write.queues[1].values_mut() {
                for w in d.iter_mut() {
                    w.since -= AGING;
                }
            }
        }
        assert!(try_granted(&mut flood[0]).is_some());
        drop(flood.remove(0));
        assert!(try_granted(&mut bulk).is_some(), "aged bulk job goes next");
    }

    #[test]
    fn queues_are_bounded_per_session_and_per_workbook() {
        let s = sched(1, Limits { per_workbook: 5, per_session: 3 });
        let mine: Vec<Ticket> = (0..3).map(|i| s.submit((1, i), Lane::Read, Class::Interactive).unwrap()).collect();
        assert_eq!(s.submit((1, 9), Lane::Read, Class::Interactive).err().unwrap().code(), "overloaded");
        let other: Vec<Ticket> = (0..2).map(|i| s.submit((2, i), Lane::Read, Class::Interactive).unwrap()).collect();
        let err = s.submit((3, 0), Lane::Read, Class::Interactive).err().unwrap();
        assert!(matches!(err, JobError::Overloaded(m) if m.contains("busy")));
        drop(mine);
        assert_eq!(s.load(), 2);
        assert!(s.submit((3, 0), Lane::Read, Class::Interactive).is_ok());
        drop(other);
    }

    #[test]
    fn withdrawn_jobs_free_their_place_and_interrupts_only_hit_running_jobs() {
        let s = sched(1, Limits::default());
        let mut a = s.submit((1, 1), Lane::Write, Class::Interactive).unwrap();
        let b = s.submit((1, 2), Lane::Write, Class::Interactive).unwrap();
        let mut c = s.submit((1, 3), Lane::Write, Class::Interactive).unwrap();
        assert!(try_granted(&mut a).is_some());
        assert!(!s.interrupt(b.id()), "a waiting job is not interrupted");
        drop(b); // withdrawn while waiting
        let id = a.id();
        assert!(s.interrupt(id));
        drop(a);
        assert!(!s.interrupt(id), "finished: no longer interruptible");
        assert!(try_granted(&mut c).is_some(), "the withdrawn job's turn passed to the next");
        drop(c);
        assert_eq!(s.load(), 0);
    }

    /// A statement that runs long enough to be interrupted many times over.
    const SLOW: &str = "SELECT count(*) FROM range(200000) a(i), range(200000) b(j) WHERE (i * j) % 7 = 3";

    #[test]
    fn an_interrupt_reaches_the_connection_only_while_its_job_is_there() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let s = Scheduler::new(handles(1).pop().unwrap(), vec![conn.interrupt_handle()], Limits::default());
        let mut a = s.submit((1, 1), Lane::Read, Class::Interactive).unwrap();
        assert_eq!(try_granted(&mut a), Some(0));
        // Someone else's statement is on the connection: job `a` is stopped, the statement is not.
        let (began, has_begun) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            began.send(()).unwrap();
            let n = conn.query_row("SELECT count(*) FROM range(30000000) r(i) WHERE i % 7 = 3", [], |r| r.get::<_, i64>(0));
            (n, conn)
        });
        has_begun.recv().unwrap();
        loop {
            assert!(s.interrupt(a.id()));
            if other.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (n, conn) = other.join().unwrap();
        assert!(n.is_ok(), "{n:?}");
        let mut ran = false;
        assert_eq!(a.on_connection(|| ran = true), Err(JobError::Cancelled));
        assert!(!ran, "it was stopped before it began");
        drop(a);
        // While a job is there, it is interrupted.
        let mut b = s.submit((1, 1), Lane::Read, Class::Interactive).unwrap();
        assert_eq!(try_granted(&mut b), Some(0));
        let id = b.id();
        let (there, over) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let stopper = {
            let (s, there, over) = (s.clone(), there.clone(), over.clone());
            std::thread::spawn(move || {
                while !over.load(Ordering::SeqCst) {
                    if there.load(Ordering::SeqCst) {
                        s.interrupt(id);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
        };
        let out = b.on_connection(|| {
            there.store(true, Ordering::SeqCst);
            conn.query_row(SLOW, [], |r| r.get::<_, i64>(0))
        });
        over.store(true, Ordering::SeqCst);
        stopper.join().unwrap();
        assert!(matches!(out, Ok(Err(_))), "{out:?}");
    }

    #[test]
    fn jobs_with_the_same_key_are_stopped_and_withdrawn_one_by_one() {
        let s = sched(1, Limits::default());
        let mut a = s.submit((0, 1), Lane::Read, Class::Interactive).unwrap();
        let b = s.submit((0, 1), Lane::Read, Class::Interactive).unwrap();
        let mut c = s.submit((0, 1), Lane::Read, Class::Interactive).unwrap();
        assert!(try_granted(&mut a).is_some());
        assert!(!s.interrupt(b.id()) && !s.interrupt(c.id()), "they wait; the one that runs is another job");
        drop(b);
        assert!(a.on_connection(|| ()).is_ok(), "nobody stopped it");
        assert_eq!(try_granted(&mut c), None, "the slot is still taken");
        drop(a);
        assert!(try_granted(&mut c).is_some());
    }

    #[test]
    fn a_thread_waits_for_its_turn_and_gives_up_in_time() {
        let s = sched(1, Limits { per_workbook: 1, per_session: 1 });
        let mut held = s.submit((1, 1), Lane::Read, Class::Interactive).unwrap();
        assert!(try_granted(&mut held).is_some());
        let ask = |n| s.submit((Who::Server.session(Class::Interactive), n), Lane::Read, Class::Interactive).expect("never refused because the queue is full");
        let soon = || Instant::now() + Duration::from_millis(50);
        assert_eq!(ask(1).wait(Who::Server, soon(), None), Err(JobError::DeadlineExceeded));
        assert_eq!(ask(2).wait(Who::Server, soon() + Duration::from_secs(60), Some(&AtomicBool::new(true))), Err(JobError::Cancelled));
        assert_eq!(s.load(), 1, "both left the queue");
        let mut waits = ask(3);
        let waiter = std::thread::spawn(move || waits.wait(Who::Server, Instant::now() + Duration::from_secs(60), None));
        while s.waiting().0 == 0 {
            std::thread::yield_now();
        }
        drop(held);
        assert_eq!(waiter.join().unwrap(), Ok(0));
        assert_eq!(s.load(), 0);
    }

    /// As if every bulk job in the queue had waited for [`AGING`].
    fn age_bulk(s: &Scheduler) {
        for w in s.lock().read.queues[1].values_mut().flatten() {
            w.since -= AGING;
        }
    }

    fn own(s: &Arc<Scheduler>, who: Who, class: Class) -> Ticket {
        s.submit((who.session(class), 1), Lane::Read, class).unwrap()
    }

    #[test]
    fn no_bulk_job_takes_the_last_reader_beside_a_long_read() {
        let s = sched(2, Limits::default());
        let mut copy = own(&s, Who::Person, Class::Long);
        let mut query = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        let mut page = s.submit((2, 1), Lane::Read, Class::Interactive).unwrap();
        assert!(try_granted(&mut copy).is_some());
        assert_eq!(try_granted(&mut query), None);
        assert!(try_granted(&mut page).is_some());
        drop((copy, page));
        assert!(try_granted(&mut query).is_some());
        // The other way round it does not wait, not even while another bulk job has waited long.
        let mut next = s.submit((1, 2), Lane::Read, Class::Bulk).unwrap();
        age_bulk(&s);
        let mut copy = own(&s, Who::Person, Class::Long);
        assert!(try_granted(&mut copy).is_some());
        assert_eq!(try_granted(&mut next), None);
    }

    #[test]
    fn a_short_read_of_the_server_keeps_no_bulk_job_out() {
        let s = sched(2, Limits::default());
        let mut names = own(&s, Who::Agent, Class::Interactive);
        let mut query = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        assert!(try_granted(&mut names).is_some());
        assert!(try_granted(&mut query).is_some());
    }

    #[test]
    fn long_reads_that_overlap_keep_an_aged_bulk_job_out_once_at_most() {
        let s = sched(2, Limits::default());
        let mut first = own(&s, Who::Person, Class::Long);
        assert!(try_granted(&mut first).is_some());
        let mut query = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        age_bulk(&s);
        let mut second = own(&s, Who::Agent, Class::Long);
        assert_eq!(try_granted(&mut second), None, "it would only keep the query out for longer");
        let mut page = own(&s, Who::Person, Class::Interactive);
        assert!(try_granted(&mut page).is_some(), "opening a workbook does not wait with it");
        drop(page);
        drop(first);
        assert!(try_granted(&mut query).is_some());
        assert!(try_granted(&mut second).is_some(), "beside a bulk job that runs it may start");
    }

    #[test]
    fn reads_of_seconds_start_beside_a_copy_while_an_aged_bulk_job_waits() {
        let s = sched(2, Limits::default());
        let mut copy = own(&s, Who::Person, Class::Long);
        assert!(try_granted(&mut copy).is_some());
        let mut query = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        age_bulk(&s);
        // The same people ask for both: the copy that may not start does not stand in the way.
        let mut second = own(&s, Who::Person, Class::Long);
        let mut figures = own(&s, Who::Person, Class::Medium);
        assert_eq!(try_granted(&mut second), None, "it would keep the query out for longer");
        assert!(try_granted(&mut figures).is_some(), "the copy keeps the query out anyway");
        drop(copy);
        let mut more = own(&s, Who::Agent, Class::Medium);
        assert_eq!(try_granted(&mut more), None, "now only the figures keep the query out");
        assert_eq!(try_granted(&mut second), None);
        assert_eq!(try_granted(&mut query), None);
        drop(figures);
        assert!(try_granted(&mut query).is_some());
        drop(query);
        assert!(try_granted(&mut more).is_some() && try_granted(&mut second).is_some());
    }

    #[test]
    fn reads_of_seconds_that_overlap_keep_an_aged_bulk_job_out_once_at_most() {
        let s = sched(2, Limits::default());
        let mut first = own(&s, Who::Person, Class::Medium);
        assert!(try_granted(&mut first).is_some());
        let mut query = s.submit((1, 1), Lane::Read, Class::Bulk).unwrap();
        age_bulk(&s);
        let mut second = own(&s, Who::Agent, Class::Medium);
        let mut copy = own(&s, Who::Agent, Class::Long);
        assert_eq!((try_granted(&mut second), try_granted(&mut copy)), (None, None));
        drop(first);
        assert!(try_granted(&mut query).is_some());
        assert!(try_granted(&mut second).is_some() || try_granted(&mut copy).is_some(), "beside a bulk job that runs one may start");
    }

    #[test]
    fn a_short_read_does_not_stand_behind_long_ones_for_the_same_people() {
        let s = sched(2, Limits::default());
        let mut figures: Vec<Ticket> = (0..5).map(|_| own(&s, Who::Person, Class::Long)).collect();
        assert!(try_granted(&mut figures[0]).is_some() && try_granted(&mut figures[1]).is_some());
        let mut page = own(&s, Who::Person, Class::Interactive);
        drop(figures.remove(0));
        let next = try_granted(&mut figures[1]).is_some();
        if next {
            // Turns: at the latest the slot after that.
            drop(figures.remove(0));
        }
        assert!(try_granted(&mut page).is_some());
    }
}
