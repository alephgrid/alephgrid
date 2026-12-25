//! Charts of sheets in an `.xlsx` file. Each is written as a chart part over the cells, with its
//! series pointing at the cells it reads. What a chart counts or groups itself (a histogram, a
//! chart of a Table) has no cells: its values go to the hidden sheet of `helper.rs`, as formulas
//! where the file holds what they are worked out from.
//!
//! A chart part also carries the chart as the workbook keeps it. An import uses that when the
//! series still read the same cells, and otherwise takes the chart from what the part shows.

use std::collections::HashSet;

use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::helper::{absolute, Helper, Value};
use super::{esc, parse, place_of, Node, Package, EMU};
use crate::chartstyle::{ErrorBars, ErrorKind, ErrorSide, LabelPart, LabelPlace, Trend, TrendKind};
use crate::reports::Measure;
use crate::sheetcharts::{ChartOptions, LegendPlace, SheetChart, Stacking, MAX_CHART_COLUMNS, MAX_CHART_ROWS};
use crate::sheets::{column_name, CellArea, GRID_COLUMN_WIDTH, GRID_ROW_HEIGHT, MAX_COLUMNS, MAX_ROWS};
use crate::xlsx::TableRecord;
use crate::{Aggregate, AnalysisSpec, Reader};

/// The colours of series on a light page, as in `web/src/tokens.css`.
const COLORS: [&str; 20] = [
    "008567", "2878C8", "C47919", "C2362B", "168B98", "718832", "A05C38", "526A7A", "003D2F", "134E94",
    "795934", "8E2F2A", "056D7F", "384400", "5C1D00", "33475B", "619676", "0091EF", "5A5A5A", "7A6A00",
];
/// Slices given a colour of their own.
const MAX_SLICES: usize = 60;
/// Where the workbook's own description of a chart stands in its part.
const OWN: &str = "{6C1A7F52-3B0E-4E0B-9C55-A1EF6A1D0C01}";
const OWN_SPACE: &str = "urn:alephgrid:chart";

/// The chart as the workbook keeps it, the cells its series read, and the title it was given.
#[derive(Serialize, Deserialize)]
struct Own {
    chart: SheetChart,
    reads: String,
    title: String,
    /// The other sheet a histogram counts, whose series are not its cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cells: Option<String>,
}

/// A name or a column of the chart, with where it stands.
struct Name {
    at: Option<String>,
    text: String,
}

struct Series {
    name: Name,
    at: String,
    values: Vec<Option<f64>>,
    format: String,
    line: bool,
    right: bool,
    /// Its position among all series of the chart, which options go by.
    place: u32,
    /// How large its bubbles are.
    size: Option<(String, Vec<Option<f64>>)>,
}

/// All a chart part says.
struct Drawn {
    kind: String,
    title: String,
    subtitle: String,
    labels_at: String,
    labels: Vec<String>,
    /// The numbers of the categories, for points.
    x: Option<Vec<Option<f64>>>,
    across: Option<String>,
    series: Vec<Series>,
    /// The sheet the cells of custom error bars are on.
    cells_on: String,
    o: ChartOptions,
}

/// Kinds with an equal in the format.
const WRITTEN: &[&str] = &["column", "bar", "line", "area", "scatter", "pie", "combo", "histogram", "radar", "bubble", "stock"];

/// `theme:3` or `#2878C8` as the format has it.
fn color_text(c: &str) -> Option<String> {
    match (c.strip_prefix("theme:"), c.strip_prefix('#')) {
        (Some(n), _) => n.parse::<usize>().ok().and_then(|n| COLORS.get(n)).map(|c| c.to_string()),
        (_, Some(h)) if h.len() == 6 => Some(h.to_uppercase()),
        _ => None,
    }
}

/// Kinds of points over an axis of numbers.
fn is_points(kind: &str) -> bool {
    matches!(kind, "scatter" | "bubble")
}

/// A money sign goes before each number; another unit is named.
fn is_money(unit: &Option<String>) -> bool {
    matches!(unit.as_deref(), Some("$" | "€" | "£" | "¥" | "₹"))
}

/// A heading in the middle of a sentence: "Carrier" is "carrier", "ID" and "iPhone" stay.
fn mid_sentence(s: &str) -> String {
    s.split(' ').map(|w| {
        let mut c = w.chars();
        match c.next() {
            Some(f) if f.is_ascii_uppercase() && !c.as_str().is_empty() && c.as_str().bytes().all(|b| b.is_ascii_lowercase()) => f.to_ascii_lowercase().to_string() + c.as_str(),
            _ => w.to_string(),
        }
    }).collect::<Vec<_>>().join(" ")
}

/// What a chart without a title of its own says it shows.
fn title_of(names: &[&str], by: &str) -> String {
    let mut all: Vec<String> = names.iter().take(if names.len() <= 3 { 3 } else { 2 }).map(|n| n.to_string()).collect();
    if names.len() > 3 { all.push(format!("{} more", names.len() - 2)); }
    let last = all.pop().unwrap_or_default();
    let said = if all.is_empty() { last } else { format!("{} and {last}", all.join(", ")) };
    if by.is_empty() { said } else { format!("{said} by {}", mid_sentence(by)) }
}

/// Where each series is drawn: as a line or not, and on which axis. The rules are those of
/// `placesOf` in `web/src/charts.ts`.
fn places(kind: &str, o: &ChartOptions, series: &[&[Option<f64>]]) -> Vec<(bool, bool)> {
    const TINY: f64 = 0.02;
    let holds = |list: &Option<Vec<u32>>, i: usize| list.as_ref().is_some_and(|l| l.contains(&(i as u32)));
    let shown: Vec<usize> = (0..series.len()).filter(|i| !holds(&o.hidden, *i)).collect();
    let first = shown.first().copied().unwrap_or(0);
    let line: Vec<bool> = (0..series.len()).map(|i| kind == "line" || kind == "combo" && if o.lines.is_some() { holds(&o.lines, i) } else { i != first }).collect();
    let none = || line.iter().map(|l| (*l, false)).collect::<Vec<_>>();
    let takes = matches!(kind, "combo" | "line") || matches!(kind, "column" | "area") && o.stacking.unwrap_or(Stacking::None) == Stacking::None;
    if !takes || shown.len() < 2 {
        return none();
    }
    let size = |i: usize| series[i].iter().flatten().fold(0.0f64, |m, v| m.max(v.abs()));
    let mut right: Vec<bool> = (0..series.len()).map(|i| holds(&o.right, i)).collect();
    if kind == "combo" && o.right.is_none() {
        let of = |lines: bool| shown.iter().filter(|i| line[**i] == lines).fold(0.0f64, |m, i| m.max(size(*i)));
        let (a, b) = (of(true), of(false));
        let mixed = shown.iter().any(|i| line[*i]) && shown.iter().any(|i| !line[*i]);
        right = line.iter().map(|l| *l && mixed && (a * 4.0 < b || b * 4.0 < a)).collect();
    }
    if o.right.is_none() && !shown.iter().any(|i| right[*i]) {
        let largest = shown.iter().fold(0.0f64, |m, i| m.max(size(*i)));
        right = (0..series.len()).map(|i| shown.contains(&i) && size(i) > 0.0 && size(i) < largest * TINY).collect();
    }
    if shown.iter().all(|i| right[*i]) { none() } else { line.into_iter().zip(right).collect() }
}

fn one(row: u32, column: u32, rows: u32) -> CellArea {
    CellArea { row, column, rows, columns: 1 }
}

/// A number as a person writes it: without the last digits a sum of fractions leaves.
fn plain(n: f64) -> f64 {
    format!("{n:.11e}").parse().unwrap_or(n)
}

/// What the buckets of a histogram are called, as in `bucketNames` of `web/src/charts.ts`.
fn bucket_names(b: &crate::Buckets) -> Vec<String> {
    let count = b.counts.len();
    let edge = |i: usize| plain(b.from + i as f64 * b.size);
    let units = b.whole && (0..=count).all(|i| edge(i).fract() == 0.0);
    (0..count).map(|i| {
        let (from, to) = (edge(i), edge(i + 1));
        let last = i + 1 == count;
        if units && !(last && b.high >= to) {
            if to - 1.0 == from { format!("{from}") } else { format!("{from} to {}", to - 1.0) }
        } else if last { format!("{from} to {to}") } else { format!("{from} to under {to}") }
    }).collect()
}

/// Whether formulas that count by these names find the same rows as the groups do: no pattern,
/// no case, no number and no date can be read into them.
fn plain_names(names: &[&Json]) -> bool {
    let mut seen = HashSet::new();
    names.iter().all(|n| match n {
        Json::Number(_) => true,
        Json::String(s) => s.len() <= 250 && s.starts_with(char::is_alphabetic) && !s.contains(['*', '?', '~']) && s.trim() == s
            && !s.chars().any(|c| c.is_ascii_digit()) && !matches!(s.to_uppercase().as_str(), "TRUE" | "FALSE") && seen.insert(s.to_lowercase()),
        _ => false,
    })
}

/// One measure of a group as a formula over the Table's sheet; none when no formula gives it.
fn measure_formula(m: &Measure, record: &TableRecord, columns: &[crate::Column], groups: &str, name: &str) -> Option<String> {
    let column = |wanted: &str| {
        let at = columns.iter().position(|c| c.name == wanted)?;
        Some((absolute(&record.sheet, &one(1, at as u32, record.kept as u32)), columns[at].kind.is_numeric()))
    };
    let value = match &m.value { Some(v) => Some(column(v)?), None => None };
    Some(match (m.aggregate, value) {
        (Aggregate::Count, None) => format!("COUNTIFS({groups},{name})"),
        (Aggregate::Count, Some((v, _))) => format!("COUNTIFS({groups},{name},{v},\"<>\")"),
        (Aggregate::Sum, Some((v, true))) => format!("SUMIFS({v},{groups},{name})"),
        (Aggregate::Average, Some((v, true))) => format!("AVERAGEIFS({v},{groups},{name})"),
        (Aggregate::Min, Some((v, true))) => format!("_xlfn.MINIFS({v},{groups},{name})"),
        (Aggregate::Max, Some((v, true))) => format!("_xlfn.MAXIFS({v},{groups},{name})"),
        _ => return None,
    })
}

