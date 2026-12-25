//! What a chart shows beside its marks (trendlines, error bars, labels), and chart templates.
//! A template keeps the look of a chart under a name, in the workbook, for everyone who edits it.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetcharts::{ChartOptions, CHART_KINDS, MAX_CHART_COLUMNS, MAX_CHART_ROWS};
use crate::sheets::CellArea;
use crate::workbook::Workbook;

/// Trendlines, and series with error bars, in one chart.
pub const MAX_CHART_LINES: usize = 40;
/// Colours given to series, or to the slices of a pie.
pub const MAX_COLORS: usize = 100;
/// Templates in a workbook.
pub const MAX_CHART_TEMPLATES: usize = 50;
const TEMPLATES: &str = "chart_templates";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TrendKind {
    Linear,
    Exponential,
    Logarithmic,
    Polynomial,
    Power,
    MovingAverage,
}

/// A trendline of one series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct Trend {
    /// The series, by position.
    pub series: u32,
    pub kind: TrendKind,
    /// A polynomial's order, 2 to 6. Left out, 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    /// How many points a moving average takes. Left out, 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u32>,
    /// How far the line goes on past the last point and before the first one: categories, or
    /// units of the horizontal axis when that holds numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backward: Option<f64>,
    /// Write the equation and R² on the chart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r2: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The same amount for every value.
    Fixed,
    /// A percent of each value.
    Percent,
    /// Standard deviations of the series.
    Deviation,
    /// The standard error of the series.
    Error,
    /// Amounts read from cells.
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ErrorSide {
    Both,
    Plus,
    Minus,
}

/// Error bars of one series.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct ErrorBars {
    pub series: u32,
    pub kind: ErrorKind,
    /// The fixed amount, the percent, or how many deviations. Left out: 1, 5 and 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<ErrorSide>,
    /// Custom: one row or column of cells for each way, on the sheet the chart reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plus: Option<CellArea>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minus: Option<CellArea>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LabelPart {
    Series,
    Category,
    Value,
    Percent,
}

/// Where data labels stand: at the end of a bar (outside or inside it), in its middle or at its
/// foot; around a point.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LabelPlace {
    Auto,
    Outside,
    Inside,
    Center,
    Base,
    Above,
    Below,
    Left,
    Right,
}

/// The look of a chart under a name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ChartTemplate {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub options: ChartOptions,
}

/// `theme:0` to `theme:19`, `#RRGGBB`, or empty for the usual colour.
fn is_color(c: &str) -> bool {
    match (c.strip_prefix("theme:"), c.strip_prefix('#')) {
        (Some(n), _) => n.len() <= 2 && n.parse::<u32>().is_ok_and(|n| n < 20),
        (_, Some(h)) => h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => c.is_empty(),
    }
}

