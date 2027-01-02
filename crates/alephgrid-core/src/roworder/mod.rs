//! Where the rows of a table stand.
//!
//! Display order is the order of `_rf_ord`. A table whose rows were only ever appended is
//! *dense*: row `p` has `_rf_ord = p × ORD_GAP`, so a position is arithmetic and a window
//! is a zone-map-pruned range scan. Otherwise a [`PosIndex`] splits the order into chunks
//! of about 65,536 rows, each identified by its lowest `_rf_ord`; finding position `p`
//! is a binary search over chunk counts plus one `LIMIT 1 OFFSET k` query inside one
//! chunk. Inserts and deletes update chunk counts; nothing renumbers the table.
//!
//! An index is counted, not sorted (`build.rs`). Readers that need the same one share one build,
//! and a change keeps its own until it commits (`shared.rs`). Rows put at the end need the last
//! order key and no index ([`Db::end_of`]). Where many records stand is asked in one statement
//! ([`Db::places`]).

mod build;
mod position;
mod shared;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::{anyhow, Result};

#[cfg(test)]
pub(crate) use build::{count_statement, statements_run};
pub(crate) use position::PosIndex;
pub(crate) use shared::{Asks, Forgetting, OwnOrders, RowOrders};

use crate::reads::Db;
use crate::sql::ident;
use crate::storage::{self, TableMeta, ID, ORD, ORD_GAP};
use crate::Workbook;
use shared::Tail;

fn out_of_date(table: &str) -> anyhow::Error {
    anyhow!("position index of {table:?} is out of date")
}

/// The end of a table, where a change puts rows (see [`Db::end_of`]).
pub(crate) struct End {
    /// The order key of the first new row, the only one known to be left. The rest follow
    /// [`ORD_GAP`] apart.
    pub first_key: i64,
    rows: u64,
    /// The index before the rows, if one was ready.
    index: Option<Arc<PosIndex>>,
}

