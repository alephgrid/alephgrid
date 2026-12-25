//! A forecast sheet: a new sheet with the known values, what `FORECAST.ETS` expects next with
//! its bounds, and a line chart of both. The cells are formulas over the source, so the
//! forecast follows it.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetcharts::SheetChart;
use crate::sheets::series::civil_from_serial;
use crate::sheets::whatif::{as_text, input, Held};
use crate::sheets::{column_name, literal_text, CellArea, SheetInfo, SheetInput, StylePatch};
use crate::workbook::Workbook;

/// A chart reads this many rows, its heading among them.
const MAX_ROWS: usize = 999;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ForecastPlan {
    /// One column of dates (or numbers at equal steps) in rising order, and one of values.
    pub dates: CellArea,
    pub values: CellArea,
    /// The first row names the columns.
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub header: bool,
    /// How many steps to look ahead.
    pub steps: u32,
    /// How sure the bounds are, between 0 and 1; 0.95 when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confidence: Option<f64>,
    /// How many steps a season has; 1 for none. Found by itself when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub season: Option<u32>,
}

/// How the next dates follow the last one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    Days(f64),
    Months(i64),
    /// From one end of a month to another.
    MonthEnds(i64),
}

/// The step of dates in rising order. Some may be missing.
pub(crate) fn step_of(times: &[f64]) -> Option<Step> {
    let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > 0.0).collect();
    let least = gaps.iter().copied().fold(f64::INFINITY, f64::min);
    if !least.is_finite() {
        return None;
    }
    let regular = |gaps: &[f64], step: f64| gaps.iter().all(|g| ((g / step).round() * step - g).abs() <= 1e-6 * g.max(1.0));
    if regular(&gaps, least) {
        return Some(Step::Days(least));
    }
    if times.iter().any(|t| t.fract() != 0.0 || *t < 1.0 || *t > 2_900_000.0) {
        return None;
    }
    let days: Vec<(i64, u32, bool)> = times.iter().map(|t| {
        let (y, m, d) = civil_from_serial(*t as i64);
        (y * 12 + m as i64, d, civil_from_serial(*t as i64 + 1).2 == 1)
    }).collect();
    let months: Vec<f64> = days.windows(2).map(|w| (w[1].0 - w[0].0) as f64).filter(|g| *g > 0.0).collect();
    let step = months.iter().copied().fold(f64::INFINITY, f64::min);
    if !step.is_finite() || !regular(&months, step) {
        return None;
    }
    if days.iter().all(|d| d.1 == days[0].1) { Some(Step::Months(step as i64)) } else { days.iter().all(|d| d.2).then_some(Step::MonthEnds(step as i64)) }
}

/// The decimals a number is written with, four at most.
fn decimals_of(n: f64) -> usize {
    (0..4).find(|d| { let v = n * 10f64.powi(*d as i32); (v - v.round()).abs() < 1e-6 }).unwrap_or(4)
}

