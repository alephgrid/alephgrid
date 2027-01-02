//! Counts the rows of a table by their order key, without sorting them.
//!
//! One statement counts the rows in each *bucket*: the keys that give the same whole number when
//! divided by the width of one chunk of appended rows. Division never goes down as the key goes
//! up, so a bucket is one unbroken range of keys, below zero too. Where many rows were put
//! between two neighbours a bucket is crowded. It is counted once more with a width that fits its
//! rows, and what is crowded still is cut by reading its keys in order: at most two more
//! statements for each crowded bucket, and only the rows of crowded places are sorted.

use anyhow::{bail, Result};
use duckdb::Connection;

use crate::sql::ident;
use crate::storage::{ORD, ORD_GAP};

/// A range of keys: its lowest and highest key that a row has, and its rows.
struct Piece {
    lo: i64,
    hi: i64,
    rows: u64,
}

impl Piece {
    /// Whether it is to be cut. Rows with one and the same key cannot be told apart.
    fn is_crowded(&self, chunk: u64) -> bool {
        self.rows > 2 * chunk && self.lo < self.hi
    }

    /// The width that would give `chunk` rows to each bucket if the keys were spread evenly.
    fn fitting_width(&self, chunk: u64) -> i64 {
        let keys = (self.hi as i128 - self.lo as i128 + 1) as u128;
        let width = (keys * chunk as u128).div_ceil(self.rows as u128);
        i64::try_from(width).unwrap_or(i64::MAX).max(1)
    }
}

/// The condition for keys from `lo` to `hi`.
pub(super) fn between(lo: i64, hi: i64) -> String {
    match (lo, hi) {
        (i64::MIN, i64::MAX) => "TRUE".into(),
        (i64::MIN, _) => format!("{ORD} <= {hi}"),
        (_, i64::MAX) => format!("{ORD} >= {lo}"),
        _ => format!("{ORD} BETWEEN {lo} AND {hi}"),
    }
}

/// The statement that counts the rows `condition` picks in buckets of `width` keys. The width is a
/// finished number: a product in the statement would be worked out in 32 bits.
fn counting(table: &str, width: i64, condition: &str) -> String {
    format!("SELECT count(*), min({ORD}), max({ORD}) FROM main.{} WHERE {condition} GROUP BY {ORD} // {width} ORDER BY 2", ident(table))
}

/// The keys a chunk stands for where rows were only appended.
fn bucket(chunk: u64) -> i64 {
    (chunk as i64).saturating_mul(ORD_GAP)
}

/// The first statement of a build, for a whole table.
#[cfg(test)]
pub(crate) fn count_statement(table: &str, chunk: u64) -> String {
    counting(table, bucket(chunk), "TRUE")
}

#[cfg(test)]
thread_local! {
    static RUN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Statements that counted or cut on this thread since the last call.
#[cfg(test)]
pub(crate) fn statements_run() -> usize {
    RUN.replace(0)
}

fn note_statement() {
    #[cfg(test)]
    RUN.set(RUN.get() + 1);
}

fn pieces(conn: &Connection, table: &str, width: i64, condition: &str) -> Result<Vec<Piece>> {
    note_statement();
    let mut stmt = conn.prepare(&counting(table, width, condition))?;
    let found = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?)))?;
    found
        .map(|row| match row? {
            (rows, Some(lo), Some(hi)) => Ok(Piece { lo, hi, rows: rows as u64 }),
            (rows, ..) => bail!("the position index of {table:?} cannot be built: {rows} of its rows have no place in the order; something other than Alephgrid changed the file"),
        })
        .collect()
}

/// Cut pieces of one crowded place by its keys in order. Each part has at most `2 × chunk` rows,
/// or a single key.
fn cut_in_order(conn: &Connection, table: &str, chunk: u64, crowded: &[&Piece]) -> Result<Vec<(i64, u64)>> {
    let (Some(first), Some(last)) = (crowded.first(), crowded.last()) else { return Ok(vec![]) };
    let each: Vec<String> = crowded.iter().map(|p| between(p.lo, p.hi)).collect();
    let starts: Vec<String> = crowded.iter().map(|p| p.lo.to_string()).collect();
    note_statement();
    // `above`: rows of these pieces before key `k`. A part begins where that passes a multiple of
    // `chunk`, and on both sides of a key with more rows than that.
    let sql = format!(
        "SELECT k, above FROM (
            SELECT k, n, (sum(n) OVER w - n)::BIGINT AS above, lag(n) OVER w AS prior
            FROM (SELECT {ORD} AS k, count(*) AS n FROM main.{} WHERE {} AND ({}) GROUP BY {ORD})
            WINDOW w AS (ORDER BY k)
         )
         WHERE prior IS NULL OR n > {chunk} OR prior > {chunk} OR above // {chunk} <> (above - prior) // {chunk} OR k IN ({})
         ORDER BY k",
        ident(table),
        between(first.lo, last.hi),
        each.join(" OR "),
        starts.join(", ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let cuts: Vec<(i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let total: u64 = crowded.iter().map(|p| p.rows).sum();
    let ends = cuts.iter().skip(1).map(|c| c.1 as u64).chain([total]);
    cuts.iter()
        .zip(ends)
        .map(|(&(lo, above), end)| end.checked_sub(above as u64).map(|rows| (lo, rows)).ok_or_else(|| super::out_of_date(table)))
        .collect()
}

/// Count the rows with keys from `lo` to `hi`, in order: the lowest key of each part and its rows.
/// A part has at most `2 × chunk` rows, unless they all have one key. Two parts beside each other
/// have more than `chunk` together.
pub(super) fn count(conn: &Connection, table: &str, chunk: u64, lo: i64, hi: i64) -> Result<Vec<(i64, u64)>> {
    let mut parts: Vec<(i64, u64)> = Vec::new();
    for p in pieces(conn, table, bucket(chunk), &between(lo, hi))? {
        if !p.is_crowded(chunk) {
            parts.push((p.lo, p.rows));
            continue;
        }
        let fitted = pieces(conn, table, p.fitting_width(chunk), &between(p.lo, p.hi))?;
        let (crowded, fine): (Vec<&Piece>, Vec<&Piece>) = fitted.iter().partition(|p| p.is_crowded(chunk));
        let mut here: Vec<(i64, u64)> = fine.iter().map(|p| (p.lo, p.rows)).collect();
        here.extend(cut_in_order(conn, table, chunk, &crowded)?);
        here.sort_unstable();
        parts.extend(here);
    }
    let mut joined: Vec<(i64, u64)> = Vec::new();
    for (lo, rows) in parts {
        match joined.last_mut() {
            Some(last) if last.1 + rows <= chunk => last.1 += rows,
            _ => joined.push((lo, rows)),
        }
    }
    Ok(joined)
}