/// Refuse options that mean nothing.
pub(crate) fn check(o: &ChartOptions) -> Result<()> {
    let trends = o.trends.as_deref().unwrap_or_default();
    let errors = o.errors.as_deref().unwrap_or_default();
    if trends.len() > MAX_CHART_LINES || errors.len() > MAX_CHART_LINES {
        bail!("a chart has at most {MAX_CHART_LINES} trendlines and {MAX_CHART_LINES} series with error bars");
    }
    if trends.iter().map(|t| t.series).chain(errors.iter().map(|e| e.series)).any(|s| s >= MAX_CHART_COLUMNS) {
        bail!("a chart has at most {} series", MAX_CHART_COLUMNS - 1);
    }
    for t in trends {
        if t.order.is_some_and(|n| !(2..=6).contains(&n)) {
            bail!("a polynomial trendline has an order of 2 to 6");
        }
        if t.period.is_some_and(|n| !(2..=MAX_CHART_ROWS).contains(&n)) {
            bail!("a moving average takes 2 to {MAX_CHART_ROWS} points");
        }
        if [t.forward, t.backward].into_iter().flatten().any(|v| !v.is_finite() || v < 0.0) {
            bail!("a trendline goes on by a number of periods from zero up");
        }
    }
    for e in errors {
        if e.amount.is_some_and(|v| !v.is_finite() || v < 0.0) {
            bail!("the size of error bars is a number from zero up");
        }
        for a in [e.plus, e.minus].into_iter().flatten() {
            a.check("error bars")?;
            if (a.rows > 1 && a.columns > 1) || a.rows > MAX_CHART_ROWS || a.columns > MAX_CHART_ROWS {
                bail!("error bars read one row or one column of at most {MAX_CHART_ROWS} cells");
            }
        }
        if e.kind == ErrorKind::Custom && e.plus.is_none() && e.minus.is_none() {
            bail!("custom error bars read their sizes from cells");
        }
    }
    if o.label_show.as_ref().is_some_and(|s| s.len() > 4) || o.label_format.as_ref().is_some_and(|f| f.chars().count() > 100) {
        bail!("a data label shows at most four parts, and its number format takes at most 100 characters");
    }
    if o.colors.as_ref().is_some_and(|c| c.len() > MAX_COLORS || !c.iter().all(|c| is_color(c))) {
        bail!("a series colour is theme:0 to theme:19, or #RRGGBB");
    }
    if o.hole.is_some_and(|h| h > 90) {
        bail!("the hole of a doughnut takes 0 to 90 percent");
    }
    if o.levels.is_some_and(|l| !(1..=6).contains(&l)) {
        bail!("a chart of parts has 1 to 6 levels");
    }
    if o.totals.as_ref().is_some_and(|t| t.len() > MAX_CHART_ROWS as usize || t.iter().any(|i| *i >= MAX_CHART_ROWS)) {
        bail!("a chart reads at most {MAX_CHART_ROWS} rows");
    }
    if o.target.is_some_and(|v| !v.is_finite()) {
        bail!("the target of a gauge is a number");
    }
    Ok(())
}

fn templates(conn: &duckdb::Connection) -> Result<Vec<ChartTemplate>> {
    Ok(crate::storage::meta_get(conn, TEMPLATES)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

impl crate::workbook::Reader {
    /// The chart templates of the workbook, by name.
    pub fn chart_templates(&self) -> Result<Vec<ChartTemplate>> {
        templates(&self.conn)
    }
}

impl Workbook {
    /// Keep a template; one of the same name is replaced.
    pub fn save_chart_template(&mut self, mut t: ChartTemplate) -> Result<()> {
        t.name = t.name.trim().to_string();
        if t.name.is_empty() || t.name.chars().count() > 100 {
            bail!("a chart template needs a name of 1 to 100 characters");
        }
        if !CHART_KINDS.contains(&t.kind.as_str()) {
            bail!("unknown chart kind {:?}", t.kind);
        }
        t.options.check()?;
        let mut all = templates(&self.conn)?;
        all.retain(|x| x.name.to_lowercase() != t.name.to_lowercase());
        if all.len() >= MAX_CHART_TEMPLATES {
            bail!("a workbook keeps at most {MAX_CHART_TEMPLATES} chart templates; delete one first");
        }
        all.push(t);
        all.sort_by_key(|x| x.name.to_lowercase());
        self.keep_templates("save_chart_template", &all)
    }

    pub fn delete_chart_template(&mut self, name: &str) -> Result<()> {
        let mut all = templates(&self.conn)?;
        let before = all.len();
        all.retain(|x| x.name != name);
        if all.len() == before {
            bail!("there is no chart template {name:?}");
        }
        self.keep_templates("delete_chart_template", &all)
    }

    fn keep_templates(&mut self, op: &'static str, all: &[ChartTemplate]) -> Result<()> {
        let json = serde_json::to_string(all)?;
        self.mutating(op, None, |wb| crate::storage::meta_set(&wb.conn, TEMPLATES, &json))
    }
}
