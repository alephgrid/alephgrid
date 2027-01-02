//! What is known of the order of each table: [`RowOrders`] for committed data, shared by the writer
//! and the readers, and [`OwnOrders`] for the change in progress.
//!
//! What is known holds for one generation of one table. A name alone is not enough: a new table
//! can have the name *and* the generation of one that is gone. So [`RowOrders`] counts what it
//! forgets. A reader notes the count before its snapshot opens. While the count is still the same,
//! no table has gone since, and the reader and the shared state speak of the same table. Otherwise
//! the reader takes nothing from here and leaves nothing. What it has found it remembers itself until
//! its snapshot ends ([`Seen`]), so it counts a table once at most. The count is odd from just before the
//! commit of a change that forgets until the forgetting is done: a snapshot opened meanwhile can
//! show either table.
//!
//! No lock is held while SQL runs, and none is taken while another of these is held.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

use anyhow::Result;

use super::PosIndex;
use crate::catalog::Shared;

/// The last order key of a table, which is all that rows put at the end need.
#[derive(Debug, Clone, Copy)]
pub(super) struct Tail {
    pub gen: i64,
    pub rows: u64,
    pub last: i64,
}

/// What is known of one table, each part for the generation it names.
#[derive(Default)]
pub(super) struct Known {
    index: Option<Arc<PosIndex>>,
    tail: Option<Tail>,
}

impl Known {
    pub fn index(&self, gen: i64) -> Option<Arc<PosIndex>> {
        self.index.as_ref().filter(|i| i.gen() == gen).cloned()
    }

    pub fn tail(&self, gen: i64) -> Option<Tail> {
        self.tail.filter(|t| t.gen == gen)
    }

    /// Keep `index`, unless a newer one is there.
    pub fn put_index(&mut self, index: Arc<PosIndex>) {
        if self.index.as_ref().is_none_or(|held| held.gen() <= index.gen()) {
            self.index = Some(index);
        }
    }

    pub fn put_tail(&mut self, tail: Tail) {
        if self.tail.is_none_or(|held| held.gen <= tail.gen) {
            self.tail = Some(tail);
        }
    }
}

// ---------------------------------------------------------------- the change in progress

/// What the change in progress knows of the tables as it has them. Nobody else sees it before the
/// commit, and it goes when the change is taken back: the next change reaches the same generations.
#[derive(Default)]
pub(crate) struct OwnOrders {
    tables: HashMap<String, Own>,
}

#[derive(Default)]
struct Own {
    /// The change dropped or renamed the table of this name, or brought another one: what is shared
    /// under the name is of no use to it, whatever its generation. This stays so until the end of
    /// the change, also when `known` is out of date.
    shared_is_off: bool,
    known: Known,
}

impl OwnOrders {
    /// The table called `table` is another one from here on, or none.
    pub fn forget(&mut self, table: &str) {
        self.tables.insert(table.to_string(), Own { shared_is_off: true, known: Known::default() });
    }

    pub(super) fn known(&mut self, table: &str) -> &mut Known {
        &mut self.tables.entry(table.to_string()).or_default().known
    }

    pub(super) fn into_known(self) -> impl Iterator<Item = (String, Known)> {
        self.tables.into_iter().map(|(table, own)| (table, own.known))
    }
}

// ---------------------------------------------------------------- who asks

/// Who reads through a [`crate::reads::Db`], which decides what it may take, leave and wait for.
#[derive(Clone)]
pub(crate) enum Asks<'a> {
    /// The writer's connection. It is the only one that changes or forgets anything, so what is
    /// shared is never of another table than the one it sees. It never waits for a reader.
    Writer { own: &'a RefCell<OwnOrders>, in_change: bool },
    /// Another connection. A handle made from this one for the same snapshot shares `seen`.
    Reader { seen: Rc<Seen> },
}

