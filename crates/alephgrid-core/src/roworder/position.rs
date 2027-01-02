//! The position index of one table: [`PosIndex`].

use anyhow::{bail, Result};
use duckdb::Connection;

use super::build;
use crate::sql::ident;
use crate::storage::{ORD, ORD_GAP};

/// Target rows per chunk, outside tests of small tables.
const CHUNK: u64 = 1 << 16;

/// Positions → `_rf_ord` for one table generation.
#[derive(Debug, Clone)]
pub(crate) struct PosIndex {
    gen: i64,
    rows: u64,
    /// Target rows per chunk.
    chunk: u64,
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
        PosIndex { gen, rows, chunk: CHUNK, kind: IndexKind::Dense }
    }

    pub fn is_dense(&self) -> bool {
        matches!(self.kind, IndexKind::Dense)
    }

    /// Count the rows of `table`, by their order keys unless it is `dense` (see `build.rs`).
    pub fn build(conn: &Connection, table: &str, gen: i64, dense: bool) -> Result<PosIndex> {
        if dense {
            let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(table)), [], |r| r.get(0))?;
            return Ok(PosIndex::dense(gen, rows as u64));
        }
        Self::build_in_chunks(conn, table, gen, CHUNK)
    }

    /// [`Self::build`] of a table that is not dense, in chunks of about `chunk` rows.
    pub fn build_in_chunks(conn: &Connection, table: &str, gen: i64, chunk: u64) -> Result<PosIndex> {
        let (lo, count) = build::count(conn, table, chunk, i64::MIN, i64::MAX)?.into_iter().unzip();
        let mut index = PosIndex { gen, rows: 0, chunk, kind: IndexKind::Chunks { lo, count, start: vec![] } };
        index.recount();
        Ok(index)
    }

    /// Work out where each chunk starts, after counts changed.
    fn recount(&mut self) {
        if let IndexKind::Chunks { count, start, lo } = &mut self.kind {
            // Drop empty chunks: their keys fall to the chunk before, or to the first one left.
            let mut counts = count.iter();
            lo.retain(|_| counts.next().is_some_and(|c| *c > 0));
            count.retain(|c| *c > 0);
            if count.is_empty() {
                lo.push(i64::MIN);
                count.push(0);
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
                let chunk = self.chunk;
                let n = self.rows.div_ceil(chunk).max(1);
                let lo: Vec<i64> = (0..n).map(|i| if i == 0 { i64::MIN } else { (i * chunk) as i64 * ORD_GAP }).collect();
                let count: Vec<u64> = (0..n).map(|i| chunk.min(self.rows.saturating_sub(i * chunk))).collect();
                let mut out = PosIndex { gen: self.gen, rows: self.rows, chunk, kind: IndexKind::Chunks { lo, count, start: vec![] } };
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
                ord.ok_or_else(|| super::out_of_date(table))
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

    /// The order key of the last row, from the last chunk alone; `None` without rows.
    pub fn last_key(&self, conn: &Connection, table: &str) -> Result<Option<i64>> {
        match &self.kind {
            _ if self.rows == 0 => Ok(None),
            IndexKind::Dense => Ok(Some((self.rows - 1) as i64 * ORD_GAP)),
            IndexKind::Chunks { lo, .. } => {
                let from = lo[lo.len() - 1];
                let last: Option<i64> = conn.query_row(&format!("SELECT max({ORD}) FROM main.{} WHERE {ORD} >= {from}", ident(table)), [], |r| r.get(0))?;
                last.map(Some).ok_or_else(|| super::out_of_date(table))
            }
        }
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

    /// Cut chunks that grew beyond `4 × chunk` rows, so `OFFSET` scans stay short. Each is counted
    /// again in its own range.
    pub fn split_large(mut self, conn: &Connection, table: &str) -> Result<PosIndex> {
        let (chunk, most) = (self.chunk, 4 * self.chunk);
        if let IndexKind::Chunks { lo, count, .. } = &mut self.kind {
            if count.iter().all(|c| *c <= most) {
                return Ok(self);
            }
            let (mut los, mut counts) = (Vec::with_capacity(lo.len()), Vec::with_capacity(lo.len()));
            for (i, (&from, &rows)) in lo.iter().zip(count.iter()).enumerate() {
                if rows <= most {
                    los.push(from);
                    counts.push(rows);
                    continue;
                }
                let to = lo.get(i + 1).map_or(i64::MAX, |next| next - 1);
                let parts = build::count(conn, table, chunk, from, to)?;
                if parts.iter().map(|p| p.1).sum::<u64>() != rows {
                    return Err(super::out_of_date(table));
                }
                // Keys from the start of the chunk to its first row stay with the first part.
                los.extend(parts.iter().enumerate().map(|(k, p)| if k == 0 { from } else { p.0 }));
                counts.extend(parts.iter().map(|p| p.1));
            }
            (*lo, *count) = (los, counts);
        }
        self.recount();
        Ok(self)
    }

    pub fn gen(&self) -> i64 {
        self.gen
    }

    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// The same index for generation `gen`.
    pub fn at(mut self, gen: i64) -> PosIndex {
        self.gen = gen;
        self
    }

    /// The lowest key and the rows of each chunk.
    #[cfg(test)]
    pub fn chunks(&self) -> Vec<(i64, u64)> {
        match self.to_chunks().kind {
            IndexKind::Chunks { lo, count, .. } => lo.into_iter().zip(count).collect(),
            IndexKind::Dense => unreachable!("to_chunks gives chunks"),
        }
    }

    /// Check the index against the table: every chunk count, and that the
    /// dense invariant holds.
    #[cfg(test)]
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
