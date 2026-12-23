//! S.09: charts placed on a sheet. Each chart reads a cell range of its sheet (first column
//! the categories, first row the series names) and sits over the grid at an anchor cell
//! with a size in grid pixels. Charts are kept per sheet (by its stable id) in the workbook;
//! their values are always read from the cells, so they follow every edit. XLSX files do not
//! carry them (the compatibility list says so).
//!
//! A chart may read a grouped Table instead of cells (`source`): the client then asks for the
//! report the source describes. Like every chart, it is kept as a setting of its sheet, so the
//! step journal (`steps.rs`) undoes and redoes each change.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheets::CellArea;
use crate::workbook::Workbook;

/// Kinds a sheet chart can be drawn as.
pub const CHART_KINDS: &[&str] = &["column", "bar", "line", "area", "scatter", "pie", "combo", "histogram"];
/// Charts per sheet.
pub const MAX_SHEET_CHARTS: usize = 50;
/// Rows of data a chart reads (categories).
pub const MAX_CHART_ROWS: u32 = 1_000;
/// Columns of data a chart reads (one category column plus series).
pub const MAX_CHART_COLUMNS: u32 = 21;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SheetChart {
    /// Chosen by the client; unique within the sheet.
    pub chart: String,
    pub kind: String,
    #[serde(default)]
    pub title: String,
    /// The data: first column categories, first row series names.
    pub data: CellArea,
    /// Top-left cell the chart is placed at, and its size in grid pixels.
    pub row: u32,
    pub column: u32,
    pub width: u32,
    pub height: u32,
    /// How it is drawn beyond its kind; what is left out is automatic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub options: Option<ChartOptions>,
    /// A grouped Table the chart reads instead of `data`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<ChartSource>,
}

/// How a chart draws its data.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, deny_unknown_fields)]
#[ts(optional_fields)]
pub struct ChartOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// Written after values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stacking: Option<Stacking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legend: Option<LegendPlace>,
    /// Whether the value axis starts at zero. Left out, it does for bars, columns and areas,
    /// whose size is what is read, and is fitted to the values for lines and scatter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zero: Option<bool>,
    /// Ends of the value axis, as typed: they win over `zero`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// The column of `data` that holds the categories.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<u32>,
    /// A logarithmic value axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<bool>,
    /// Numbers over the bars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<bool>,
    /// Series left out, by position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<Vec<u32>>,
    /// Names given to the series, by position; an empty one keeps the name in the data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// Series of a mixed chart drawn as lines, by position; the others are bars. Left out, all
    /// but the first are lines. An empty list says that none is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<u32>>,
    /// Series read on the right axis, by position. Left out, the chart chooses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_max: Option<f64>,
    /// Written after the values of the right axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_unit: Option<String>,
    /// How many buckets a histogram has, or how wide each is (which wins). Left out, automatic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bins: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin_size: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Stacking {
    None,
    Stacked,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LegendPlace {
    Auto,
    Top,
    Right,
    Bottom,
    None,
}

/// Grouped records of a Table, as a report reads them (`reports.rs`). A histogram names the
/// column it counts as its only group and has no measures (`buckets.rs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ChartSource {
    pub table: String,
    pub groups: Vec<String>,
    pub measures: Vec<crate::reports::Measure>,
    #[serde(default)]
    pub filters: Vec<crate::Filter>,
}

impl ChartOptions {
    fn check(&self) -> Result<()> {
        if [&self.subtitle, &self.unit, &self.right_unit].into_iter().flatten().any(|t| t.chars().count() > 200) {
            bail!("a chart's subtitle and units take at most 200 characters");
        }
        if [self.min, self.max, self.right_min, self.right_max].into_iter().flatten().any(|v| !v.is_finite()) {
            bail!("the ends of a chart's axis are numbers");
        }
        if self.category.is_some_and(|c| c >= MAX_CHART_COLUMNS) || [&self.hidden, &self.lines, &self.right].into_iter().flatten().any(|h| h.len() >= MAX_CHART_COLUMNS as usize || h.iter().any(|s| *s >= MAX_CHART_COLUMNS)) {
            bail!("a chart has at most {} series", MAX_CHART_COLUMNS - 1);
        }
        if self.names.as_ref().is_some_and(|n| n.len() >= MAX_CHART_COLUMNS as usize || n.iter().any(|t| t.chars().count() > 200)) {
            bail!("a series name takes at most 200 characters");
        }
        crate::buckets::check(self.bins, self.bin_size)
    }
}