/// What a reader keeps for as long as its snapshot is open.
#[derive(Default)]
pub(crate) struct Seen {
    /// The count of what was forgotten when the snapshot opened; `None` outside one.
    noted: Cell<Option<u64>>,
    /// The indexes it has used. They hold whatever others change or forget meanwhile: in one
    /// snapshot a name with its generation is one table.
    indexes: RefCell<HashMap<String, Arc<PosIndex>>>,
}

impl Seen {
    /// A snapshot is about to open.
    pub fn begin(&self, orders: &RowOrders) {
        self.indexes.borrow_mut().clear();
        self.noted.set(Some(orders.lock().forgotten));
    }

    /// The snapshot has ended.
    pub fn end(&self) {
        self.noted.set(None);
        self.indexes.borrow_mut().clear();
    }

    /// The index this reader used before in its snapshot, or the one `share` gives it.
    pub(super) fn index(&self, table: &str, gen: i64, share: impl FnOnce(Option<u64>) -> Result<Arc<PosIndex>>) -> Result<Arc<PosIndex>> {
        let before = self.indexes.borrow().get(table).filter(|i| i.gen() == gen).cloned();
        if let Some(index) = before {
            return Ok(index);
        }
        let noted = self.noted.get();
        let index = share(noted)?;
        if noted.is_some() {
            self.indexes.borrow_mut().insert(table.to_string(), index.clone());
        }
        Ok(index)
    }
}

impl Asks<'_> {
    /// Look `of` up in what may be used inside a change, or by the writer outside one.
    pub(super) fn writer_knows<T>(&self, orders: &RowOrders, table: &str, of: impl Fn(&Known) -> Option<T>) -> Option<T> {
        let Asks::Writer { own, in_change } = self else { return None };
        if *in_change {
            if let Some(own) = own.borrow().tables.get(table) {
                let found = of(&own.known);
                if found.is_some() || own.shared_is_off {
                    return found;
                }
            }
        }
        orders.lock().known.get(table).and_then(of)
    }
}

// ---------------------------------------------------------------- committed data

/// See the head of this file. In [`Shared`].
#[derive(Default)]
pub(crate) struct RowOrders {
    state: Mutex<State>,
    /// For tests: tables that are not dense read to build an index, readers that wait for one now,
    /// and tables read whole for their last key.
    pub(super) builds: AtomicUsize,
    waiting: AtomicUsize,
    pub(super) last_key_reads: AtomicUsize,
}

#[derive(Default)]
struct State {
    /// Goes up by two with each name forgotten; odd while a change that forgets commits.
    forgotten: u64,
    known: HashMap<String, Known>,
    /// Builds that someone runs or waits for.
    builds: Vec<Weak<Build>>,
}

/// One index being built by a reader, for all readers that need the same one.
struct Build {
    table: String,
    gen: i64,
    forgotten: u64,
    stage: Mutex<Stage>,
    changed: Condvar,
}

enum Stage {
    /// Nobody builds: not begun, or the one who did failed, was stopped or panicked.
    Free,
    Running,
    /// Those who wait take it from here, whether or not it was also kept in [`RowOrders`]. A newer
    /// index may be there by now, which does not fit their snapshots.
    Done(Arc<PosIndex>),
}

/// Whose turn it is at a [`Build`].
enum Turn<'a> {
    Take(Arc<PosIndex>),
    Mine(Mark<'a>),
}

/// The mark of the one who builds. When it goes the others go on: with the index, or without one,
/// also after an error or a panic.
struct Mark<'a> {
    build: &'a Build,
    done: Option<Arc<PosIndex>>,
}

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        *self.build.stage() = self.done.take().map_or(Stage::Free, Stage::Done);
        self.build.changed.notify_all();
    }
}