impl Reader {
    /// The chart parts of a sheet, each with the chart it is of. What cannot be drawn in the file
    /// is left out; that, and values that do not follow the cells, are said in `told`.
    pub(super) fn chart_parts(&self, sheet: u32, on: &str, records: &[TableRecord], helper: &mut Helper, told: &mut Vec<String>) -> Result<Vec<(SheetChart, String)>> {
        let mut out = Vec::new();
        for c in self.sheet_charts(sheet)? {
            let name = if c.title.is_empty() { format!("the {} chart at {}{}", c.kind, column_name(c.column), c.row + 1) } else { format!("the chart {:?}", c.title) };
            let made = match (&c.source, c.kind.as_str()) {
                (_, kind) if !WRITTEN.contains(&kind) => Err(anyhow!("charts of the kind {kind} are not written")),
                (Some(_), _) => self.drawn_table(&c, records, helper).map(|(d, note)| { told.extend(note.map(|n| format!("sheet {on}: {name} {n}"))); d }),
                (None, kind) => self.chart_home(sheet, on, &c).and_then(|(sheet, on)| if kind == "histogram" { self.drawn_buckets(sheet, &on, &c, helper) } else { self.drawn_cells(sheet, &on, &c) }),
            };
            match made.and_then(|d| chart_xml(&d, &c)) {
                Ok(xml) => out.push((c, xml)),
                Err(e) => told.push(format!("sheet {on}: {name} is not in the file ({e:#})")),
            }
        }
        Ok(out)
    }

    /// The sheet a chart reads: its own, or the one it was moved from.
    fn chart_home(&self, sheet: u32, on: &str, c: &SheetChart) -> Result<(u32, String)> {
        let Some(id) = c.data_sheet else { return Ok((sheet, on.to_string())) };
        let sheets = self.sheets();
        let index = sheets.index_of(id).ok_or_else(|| anyhow!("the sheet it reads is gone"))?;
        let name = sheets.list().into_iter().find(|s| s.index == index).map(|s| s.name).ok_or_else(|| anyhow!("the sheet it reads is hidden"))?;
        Ok((index, name))
    }

    fn drawn_cells(&self, sheet: u32, on: &str, c: &SheetChart) -> Result<Drawn> {
        let (o, a) = (c.options.clone().unwrap_or_default(), &c.data);
        let sheets = self.sheets();
        let block = sheets.fetch_from(sheet, a.row, a.rows, a.column, a.columns)?;
        let numbers = sheets.range_numbers(sheet, a)?;
        drop(sheets);
        let text = |r: u32, j: u32| block.rows.get(r as usize).and_then(|r| r.get(j as usize)).and_then(|x| x.as_ref()).map_or("", |x| x.0.as_str());
        // Rows below the last filled one are not categories.
        let end = (1..a.rows).rev().find(|r| (0..a.columns).any(|j| !text(*r, j).is_empty())).unwrap_or(a.rows - 1);
        let category = o.category.filter(|c| *c < a.columns).unwrap_or(0);
        let column = |j: u32| (1..=end).map(|r| numbers.get(r as usize).and_then(|n| n.get(j as usize)).copied().flatten()).collect::<Vec<_>>();
        let at = |j: u32| absolute(on, &one(a.row + 1, a.column + j, end));
        let of: Vec<(u32, Vec<Option<f64>>)> = (0..a.columns).filter(|j| *j != category).map(|j| (j, column(j))).collect();
        let series = of.iter().enumerate().map(|(k, (j, values))| {
            let given = o.names.as_ref().and_then(|n| n.get(k)).filter(|n| !n.is_empty());
            let name = match (given, text(0, *j)) {
                (Some(n), _) => Name { at: None, text: n.clone() },
                (None, "") => Name { at: None, text: format!("Column {}", column_name(a.column + j)) },
                (None, t) => Name { at: Some(absolute(on, &one(a.row, a.column + j, 1))), text: t.to_string() },
            };
            let format = block.styles.iter().find(|s| s.column == a.column + j && s.row > a.row).and_then(|s| s.style.num_fmt.clone());
            Series { name, at: at(*j), values: values.clone(), format: format.unwrap_or_else(|| "General".into()), line: false, right: false, place: k as u32, size: None }
        }).collect();
        let labels: Vec<String> = (1..=end).map(|r| text(r, category).to_string()).collect();
        if c.kind == "bubble" {
            return bubbles(c, o, on, (at(category), column(category), text(0, category).to_string()), labels, series);
        }
        finish(c, o, on, at(category), labels, (c.kind == "scatter").then(|| column(category)), text(0, category), series)
    }

    /// A histogram of cells: its counts are formulas over them.
    fn drawn_buckets(&self, sheet: u32, on: &str, c: &SheetChart, helper: &mut Helper) -> Result<Drawn> {
        let (o, a) = (c.options.clone().unwrap_or_default(), &c.data);
        let sheets = self.sheets();
        let block = sheets.fetch_from(sheet, a.row, a.rows, a.column, a.columns)?;
        let numbers = sheets.range_numbers(sheet, a)?;
        drop(sheets);
        let text = |r: usize, j: usize| block.rows.get(r).and_then(|r| r.get(j)).and_then(|x| x.as_ref()).map_or("", |x| x.0.as_str());
        // The chosen column, else the first that holds mostly numbers.
        let mostly = |j: usize| {
            let filled = (1..numbers.len()).filter(|r| !text(*r, j).is_empty()).count();
            filled > 0 && (1..numbers.len()).filter(|r| numbers[*r][j].is_some()).count() * 2 > filled
        };
        let j = o.category.filter(|c| *c < a.columns).map_or_else(|| (0..a.columns as usize).find(|j| mostly(*j)).unwrap_or(0), |c| c as usize);
        let values: Vec<f64> = numbers.iter().filter_map(|r| r[j]).collect();
        let Some(buckets) = crate::buckets::count(&values, o.bins, o.bin_size)? else { bail!("it has no numbers to count") };
        let head = if numbers[0][j].is_none() { text(0, j) } else { "" };
        let name = if head.is_empty() { format!("column {}", column_name(a.column + j as u32)) } else { head.to_string() };
        Ok(counted(c, o, &buckets, &name, on, Some(&absolute(on, &one(a.row, a.column + j as u32, a.rows))), helper))
    }

