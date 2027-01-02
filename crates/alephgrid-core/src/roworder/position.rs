//! The position index of one table: [`PosIndex`].

use anyhow::{anyhow, bail, Result};
use duckdb::Connection;

use crate::sql::ident;
use crate::storage::{ORD, ORD_GAP};

/// Target rows per chunk.
pub(super) const CHUNK: u64 = 1 << 16;

/// Positions → `_rf_ord` for one table generation.
#[derive(Debug, Clone)]
pub(crate) struct PosIndex {
    pub(super) gen: i64,
    pub(super) rows: u64,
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