fn quoted(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

impl Workbook {
    /// Make the forecast sheet, as one undo step.
    pub fn forecast_sheet(&mut self, sheet: u32, plan: &ForecastPlan) -> Result<SheetInfo> {
        for a in [&plan.dates, &plan.values] {
            a.check("forecast")?;
            self.refuse_area_over_tables(sheet, a.column, a.columns, "a forecast")?;
            if a.columns != 1 {
                bail!("a forecast reads one column of dates and one column of values");
            }
        }
        let confidence = plan.confidence.unwrap_or(0.95);
        if !(0.01..=0.999).contains(&confidence) {
            bail!("the confidence lies between 1% and 99.9%");
        }
        if plan.season.is_some_and(|s| !(1..=8760).contains(&s)) {
            bail!("a season has 1 to 8,760 steps");
        }
        let (home, names, times, format, value_format, decimals, first) = {
            let s = self.sheets();
            let home = s.name_of(sheet)?;
            let dates = s.used_part(sheet, &plan.dates)?;
            let head = plan.header as u32;
            if plan.dates.row != plan.values.row || plan.dates.rows != plan.values.rows {
                bail!("the dates and the values are the same rows");
            }
            let name = |a: &CellArea, or: &str| -> Result<String> {
                let t = if plan.header { s.shown_text(sheet, a.row, a.column)? } else { String::new() };
                Ok(if t.trim().is_empty() { or.to_string() } else { t })
            };
            let names = (name(&plan.dates, "Date")?, name(&plan.values, "Value")?);
            let first = dates.row + head;
            let (mut times, mut decimals) = (Vec::new(), 0);
            for row in first..dates.row + dates.rows {
                let at = |c: u32| format!("{}{}", column_name(c), row + 1);
                match s.held(sheet, row, plan.dates.column)? {
                    Held::Number(n) if times.last().is_none_or(|t| n > *t) => times.push(n),
                    Held::Number(_) => bail!("{} is not later than the date above it; sort the rows by date first", at(plan.dates.column)),
                    Held::Empty if (row..dates.row + dates.rows).all(|r| s.held(sheet, r, plan.dates.column).is_ok_and(|h| h.is_empty())) => break,
                    _ => bail!("{} is no date; the first column of a forecast holds dates or numbers", at(plan.dates.column)),
                }
                match s.held(sheet, row, plan.values.column)? {
                    Held::Number(n) => decimals = decimals.max(decimals_of(n)),
                    Held::Empty => {}
                    _ => bail!("{} is no number; the second column of a forecast holds numbers", at(plan.values.column)),
                }
            }
            (home, names, times, s.number_format(sheet, first, plan.dates.column)?, s.number_format(sheet, first, plan.values.column)?, decimals, first)
        };
        let known = times.len();
        if known < 3 {
            bail!("a forecast needs at least three dates with values");
        }
        if plan.steps == 0 || known + plan.steps as usize > MAX_ROWS {
            bail!(crate::limits::TooLarge(format!("a forecast sheet holds at most {MAX_ROWS} rows, known and expected ones together")));
        }
        let Some(step) = step_of(&times) else { bail!("the dates do not follow one another in equal steps, such as days, weeks or months") };
        let from = quoted(&home);
        let column = |a: &CellArea| { let c = column_name(a.column); format!("{from}!${c}${}:${c}${}", first + 1, first as usize + known) };
        let (dates, values) = (column(&plan.dates), column(&plan.values));
        // To the engine 1 means "find it" and 0 means "none".
        let season = match plan.season { None => 1, Some(1) => 0, Some(n) => n };
        let mut cells: Vec<SheetInput> = Vec::new();
        for (c, t) in [names.0.as_str(), names.1.as_str(), "Forecast", "Lower bound", "Upper bound"].into_iter().enumerate() {
            cells.push(input(0, c as u32, as_text(t)));
        }
        for i in 0..known {
            let (row, at) = (1 + i as u32, first as usize + i + 1);
            let v = format!("{from}!{}{at}", column_name(plan.values.column));
            cells.push(input(row, 0, format!("={from}!{}{at}", column_name(plan.dates.column))));
            cells.push(input(row, 1, format!("=IF({v}=\"\",\"\",{v})")));
        }
        // The lines of the forecast begin where the known one ends.
        for c in 2..5 {
            cells.push(input(known as u32, c, format!("=B{}", known + 1)));
        }
        for k in 1..=plan.steps {
            let row = known as u32 + k;
            let (n, last) = (row + 1, known + 1);
            cells.push(input(row, 0, match step {
                Step::Days(d) => format!("=$A${last}+{}", d * k as f64),
                Step::Months(m) => format!("=EDATE($A${last},{})", m * k as i64),
                Step::MonthEnds(m) => format!("=EOMONTH($A${last},{})", m * k as i64),
            }));
            cells.push(input(row, 2, format!("=FORECAST.ETS(A{n},{values},{dates},{season},1)")));
            let margin = format!("FORECAST.ETS.CONFINT(A{n},{values},{dates},{confidence},{season},1)");
            cells.push(input(row, 3, format!("=C{n}-{margin}")));
            cells.push(input(row, 4, format!("=C{n}+{margin}")));
        }
        let rows = known as u32 + plan.steps + 1;
        let (reads, heads) = ([plan.dates, plan.values], [plan.dates, plan.values].map(|a| CellArea { rows: 1, ..a }));
        let of = |areas: [CellArea; 2]| self.label_of_reads(&areas.map(|area| crate::SheetRange { sheet, area, gone: None }));
        // The title of a chart has no label.
        let (label, named) = (of(reads)?, !plan.header || of(heads)?.is_none());
        self.mutating("forecast_sheet", None, |wb| {
            let made = wb.with_sheets(|s| {
                let made = s.create("Forecast")?;
                s.set(made.index, &cells)?;
                if !matches!(s.held(made.index, known as u32 + 1, 2)?, Held::Number(_)) {
                    bail!("no forecast comes out of these values; are there at least three, and does the season fit in them?");
                }
                s.set_style(made.index, CellArea { row: 0, column: 0, rows: 1, columns: 5 }, &StylePatch { b: Some(true), ..Default::default() })?;
                for (column, columns, f) in [(0, 1, &format), (1, 4, &value_format)] {
                    if !f.is_empty() && f != "general" {
                        s.set_style(made.index, CellArea { row: 1, column, rows: rows - 1, columns }, &StylePatch { num_fmt: Some(f.clone()), ..Default::default() })?;
                    }
                }
                // Plain numbers go on with one decimal more than they have, not with fifteen.
                if value_format.is_empty() || value_format == "general" {
                    let code = format!("0.{}", "0".repeat(decimals + 1));
                    s.set_style(made.index, CellArea { row: known as u32 + 1, column: 2, rows: plan.steps, columns: 3 }, &StylePatch { num_fmt: Some(code), ..Default::default() })?;
                }
                s.resize(made.index, crate::sheets::Axis::Columns, 0, 5, 110)?;
                s.freeze(made.index, 1, 0)?;
                Ok(made)
            })?;
            let title = if named { literal_text(&format!("{} forecast", names.1)) } else { "Forecast".to_string() };
            wb.set_sheet_charts(made.index, vec![SheetChart {
                chart: "forecast".into(),
                kind: "line".into(),
                title: title.chars().take(100).collect(),
                data: CellArea { row: 0, column: 0, rows, columns: 5 },
                row: 1,
                column: 6,
                width: 720,
                height: 360,
                options: None,
                source: None,
                data_sheet: None,
                fill: None,
            }])?;
            wb.carry_label(label, made.index, &CellArea { row: 0, column: 0, rows, columns: 5 }, "forecast from masked cells")?;
            Ok(made)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::series::serial_from_civil;

    #[test]
    fn it_tells_days_from_months() {
        let day = |y, m, d| serial_from_civil(y, m, d) as f64;
        assert_eq!(step_of(&[1.0, 2.0, 3.0, 5.0]), Some(Step::Days(1.0)));
        assert_eq!(step_of(&[day(2026, 1, 5), day(2026, 1, 12), day(2026, 1, 26)]), Some(Step::Days(7.0)));
        assert_eq!(step_of(&[day(2026, 1, 1), day(2026, 2, 1), day(2026, 3, 1), day(2026, 5, 1)]), Some(Step::Months(1)));
        assert_eq!(step_of(&[day(2026, 1, 31), day(2026, 2, 28), day(2026, 3, 31)]), Some(Step::MonthEnds(1)));
        assert_eq!(step_of(&[day(2024, 1, 1), day(2025, 1, 1), day(2026, 1, 1)]), Some(Step::Months(12)));
        assert_eq!(step_of(&[1.0, 2.0, 4.5]), None);
    }
}