    /// A chart of a Table: its values as they are now, or as formulas over the Table's sheet.
    fn drawn_table(&self, c: &SheetChart, records: &[TableRecord], helper: &mut Helper) -> Result<(Drawn, Option<String>)> {
        let o = c.options.clone().unwrap_or_default();
        let s = c.source.as_ref().ok_or_else(|| anyhow!("it reads no table"))?;
        let record = records.iter().find(|r| r.table.eq_ignore_ascii_case(&s.table));
        let whole = record.filter(|r| r.kept == r.rows && r.rows > 0 && s.filters.is_empty());
        let columns = self.columns(&s.table)?;
        let still = |live: bool| match (live, record.is_some()) {
            (true, _) => None,
            (false, false) => Some(format!("draws the table {}, which is not in the file: it shows the values of this export", s.table)),
            (false, true) => Some(format!("draws the table {} in a way no formula of the file gives: it shows the values of this export", s.table)),
        };
        if c.kind == "histogram" {
            let column = s.groups.first().ok_or_else(|| anyhow!("it names no column"))?;
            let Some(buckets) = self.table_buckets(&s.table, column, &s.filters, o.bins, o.bin_size)? else { bail!("it has no numbers to count") };
            let from = whole.and_then(|r| Some(absolute(&r.sheet, &one(1, columns.iter().position(|c| c.name == *column)? as u32, r.kept as u32))));
            return Ok((counted(c, o, &buckets, column, "", from.as_deref(), helper), still(from.is_some())));
        }
        if c.kind == "bubble" { bail!("a bubble chart of a table is not written"); }
        if s.measures.is_empty() {
            // Points of single records.
            let [x, y] = s.groups.as_slice() else { bail!("it reads no measures") };
            let sample = self.table_points(&s.table, &s.groups, &s.filters)?;
            if sample.points.is_empty() { bail!("it has nothing to draw"); }
            let across: Vec<Option<f64>> = sample.points.iter().map(|p| p.first().copied()).collect();
            let up: Vec<Option<f64>> = sample.points.iter().map(|p| p.get(1).copied()).collect();
            let count = across.len() as u32;
            let at = |name: &str| columns.iter().position(|c| c.name == name).map(|i| i as u32);
            let live = whole.filter(|r| r.kept == sample.total && r.kept == count as u64).and_then(|r| Some((&r.sheet, at(x)?, at(y)?)));
            let (name_at, x_at, y_at) = match live {
                Some((sheet, i, j)) => (absolute(sheet, &one(0, j, 1)), absolute(sheet, &one(1, i, count)), absolute(sheet, &one(1, j, count))),
                None => {
                    let (row, column) = helper.room(3, 1 + count);
                    for (k, (name, values)) in [(x, &across), (y, &up)].into_iter().enumerate() {
                        let column = column + 1 + k as u32;
                        helper.put(row, column, Value::Text(name.clone()));
                        for (i, v) in values.iter().enumerate() { if let Some(v) = v { helper.put(row + 1 + i as u32, column, Value::Number(*v)); } }
                    }
                    let at = |column: u32| helper.reference(&one(row + 1, column, count));
                    (helper.reference(&one(row, column + 2, 1)), at(column + 1), at(column + 2))
                }
            };
            let series = vec![Series { name: Name { at: Some(name_at), text: y.clone() }, at: y_at.clone(), values: up, format: "General".into(), line: false, right: false, place: 0, size: None }];
            let labels = across.iter().map(|v| v.map_or(String::new(), |v| v.to_string())).collect();
            let drawn = finish(c, o, "", x_at.clone(), labels, Some(across), x, series)?;
            if let (None, Some((_, a))) = (live, place_of(&x_at)) { helper.put(a.row - 1, a.column - 1, Value::Text(serde_json::to_string(&own(&drawn, c)?)?)); }
            return Ok((drawn, still(live.is_some())));
        }
        let spec = AnalysisSpec::Report { table: s.table.clone(), groups: s.groups.clone(), measures: s.measures.clone(), calculated: vec![], totals: false, filters: s.filters.clone(), pivot: None };
        let result = crate::analysis::analyze(&self.db(), &spec)?.result;
        if result.truncated || result.rows.len() > MAX_CHART_ROWS as usize {
            bail!("it makes more groups than a chart shows");
        }
        if result.rows.is_empty() {
            bail!("it has nothing to draw");
        }
        let first = s.groups.len();
        let number = |v: Option<&Json>| match v {
            Some(Json::Number(n)) => n.as_f64(),
            Some(Json::String(t)) => t.parse().ok(),
            _ => None,
        }.filter(|n: &f64| n.is_finite());
        let label = |v: &Json| match v { Json::Null => "(empty)".to_string(), Json::String(t) if t.is_empty() => "(empty)".into(), Json::String(t) => t.clone(), v => v.to_string() };
        let labels: Vec<String> = result.rows.iter().map(|r| r[..first].iter().map(label).collect::<Vec<_>>().join(" · ")).collect();
        let names: Vec<&Json> = result.rows.iter().map(|r| &r[0]).collect();
        let source = whole.filter(|_| first == 1 && plain_names(&names)).and_then(|r| Some((r, absolute(&r.sheet, &one(1, columns.iter().position(|c| c.name == s.groups[0])? as u32, r.kept as u32)))));

        let count = labels.len() as u32;
        let (row, column) = helper.room(2 + s.measures.len() as u32, 1 + count);
        let by = s.groups.join(" and ");
        helper.put(row, column + 1, Value::Text(by.clone()));
        for (i, (text, r)) in labels.iter().zip(&result.rows).enumerate() {
            let value = match (&r[0], number(r.first())) { (Json::Number(_), Some(n)) if first == 1 => Value::Number(n), _ => Value::Text(text.clone()) };
            helper.put(row + 1 + i as u32, column + 1, value);
        }
        let mut live = source.is_some();
        let mut series = Vec::new();
        for (k, m) in s.measures.iter().enumerate() {
            let at = column + 2 + k as u32;
            let values: Vec<Option<f64>> = result.rows.iter().map(|r| number(r.get(first + k))).collect();
            helper.put(row, at, Value::Text(m.name.clone()));
            for (i, v) in values.iter().enumerate() {
                let line = row + 1 + i as u32;
                let formula = source.as_ref().and_then(|(r, groups)| measure_formula(m, r, &columns, groups, &format!("{}{}", column_name(column + 1), line + 1)));
                live &= formula.is_some();
                match (formula, v) {
                    (Some(f), Some(v)) => helper.put(line, at, Value::Formula(f, *v)),
                    (_, Some(v)) => helper.put(line, at, Value::Number(*v)),
                    (_, None) => {}
                }
            }
            let given = o.names.as_ref().and_then(|n| n.get(k)).filter(|n| !n.is_empty());
            let name = match given { Some(n) => Name { at: None, text: n.clone() }, None => Name { at: Some(helper.reference(&one(row, at, 1))), text: m.name.clone() } };
            series.push(Series { name, at: helper.reference(&one(row + 1, at, count)), values, format: "General".into(), line: false, right: false, place: k as u32, size: None });
        }
        let x = (c.kind == "scatter").then(|| result.rows.iter().map(|r| if first == 1 { number(r.first()) } else { None }).collect());
        let drawn = finish(c, o, "", helper.reference(&one(row + 1, column + 1, count)), labels, x, &by, series)?;
        helper.put(row, column, Value::Text(serde_json::to_string(&own(&drawn, c)?)?));
        Ok((drawn, still(live)))
    }
}

/// Leave out what is hidden, and place and name the rest.
#[allow(clippy::too_many_arguments)]
fn finish(c: &SheetChart, o: ChartOptions, on: &str, labels_at: String, labels: Vec<String>, x: Option<Vec<Option<f64>>>, by: &str, mut series: Vec<Series>) -> Result<Drawn> {
    let at = places(&c.kind, &o, &series.iter().map(|s| s.values.as_slice()).collect::<Vec<_>>());
    for (s, (line, right)) in series.iter_mut().zip(at) { (s.line, s.right) = (line, right); }
    let title = if c.title.is_empty() { title_of(&series.iter().map(|s| s.name.text.as_str()).collect::<Vec<_>>(), by) } else { c.title.clone() };
    let mut i = 0;
    series.retain(|_| { i += 1; !o.hidden.as_ref().is_some_and(|h| h.contains(&(i - 1))) });
    // A pie draws one series.
    if c.kind == "pie" { series.truncate(1); }
    if c.kind == "stock" { series = stock_order(series)?; }
    if series.is_empty() {
        bail!("all its series are hidden");
    }
    let subtitle = o.subtitle.clone().unwrap_or_default();
    Ok(Drawn { kind: c.kind.clone(), title, subtitle, labels_at, labels, across: (is_points(&c.kind) && !by.is_empty()).then(|| by.to_string()), x, series, cells_on: on.to_string(), o })
}

/// A bubble chart's columns in pairs: the value, and the size of its bubble. The places across are
/// the first column when it holds numbers, and otherwise the one after the names
/// (`bubbleData` in `web/src/chartdata.ts`).
fn bubbles(c: &SheetChart, mut o: ChartOptions, on: &str, first: (String, Vec<Option<f64>>, String), labels: Vec<String>, mut series: Vec<Series>) -> Result<Drawn> {
    let named = labels.iter().any(|l| !l.is_empty()) && first.1.iter().all(Option::is_none);
    let (labels_at, x, by) = if named && !series.is_empty() { let s = series.remove(0); (s.at, s.values, s.name.text) } else { first };
    let (mut pairs, mut all): (Vec<Series>, _) = (Vec::new(), series.into_iter());
    while let Some(mut s) = all.next() {
        s.size = all.next().map(|z| (z.at, z.values));
        s.place = pairs.len() as u32;
        pairs.push(s);
    }
    // Error bars from cells would be read by the place of a column, which pairs do not have.
    o.errors = o.errors.map(|e| e.into_iter().filter(|e| e.kind != ErrorKind::Custom).collect());
    finish(c, o, on, labels_at, labels, Some(x), &by, pairs)
}

/// The series of a stock chart in the order of the format: open, high, low, close. Which is which
/// goes by their names, else by their order (`stockParts` in `web/src/chartkinds.ts`).
fn stock_order(mut series: Vec<Series>) -> Result<Vec<Series>> {
    let named = |word: &str| series.iter().position(|s| s.name.text.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(word)));
    let order: Vec<usize> = match (named("open"), named("high"), named("low"), named("clos")) {
        (open, Some(h), Some(l), Some(c)) => open.into_iter().chain([h, l, c]).collect(),
        _ if series.len() >= 4 => vec![0, 1, 2, 3],
        _ if series.len() == 3 => vec![0, 1, 2],
        _ => bail!("a stock chart needs high, low and close"),
    };
    let mut taken: Vec<Option<Series>> = series.drain(..).map(Some).collect();
    let out: Vec<Series> = order.iter().filter_map(|i| taken[*i].take()).collect();
    if out.len() != order.len() { bail!("two of its parts are one column"); }
    Ok(out)
}

/// A histogram as columns that touch. With `from`, the counts are formulas over those cells.
fn counted(c: &SheetChart, o: ChartOptions, b: &crate::Buckets, name: &str, on: &str, from: Option<&str>, helper: &mut Helper) -> Drawn {
    let labels = bucket_names(b);
    let count = labels.len() as u32;
    let (row, column) = helper.room(3, 1 + count);
    helper.put(row, column + 1, Value::Text(name.to_string()));
    helper.put(row, column + 2, Value::Text("Count".into()));
    for (i, (label, n)) in labels.iter().zip(&b.counts).enumerate() {
        let line = row + 1 + i as u32;
        let edge = |i: usize| plain(b.from + i as f64 * b.size);
        helper.put(line, column + 1, Value::Text(label.clone()));
        let n = *n as f64;
        helper.put(line, column + 2, match from {
            // The last bucket holds its end too.
            Some(cells) => Value::Formula(format!("COUNTIFS({cells},\">={}\",{cells},\"{}{}\")", edge(i), if i + 1 == labels.len() { "<=" } else { "<" }, edge(i + 1)), n),
            None => Value::Number(n),
        });
    }
    let series = vec![Series {
        name: Name { at: Some(helper.reference(&one(row, column + 2, 1))), text: "Count".into() }, at: helper.reference(&one(row + 1, column + 2, count)),
        values: b.counts.iter().map(|n| Some(*n as f64)).collect(), format: "General".into(), line: false, right: false, place: 0, size: None,
    }];
    let drawn = Drawn {
        kind: c.kind.clone(), title: if c.title.is_empty() { format!("Distribution of {}", mid_sentence(name)) } else { c.title.clone() }, subtitle: o.subtitle.clone().unwrap_or_default(),
        labels_at: helper.reference(&one(row + 1, column + 1, count)), labels, x: None, across: Some(name.to_string()), series, cells_on: on.to_string(), o,
    };
    if let Some(text) = own(&drawn, c).ok().and_then(|o| serde_json::to_string(&o).ok()) { helper.put(row, column, Value::Text(text)); }
    drawn
}