impl SheetChart {
    fn check(&self) -> Result<()> {
        if self.chart.is_empty() || self.chart.len() > 64 {
            bail!("a chart needs an id of 1 to 64 characters");
        }
        if !CHART_KINDS.contains(&self.kind.as_str()) {
            bail!("unknown chart kind {:?}", self.kind);
        }
        if self.title.chars().count() > 200 {
            bail!("a chart title takes at most 200 characters");
        }
        if self.kind == "histogram" {
            if self.data.rows < 2 || self.data.columns < 1 {
                bail!("a histogram reads at least two rows of a column");
            }
        } else if self.data.rows < 2 || self.data.columns < 2 {
            bail!("a chart reads at least two rows and two columns (categories and a series)");
        }
        if self.data.rows > MAX_CHART_ROWS + 1 || self.data.columns > MAX_CHART_COLUMNS {
            bail!("a chart reads at most {MAX_CHART_ROWS} rows and {} series", MAX_CHART_COLUMNS - 1);
        }
        if self.data.row as u64 + self.data.rows as u64 > crate::sheets::MAX_ROWS as u64
            || self.data.column as u64 + self.data.columns as u64 > crate::sheets::MAX_COLUMNS as u64
            || self.row >= crate::sheets::MAX_ROWS
            || self.column >= crate::sheets::MAX_COLUMNS
        {
            bail!("the chart is outside the sheet");
        }
        if !(160..=2000).contains(&self.width) || !(120..=2000).contains(&self.height) {
            bail!("a chart is 160 to 2000 pixels wide and 120 to 2000 high");
        }
        if let Some(o) = &self.options {
            o.check()?;
        }
        Ok(())
    }
}

/// Every sheet's charts that read a Table, rewritten by `f` (a renamed table or column).
fn follow(conn: &duckdb::Connection, f: impl Fn(&mut ChartSource)) -> Result<()> {
    let mut stmt = conn.prepare("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_charts:')")?;
    let all = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    for (key, value) in all {
        let Ok(mut charts) = serde_json::from_str::<Vec<SheetChart>>(&value) else { continue };
        charts.iter_mut().filter_map(|c| c.source.as_mut()).for_each(&f);
        let now = serde_json::to_string(&charts)?;
        if now != value {
            crate::storage::meta_set(conn, &key, &now)?;
        }
    }
    Ok(())
}

/// Charts of a renamed table read it under its new name.
pub(crate) fn rename_table(conn: &duckdb::Connection, from: &str, to: &str) -> Result<()> {
    follow(conn, |s| {
        if s.table.eq_ignore_ascii_case(from) {
            s.table = to.to_string();
        }
    })
}

/// Charts of a renamed column read it under its new name.
pub(crate) fn rename_column(conn: &duckdb::Connection, table: &str, from: &str, to: &str) -> Result<()> {
    follow(conn, |s| {
        if s.table.eq_ignore_ascii_case(table) {
            let groups = s.groups.iter_mut();
            let measures = s.measures.iter_mut().filter_map(|m| m.value.as_mut());
            for name in groups.chain(measures).chain(s.filters.iter_mut().map(|f| &mut f.column)).filter(|n| n.as_str() == from) {
                *name = to.to_string();
            }
        }
    })
}

fn key(sheet_id: u32) -> String {
    format!("sheet_charts:{sheet_id}")
}

impl Workbook {
    /// The charts placed on a sheet.
    pub fn sheet_charts(&self, sheet: u32) -> Result<Vec<SheetChart>> {
        let id = { let s = self.sheets(); s.info(sheet)?; s.sheet_id(sheet)? };
        Ok(crate::storage::meta_get(&self.conn, &key(id))?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }

    /// Replace a sheet's charts (at most [`MAX_SHEET_CHARTS`]).
    pub fn set_sheet_charts(&mut self, sheet: u32, charts: Vec<SheetChart>) -> Result<()> {
        if charts.len() > MAX_SHEET_CHARTS {
            bail!("a sheet holds at most {MAX_SHEET_CHARTS} charts");
        }
        self.expect_unlocked(sheet)?;
        let mut ids = std::collections::HashSet::new();
        for c in &charts {
            c.check()?;
            if !ids.insert(c.chart.as_str()) {
                bail!("two charts share the id {:?}", c.chart);
            }
        }
        // A source must be a report that can be read now. One that was good when it was placed
        // stays as it is (its table may be gone since), so other charts can still change.
        let before = self.sheet_charts(sheet)?;
        for c in charts.iter().filter(|c| c.source.is_some()) {
            if !before.iter().any(|b| b.chart == c.chart && b.source == c.source && b.kind == c.kind) {
                let s = c.source.as_ref().expect("filtered");
                if c.kind == "histogram" {
                    // It counts the numbers of the one column it names.
                    let [column] = s.groups.as_slice() else { bail!("a histogram of a table counts one column") };
                    crate::buckets::numbers_sql(&self.db(), &s.table, column, &s.filters)?;
                    continue;
                }
                if s.groups.is_empty() {
                    bail!("a chart of a table groups it by at least one column");
                }
                crate::reports::compile_report(&self.db(), &s.table, &s.groups, &s.measures, &[], false, &s.filters, None, &[])?;
            }
        }
        let id = { let s = self.sheets(); s.info(sheet)?; s.sheet_id(sheet)? };
        let json = serde_json::to_string(&charts)?;
        self.mutating("set_sheet_charts", None, |wb| wb.set_sheet_setting(id, "charts", &key(id), &json))
    }
}

impl crate::workbook::Reader {
    /// The charts placed on a sheet (S.09).
    pub fn sheet_charts(&self, sheet: u32) -> Result<Vec<SheetChart>> {
        let id = { let s = self.sheets(); s.info(sheet)?; s.sheet_id(sheet)? };
        Ok(crate::storage::meta_get(&self.conn, &key(id))?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }
}
