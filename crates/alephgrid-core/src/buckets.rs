//! How the numbers of a Table's column are spread: a histogram, counted by one grouped query
//! however many records there are. A chart of cells counts them in the browser with the same
//! rules (`histogramOf` in `web/src/charts.ts`), so both draw alike.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::reads::{filter_sql, Db};
use crate::sql::ident;
use crate::{Filter, Reader};

/// Most buckets a histogram has.
pub const MAX_BUCKETS: u32 = 100;

/// Buckets of one width. Each holds its start and not its end; the last one holds both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Buckets {
    /// Where the first one starts, and how wide each is.
    pub from: f64,
    pub size: f64,
    /// How many numbers are in each.
    pub counts: Vec<u64>,
    /// The smallest and the largest number.
    pub low: f64,
    pub high: f64,
    /// Every number is a whole one.
    pub whole: bool,
}

/// The first of 1, 2, 5, 10, 20, ... that is not less than `least`.
fn round_up(least: f64) -> f64 {
    let mag = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * mag).find(|v| *v >= least * (1.0 - 1e-9)).unwrap_or(least)
}

/// Where the buckets of `n` numbers from `low` to `high` start, their width and how many.
fn plan(n: u64, low: f64, high: f64, whole: bool, bins: Option<u32>, bin_size: Option<f64>) -> Result<(f64, f64, f64)> {
    let span = if high > low { high - low } else if whole { 1.0 } else if low != 0.0 { low.abs() } else { 1.0 };
    let along = |size: f64| {
        let from = (low / size + 1e-9).floor() * size;
        let count = ((high - from) / size - 1e-9).ceil().max(1.0);
        // A largest value on an edge starts a bucket of its own only for whole numbers.
        let own = whole && size.fract() == 0.0 && from + count * size <= high;
        (from, size, count + if own { 1.0 } else { 0.0 })
    };
    let made = match (bin_size, bins) {
        (Some(size), _) => along(size),
        (None, Some(count)) => (low, span / count as f64, count as f64),
        (None, None) => {
            let wanted = ((n as f64).log2().ceil() + 1.0).clamp(5.0, 24.0);
            let size = round_up(span / wanted);
            along(if whole { size.max(1.0).ceil() } else { size })
        }
    };
    if made.2.is_nan() || made.2 > MAX_BUCKETS as f64 {
        bail!("that makes {:.0} buckets, and a histogram has at most {MAX_BUCKETS}; choose a larger bucket size", made.2);
    }
    Ok(made)
}

/// The numbers in buckets, or `None` when there are none.
pub(crate) fn count(values: &[f64], bins: Option<u32>, bin_size: Option<f64>) -> Result<Option<Buckets>> {
    let (low, high) = values.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(*v), h.max(*v)));
    if values.is_empty() {
        return Ok(None);
    }
    let whole = values.iter().all(|v| v.fract() == 0.0);
    let (from, size, count) = plan(values.len() as u64, low, high, whole, bins, bin_size)?;
    let mut counts = vec![0u64; count as usize];
    for v in values {
        counts[((v - from) / size + 1e-9).floor().clamp(0.0, count - 1.0) as usize] += 1;
    }
    Ok(Some(Buckets { from, size, counts, low, high, whole }))
}

/// Refuse a number or a size of buckets that means nothing.
pub(crate) fn check(bins: Option<u32>, bin_size: Option<f64>) -> Result<()> {
    if bins.is_some_and(|b| b == 0 || b > MAX_BUCKETS) {
        bail!("a histogram has 1 to {MAX_BUCKETS} buckets");
    }
    if bin_size.is_some_and(|s| !s.is_finite() || s <= 0.0) {
        bail!("the size of a bucket is a number above zero");
    }
    Ok(())
}

/// The numbers a histogram of `column` counts, as a query with one column `v`.
pub(crate) fn numbers_sql(db: &Db, table: &str, column: &str, filters: &[Filter]) -> Result<String> {
    if filters.len() > crate::reports::MAX_FILTERS {
        bail!("at most {} filters", crate::reports::MAX_FILTERS);
    }
    let all = db.columns(table)?;
    let find = |name: &str| all.iter().find(|c| c.name == name).ok_or_else(|| anyhow::anyhow!("unknown column {name:?} in {table}"));
    let c = find(column)?;
    if !c.kind.is_numeric() {
        bail!("a histogram counts numbers; {column:?} is {}", c.sql_type);
    }
    let conditions = filters.iter().map(|f| filter_sql(db.conn, table, find(&f.column)?, f)).collect::<Result<Vec<_>>>()?;
    let rows = if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) };
    Ok(format!("SELECT v FROM (SELECT CAST({} AS DOUBLE) AS v FROM ({}) t{rows}) WHERE v IS NOT NULL AND isfinite(v)", ident(column), db.relation(table)?))
}

impl Reader {
    /// The numbers of a Table's column in buckets, or `None` when it holds none.
    pub fn table_buckets(&self, table: &str, column: &str, filters: &[Filter], bins: Option<u32>, bin_size: Option<f64>) -> Result<Option<Buckets>> {
        check(bins, bin_size)?;
        let db = self.db();
        db.snapshot(|| {
            let numbers = numbers_sql(&db, table, column, filters)?;
            let (n, low, high, whole) = db.conn.query_row(
                &format!("SELECT count(*), coalesce(min(v), 0), coalesce(max(v), 0), coalesce(bool_and(v = round(v)), false) FROM ({numbers})"),
                [],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, bool>(3)?)),
            )?;
            if n == 0 {
                return Ok(None);
            }
            let (from, size, count) = plan(n, low, high, whole, bins, bin_size)?;
            let mut counts = vec![0u64; count as usize];
            let mut stmt = db.conn.prepare(&format!(
                "SELECT CAST(greatest(0, least({}, floor((v - ({from:?}::DOUBLE)) / {size:?}::DOUBLE + 1e-9))) AS BIGINT) AS b, count(*) FROM ({numbers}) GROUP BY b",
                count - 1.0
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                counts[r.get::<_, i64>(0)? as usize] = r.get::<_, i64>(1)? as u64;
            }
            Ok(Some(Buckets { from, size, counts, low, high, whole }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_round_and_bounded() {
        assert_eq!([0.03, 1.0, 1.1, 4.0, 7.0].map(round_up), [0.05, 1.0, 2.0, 5.0, 10.0]);
        assert_eq!(plan(100, 0.0, 99.0, true, None, None).unwrap(), (0.0, 20.0, 5.0));
        assert_eq!(plan(3, 1.0, 10.0, true, None, Some(5.0)).unwrap(), (0.0, 5.0, 3.0), "ten starts a bucket of its own");
        assert_eq!(plan(3, 1.0, 11.0, true, Some(4), None).unwrap(), (1.0, 2.5, 4.0));
        assert_eq!(plan(1, 7.0, 7.0, true, None, None).unwrap().2, 1.0);
        assert!(plan(3, 0.0, 1e9, true, None, Some(1.0)).is_err());
        assert!(check(Some(0), None).is_err() && check(None, Some(-1.0)).is_err() && check(Some(100), Some(0.5)).is_ok());
    }
}
