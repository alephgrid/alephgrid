//! What a chart reads from the single records of a Table, however many there are: a sample of
//! points for scatter and bubble charts, and the quarters of a column for box charts. Both are
//! worked out in DuckDB; the browser gets a bounded answer that says how much it stands for.

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::reads::{filter_sql, Db};
use crate::sql::ident;
use crate::{Filter, Reader};

/// Points a chart of records draws.
pub const MAX_POINTS: u32 = 1_000;
/// Boxes in one chart.
pub const MAX_BOXES: usize = 60;
/// Single far values drawn for each box.
const FAR: u32 = 20;

/// Records as points. A larger Table gives a sample that is the same each time, together with
/// the records at the ends of every axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PointSample {
    /// The numbers of the asked columns, one list for each record.
    pub points: Vec<Vec<f64>>,
    /// Records with a number in each of the columns.
    pub total: u64,
}

/// How the numbers of one group are spread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct BoxGroup {
    /// The group; empty for records without one, and when there are no groups.
    pub name: String,
    pub count: u64,
    /// The quarters (between two values, in proportion).
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    pub mean: f64,
    /// The furthest values within one and a half times the box from its edges.
    pub low: f64,
    pub high: f64,
    /// Values further out: how many, and the furthest of them.
    pub outside: u64,
    pub far: Vec<f64>,
}

/// Cells of a sheet named by its stable id, for a chart that stands on another sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ChartCells {
    /// As the cells show them, and the numbers among them.
    pub text: Vec<Vec<String>>,
    pub numbers: Vec<Vec<Option<f64>>>,
}

/// Kinds that read the records of a Table one by one when no measures are given. The columns
/// are then named as the groups: a histogram its values; a box chart its values last, after an
/// optional group; a scatter chart across and up; a bubble chart across, up and size.
pub const RECORD_KINDS: &[&str] = &["histogram", "box", "scatter", "bubble"];

/// Refuse a chart of records that cannot be read.
pub(crate) fn check_source(db: &Db, kind: &str, s: &crate::ChartSource) -> Result<()> {
    match (kind, s.groups.as_slice()) {
        ("histogram", [column]) => crate::buckets::numbers_sql(db, &s.table, column, &s.filters).map(drop),
        ("histogram", _) => bail!("a histogram of a table counts one column"),
        ("box", [value]) => values_sql(db, &s.table, value, None, &s.filters).map(drop),
        ("box", [by, value]) => values_sql(db, &s.table, value, Some(by), &s.filters).map(drop),
        ("box", _) => bail!("a box chart of a table reads one column of numbers, after an optional group"),
        ("scatter", [_, _]) | ("bubble", [_, _, _]) => points_sql(db, &s.table, &s.groups, &s.filters).map(drop),
        ("scatter", _) => bail!("a scatter chart of records reads two columns"),
        ("bubble", _) => bail!("a bubble chart of records reads three columns"),
        _ => bail!("a chart of a table groups it by at least one column"),
    }
}

fn conditions(db: &Db, all: &[crate::Column], table: &str, filters: &[Filter]) -> Result<Vec<String>> {
    if filters.len() > crate::reports::MAX_FILTERS {
        bail!("at most {} filters", crate::reports::MAX_FILTERS);
    }
    filters.iter().map(|f| filter_sql(db.conn, table, find(all, table, &f.column)?, f)).collect()
}

fn find<'a>(all: &'a [crate::Column], table: &str, name: &str) -> Result<&'a crate::Column> {
    all.iter().find(|c| c.name == name).ok_or_else(|| anyhow!("unknown column {name:?} in {table}"))
}

fn numeric(c: &crate::Column) -> Result<String> {
    if !c.kind.is_numeric() {
        bail!("this chart reads numbers; {:?} is {}", c.name, c.sql_type);
    }
    Ok(format!("CAST({} AS DOUBLE)", ident(&c.name)))
}

fn rows_where(conditions: Vec<String>) -> String {
    if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) }
}