fn own(d: &Drawn, c: &SheetChart) -> Result<Own> {
    let tree = parse(plot_xml(d).as_bytes(), &[])?;
    Ok(Own { chart: c.clone(), reads: reads(&tree), title: d.title.clone(), cells: c.data_sheet.and(Some(d.cells_on.clone())).filter(|s| !s.is_empty()) })
}

/// The cells the series of a plot read, and how they are drawn, whatever their sheets are called.
fn reads(plot: &Node) -> String {
    let mut out = String::new();
    for group in plot.children.iter().filter(|n| n.name.ends_with("Chart")) {
        out += &format!("{}{};", group.name, val(group, "barDir").unwrap_or(""));
        for s in group.all("ser") {
            for name in ["tx", "cat", "xVal", "val", "yVal", "bubbleSize"] {
                if name == "bubbleSize" && group.name != "bubbleChart" { continue; }
                let f = s.child(name).and_then(formula);
                out += &format!("{};", f.as_deref().map_or("", |f| f.rsplit_once('!').map_or(f, |(_, cells)| cells)));
            }
        }
    }
    out
}

/// The cells an element of a series points at.
fn formula(n: &Node) -> Option<String> {
    n.find("f").first().map(|f| f.words().trim().to_string()).filter(|f| !f.is_empty())
}

/// The value of `<name val="..."/>`.
fn val<'a>(n: &'a Node, name: &str) -> Option<&'a str> {
    n.child(name).and_then(|c| c.attr("val"))
}

// ---------------------------------------------------------------- writing

fn fill(color: &str) -> String {
    format!(r#"<a:solidFill><a:srgbClr val="{color}"/></a:solidFill>"#)
}

fn text_cache(values: &[String]) -> String {
    let each: String = values.iter().enumerate().filter(|(_, v)| !v.is_empty()).map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, esc(v))).collect();
    format!(r#"<c:strCache><c:ptCount val="{}"/>{each}</c:strCache>"#, values.len())
}