impl Db<'_> {
    /// The table's position index as of this snapshot.
    pub fn index(&self, table: &str) -> Result<Arc<PosIndex>> {
        if matches!(self.asks, Asks::Reader { .. }) && !self.in_txn && !self.in_snapshot.get() {
            // Its generation and its rows are to be of one moment.
            return self.snapshot(|| self.index(table));
        }
        let meta = storage::table_meta(self.conn, table)?;
        let orders = &self.shared.orders;
        let build = || {
            if !meta.dense {
                crate::faults::check("position_index")?;
                orders.builds.fetch_add(1, Ordering::SeqCst);
            }
            PosIndex::build(self.conn, table, meta.gen, meta.dense)
        };
        match &self.asks {
            // Counting a dense table takes no time worth a wait.
            Asks::Reader { seen } => seen.index(table, meta.gen, |noted| orders.share(table, meta.gen, noted, !meta.dense, build)),
            Asks::Writer { own, in_change } => {
                if let Some(index) = self.ready_index(table, meta.gen) {
                    return Ok(index);
                }
                let index = Arc::new(build()?);
                match in_change {
                    true => own.borrow_mut().known(table).put_index(index.clone()),
                    false => orders.put_index(table, index.clone()),
                }
                Ok(index)
            }
        }
    }

    /// How many rows of `table` are above each of these records in its own order, or `None` for a
    /// record it does not have. To be asked inside a snapshot or a change, so that the records and
    /// the index are of one moment.
    pub fn places(&self, table: &str, records: &[i64]) -> Result<Vec<Option<u64>>> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let list = records.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        let mut stmt = self.conn.prepare(&format!("SELECT {ID}, {ORD} FROM main.{} WHERE {ID} IN ({list})", ident(table)))?;
        let keys: HashMap<i64, i64> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        if keys.is_empty() {
            return Ok(vec![None; records.len()]);
        }
        let found: Vec<i64> = records.iter().filter_map(|id| keys.get(id).copied()).collect();
        let mut places = self.index(table)?.positions(self.conn, table, &found)?.into_iter();
        Ok(records.iter().map(|id| keys.get(id).and_then(|_| places.next())).collect())
    }

    fn ready_index(&self, table: &str, gen: i64) -> Option<Arc<PosIndex>> {
        self.asks.writer_knows(&self.shared.orders, table, |k| k.index(gen))
    }

    /// Whether the writer finds the position of a row of `table` without counting its rows.
    pub fn has_index(&self, table: &str) -> Result<bool> {
        let meta = storage::table_meta(self.conn, table)?;
        Ok(meta.dense || self.ready_index(table, meta.gen).is_some())
    }

    /// Where a change puts rows after the last of the `rows` that `table` has. Builds no index:
    /// the key is known from the index or the append before, or is read from the table.
    pub fn end_of(&self, table: &str, meta: &TableMeta, rows: u64) -> Result<End> {
        if meta.dense {
            return Ok(End { first_key: rows as i64 * ORD_GAP, rows, index: Some(Arc::new(PosIndex::dense(meta.gen, rows))) });
        }
        let index = self.ready_index(table, meta.gen);
        let orders = &self.shared.orders;
        let tail = self.asks.writer_knows(orders, table, |k| k.tail(meta.gen)).filter(|t| t.rows == rows);
        let last = match (tail, &index) {
            _ if rows == 0 => None,
            (Some(t), _) => Some(t.last),
            (None, Some(i)) => i.last_key(self.conn, table)?,
            (None, None) => {
                orders.last_key_reads.fetch_add(1, Ordering::SeqCst);
                let last: Option<i64> = self.conn.query_row(&format!("SELECT max({ORD}) FROM main.{}", ident(table)), [], |r| r.get(0))?;
                Some(last.ok_or_else(|| out_of_date(table))?)
            }
        };
        let first_key = match last {
            None => 0,
            Some(key) => key.checked_add(ORD_GAP).ok_or_else(|| anyhow!("cannot place more rows here; the table's order keys are exhausted"))?,
        };
        Ok(End { first_key, rows, index })
    }

    /// `n` rows were put at `end` of `table`, and its generation was raised for them.
    pub fn appended(&self, table: &str, end: End, n: u64) -> Result<()> {
        let gen = storage::table_meta(self.conn, table)?.gen;
        let Asks::Writer { own, in_change: true } = &self.asks else { return Ok(()) };
        let mut own = own.borrow_mut();
        let known = own.known(table);
        if let Some(index) = end.index {
            known.put_index(Arc::new(index.appended(n).at(gen)));
        }
        let rows = end.rows + n;
        if rows > 0 {
            known.put_tail(Tail { gen, rows, last: end.first_key + (n as i64 - 1) * ORD_GAP });
        }
        Ok(())
    }

    /// `index` is how the rows of `table` stand after what the change just did to them, and the
    /// table's generation was raised for it.
    pub fn keep_index(&self, table: &str, index: PosIndex) -> Result<()> {
        let gen = storage::table_meta(self.conn, table)?.gen;
        if let Asks::Writer { own, in_change: true } = &self.asks {
            own.borrow_mut().known(table).put_index(Arc::new(index.at(gen)));
        }
        Ok(())
    }
}

impl Workbook {
    /// The change has committed: share what it knows of the tables as they are now. What it knew of
    /// a generation between is dropped.
    pub(crate) fn share_own_orders(&mut self) {
        for (table, known) in std::mem::take(self.own_orders.get_mut()).into_known() {
            let Ok(meta) = storage::table_meta(&self.conn, &table) else { continue };
            if let Some(tail) = known.tail(meta.gen) {
                self.shared.orders.put_tail(&table, tail);
            }
            if let Some(index) = known.index(meta.gen) {
                drop(known);
                if let Ok(index) = Arc::unwrap_or_clone(index).split_large(&self.conn, &table) {
                    self.shared.orders.put_index(&table, Arc::new(index));
                }
            }
        }
    }
}