/// Records as `id, c0, c1, ...`, those with a finite number in every column.
fn points_sql(db: &Db, table: &str, columns: &[String], filters: &[Filter]) -> Result<String> {
    if !(2..=3).contains(&columns.len()) {
        bail!("points have two or three numbers");
    }
    let all = db.columns(table)?;
    let picked = columns.iter().enumerate().map(|(i, c)| Ok(format!("{} AS c{i}", numeric(find(&all, table, c)?)?))).collect::<Result<Vec<_>>>()?;
    let whole = (0..columns.len()).map(|i| format!("c{i} IS NOT NULL AND isfinite(c{i})")).collect::<Vec<_>>();
    Ok(format!(
        "SELECT * FROM (SELECT _rf_id AS id, {} FROM ({}) t{}) WHERE {}",
        picked.join(", "),
        db.relation(table)?,
        rows_where(conditions(db, &all, table, filters)?),
        whole.join(" AND ")
    ))
}

/// Values as `g, v`, the finite ones.
fn values_sql(db: &Db, table: &str, value: &str, by: Option<&str>, filters: &[Filter]) -> Result<String> {
    let all = db.columns(table)?;
    let group = match by {
        Some(b) => ident(&find(&all, table, b)?.name),
        None => "''".to_string(),
    };
    Ok(format!(
        "SELECT * FROM (SELECT {group} AS g, {} AS v FROM ({}) t{}) WHERE v IS NOT NULL AND isfinite(v)",
        numeric(find(&all, table, value)?)?,
        db.relation(table)?,
        rows_where(conditions(db, &all, table, filters)?)
    ))
}

impl Reader {
    /// The cells a chart on another sheet reads. A hidden sheet still feeds its charts.
    pub fn chart_cells(&self, sheet_id: u32, area: &crate::CellArea) -> Result<ChartCells> {
        area.check("chart")?;
        if area.rows > crate::sheetcharts::MAX_CHART_ROWS + 1 || area.columns > crate::sheetcharts::MAX_CHART_ROWS {
            bail!("a chart reads at most {} rows", crate::sheetcharts::MAX_CHART_ROWS);
        }
        let s = self.sheets();
        let hidden = s.hidden_sheets();
        // Sheets that the engine keeps for itself are in neither list: they are not found.
        let index = s.every_sheet().iter().enumerate().position(|(i, (id, name))| *id == sheet_id && (s.info(i as u32).is_ok() || hidden.contains(name)))
            .ok_or_else(|| anyhow!("the sheet this chart reads was deleted"))? as u32;
        let numbers = s.numbers_any(index, area)?;
        let block = s.fetch_any(index, area.row, area.rows, area.column, area.columns)?;
        let shown = |r: usize, c: usize| block.rows.get(r).and_then(|line| line.get(c)).and_then(|cell| cell.as_ref()).map(|cell| cell.0.clone()).unwrap_or_default();
        let text = (0..area.rows as usize).map(|r| (0..area.columns as usize).map(|c| shown(r, c)).collect()).collect();
        Ok(ChartCells { text, numbers })
    }

    /// Records as points, at most [`MAX_POINTS`] and the few at the ends of the axes.
    pub fn table_points(&self, table: &str, columns: &[String], filters: &[Filter]) -> Result<PointSample> {
        let db = self.db();
        db.snapshot(|| {
            let from = points_sql(&db, table, columns, filters)?;
            let n = columns.len();
            let total = db.conn.query_row(&format!("SELECT count(*) FROM ({from})"), [], |r| r.get::<_, i64>(0))? as u64;
            let list = (0..n).map(|i| format!("c{i}")).collect::<Vec<_>>().join(", ");
            let sql = if total <= MAX_POINTS as u64 {
                format!("SELECT {list} FROM ({from}) ORDER BY id")
            } else {
                let ends = (0..n).flat_map(|i| [format!("arg_min(id, c{i})"), format!("arg_max(id, c{i})")]).collect::<Vec<_>>().join(", ");
                format!(
                    "WITH p AS ({from}), chosen AS (SELECT unnest([{ends}]) AS id FROM p UNION (SELECT id FROM p ORDER BY hash(id), id LIMIT {MAX_POINTS})) \
                     SELECT {list} FROM p WHERE id IN (SELECT id FROM chosen) ORDER BY id"
                )
            };
            let mut stmt = db.conn.prepare(&sql)?;
            let points = stmt.query_map([], |r| (0..n).map(|i| r.get::<_, f64>(i)).collect::<duckdb::Result<Vec<f64>>>())?.collect::<duckdb::Result<Vec<_>>>()?;
            Ok(PointSample { points, total })
        })
    }