impl Build {
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait for the index, or for the turn to build it.
    fn turn(&self, waiting: &AtomicUsize) -> Turn<'_> {
        let mut stage = self.stage();
        loop {
            if let Stage::Done(index) = &*stage {
                return Turn::Take(index.clone());
            }
            if matches!(*stage, Stage::Free) {
                *stage = Stage::Running;
                return Turn::Mine(Mark { build: self, done: None });
            }
            waiting.fetch_add(1, Ordering::SeqCst);
            stage = self.changed.wait(stage).unwrap_or_else(|e| e.into_inner());
            waiting.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl State {
    /// Whether a reader that noted this count sees the tables spoken of here.
    fn is_current(&self, noted: Option<u64>) -> bool {
        noted == Some(self.forgotten) && self.forgotten.is_multiple_of(2)
    }

    /// The build of this index, begun by someone or not.
    fn build_of(&mut self, table: &str, gen: i64) -> Arc<Build> {
        self.builds.retain(|b| b.strong_count() > 0);
        let same = |b: &Arc<Build>| b.table == table && b.gen == gen && b.forgotten == self.forgotten;
        if let Some(b) = self.builds.iter().filter_map(Weak::upgrade).find(same) {
            return b;
        }
        let b = Arc::new(Build { table: table.to_string(), gen, forgotten: self.forgotten, stage: Mutex::new(Stage::Free), changed: Condvar::new() });
        self.builds.push(Arc::downgrade(&b));
        b
    }
}

impl RowOrders {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Nothing known under the name `table` holds any more.
    pub fn forget(&self, table: &str) {
        let mut s = self.lock();
        s.known.remove(table);
        s.forgotten += 2;
    }

    pub(super) fn put_index(&self, table: &str, index: Arc<PosIndex>) {
        self.lock().known.entry(table.to_string()).or_default().put_index(index);
    }

    pub(super) fn put_tail(&self, table: &str, tail: Tail) {
        self.lock().known.entry(table.to_string()).or_default().put_tail(tail);
    }

    /// The index of `table` at `gen` for a reader: a ready one, the one somebody is building, or
    /// what `build` gives, which others then share. A reader of another table or generation does
    /// not wait, and neither does one that `may_wait` is false for.
    pub(super) fn share(&self, table: &str, gen: i64, noted: Option<u64>, may_wait: bool, build: impl FnOnce() -> Result<PosIndex>) -> Result<Arc<PosIndex>> {
        let together = {
            let mut s = self.lock();
            let current = s.is_current(noted);
            if let Some(index) = s.known.get(table).filter(|_| current).and_then(|k| k.index(gen)) {
                return Ok(index);
            }
            (current && may_wait).then(|| s.build_of(table, gen))
        };
        let index = match &together {
            None => Arc::new(build()?),
            Some(b) => match b.turn(&self.waiting) {
                Turn::Take(index) => return Ok(index),
                Turn::Mine(mut mark) => {
                    let index = Arc::new(build()?);
                    mark.done = Some(index.clone());
                    index
                }
            },
        };
        let mut s = self.lock();
        if s.is_current(noted) {
            s.known.entry(table.to_string()).or_default().put_index(index.clone());
        }
        Ok(index)
    }
}

/// From just before a change commits that takes or moves a name until [`RowOrders`] has forgotten
/// it. Readers whose snapshots open meanwhile build for themselves.
pub(crate) struct Forgetting(Arc<Shared>);

impl Drop for Forgetting {
    fn drop(&mut self) {
        self.0.orders.lock().forgotten += 1;
    }
}

impl Shared {
    pub(crate) fn forgetting(self: &Arc<Self>) -> Forgetting {
        self.orders.lock().forgotten += 1;
        Forgetting(self.clone())
    }
}

#[cfg(test)]
impl Shared {
    /// How many times a table that is not dense was read to build its index.
    pub(crate) fn index_builds(&self) -> usize {
        self.orders.builds.load(Ordering::SeqCst)
    }

    /// Readers that wait now for an index another one builds.
    pub(crate) fn index_waiters(&self) -> usize {
        self.orders.waiting.load(Ordering::SeqCst)
    }

    /// How many times a whole table was read for its last order key.
    pub(crate) fn last_key_reads(&self) -> usize {
        self.orders.last_key_reads.load(Ordering::SeqCst)
    }
}