fn number_ref(at: &str, values: &[Option<f64>], format: &str) -> String {
    let each: String = values.iter().enumerate().filter_map(|(i, v)| v.map(|v| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#))).collect();
    format!(r#"<c:numRef><c:f>{}</c:f><c:numCache><c:formatCode>{}</c:formatCode><c:ptCount val="{}"/>{each}</c:numCache></c:numRef>"#, esc(at), esc(format), values.len())
}

fn title_xml(lines: &[(&str, u32, bool)]) -> String {
    let each: String = lines.iter().filter(|(t, ..)| !t.is_empty()).map(|(t, size, bold)| format!(r#"<a:p><a:pPr><a:defRPr sz="{size}" b="{0}"/></a:pPr><a:r><a:rPr lang="en-US" sz="{size}" b="{0}"/><a:t>{1}</a:t></a:r></a:p>"#, *bold as u8, esc(t))).collect();
    if each.is_empty() { return String::new(); }
    format!(r#"<c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/>{each}</c:rich></c:tx><c:overlay val="0"/></c:title>"#)
}

/// What the labels of the values say. `at` is where they stand, when the kind has that place.
fn labels_xml(o: &ChartOptions, percent: bool, at: Option<&str>) -> String {
    let parts = o.label_show.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| vec![if percent { LabelPart::Percent } else { LabelPart::Value }]);
    let says = |p: LabelPart| parts.contains(&p) as u8;
    let format = o.label_format.as_deref().filter(|f| !f.is_empty()).map(|f| format!(r#"<c:numFmt formatCode="{}" sourceLinked="0"/>"#, esc(f))).unwrap_or_default();
    let at = at.map(|a| format!(r#"<c:dLblPos val="{a}"/>"#)).unwrap_or_default();
    format!(r#"<c:dLbls>{format}{at}<c:showLegendKey val="0"/><c:showVal val="{}"/><c:showCatName val="{}"/><c:showSerName val="{}"/><c:showPercent val="{}"/><c:showBubbleSize val="0"/></c:dLbls>"#,
        says(LabelPart::Value), says(LabelPart::Category), says(LabelPart::Series), says(LabelPart::Percent))
}

/// The format refuses a file whose labels stand where their kind has no place for them.
fn label_place(o: &ChartOptions, kind: &str, line: bool, stacked: bool) -> Option<&'static str> {
    use LabelPlace::*;
    let at = o.label_place?;
    match (kind, line) {
        ("scatter" | "bubble", _) | (_, true) => match at { Above | Outside => Some("t"), Below | Base => Some("b"), Left => Some("l"), Right => Some("r"), Center | Inside => Some("ctr"), Auto => None },
        ("column" | "bar" | "histogram" | "combo", _) => match at { Outside | Above if !stacked => Some("outEnd"), Inside => Some("inEnd"), Center => Some("ctr"), Base | Below => Some("inBase"), _ => None },
        ("pie", _) if o.hole.unwrap_or(0) == 0 => match at { Outside => Some("outEnd"), Inside => Some("inEnd"), Center => Some("ctr"), _ => None },
        _ => None,
    }
}

fn trend_xml(t: &Trend, color: &str) -> String {
    let kind = match t.kind { TrendKind::Linear => "linear", TrendKind::Exponential => "exp", TrendKind::Logarithmic => "log", TrendKind::Polynomial => "poly", TrendKind::Power => "power", TrendKind::MovingAverage => "movingAvg" };
    let of = match t.kind {
        TrendKind::Polynomial => format!(r#"<c:order val="{}"/>"#, t.order.unwrap_or(2)),
        TrendKind::MovingAverage => format!(r#"<c:period val="{}"/>"#, t.period.unwrap_or(2)),
        _ => String::new(),
    };
    let on = |name: &str, v: Option<f64>| v.filter(|v| *v > 0.0 && t.kind != TrendKind::MovingAverage).map(|v| format!(r#"<c:{name} val="{v}"/>"#)).unwrap_or_default();
    format!(r#"<c:trendline><c:spPr><a:ln w="19050">{}<a:prstDash val="dash"/></a:ln></c:spPr><c:trendlineType val="{kind}"/>{of}{}{}<c:dispRSqr val="{}"/><c:dispEq val="{}"/></c:trendline>"#,
        fill(color), on("forward", t.forward), on("backward", t.backward), (t.r2 == Some(true)) as u8, (t.equation == Some(true)) as u8)
}

fn errors_xml(e: &ErrorBars, cells_on: &str, points: bool) -> String {
    let side = match e.side { Some(ErrorSide::Plus) => "plus", Some(ErrorSide::Minus) => "minus", _ => "both" };
    let (kind, usual) = match e.kind { ErrorKind::Fixed => ("fixedVal", 1.0), ErrorKind::Percent => ("percentage", 5.0), ErrorKind::Deviation => ("stdDev", 1.0), ErrorKind::Error => ("stdErr", 0.0), ErrorKind::Custom => ("cust", 0.0) };
    let amount = match e.kind {
        ErrorKind::Error => String::new(),
        ErrorKind::Custom => [("plus", &e.plus), ("minus", &e.minus)].into_iter().filter_map(|(n, a)| a.as_ref().map(|a| format!("<c:{n}><c:numRef><c:f>{}</c:f></c:numRef></c:{n}>", esc(&absolute(cells_on, a))))).collect(),
        _ => format!(r#"<c:val val="{}"/>"#, e.amount.unwrap_or(usual)),
    };
    format!(r#"<c:errBars>{}<c:errBarType val="{side}"/><c:errValType val="{kind}"/><c:noEndCap val="0"/>{amount}</c:errBars>"#, if points { r#"<c:errDir val="y"/>"# } else { "" })
}

/// The plot with its axes.
fn plot_xml(d: &Drawn) -> String {
    let (kind, o) = (d.kind.as_str(), &d.o);
    let bars = matches!(kind, "column" | "bar" | "histogram" | "combo");
    let stacking = o.stacking.filter(|_| d.series.len() > 1 && matches!(kind, "column" | "bar" | "area")).unwrap_or(Stacking::None);
    let labelled = o.labels.unwrap_or(bars && kind != "combo" && stacking == Stacking::None && d.labels.len() * d.series.len() <= 12);
    let serie = |i: usize, s: &Series| {
        let color = o.colors.as_ref().and_then(|c| color_text(c.get(s.place as usize)?)).unwrap_or_else(|| COLORS[i % COLORS.len()].to_string());
        let color = color.as_str();
        let slice = |p: usize| o.colors.as_ref().and_then(|c| color_text(c.get(p)?)).unwrap_or_else(|| COLORS[p % COLORS.len()].to_string());
        let marked = o.markers.unwrap_or(d.labels.len() <= 30);
        let name = match &s.name.at {
            Some(at) => format!("<c:strRef><c:f>{}</c:f>{}</c:strRef>", esc(at), text_cache(std::slice::from_ref(&s.name.text))),
            None => format!("<c:v>{}</c:v>", esc(&s.name.text)),
        };
        let mut x = format!(r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/><c:tx>{name}</c:tx>"#);
        let mark = |symbol: &str| format!(r#"<c:marker><c:symbol val="{symbol}"/><c:size val="6"/><c:spPr>{0}<a:ln>{0}</a:ln></c:spPr></c:marker>"#, fill(color));
        x += &match kind {
            "scatter" => format!(r#"<c:spPr><a:ln w="19050"><a:noFill/></a:ln></c:spPr>{}"#, mark(["circle", "square", "triangle", "diamond"][i % 4])),
            "pie" => {
                let slices: String = (0..d.labels.len().min(MAX_SLICES)).map(|p| format!(r#"<c:dPt><c:idx val="{p}"/><c:bubble3D val="0"/><c:spPr>{}</c:spPr></c:dPt>"#, fill(&slice(p)))).collect();
                slices
            }
            _ if s.line || kind == "radar" => format!(r#"<c:spPr><a:ln w="28575" cap="rnd">{}<a:round/></a:ln></c:spPr>{}"#, fill(color), if marked { mark("circle") } else { r#"<c:marker><c:symbol val="none"/></c:marker>"#.into() }),
            "area" => format!("<c:spPr>{}</c:spPr>", fill(color)),
            // Only the line from high to low and the bars from open to close are seen.
            "stock" => format!(r#"<c:spPr><a:ln w="19050"><a:noFill/></a:ln></c:spPr>{}"#, if i + 1 == d.series.len() && d.series.len() == 3 { mark("dash") } else { r#"<c:marker><c:symbol val="none"/></c:marker>"#.into() }),
            _ => format!(r#"<c:spPr>{}</c:spPr><c:invertIfNegative val="0"/>"#, fill(color)),
        };
        if kind == "pie" { x += &labels_xml(o, o.labels != Some(true), label_place(o, kind, false, false)); } else if labelled { x += &labels_xml(o, false, label_place(o, kind, s.line, stacking != Stacking::None)); }
        if !matches!(kind, "pie" | "radar" | "stock") && stacking == Stacking::None {
            x.extend(o.trends.iter().flatten().filter(|t| t.series == s.place).map(|t| trend_xml(t, color)));
            x.extend(o.errors.iter().flatten().find(|e| e.series == s.place).filter(|e| e.kind != ErrorKind::Custom || !d.cells_on.is_empty()).map(|e| errors_xml(e, &d.cells_on, is_points(kind))));
        }
        let labels = format!("<c:strRef><c:f>{}</c:f>{}</c:strRef>", esc(&d.labels_at), text_cache(&d.labels));
        let values = number_ref(&s.at, &s.values, &s.format);
        x += &if is_points(kind) {
            // Points without numbers across stand at 1, 2, 3 and on.
            let across = match &d.x { Some(n) if n.iter().any(Option::is_some) => number_ref(&d.labels_at, n, "General"), _ => labels };
            let end = match (&s.size, kind) {
                (Some((at, sizes)), "bubble") => format!(r#"<c:bubbleSize>{}</c:bubbleSize><c:bubble3D val="0"/>"#, number_ref(at, sizes, "General")),
                (None, "bubble") => {
                    let all: String = (0..s.values.len()).map(|p| format!(r#"<c:pt idx="{p}"><c:v>1</c:v></c:pt>"#)).collect();
                    format!(r#"<c:bubbleSize><c:numLit><c:formatCode>General</c:formatCode><c:ptCount val="{}"/>{all}</c:numLit></c:bubbleSize><c:bubble3D val="0"/>"#, s.values.len())
                }
                _ => r#"<c:smooth val="0"/>"#.to_string(),
            };
            format!(r#"<c:xVal>{across}</c:xVal><c:yVal>{values}</c:yVal>{end}"#)
        } else {
            format!("<c:cat>{labels}</c:cat><c:val>{values}</c:val>{}", if s.line { format!(r#"<c:smooth val="{}"/>"#, (o.smooth == Some(true)) as u8) } else { String::new() })
        };
        x + "</c:ser>"
    };
    let grouping = |plain: &str| match stacking { Stacking::None => plain, Stacking::Stacked => "stacked", Stacking::Percent => "percentStacked" }.to_string();
    let mut groups = String::new();
    for (line, right) in [(false, false), (false, true), (true, false), (true, true)] {
        let each: String = d.series.iter().enumerate().filter(|(_, s)| (s.line, s.right) == (line, right)).map(|(i, s)| serie(i, s)).collect();
        if each.is_empty() { continue; }
        let axes = if right { r#"<c:axId val="50010003"/><c:axId val="50010004"/>"# } else { r#"<c:axId val="50010001"/><c:axId val="50010002"/>"# };
        groups += &match kind {
            "pie" if o.hole.unwrap_or(0) > 0 => format!(r#"<c:doughnutChart><c:varyColors val="1"/>{each}<c:firstSliceAng val="0"/><c:holeSize val="{}"/></c:doughnutChart>"#, o.hole.unwrap_or(50).clamp(10, 90)),
            "radar" => format!(r#"<c:radarChart><c:radarStyle val="marker"/><c:varyColors val="0"/>{each}{axes}</c:radarChart>"#),
            "pie" => format!(r#"<c:pieChart><c:varyColors val="1"/>{each}<c:firstSliceAng val="0"/></c:pieChart>"#),
            "scatter" => format!(r#"<c:scatterChart><c:scatterStyle val="lineMarker"/><c:varyColors val="0"/>{each}{axes}</c:scatterChart>"#),
            "bubble" => format!(r#"<c:bubbleChart><c:varyColors val="0"/>{each}<c:bubbleScale val="60"/><c:showNegBubbles val="0"/>{axes}</c:bubbleChart>"#),
            "stock" => {
                let ink = |c: &str| format!(r#"<a:ln w="12700">{}</a:ln>"#, fill(c));
                let days = if d.series.len() == 4 { format!(r#"<c:upDownBars><c:gapWidth val="80"/><c:upBars><c:spPr>{}{}</c:spPr></c:upBars><c:downBars><c:spPr>{}{}</c:spPr></c:downBars></c:upDownBars>"#, fill("FFFFFF"), ink(COLORS[0]), fill(COLORS[2]), ink(COLORS[2])) } else { String::new() };
                format!(r#"<c:stockChart>{each}<c:hiLowLines><c:spPr>{}</c:spPr></c:hiLowLines>{days}{axes}</c:stockChart>"#, ink(COLORS[2]))
            }
            _ if line => format!(r#"<c:lineChart><c:grouping val="standard"/><c:varyColors val="0"/>{each}<c:marker val="1"/>{axes}</c:lineChart>"#),
            "area" => format!(r#"<c:areaChart><c:grouping val="{}"/><c:varyColors val="0"/>{each}{axes}</c:areaChart>"#, grouping("standard")),
            _ => format!(r#"<c:barChart><c:barDir val="{}"/><c:grouping val="{}"/><c:varyColors val="0"/>{each}<c:gapWidth val="{}"/>{}{axes}</c:barChart>"#,
                if kind == "bar" { "bar" } else { "col" }, grouping("clustered"), if kind == "histogram" { 0 } else { 60 }, if stacking == Stacking::None { "" } else { r#"<c:overlap val="100"/>"# }),
        };
    }
    if kind == "pie" {
        return format!(r#"<c:plotArea><c:layout/>{groups}</c:plotArea>"#);
    }
    let flat = kind == "bar";
    let grey = |w: u32| format!(r#"<c:spPr><a:ln w="{w}">{}</a:ln></c:spPr>"#, fill("BFC6C2"));
    // An axis of values: its ends as given, else from zero where the size is what is read.
    let scale = |right: bool| {
        let (mut low, mut high) = if right { (o.right_min, o.right_max) } else { (o.min, o.max) };
        let log = if right { o.right_log } else { o.log } == Some(true);
        let from_zero = o.zero.unwrap_or(!matches!(kind, "line" | "scatter" | "bubble" | "stock"));
        let values = || d.series.iter().filter(|s| s.right == right).flat_map(|s| s.values.iter().flatten());
        if from_zero && !log && values().next().is_some() {
            if low.is_none() && values().all(|v| *v >= 0.0) { low = Some(0.0); }
            if high.is_none() && values().all(|v| *v <= 0.0) && values().any(|v| *v < 0.0) { high = Some(0.0); }
        }
        // The percent of a stack goes by its own rule.
        if stacking == Stacking::Percent { (low, high) = (None, None); }
        let end = |name: &str, v: Option<f64>| v.map(|v| format!(r#"<c:{name} val="{v}"/>"#)).unwrap_or_default();
        format!(r#"<c:scaling>{}<c:orientation val="minMax"/>{}{}</c:scaling>"#, if log { r#"<c:logBase val="10"/>"# } else { "" }, end("max", high), end("min", low))
    };
    let format = |right: bool| {
        let unit = if right { &o.right_unit } else { &o.unit };
        match unit {
            Some(u) if is_money(unit) => format!(r##"<c:numFmt formatCode="&quot;{u}&quot;#,##0.##" sourceLinked="0"/>"##),
            _ if stacking == Stacking::Percent => r#"<c:numFmt formatCode="0%" sourceLinked="0"/>"#.to_string(),
            _ => format!(r#"<c:numFmt formatCode="{}" sourceLinked="1"/>"#, esc(d.series.iter().find(|s| s.right == right).map_or("General", |s| s.format.as_str()))),
        }
    };
    let named = |unit: &Option<String>| match unit { Some(u) if !is_money(unit) => title_xml(&[(u, 900, false)]), _ => String::new() };
    let across = d.across.as_deref().map(|t| title_xml(&[(t, 900, false)])).unwrap_or_default();
    let ticks = |place: &str| format!(r#"<c:majorTickMark val="none"/><c:minorTickMark val="none"/><c:tickLblPos val="{place}"/>"#);
    let lines = |on: bool, name: &str| if on { format!("<c:{name}>{}</c:{name}>", grey(6350)) } else { String::new() };
    let upright = lines(o.grid_category.unwrap_or(kind == "radar"), "majorGridlines");
    let mut axes = if is_points(kind) {
        format!(r#"<c:valAx><c:axId val="50010001"/><c:scaling>{}<c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="b"/>{upright}{across}<c:numFmt formatCode="General" sourceLinked="1"/>{}{}<c:crossAx val="50010002"/><c:crosses val="min"/><c:crossBetween val="midCat"/></c:valAx>"#, if o.log_x == Some(true) { r#"<c:logBase val="10"/>"# } else { "" }, ticks("low"), grey(9525))
    } else {
        // Bars read from the top down.
        format!(r#"<c:catAx><c:axId val="50010001"/><c:scaling><c:orientation val="{}"/></c:scaling><c:delete val="0"/><c:axPos val="{}"/>{upright}{across}<c:numFmt formatCode="General" sourceLinked="1"/>{}{}<c:crossAx val="50010002"/><c:crosses val="autoZero"/><c:auto val="0"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="1"/></c:catAx>"#,
            if flat { "maxMin" } else { "minMax" }, if flat { "l" } else { "b" }, ticks("low"), grey(9525))
    };
    let between = if matches!(kind, "scatter" | "bubble" | "area") { "midCat" } else { "between" };
    axes += &format!(r#"<c:valAx><c:axId val="50010002"/>{}<c:delete val="0"/><c:axPos val="{}"/>{}{}{}{}{}<c:spPr><a:ln><a:noFill/></a:ln></c:spPr><c:crossAx val="50010001"/><c:crosses val="{}"/><c:crossBetween val="{between}"/></c:valAx>"#,
        scale(false), if flat { "b" } else { "l" }, lines(o.grid_value != Some(false), "majorGridlines"), lines(o.grid_minor == Some(true), "minorGridlines"), named(&o.unit), format(false), ticks("nextTo"), if flat { "max" } else if is_points(kind) { "min" } else { "autoZero" });
    if d.series.iter().any(|s| s.right) {
        axes += &format!(r#"<c:valAx><c:axId val="50010004"/>{}<c:delete val="0"/><c:axPos val="r"/>{}{}{}<c:spPr><a:ln><a:noFill/></a:ln></c:spPr><c:crossAx val="50010003"/><c:crosses val="max"/><c:crossBetween val="{between}"/></c:valAx><c:catAx><c:axId val="50010003"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="1"/><c:axPos val="b"/><c:majorTickMark val="none"/><c:minorTickMark val="none"/><c:tickLblPos val="nextTo"/><c:crossAx val="50010004"/><c:crosses val="autoZero"/><c:auto val="0"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="1"/></c:catAx>"#,
            scale(true), named(&o.right_unit), format(true), ticks("nextTo"));
    }
    format!(r#"<c:plotArea><c:layout/>{groups}{axes}</c:plotArea>"#)
}

fn chart_xml(d: &Drawn, c: &SheetChart) -> Result<String> {
    let place = match d.o.legend.unwrap_or(LegendPlace::Auto) {
        LegendPlace::None => None,
        _ if d.kind != "pie" && d.series.len() < 2 => None,
        LegendPlace::Auto => Some(if d.kind == "pie" { "r" } else { "t" }),
        LegendPlace::Top => Some("t"),
        LegendPlace::Right => Some("r"),
        LegendPlace::Left => Some("l"),
        LegendPlace::Bottom => Some("b"),
    };
    let legend = place.map(|p| format!(r#"<c:legend><c:legendPos val="{p}"/><c:overlay val="0"/></c:legend>"#)).unwrap_or_default();
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" {}><c:date1904 val="0"/><c:roundedCorners val="0"/><c:chart>{}<c:autoTitleDeleted val="0"/>{}{legend}<c:plotVisOnly val="0"/><c:dispBlanksAs val="gap"/></c:chart><c:spPr><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill><a:ln w="9525">{}</a:ln></c:spPr><c:extLst><c:ext uri="{OWN}" xmlns:ag="{OWN_SPACE}"><ag:chart>{}</ag:chart></c:ext></c:extLst></c:chartSpace>"#,
        super::REL, title_xml(&[(&d.title, 1400, true), (&d.subtitle, 1000, false)]), plot_xml(d), fill("D9DEDB"), esc(&serde_json::to_string(&own(d, c)?)?)
    ))
}

/// Put chart parts in the package, and give their places over the cells for the sheet's drawing.
pub(super) fn anchors(package: &mut Package, drawing: &str, charts: &[(SheetChart, String)], first: usize) -> String {
    charts.iter().enumerate().map(|(i, (c, xml))| {
        let part = package.free("xl/charts/chart", "xml");
        package.put(&part, xml.clone().into_bytes());
        package.content_type(&part, "application/vnd.openxmlformats-officedocument.drawingml.chart+xml");
        let id = package.relate(drawing, "chart", &part);
        format!(
            r#"<xdr:oneCellAnchor><xdr:from><xdr:col>{}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="{}" cy="{}"/><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{}" name="Chart {}" descr="{}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="{id}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:oneCellAnchor>"#,
            c.column, c.row, c.width as u64 * EMU, c.height as u64 * EMU, first + i + 2, i + 1, esc(&c.title))
    }).collect()
}

// ---------------------------------------------------------------- reading

/// A chart of the file, before it is on a sheet.
pub(super) struct Filed {
    pub chart: SheetChart,
    /// Where it ends when the file says that by a cell and not by its size.
    pub to: Option<(u32, u32)>,
    /// The sheet whose cells it reads, when that is not its own.
    pub cells: Option<String>,
}

/// A chart, the other sheet it reads, and whether it is as the workbook kept it.
type Read = (SheetChart, Option<String>, bool);

/// Read the charts of a sheet. `helper` gives the texts of the hidden sheet of an own export.
/// Returns how many chart parts were looked at; those that cannot be kept are said in `told`.
pub(super) fn read(package: &Package, part: &str, on: &str, helper: &mut dyn FnMut(u32, u32) -> Option<String>, told: &mut Vec<String>) -> (Vec<Filed>, usize) {
    let (mut out, mut seen) = (Vec::new(), 0);
    let mut plain_colors = false;
    for at in package.relations(part).into_values().filter(|t| t.starts_with("xl/drawings/") && t.ends_with(".xml")) {
        let Some(tree) = package.get(&at).and_then(|b| parse(b, &[]).ok()) else { continue };
        let files = package.relations(&at);
        for anchor in tree.children.iter().filter(|a| a.name.ends_with("Anchor")) {
            for frame in anchor.find("graphicFrame") {
                let Some(file) = frame.find("chart").first().and_then(|c| files.get(c.attr("id")?)) else { continue };
                let Some(bytes) = package.get(file) else { continue };
                seen += 1;
                let place = |end: &str, name: &str| anchor.child(end).and_then(|f| f.child(name)).and_then(|n| n.words().trim().parse::<u32>().ok());
                let (row, column) = (place("from", "row").unwrap_or(0).min(MAX_ROWS - 1), place("from", "col").unwrap_or(0).min(MAX_COLUMNS - 1));
                let name = format!("sheet {on}: the chart at {}{}", column_name(column), row + 1);
                let made = parse(bytes, &[]).and_then(|tree| if tree.find("plotArea").first().is_some_and(|p| !p.find("plotAreaRegion").is_empty()) { read_buckets(&tree, on) } else { read_chart(&tree, on, helper) });
                match made {
                    Ok((mut chart, cells, own)) => {
                        let ext = anchor.child("ext");
                        let side = |name: &str, usual: u32, least: u32| ext.and_then(|e| e.attr(name)).and_then(|v| v.parse::<u64>().ok()).map_or(usual, |v| (v / EMU).clamp(least as u64, 2_000) as u32);
                        (chart.row, chart.column, chart.width, chart.height) = (row, column, side("cx", 480, 160), side("cy", 288, 120));
                        chart.chart = format!("file{}", out.len() + 1);
                        plain_colors |= !own;
                        out.push(Filed { chart, to: place("to", "row").zip(place("to", "col")).filter(|_| ext.is_none()), cells });
                    }
                    Err(e) => told.push(format!("{name} was left out ({e:#})")),
                }
            }
        }
    }
    if plain_colors {
        told.push(format!("sheet {on}: charts were made anew from the file: fonts, line styles and theme colors are not kept"));
    }
    (out, seen)
}

/// The size in grid pixels of what lies from one cell to another.
pub(super) fn size_to(layout: &crate::SheetLayout, c: &SheetChart, to: (u32, u32)) -> (u32, u32) {
    let along = |from: u32, to: u32, usual: f64, lines: &[crate::LineSize], least: f64| {
        let count = to.saturating_sub(from).min(200);
        let own: f64 = lines.iter().filter(|l| l.index >= from && l.index < from + count).map(|l| if l.hidden { 0.0 } else { l.size as f64 } - usual).sum();
        (count as f64 * usual + own).clamp(least, 2_000.0) as u32
    };
    (along(c.column, to.1, GRID_COLUMN_WIDTH, &layout.columns, 160.0), along(c.row, to.0, GRID_ROW_HEIGHT, &layout.rows, 120.0))
}

fn empty(kind: &str) -> SheetChart {
    SheetChart { chart: String::new(), kind: kind.into(), title: String::new(), data: one(0, 0, 2), row: 0, column: 0, width: 480, height: 288, options: None, source: None, data_sheet: None, fill: None }
}

/// The lines of a title: as typed, or as the cell it shows held them.
fn title_lines(n: Option<&Node>) -> Vec<String> {
    let Some(tx) = n.and_then(|n| n.child("tx")) else { return vec![] };
    let lines: Vec<String> = match tx.child("rich") {
        Some(rich) => rich.all("p").map(|p| p.find("t").into_iter().map(Node::words).collect::<String>()).collect(),
        None => tx.find("v").into_iter().map(Node::words).collect(),
    };
    lines.into_iter().map(|l| l.trim().chars().take(200).collect::<String>()).filter(|l| !l.is_empty()).collect()
}

/// A chart part as a chart of the sheet `on`, and whether it is as the workbook kept it.
fn read_chart(tree: &Node, on: &str, helper: &mut dyn FnMut(u32, u32) -> Option<String>) -> Result<Read> {
    let chart = tree.child("chart").ok_or_else(|| anyhow!("it is not a chart"))?;
    let plot = chart.child("plotArea").ok_or_else(|| anyhow!("it has no plot"))?;
    let groups: Vec<&Node> = plot.children.iter().filter(|n| n.name.ends_with("Chart")).collect();
    let all: Vec<(&Node, &Node)> = groups.iter().flat_map(|g| g.all("ser").map(move |s| (*g, s))).collect();
    let titles = title_lines(chart.child("title"));
    let cells = |s: &Node, names: [&str; 2]| names.iter().find_map(|n| s.child(n)).and_then(formula);

    // As the workbook kept it, when the series read what they did. The record is in the part, or
    // beside the values in the hidden sheet when another program wrote the part again.
    let from_helper = all.first().and_then(|(_, s)| place_of(&cells(s, ["cat", "xVal"])?)).filter(|(sheet, _)| sheet.as_deref().is_some_and(super::helper::is_helper));
    let kept = tree.child("extLst").into_iter().flat_map(|e| e.all("ext")).find(|e| e.attr("uri") == Some(OWN)).map(|e| e.words())
        .or_else(|| from_helper.as_ref().and_then(|(_, a)| helper(a.row.checked_sub(1)?, a.column.checked_sub(1)?)));
    // A chart reads the cells of one sheet: that of its first series.
    let cells_on = all.first().and_then(|(_, s)| place_of(&cells(s, ["val", "yVal"])?)?.0).unwrap_or_else(|| on.to_string());
    let here = |f: &str| place_of(f).is_some_and(|(sheet, _)| sheet.as_deref().unwrap_or(on).eq_ignore_ascii_case(&cells_on));
    let elsewhere = || (!cells_on.eq_ignore_ascii_case(on)).then(|| cells_on.clone());
    if let Some(own) = kept.and_then(|t| serde_json::from_str::<Own>(&t).ok()).filter(|o| o.reads == reads(plot)) {
        if own.chart.source.is_some() || from_helper.is_some() || all.iter().filter_map(|(_, s)| cells(s, ["val", "yVal"])).all(|f| here(&f)) {
            let mut c = own.chart;
            let now = titles.first().cloned().unwrap_or_default();
            if now != own.title.trim() { c.title = now; }
            c.data_sheet = None;
            let cells = if c.source.is_some() || from_helper.is_some() { own.cells } else { elsewhere() };
            return Ok((c, cells, true));
        }
    }
    if from_helper.is_some() {
        bail!("it was changed since it was exported, and its values are not cells of a sheet");
    }

    let base = |g: &Node| g.name.replace("3DChart", "Chart");
    let mut kinds: Vec<String> = groups.iter().map(|g| base(g)).collect();
    kinds.sort();
    kinds.dedup();
    let flat = groups.iter().any(|g| val(g, "barDir") == Some("bar"));
    let kind = match kinds.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["barChart"] if flat => "bar",
        ["barChart"] => "column",
        ["lineChart"] => "line",
        ["areaChart"] => "area",
        ["scatterChart"] => "scatter",
        ["pieChart"] | ["doughnutChart"] => "pie",
        ["radarChart"] => "radar",
        ["bubbleChart"] => "bubble",
        ["stockChart"] => "stock",
        ["barChart", "lineChart"] if !flat => "combo",
        [] => bail!("it has no series"),
        other => bail!("there is no such type here: {}", other.iter().map(|k| k.trim_end_matches("Chart")).collect::<Vec<_>>().join(" with ")),
    };

    // Its series as columns of one block of cells.
    let mut cats: Option<CellArea> = None;
    let mut columns: Vec<(CellArea, &Node, &Node)> = Vec::new();
    for (g, s) in &all {
        let f = cells(s, ["val", "yVal"]).ok_or_else(|| anyhow!("its values are not in cells"))?;
        if !here(&f) {
            bail!("{}", if place_of(&f).is_some() { "its series are on several sheets" } else { "it does not read one block of cells" });
        }
        let Some((_, a)) = place_of(&f) else { bail!("it does not read one block of cells") };
        if a.columns != 1 { bail!("its series are rows, and a chart here reads columns"); }
        if let Some((_, c)) = cells(s, ["cat", "xVal"]).filter(|f| here(f)).and_then(|f| place_of(&f)).filter(|(_, c)| (c.row, c.rows) == (a.row, a.rows)) {
            // Of several columns of names, the one next to the numbers.
            let c = one(c.row, c.column + c.columns - 1, c.rows);
            if *cats.get_or_insert(c) != c { bail!("its series have categories of their own"); }
        }
        // A bubble's size is the column after its value: one of the chart's, and not of its series.
        if kind == "bubble" {
            let size = s.child("bubbleSize").and_then(formula).filter(|f| here(f)).and_then(|f| place_of(&f)).map(|(_, z)| z);
            let next = cats.map(|c| c.column + 1 + 2 * columns.len() as u32);
            if size != Some(one(a.row, a.column + 1, a.rows)) || next != Some(a.column) { bail!("its columns do not stand as places, then each value with its size"); }
        }
        if kind == "stock" && columns.last().is_some_and(|(b, ..)| b.column >= a.column) { bail!("its columns do not stand as open, high, low and close"); }
        columns.push((a, *g, *s));
        if kind == "pie" { break; }
    }
    let first = columns.first().map(|(a, ..)| *a).ok_or_else(|| anyhow!("it has no series"))?;
    if columns.iter().any(|(a, ..)| (a.row, a.rows) != (first.row, first.rows)) { bail!("its series do not stand in the same rows"); }
    let Some(head) = first.row.checked_sub(1) else { bail!("there is no row for names above its numbers") };
    // Without categories, a column beside the numbers stands for them.
    let (low, high) = columns.iter().fold((first.column, first.column), |(l, h), (a, ..)| (l.min(a.column), h.max(a.column + u32::from(kind == "bubble"))));
    let cat = cats.map_or_else(|| if low > 0 { low - 1 } else { high + 1 }, |c| c.column);
    let (low, high) = (low.min(cat), high.max(cat));
    if high - low >= MAX_CHART_COLUMNS || first.rows > MAX_CHART_ROWS { bail!("it reads more than {MAX_CHART_ROWS} rows or {} series", MAX_CHART_COLUMNS - 1); }
    if columns.iter().any(|(a, ..)| a.column == cat) { bail!("it draws its categories as a series too"); }

    // By position among the columns that are not the categories.
    let place = |column: u32| if kind == "bubble" { (column - cat) / 2 } else { column - low - u32::from(column > cat) };
    let count = if kind == "bubble" { columns.len() as u32 } else { high - low };
    let mut o = ChartOptions { category: (cat != low).then_some(cat - low), ..Default::default() };
    let hidden: Vec<u32> = (0..count).filter(|i| !columns.iter().any(|(a, ..)| place(a.column) == *i)).collect();
    o.hidden = (!hidden.is_empty()).then_some(hidden);
    let mut names = vec![String::new(); count as usize];
    for (i, (a, _, s)) in columns.iter().enumerate() {
        let tx = s.child("tx");
        let from_head = tx.and_then(formula).filter(|f| here(f)).and_then(|f| place_of(&f)).is_some_and(|(_, t)| t == one(head, a.column, 1));
        if !from_head {
            let given = tx.and_then(|t| t.find("v").first().map(|v| v.words())).map(|t| t.trim().chars().take(200).collect::<String>()).filter(|t| !t.is_empty());
            names[place(a.column) as usize] = given.unwrap_or_else(|| format!("Series {}", i + 1));
        }
    }
    o.names = names.iter().any(|n| !n.is_empty()).then_some(names);
    let axis = |g: &Node| -> Option<usize> {
        let ids: Vec<&str> = g.all("axId").filter_map(|a| a.attr("val")).collect();
        plot.all("valAx").position(|a| val(a, "axId").is_some_and(|i| ids.contains(&i)))
    };
    let picked = |f: &dyn Fn(&Node) -> bool| { let mut l: Vec<u32> = columns.iter().filter(|(_, g, _)| f(g)).map(|(a, ..)| place(a.column)).collect(); l.sort(); l };
    if kind == "combo" { o.lines = Some(picked(&|g| base(g) == "lineChart")); }
    let stacking = groups.first().and_then(|g| val(g, "grouping"));
    if matches!(kind, "column" | "bar" | "area") {
        o.stacking = match stacking { Some("stacked") => Some(Stacking::Stacked), Some("percentStacked") => Some(Stacking::Percent), _ => None };
    }
    let two = plot.all("valAx").count() > 1 && matches!(kind, "column" | "line" | "area" | "combo") && o.stacking.is_none();
    if matches!(kind, "column" | "line" | "area" | "combo") && columns.len() > 1 && o.stacking.is_none() {
        // An empty list says that none stands at the right.
        o.right = Some(if two { picked(&|g| axis(g) == Some(1)) } else { vec![] });
    }
    o.legend = Some(match chart.child("legend") {
        None => LegendPlace::None,
        Some(l) => match val(l, "legendPos") { Some("t") => LegendPlace::Top, Some("b") => LegendPlace::Bottom, Some("l") => LegendPlace::Left, _ => LegendPlace::Right },
    }).filter(|l| *l != LegendPlace::None || columns.len() > 1 || kind == "pie");
    let says = |n: &Node| n.find("dLbls").iter().any(|l| val(l, "showVal").is_some_and(|v| v == "1" || v == "true"));
    o.labels = groups.iter().any(|g| says(g)).then_some(true);

    // How it looks: what the options have a name for.
    let color = |s: &Node| {
        let look = s.child("spPr")?;
        let paint = look.child("solidFill").or_else(|| look.child("ln")?.child("solidFill")).or_else(|| s.child("marker")?.child("spPr")?.child("solidFill"))?;
        let v = val(paint, "srgbClr")?;
        (v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("#{}", v.to_uppercase()))
    };
    if kind == "pie" {
        // Each slice may have a colour of its own; the workbook's own order needs none.
        let mut colors = vec![String::new(); (first.rows as usize).min(crate::chartstyle::MAX_COLORS)];
        for p in columns.first().into_iter().flat_map(|(_, _, s)| s.all("dPt")) {
            let Some(i) = val(p, "idx").and_then(|v| v.parse::<usize>().ok()).filter(|i| *i < colors.len()) else { continue };
            if let Some(c) = color(p).filter(|c| c[1..] != *COLORS[i % COLORS.len()]) { colors[i] = c; }
        }
        o.colors = colors.iter().any(|c| !c.is_empty()).then_some(colors);
    } else if kind != "stock" {
        let mut colors = vec![String::new(); count as usize];
        for (a, _, s) in &columns { colors[place(a.column) as usize] = color(s).unwrap_or_default(); }
        o.colors = colors.iter().any(|c| !c.is_empty()).then_some(colors);
    }
    o.hole = groups.iter().find(|g| base(g) == "doughnutChart").map(|g| val(g, "holeSize").and_then(|v| v.trim_end_matches('%').parse::<u32>().ok()).unwrap_or(50).min(90));
    let is_on = |n: &Node, name: &str| val(n, name).is_some_and(|v| v == "1" || v == "true");
    o.smooth = (kind != "scatter" && all.iter().any(|(_, s)| is_on(s, "smooth"))).then_some(true);
    if matches!(kind, "line" | "combo" | "radar") {
        let symbols: Vec<&str> = all.iter().filter_map(|(_, s)| s.child("marker").and_then(|m| val(m, "symbol"))).collect();
        o.markers = (!symbols.is_empty()).then(|| symbols.iter().any(|s| *s != "none"));
    }
    let amount = |n: &Node, name: &str| val(n, name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0);
    let (mut trends, mut errors) = (Vec::new(), Vec::new());
    for (a, _, s) in &columns {
        let series = place(a.column);
        trends.extend(s.all("trendline").filter_map(|t| Some(Trend {
            series,
            kind: match val(t, "trendlineType")? { "linear" => TrendKind::Linear, "exp" => TrendKind::Exponential, "log" => TrendKind::Logarithmic, "poly" => TrendKind::Polynomial, "power" => TrendKind::Power, "movingAvg" => TrendKind::MovingAverage, _ => return None },
            order: amount(t, "order").map(|n| n as u32), period: amount(t, "period").map(|n| n as u32), forward: amount(t, "forward"), backward: amount(t, "backward"),
            equation: is_on(t, "dispEq").then_some(true), r2: is_on(t, "dispRSqr").then_some(true),
        })));
        errors.extend(s.all("errBars").find(|e| val(e, "errDir") != Some("x")).and_then(|e| {
            let from = |name: &str| e.child(name).and_then(formula).filter(|f| here(f)).and_then(|f| place_of(&f)).map(|(_, a)| a);
            let kind = match val(e, "errValType")? { "fixedVal" => ErrorKind::Fixed, "percentage" => ErrorKind::Percent, "stdDev" => ErrorKind::Deviation, "stdErr" => ErrorKind::Error, "cust" => ErrorKind::Custom, _ => return None };
            let (plus, minus) = if kind == ErrorKind::Custom { (from("plus"), from("minus")) } else { (None, None) };
            if kind == ErrorKind::Custom && plus.is_none() && minus.is_none() { return None; }
            Some(ErrorBars { series, kind, amount: amount(e, "val"), side: match val(e, "errBarType") { Some("plus") => Some(ErrorSide::Plus), Some("minus") => Some(ErrorSide::Minus), _ => None }, plus, minus })
        }));
    }
    trends.truncate(crate::chartstyle::MAX_CHART_LINES);
    (o.trends, o.errors) = ((!trends.is_empty()).then_some(trends), (!errors.is_empty()).then_some(errors));

    // The value axis: of points, the one that stands up.
    let up = if kind == "scatter" { plot.all("valAx").find(|a| matches!(val(a, "axPos"), Some("l" | "r"))).or_else(|| plot.all("valAx").nth(1)) } else { plot.all("valAx").next() };
    let side = if kind == "scatter" { plot.all("valAx").find(|a| !up.is_some_and(|u| std::ptr::eq(u, *a))) } else { ["catAx", "dateAx"].iter().find_map(|n| plot.child(n)) };
    let end = |a: Option<&Node>, name: &str| a.and_then(|a| a.child("scaling")).and_then(|s| val(s, name)).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    (o.min, o.max) = (end(up, "min"), end(up, "max"));
    if o.min == Some(0.0) {
        o.min = None;
        if matches!(kind, "line" | "scatter" | "bubble" | "stock") { o.zero = Some(true); }
    }
    o.log = end(up, "logBase").map(|_| true);
    if is_points(kind) { o.log_x = end(side, "logBase").map(|_| true); }
    if kind != "pie" {
        o.grid_value = up.is_some_and(|a| a.child("majorGridlines").is_none()).then_some(false);
        o.grid_minor = up.is_some_and(|a| a.child("minorGridlines").is_some()).then_some(true);
        o.grid_category = (kind != "radar" && side.is_some_and(|a| a.child("majorGridlines").is_some())).then_some(true);
    }
    if two {
        let right = plot.all("valAx").nth(1);
        (o.right_min, o.right_max) = (end(right, "min"), end(right, "max"));
        o.right_log = end(right, "logBase").map(|_| true);
    }
    // The names of the axes stand under the title: a chart here has no other place for them.
    let named = |a: Option<&Node>| title_lines(a.and_then(|a| a.child("title"))).join(" ");
    let axes = match (named(up), named(side)) {
        (u, s) if s.is_empty() => u,
        (u, s) => format!("{u}{}{s}", if u.is_empty() { "By " } else { " by " }),
    };
    o.subtitle = titles.get(1).cloned().or(Some(axes).filter(|a| !a.is_empty())).map(|t| t.chars().take(200).collect());

    let mut c = empty(kind);
    c.title = titles.first().cloned().unwrap_or_default();
    c.data = CellArea { row: head, column: low, rows: first.rows + 1, columns: high - low + 1 };
    // Options the workbook would refuse are not worth the chart.
    if o.check().is_err() { (o.trends, o.errors, o.colors, o.hole) = (None, None, None, None); }
    c.options = (o != ChartOptions::default()).then_some(o);
    Ok((c, elsewhere(), false))
}

/// A histogram as newer programs write it, in a format of its own.
fn read_buckets(tree: &Node, on: &str) -> Result<Read> {
    let series = tree.find("series");
    let [s] = series.as_slice() else { bail!("there is no such type here") };
    let binning = s.find("binning");
    let (Some("clusteredColumn"), Some(b)) = (s.attr("layoutId"), binning.first()) else { bail!("there is no such type here: {}", s.attr("layoutId").unwrap_or("unknown")) };
    let id = val(s, "dataId").or_else(|| s.find("dataId").first().and_then(|d| d.attr("val")));
    let data = tree.find("data").into_iter().find(|d| d.attr("id").is_some() && d.attr("id") == id).ok_or_else(|| anyhow!("its values are not in cells"))?;
    let (sheet, a) = data.find("numDim").first().and_then(|d| place_of(&formula(d)?)).ok_or_else(|| anyhow!("its values are not one block of cells"))?;
    let sheet = sheet.filter(|s| !s.eq_ignore_ascii_case(on));
    if a.columns != 1 || a.rows > MAX_CHART_ROWS { bail!("it does not read one column of at most {MAX_CHART_ROWS} rows"); }
    let number = |name: &str| b.child(name).and_then(|n| n.attr("val").map(str::to_string).or_else(|| Some(n.words()))).and_then(|v| v.trim().parse::<f64>().ok());
    let mut c = empty("histogram");
    // The cell above names the column.
    let head = u32::from(a.row > 0);
    c.data = one(a.row - head, a.column, (a.rows + head).max(2));
    c.title = title_lines(tree.find("title").first().copied()).first().cloned().unwrap_or_default();
    let o = ChartOptions { bins: number("binCount").map(|n| n as u32), bin_size: number("binSize"), ..Default::default() };
    c.options = (o != ChartOptions::default()).then_some(o);
    Ok((c, sheet, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charts_name_themselves_and_their_buckets() {
        assert_eq!(title_of(&["Sales"], "Month Name"), "Sales by month name");
        assert_eq!(title_of(&["A", "B", "C"], ""), "A, B and C");
        assert_eq!(title_of(&["A", "B", "C", "D"], "ID"), "A, B and 2 more by ID");
        let b = crate::buckets::count(&[1.0, 2.0, 5.0, 10.0], None, Some(5.0)).unwrap().unwrap();
        assert_eq!((bucket_names(&b), b.counts), (vec!["0 to 4".to_string(), "5 to 9".into(), "10 to 14".into()], vec![2, 1, 1]));
        let b = crate::buckets::count(&[0.1, 0.25, 0.3], None, Some(0.1)).unwrap().unwrap();
        assert_eq!(bucket_names(&b), ["0.1 to under 0.2", "0.2 to 0.3"]);
    }

    #[test]
    fn a_small_series_stands_at_the_right() {
        let (a, b) = ([Some(1000.0), None], [Some(1.0), Some(2.0)]);
        let o = ChartOptions::default();
        assert_eq!(places("column", &o, &[&a, &b]), [(false, false), (false, true)]);
        assert_eq!(places("combo", &o, &[&a, &b]), [(false, false), (true, true)]);
        assert_eq!(places("combo", &ChartOptions { right: Some(vec![]), lines: Some(vec![]), ..o }, &[&a, &b]), [(false, false), (false, false)]);
    }

    #[test]
    fn only_names_that_formulas_cannot_misread_are_counted_by_them() {
        let ok = |v: &[Json]| plain_names(&v.iter().collect::<Vec<_>>());
        assert!(ok(&["North".into(), "South East".into(), 3.into()]));
        for odd in [Json::Null, "".into(), "a*".into(), "<5".into(), "007".into(), "May 2024".into(), "true".into()] { assert!(!ok(std::slice::from_ref(&odd)), "{odd}"); }
        assert!(!ok(&["a".into(), "A".into()]));
    }
}