    /// The quarters, the reach and the far values of a column, for each value of `by`.
    pub fn table_boxes(&self, table: &str, column: &str, by: Option<&str>, filters: &[Filter]) -> Result<Vec<BoxGroup>> {
        let db = self.db();
        db.snapshot(|| {
            let from = values_sql(&db, table, column, by, filters)?;
            let boxes = format!(
                "q AS (SELECT g, count(*) AS n, quantile_cont(v, 0.25) AS a, quantile_cont(v, 0.5) AS m, quantile_cont(v, 0.75) AS b, avg(v) AS mean \
                 FROM ({from}) GROUP BY g ORDER BY g NULLS LAST LIMIT {})",
                MAX_BOXES + 1
            );
            // Whether a value lies further out than a whisker reaches.
            let out = "(s.v < q.a - 1.5 * (q.b - q.a) OR s.v > q.b + 1.5 * (q.b - q.a))";
            let mut stmt = db.conn.prepare(&format!(
                "WITH {boxes} SELECT coalesce(CAST(q.g AS VARCHAR), ''), any_value(q.n), any_value(q.a), any_value(q.m), any_value(q.b), any_value(q.mean), \
                 coalesce(min(s.v) FILTER (NOT {out}), any_value(q.a)), coalesce(max(s.v) FILTER (NOT {out}), any_value(q.b)), count(*) FILTER ({out}) \
                 FROM ({from}) s JOIN q ON s.g IS NOT DISTINCT FROM q.g GROUP BY q.g ORDER BY q.g NULLS LAST"
            ))?;
            let mut groups = stmt
                .query_map([], |r| {
                    Ok(BoxGroup {
                        name: r.get(0)?,
                        count: r.get::<_, i64>(1)? as u64,
                        q1: r.get(2)?,
                        median: r.get(3)?,
                        q3: r.get(4)?,
                        mean: r.get(5)?,
                        low: r.get(6)?,
                        high: r.get(7)?,
                        outside: r.get::<_, i64>(8)? as u64,
                        far: Vec::new(),
                    })
                })?
                .collect::<duckdb::Result<Vec<_>>>()?;
            if groups.len() > MAX_BOXES {
                bail!("that makes more than {MAX_BOXES} boxes; group by a column with fewer different values");
            }
            if groups.iter().any(|g| g.outside > 0) {
                // The place of each group in the list above, so that names need not be unique.
                let mut stmt = db.conn.prepare(&format!(
                    "WITH {boxes}, placed AS (SELECT *, row_number() OVER (ORDER BY g NULLS LAST) AS i FROM q) \
                     SELECT i, v FROM (SELECT q.i, s.v, row_number() OVER (PARTITION BY q.i ORDER BY abs(s.v - q.m) DESC, s.v) AS far FROM ({from}) s JOIN placed q ON s.g IS NOT DISTINCT FROM q.g WHERE {out}) \
                     WHERE far <= {FAR} ORDER BY i, v"
                ))?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    if let Some(g) = groups.get_mut(r.get::<_, i64>(0)? as usize - 1) {
                        g.far.push(r.get(1)?);
                    }
                }
            }
            Ok(groups)
        })
    }
}
