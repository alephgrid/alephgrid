//! S.09: charts placed on a sheet. Each chart reads a cell range of its sheet (first column
//! the categories, first row the series names) and sits over the grid at an anchor cell
//! with a size in grid pixels. Charts are kept per sheet (by its stable id) in the workbook;
//! their values are always read from the cells, so they follow every edit. XLSX files carry
//! the kinds the format has (`xlsxparts/charts.rs`); the compatibility list names the others.
//!
//! A chart may read a grouped Table instead of cells (`source`): the client then asks for the
//! report the source describes. Like every chart, it is kept as a setting of its sheet, so the
//! step journal (`steps.rs`) undoes and redoes each change.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::chartstyle::{ErrorBars, LabelPart, LabelPlace, Trend};
use crate::sheets::CellArea;
use crate::workbook::Workbook;

/// Kinds a sheet chart can be drawn as.
pub const CHART_KINDS: &[&str] = &["column", "bar", "line", "area", "scatter", "pie", "combo", "histogram",
    "waterfall", "funnel", "treemap", "sunburst", "radar", "bubble", "stock", "box", "pareto", "gauge"];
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
    /// The sheet (its stable id) whose cells `data` names, when it is another one than the
    /// chart stands on: a chart that was moved still reads its own cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub data_sheet: Option<u32>,
    /// The chart fills its sheet, in place of standing over the cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fill: Option<bool>,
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
    /// Trendlines, each of one series.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trends: Option<Vec<Trend>>,
    /// Error bars, by series.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<ErrorBars>>,
    /// What data labels say, in this order. Left out, the value (a pie: the percent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_show: Option<Vec<LabelPart>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_place: Option<LabelPlace>,
    /// The number format of the labels, as cells have it: `#,##0.0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_format: Option<String>,
    /// The lines across the plot from the value axis (shown when left out), those from the
    /// category axis, and finer ones between the steps of the value axis (hidden when left out).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_value: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_category: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_minor: Option<bool>,
    /// Logarithmic horizontal axis (scatter and bubble), and right axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_x: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_log: Option<bool>,
    /// Colours of the series, or of the slices of a pie, by position: `theme:0` to `theme:19`, `#RRGGBB`, or empty for the
    /// usual one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors: Option<Vec<String>>,
    /// A pie with a hole, in percent of its width: a doughnut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hole: Option<u32>,
    /// Lines curve through their points, and show a mark on each.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smooth: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markers: Option<bool>,
    /// Waterfall: categories that are totals and stand on zero, by position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totals: Option<Vec<u32>>,
    /// Treemap and sunburst: how many of the first columns are levels. Left out, those that hold
    /// words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub levels: Option<u32>,
    /// Gauge: the value to reach.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<f64>,
    /// Box: mark the mean, and show single far values. Both are shown when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outliers: Option<bool>,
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
    Left,
}

/// Grouped records of a Table, as a report reads them (`reports.rs`). A histogram names the
/// column it counts as its only group and has no measures (`buckets.rs`); box, scatter and
/// bubble charts without measures read single records too (`chartdata.rs`).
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
    pub(crate) fn check(&self) -> Result<()> {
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
        crate::chartstyle::check(self)?;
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
        if self.kind == "histogram" || self.kind == "box" {
            if self.data.rows < 2 || self.data.columns < 1 {
                bail!("a histogram and a box chart read at least two rows of a column");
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
        self.expect_objects_open(sheet)?;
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
                if c.kind == "histogram" || (s.measures.is_empty() && crate::chartdata::RECORD_KINDS.contains(&c.kind.as_str())) {
                    crate::chartdata::check_source(&self.db(), &c.kind, s)?;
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

    /// Move a chart to another sheet, where it goes on reading the cells it reads now. With
    /// `fill` it takes the whole sheet; otherwise it stands right of what is there.
    pub fn move_chart(&mut self, sheet: u32, chart: &str, to: u32, fill: bool) -> Result<()> {
        let mut from = self.sheet_charts(sheet)?;
        let at = from.iter().position(|c| c.chart == chart).ok_or_else(|| anyhow::anyhow!("this sheet has no chart {chart:?}"))?;
        if sheet == to {
            bail!("the chart is on this sheet already");
        }
        let (home, target, used) = { let s = self.sheets(); (s.sheet_id(sheet)?, s.sheet_id(to)?, s.info(to)?.columns) };
        let mut c = from.remove(at);
        if c.source.is_none() || c.options.iter().flat_map(|o| o.errors.iter().flatten()).any(|e| e.plus.is_some() || e.minus.is_some()) {
            let read = c.data_sheet.unwrap_or(home);
            c.data_sheet = (read != target).then_some(read);
        }
        let mut there = self.sheet_charts(to)?;
        c.fill = fill.then_some(true);
        c.column = if fill { 0 } else { used.saturating_add(1).min(crate::sheets::MAX_COLUMNS - 1) };
        // Under the charts that stand there already (a usual row is 24 pixels high).
        c.row = there.iter().map(|x| x.row + x.height.div_ceil(24) + 1).max().unwrap_or(0).min(crate::sheets::MAX_ROWS - 1);
        there.push(c);
        self.set_sheet_charts(sheet, from)?;
        self.set_sheet_charts(to, there)
    }
}

impl crate::workbook::Reader {
    /// The charts placed on a sheet (S.09).
    pub fn sheet_charts(&self, sheet: u32) -> Result<Vec<SheetChart>> {
        let id = { let s = self.sheets(); s.info(sheet)?; s.sheet_id(sheet)? };
        Ok(crate::storage::meta_get(&self.conn, &key(id))?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
    }
}
