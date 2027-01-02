//! Pivot tables on a sheet: a summary of a Table, or of a range of cells, that stays there.
//!
//! What a person decides about a pivot (its source, its fields, its place) is a stored setting
//! of its sheet, like charts and rules: one undo step each time, and rows and columns that move
//! take it along. The cells it shows are worked out from that. They are written outside the
//! undo history at the end of every change that made them out of date, an undo included, so a
//! pivot always shows its definition over its source as they are now.
//!
//! * The grouping runs in DuckDB ([`summed`]); the sheet gets the result only, at most
//!   [`MAX_PIVOT_CELLS`] cells.
//! * A source of more than [`READ_WITHIN_CHANGE`] rows is not read again by every change: the
//!   pivot is marked out of date until someone refreshes it.
//! * A pivot never writes over a filled cell. Asked for by a person, the change is refused. When
//!   a refresh needs more room, the pivot keeps its last result and says what is in the way.
//! * Nobody else writes its cells ([`Workbook::check_pivot_cells`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use duckdb::Connection;
use ironcalc::base::types::{Alignment, BorderItem, BorderStyle, Color, HorizontalAlignment, Style};
use ironcalc::base::{LineChange, PivotHook, PivotItem, PivotLookup, StepCell, StepDiffs, StepLines};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::analysis::Aggregate;
use crate::model::{Column, Kind};
use crate::reads::{condition_sql, days_first, filter_sql, read_anew, value_text};
use crate::recalc::READ_WITHIN_CHANGE;
use crate::reports::{aggregate_of, Measure};
use crate::sheetfollow::{area_after, line_after, SheetThing};
use crate::sheetrules::inside;
use crate::sheets::blind::Judge;
use crate::sheets::{column_name, CellArea, HiddenToo, TypedColumn, MAX_COLUMNS, MAX_ROWS};
use crate::sql::ident;
use crate::storage;
use crate::table_formula::CellValue;
use crate::{Filter, FilterOp, Reader, ViewSpec, Workbook};

/// Most cells one pivot fills.
pub const MAX_PIVOT_CELLS: u64 = 100_000;
/// Most columns one pivot fills.
pub const MAX_PIVOT_COLUMNS: u64 = 1_000;
/// Most pivots on one sheet.
pub const MAX_SHEET_PIVOTS: usize = 20;
/// Most cells a range may have to be the source of a pivot. More belongs in a Table.
pub const MAX_RANGE_CELLS: u64 = 1_000_000;
/// A range of at most this many cells is compared after every change of the sheets.
const COMPARED_CELLS: u64 = 200_000;
/// Most items [`Reader::pivot_items`] lists, and rows [`Reader::pivot_rows`] gives of a range.
pub const MAX_PIVOT_ITEMS: usize = 1_000;
pub const MAX_PIVOT_ROWS: usize = 500;
const MAX_ROW_FIELDS: usize = 6;
const MAX_COLUMN_FIELDS: usize = 4;
const MAX_VALUES: usize = 8;
const MAX_PIVOT_FILTERS: usize = 8;
/// The problem of a pivot whose numbers change what it reads, every time it is worked out.
const RESTLESS: &str = "this pivot table goes by its own numbers, so they never come to rest; change its source or the formulas that read it";
/// The same where nobody can tell: `INDIRECT` or `OFFSET` is on the way, or there are too many formulas.
const MAYBE_RESTLESS: &str = "this pivot table may go by its own numbers: that cannot be told here, and they did not come to rest; change its source or the formulas that read it";

fn is_restless(problem: Option<&str>) -> bool {
    problem.is_some_and(|p| p == RESTLESS || p == MAYBE_RESTLESS)
}

#[cfg(test)]
thread_local! {
    /// The most rounds in which one call of [`Workbook::sync_pivots`] wrote pivots on this thread.
    pub(crate) static PIVOT_ROUNDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The staged cells of a range while its pivot is worked out.
const STAGE: &str = "_rf_pivot_source";
const BLANK: &str = "(blank)";
const EMPTY: &str = "Empty pivot table. Choose fields in the panel.";

/// Where a pivot reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum PivotSource {
    Table { table: String },
    /// Cells of the sheet with this stable id; the first row names the columns. No rows: the
    /// cells were deleted.
    Cells { sheet_id: u32, area: CellArea },
}

/// How the items of a field are ordered: by label, or by one of the pivot's values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct PivotSort {
    pub descending: bool,
    /// The value to go by, by its place in the list of values.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PivotField {
    pub column: String,
    /// The items to keep (`null`: blank); without it, all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub items: Option<Vec<Option<String>>>,
    #[serde(default)]
    #[ts(optional, as = "Option<PivotSort>")]
    pub sort: PivotSort,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PivotShow {
    #[default]
    Plain,
    PercentOfTotal,
    PercentOfRow,
    PercentOfColumn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PivotValue {
    pub aggregate: Aggregate,
    /// The column it sums up; none counts rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// A number format, as for cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<String>,
    #[serde(default)]
    #[ts(optional, as = "Option<PivotShow>")]
    pub show: PivotShow,
}

fn yes() -> bool {
    true
}

/// What a pivot shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PivotSpec {
    pub source: PivotSource,
    #[serde(default)]
    pub rows: Vec<PivotField>,
    #[serde(default)]
    pub columns: Vec<PivotField>,
    #[serde(default)]
    pub values: Vec<PivotValue>,
    #[serde(default)]
    pub filters: Vec<PivotField>,
    /// A line under the rows of each outer row field.
    #[serde(default = "yes")]
    pub subtotals: bool,
    /// The last row: totals of the columns.
    #[serde(default = "yes")]
    pub total_row: bool,
    /// The last column: totals of the rows.
    #[serde(default = "yes")]
    pub total_column: bool,
    /// Read only the rows that the slicers of its Table keep.
    #[serde(default = "yes")]
    pub slicers: bool,
}

/// A pivot as stored: what it shows, and its first cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SheetPivot {
    id: String,
    row: u32,
    column: u32,
    spec: PivotSpec,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SheetPivots(Vec<SheetPivot>);

/// A pivot on a sheet, as people see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PlacedPivot {
    pub id: String,
    pub sheet: u32,
    /// Its first cell.
    pub row: u32,
    pub column: u32,
    /// The cells it fills.
    pub area: CellArea,
    pub spec: PivotSpec,
    /// Its source in words: a table's name, or `Sheet1!A1:D20`.
    pub source_name: String,
    /// Its source changed since, and is too large to be read after every change.
    pub stale: bool,
    /// Why it still shows an earlier result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
    #[ts(type = "number")]
    pub refreshed_at: u64,
}

/// A column a pivot can use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PivotColumn {
    pub name: String,
    pub kind: Kind,
}

/// The items of a field, in the order of their labels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct PivotItems {
    pub items: Vec<Option<String>>,
    /// There are more.
    pub truncated: bool,
}

/// The rows behind a value of a pivot.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct PivotRows {
    /// What was asked for: `region: East, year: 2026`.
    pub title: String,
    /// The rows of a Table, as a view to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub view: Option<ViewSpec>,
    /// The rows of a range, the first [`MAX_PIVOT_ROWS`] of them.
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    #[ts(type = "number")]
    pub total: u64,
}

/// An item of a field as text; `None` is blank.
type Key = Option<String>;

/// What a pivot last wrote. Kept beside its definition and never undone: it says which cells
/// are the pivot's now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Written {
    area: CellArea,
    /// Where the definition asked it to be, and which definition it was.
    row: u32,
    column: u32,
    spec: String,
    source: String,
    stale: bool,
    problem: Option<String>,
    at: u64,
}

type AllWritten = BTreeMap<String, Written>;

/// Which cell of a pivot holds which value. Offsets are from its first cell.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Body {
    row_fields: Vec<String>,
    column_fields: Vec<String>,
    /// The name of each value, and its column.
    values: Vec<(String, Option<String>)>,
    rows: Vec<(u32, Vec<Key>)>,
    /// Offset, items, and which value.
    columns: Vec<(u32, Vec<Key>, u32)>,
}

impl SheetThing for SheetPivots {
    const KEY: &'static str = "sheet_pivots";
    const NAME: &'static str = "pivot tables";
    fn follow(&mut self, line: &StepLines) -> bool {
        let mut changed = false;
        for p in &mut self.0 {
            let at = if line.rows { &mut p.row } else { &mut p.column };
            // Lines through a pivot are never deleted (see `check_pivot_cells`).
            let to = line_after(*at, line).unwrap_or(*at);
            changed |= to != *at;
            *at = to;
        }
        changed
    }
}

/// The ranges pivots read move with their cells, whatever sheet the pivot is on.
fn sources_follow(pivots: &mut SheetPivots, line: &StepLines) -> bool {
    let mut changed = false;
    for p in &mut pivots.0 {
        let PivotSource::Cells { sheet_id, area } = &mut p.spec.source else { continue };
        if *sheet_id != line.sheet || area.rows == 0 {
            continue;
        }
        let to = area_after(area, line).unwrap_or(CellArea { rows: 0, ..*area });
        changed |= to != *area;
        *area = to;
    }
    changed
}

impl PivotValue {
    fn title(&self) -> String {
        if let Some(n) = self.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            return n.to_string();
        }
        let what = match self.aggregate {
            Aggregate::Count => "Count",
            Aggregate::Sum => "Sum",
            Aggregate::Average => "Average",
            Aggregate::Min => "Min",
            Aggregate::Max => "Max",
            Aggregate::CountDistinct => "Distinct count",
        };
        format!("{what} of {}", self.column.as_deref().unwrap_or("rows"))
    }

    /// `of_source` is the number format of the column it reads, `results` the numbers it shows.
    /// A format nobody chose here never hides a fraction.
    fn num_fmt(&self, kind: Kind, of_source: Option<&str>, results: &[f64]) -> String {
        if let Some(f) = self.format.as_deref().filter(|f| !f.is_empty()) {
            return f.to_string();
        }
        let same_unit = self.show == PivotShow::Plain && !matches!(self.aggregate, Aggregate::Count | Aggregate::CountDistinct);
        let whole = results.iter().all(|n| (n - n.round()).abs() <= 1e-9 * n.abs().max(1.0));
        if let Some(f) = of_source.filter(|f| same_unit && !f.is_empty() && !f.eq_ignore_ascii_case("general")) {
            return if whole { None } else { with_decimals(f) }.unwrap_or_else(|| f.to_string());
        }
        match (self.show, self.aggregate, kind) {
            (PivotShow::Plain, Aggregate::Min | Aggregate::Max, Kind::Date) => "yyyy-mm-dd",
            (PivotShow::Plain, Aggregate::Min | Aggregate::Max, k) if !k.is_numeric() => "general",
            (PivotShow::Plain, Aggregate::Average, _) => "#,##0.00",
            (PivotShow::Plain, ..) if whole => "#,##0",
            // Two decimals would say little of numbers that are all less than 1.
            (PivotShow::Plain, ..) if results.iter().all(|n| n.abs() < 1.0) => "general",
            (PivotShow::Plain, ..) => "#,##0.00",
            _ => "0.0%",
        }
        .to_string()
    }
}

/// A plain number format without decimals, such as `"$"#,##0`, with two of them.
fn with_decimals(code: &str) -> Option<String> {
    let (mut quoted, mut last) = (false, None);
    for (i, c) in code.char_indices() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '0' => last = Some(i + 1),
            '#' | ',' | ' ' | '$' | '€' | '£' | '¥' | '₹' | '-' | '+' | '(' | ')' => {}
            _ => return None,
        }
    }
    let at = last?;
    Some(format!("{}.00{}", &code[..at], &code[at..]))
}

impl PivotSpec {
    fn fields(&self) -> impl Iterator<Item = &PivotField> {
        self.rows.iter().chain(&self.columns).chain(&self.filters)
    }

    /// Every column it reads.
    pub(crate) fn reads(&self) -> impl Iterator<Item = &str> {
        self.fields().map(|f| f.column.as_str()).chain(self.values.iter().filter_map(|v| v.column.as_deref()))
    }

    fn check(&self) -> Result<()> {
        if self.rows.len() > MAX_ROW_FIELDS || self.columns.len() > MAX_COLUMN_FIELDS || self.values.len() > MAX_VALUES || self.filters.len() > MAX_PIVOT_FILTERS {
            bail!("a pivot table takes at most {MAX_ROW_FIELDS} row fields, {MAX_COLUMN_FIELDS} column fields, {MAX_VALUES} values and {MAX_PIVOT_FILTERS} filters");
        }
        let mut seen = HashSet::new();
        for f in self.rows.iter().chain(&self.columns) {
            if !seen.insert(&f.column) {
                bail!("{:?} is in the rows or columns twice", f.column);
            }
            if f.sort.value.is_some_and(|v| v as usize >= self.values.len()) {
                bail!("{:?} is sorted by a value the pivot table does not have", f.column);
            }
        }
        let mut seen = HashSet::new();
        if let Some(f) = self.filters.iter().find(|f| !seen.insert(&f.column)) {
            bail!("{:?} is in the filters twice", f.column);
        }
        for f in self.fields() {
            if f.items.as_ref().is_some_and(|i| i.len() > crate::limits::MAX_FILTER_VALUES) {
                bail!(crate::limits::TooLarge(format!("a field keeps at most {} chosen items", crate::limits::MAX_FILTER_VALUES)));
            }
        }
        let mut names = HashSet::new();
        for v in &self.values {
            let title = v.title();
            if title.chars().count() > 200 || v.format.as_ref().is_some_and(|f| f.len() > 255) {
                bail!("a value's name takes at most 200 characters, and its number format 255");
            }
            if !names.insert(title.to_lowercase()) {
                bail!("two values are called {title:?}; give one another name");
            }
        }
        if let PivotSource::Cells { area, .. } = &self.source {
            if area.rows as u64 * area.columns as u64 > MAX_RANGE_CELLS && area.rows < MAX_ROWS {
                bail!(crate::limits::TooLarge(format!("a pivot table reads at most {MAX_RANGE_CELLS} cells of a sheet; make the range a table first")));
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ working it out

/// The totals of a pivot by their row items and column items. Shorter lists are totals over
/// the fields left out.
struct Summed {
    #[allow(clippy::type_complexity)]
    totals: HashMap<(Vec<Key>, Vec<Key>), Vec<Option<String>>>,
    row_kinds: Vec<Kind>,
    column_kinds: Vec<Kind>,
    value_kinds: Vec<Kind>,
}

fn find<'a>(columns: &'a [Column], name: &str) -> Result<&'a Column> {
    columns.iter().find(|c| c.name == name).ok_or_else(|| anyhow!("its source has no column {name:?} any more"))
}

/// Of the filters of a Table's view, those on columns that a slicer of any sheet lists.
pub(crate) fn sliced(conn: &Connection, table: &str, view: Vec<Filter>) -> Result<Vec<Filter>> {
    if view.is_empty() { return Ok(view); }
    let columns = crate::slicers::columns_of(conn, table)?;
    Ok(view.into_iter().filter(|f| columns.contains(&f.column)).collect())
}

/// The items a field keeps, as a filter.
fn kept(f: &PivotField) -> Option<Filter> {
    let items = f.items.as_ref()?;
    let mut list: Vec<Value> = Vec::with_capacity(items.len() + 1);
    for i in items {
        match i {
            Some(text) => list.push(Value::String(text.clone())),
            // Empty text shows as a blank too.
            None => list.extend([Value::Null, Value::String(String::new())]),
        }
    }
    Some(Filter { column: f.column.clone(), op: FilterOp::In, value: Value::Array(list) })
}

/// The SQL that groups `relation`: one statement for every total the pivot can show, so that
/// averages and distinct counts are right in each of them.
fn grouping_sql(relation: &str, columns: &[Column], spec: &PivotSpec) -> Result<String> {
    let mut conditions = Vec::new();
    for f in spec.fields() {
        let c = find(columns, &f.column)?;
        if let Some(keep) = kept(f) {
            conditions.push(if f.items.as_ref().is_some_and(Vec::is_empty) { "FALSE".to_string() } else { condition_sql(c, &keep, false)? });
        }
    }
    let filter = if conditions.is_empty() { String::new() } else { format!(" WHERE {}", conditions.join(" AND ")) };
    let keys: Vec<String> = spec.rows.iter().chain(&spec.columns).map(|f| Ok(format!("nullif({}, '')", value_text(find(columns, &f.column)?)))).collect::<Result<_>>()?;
    let mut select: Vec<String> = Vec::new();
    for (i, _) in keys.iter().enumerate() {
        select.push(format!("CAST(grouping(_rf_k{i}) AS INTEGER)"));
        select.push(format!("_rf_k{i}"));
    }
    for v in &spec.values {
        let m = Measure { aggregate: v.aggregate, value: v.column.clone(), name: v.title() };
        select.push(format!("CAST({} AS VARCHAR)", aggregate_of(&m, |n| find(columns, n).cloned())?));
    }
    if select.is_empty() {
        select.push("NULL".into());
    }
    let (r, c) = (spec.rows.len(), spec.columns.len());
    let set = |rows: usize, cols: usize| format!("({})", (0..rows).chain(r..r + cols).map(|i| format!("_rf_k{i}")).collect::<Vec<_>>().join(", "));
    // Every level of the rows, alone and with all column fields; every level of the columns.
    let mut sets: Vec<String> = (0..=r).flat_map(|i| [set(i, 0), set(i, c)]).chain((0..=c).map(|j| set(0, j))).collect();
    sets.sort();
    sets.dedup();
    let inner: Vec<String> = keys.iter().enumerate().map(|(i, k)| format!("{k} AS _rf_k{i}")).chain(["*".to_string()]).collect();
    let group = if keys.is_empty() { String::new() } else { format!(" GROUP BY GROUPING SETS ({})", sets.join(", ")) };
    Ok(format!("SELECT {} FROM (SELECT {} FROM ({relation}){filter}) t{group}", select.join(", "), inner.join(", ")))
}

fn summed(conn: &Connection, relation: &str, columns: &[Column], spec: &PivotSpec) -> Result<Summed> {
    let kind = |f: &PivotField| find(columns, &f.column).map(|c| c.kind);
    let mut value_kinds = Vec::new();
    for v in &spec.values {
        let of = v.column.as_deref().map(|c| find(columns, c)).transpose()?.map(|c| c.kind);
        let kind = match (v.aggregate, of) {
            (Aggregate::Min | Aggregate::Max, Some(k)) => k,
            _ => Kind::Number,
        };
        if v.show != PivotShow::Plain && !kind.is_numeric() {
            bail!("{:?} is not a number, so it has no percentage", v.title());
        }
        value_kinds.push(kind);
    }
    let sql = grouping_sql(relation, columns, spec)?;
    let most = MAX_PIVOT_CELLS as usize * 2;
    let (r, c) = (spec.rows.len(), spec.columns.len());
    let mut totals = HashMap::new();
    // Grouped in full before the limit: a limit that stops grouping sets early can leave the
    // database waiting for ever.
    let mut stmt = conn.prepare(&format!("WITH _rf_g AS MATERIALIZED ({sql}) SELECT * FROM _rf_g LIMIT {}", most + 1))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if totals.len() >= most {
            bail!(crate::limits::TooLarge(format!("this pivot table would fill more than {MAX_PIVOT_CELLS} cells, the most one holds; use fewer fields, or keep fewer of their items")));
        }
        let key = |from: usize, n: usize| -> Result<Vec<Key>> {
            let mut out = Vec::new();
            for i in from..from + n {
                if row.get::<_, i32>(i * 2)? != 0 {
                    break;
                }
                out.push(row.get::<_, Option<String>>(i * 2 + 1)?);
            }
            Ok(out)
        };
        let place = (key(0, r)?, key(r, c)?);
        let values = (0..spec.values.len()).map(|v| row.get::<_, Option<String>>((r + c) * 2 + v)).collect::<duckdb::Result<Vec<_>>>()?;
        totals.insert(place, values);
    }
    Ok(Summed {
        totals,
        row_kinds: spec.rows.iter().map(kind).collect::<Result<_>>()?,
        column_kinds: spec.columns.iter().map(kind).collect::<Result<_>>()?,
        value_kinds,
    })
}

fn number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// `2026-01-31` as the serial number of its day.
fn serial(text: &str) -> Option<f64> {
    let mut parts = text.splitn(3, '-').map(|p| p.parse::<u32>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    (text.len() == 10 && (1901..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)).then(|| crate::sheets::series::serial_from_civil(y as i64, m, d) as f64)
}

/// Text of a value or an item as a cell holds it, and its number format when it needs one.
fn shown(text: &str, kind: Kind, label: bool) -> (CellValue, Option<&'static str>) {
    match kind {
        Kind::Int | Kind::Number => match number(text) {
            // The digits of a long key matter more than its being a number.
            Some(n) if !label || crate::workbook::fits_double(text) => (CellValue::Number(n), None),
            _ => (CellValue::Text(text.to_string()), None),
        },
        Kind::Bool => (CellValue::Bool(text == "true"), None),
        Kind::Date => match serial(text) {
            Some(n) => (CellValue::Number(n), Some("yyyy-mm-dd")),
            None => (CellValue::Text(text.to_string()), None),
        },
        _ => (CellValue::Text(text.to_string()), None),
    }
}

impl Summed {
    fn value(&self, rows: &[Key], columns: &[Key], v: usize) -> Option<&str> {
        self.totals.get(&(rows.to_vec(), columns.to_vec()))?.get(v)?.as_deref()
    }

    /// The items under each item of one side, in order. `of_rows`: the rows' side.
    fn tree(&self, spec: &PivotSpec, of_rows: bool) -> HashMap<Vec<Key>, Vec<Key>> {
        let (fields, kinds) = if of_rows { (&spec.rows, &self.row_kinds) } else { (&spec.columns, &self.column_kinds) };
        let mut tree: HashMap<Vec<Key>, Vec<Key>> = HashMap::new();
        for (r, c) in self.totals.keys() {
            let (own, other) = if of_rows { (r, c) } else { (c, r) };
            if other.is_empty() {
                if let Some((last, parent)) = own.split_last() {
                    tree.entry(parent.to_vec()).or_default().push(last.clone());
                }
            }
        }
        for (parent, items) in &mut tree {
            let level = parent.len();
            let sort = &fields[level].sort;
            let by_value = |item: &Key| -> Option<(Option<f64>, String)> {
                let mut path = parent.clone();
                path.push(item.clone());
                let v = sort.value? as usize;
                let text = if of_rows { self.value(&path, &[], v) } else { self.value(&[], &path, v) };
                text.map(|t| (number(t), t.to_string()))
            };
            let by_label = |a: &Key, b: &Key| match (a, b) {
                (Some(a), Some(b)) if kinds[level].is_numeric() => number(a).partial_cmp(&number(b)).unwrap_or(std::cmp::Ordering::Equal),
                (Some(a), Some(b)) => a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)),
                _ => std::cmp::Ordering::Equal,
            };
            #[allow(clippy::type_complexity)]
            let mut sorted: Vec<(Option<(Option<f64>, String)>, Key)> = items.drain(..).map(|i| (by_value(&i), i)).collect();
            sorted.sort_by(|(va, a), (vb, b)| {
                let turn = |o: std::cmp::Ordering| if sort.descending { o.reverse() } else { o };
                if sort.value.is_some() {
                    // What has no value comes last, whichever way.
                    let o = match (va, vb) {
                        (Some(x), Some(y)) => turn(match (x.0, y.0) {
                            (Some(m), Some(n)) => m.partial_cmp(&n).unwrap_or(std::cmp::Ordering::Equal),
                            _ => x.1.cmp(&y.1),
                        }),
                        (x, y) => x.is_none().cmp(&y.is_none()),
                    };
                    return o.then_with(|| a.is_none().cmp(&b.is_none())).then_with(|| by_label(a, b));
                }
                // Blank comes last too.
                a.is_none().cmp(&b.is_none()).then_with(|| turn(by_label(a, b)))
            });
            *items = sorted.into_iter().map(|(_, i)| i).collect();
        }
        tree
    }
}

/// One line of a pivot: its items, all of them on an ordinary line and fewer on a total.
fn lines(tree: &HashMap<Vec<Key>, Vec<Key>>, depth: usize, subtotals: bool) -> Vec<Vec<Key>> {
    fn walk(tree: &HashMap<Vec<Key>, Vec<Key>>, depth: usize, subtotals: bool, path: &mut Vec<Key>, out: &mut Vec<Vec<Key>>) {
        for item in tree.get(path.as_slice()).into_iter().flatten() {
            path.push(item.clone());
            if path.len() < depth {
                walk(tree, depth, subtotals, path, out);
                if subtotals {
                    out.push(path.clone());
                }
            } else {
                out.push(path.clone());
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    if depth > 0 {
        walk(tree, depth, subtotals, &mut Vec::new(), &mut out);
    }
    out
}

/// A pivot laid out: its cells from its first one, and what they are.
struct Layout {
    rows: u32,
    columns: u32,
    cells: Vec<(u32, u32, CellValue, Style)>,
    body: Body,
}

fn style(bold: bool, right: bool, under: bool, over: bool, num_fmt: Option<&str>) -> Style {
    let mut s = Style::default();
    s.font.b = bold;
    if right {
        s.alignment = Some(Alignment { horizontal: HorizontalAlignment::Right, ..Default::default() });
    }
    let line = || Some(BorderItem { style: BorderStyle::Thin, color: Color::None });
    if under {
        s.border.bottom = line();
    }
    if over {
        s.border.top = line();
    }
    if let Some(f) = num_fmt {
        s.num_fmt = f.to_string();
    }
    s
}

fn text(t: impl Into<String>) -> CellValue {
    CellValue::Text(t.into())
}

fn lay_out(spec: &PivotSpec, sums: &Summed, of_source: &[Option<String>]) -> Result<Layout> {
    let (r, c, v) = (spec.rows.len(), spec.columns.len(), spec.values.len());
    let titles: Vec<String> = spec.values.iter().map(PivotValue::title).collect();
    let mut body = Body {
        row_fields: spec.rows.iter().map(|f| f.column.clone()).collect(),
        column_fields: spec.columns.iter().map(|f| f.column.clone()).collect(),
        values: titles.iter().cloned().zip(spec.values.iter().map(|v| v.column.clone())).collect(),
        ..Default::default()
    };
    if r + c + v == 0 {
        return Ok(Layout { rows: 1, columns: 1, cells: vec![(0, 0, text(EMPTY), Style::default())], body });
    }
    let mut across = lines(&sums.tree(spec, false), c, false);
    let total_column = c > 0 && v > 0 && spec.total_column;
    if c == 0 || total_column {
        across.push(Vec::new());
    }
    let mut down = lines(&sums.tree(spec, true), r, spec.subtotals && v > 0);
    if v > 0 && (r == 0 || spec.total_row) {
        down.push(Vec::new());
    }
    let left = r.max(1);
    let wide = if c == 0 { v } else { v.max(1) };
    let head = if c == 0 { 1 } else { 1 + c + (v > 1) as usize };
    let (rows, columns) = ((head + down.len()) as u64, (left + across.len() * wide) as u64);
    if rows * columns > MAX_PIVOT_CELLS || columns > MAX_PIVOT_COLUMNS {
        bail!(crate::limits::TooLarge(format!(
            "this pivot table would be {rows} rows by {columns} columns; one holds at most {MAX_PIVOT_CELLS} cells and {MAX_PIVOT_COLUMNS} columns. Use fewer fields, or keep fewer of their items"
        )));
    }
    let mut cells = Vec::new();
    let last = head as u32 - 1;
    let label = |key: &Key, kind: Kind| match key {
        Some(t) => shown(t, kind, true),
        None => (text(BLANK), None),
    };
    // Every cell of the last heading row has its line, filled or not.
    let mut heading: Vec<CellValue> = vec![CellValue::Blank; columns as usize];
    for (i, f) in spec.rows.iter().enumerate() {
        heading[i] = text(&f.column);
    }
    let mut heading_formats: HashMap<usize, &'static str> = HashMap::new();
    if c > 0 {
        if v == 1 {
            cells.push((0, 0, text(&titles[0]), style(true, false, false, false, None)));
        }
        let names: Vec<&str> = spec.columns.iter().map(|f| f.column.as_str()).collect();
        cells.push((0, left as u32, text(names.join(" / ")), style(true, false, false, false, None)));
    }
    for (n, items) in across.iter().enumerate() {
        let first = left + n * wide;
        if c > 0 {
            if items.is_empty() {
                let cell = text("Grand total");
                if last == 1 { heading[first] = cell } else { cells.push((1, first as u32, cell, style(true, true, false, false, None))) }
            }
            for (level, item) in items.iter().enumerate() {
                // An outer item is written once, over the first of its columns.
                if n > 0 && across[n - 1].get(..=level) == Some(&items[..=level]) {
                    continue;
                }
                let (cell, format) = label(item, sums.column_kinds[level]);
                let row = 1 + level as u32;
                if row == last {
                    heading[first] = cell;
                    if let Some(f) = format { heading_formats.insert(first, f); }
                } else {
                    cells.push((row, first as u32, cell, style(true, true, false, false, format)));
                }
            }
        }
        for k in 0..v {
            if c == 0 || v > 1 {
                heading[first + k] = text(&titles[k]);
            }
            body.columns.push(((first + k) as u32, items.clone(), k as u32));
        }
    }
    for (i, cell) in heading.into_iter().enumerate() {
        cells.push((last, i as u32, cell, style(true, i >= left, true, false, heading_formats.get(&i).copied())));
    }
    let formats: Vec<String> = spec.values.iter().zip(&sums.value_kinds).enumerate().map(|(i, (v, k))| {
        let results: Vec<f64> = down.iter().flat_map(|rows| across.iter().filter_map(move |over| number(sums.value(rows, over, i)?))).collect();
        v.num_fmt(*k, of_source.get(i).and_then(|f| f.as_deref()), &results)
    }).collect();
    for (n, items) in down.iter().enumerate() {
        let row = (head + n) as u32;
        let grand = items.is_empty();
        let total = items.len() < r || grand;
        body.rows.push((row, items.clone()));
        if grand {
            cells.push((row, 0, text(if r == 0 { "Total" } else { "Grand total" }), style(true, false, false, true, None)));
            for i in 1..left as u32 {
                cells.push((row, i, CellValue::Blank, style(true, false, false, true, None)));
            }
        } else if total {
            let level = items.len() - 1;
            let name = match label(&items[level], sums.row_kinds[level]).0 {
                CellValue::Text(t) => t,
                _ => items[level].clone().unwrap_or_default(),
            };
            cells.push((row, level as u32, text(format!("{name} total")), style(true, false, false, false, None)));
        } else {
            let before = n.checked_sub(1).map(|p| &down[p]);
            for (level, item) in items.iter().enumerate() {
                if level + 1 < r && before.is_some_and(|b| b.get(..=level) == Some(&items[..=level])) {
                    continue;
                }
                let (cell, format) = label(item, sums.row_kinds[level]);
                let mut s = style(false, false, false, false, format);
                s.alignment = Some(Alignment { horizontal: HorizontalAlignment::Left, ..Default::default() });
                cells.push((row, level as u32, cell, s));
            }
        }
        for (m, over) in across.iter().enumerate() {
            for (k, value) in spec.values.iter().enumerate() {
                let found = sums.value(items, over, k);
                let cell = match value.show {
                    PivotShow::Plain => found.map(|t| shown(t, sums.value_kinds[k], false).0),
                    show => {
                        let of = match show {
                            PivotShow::PercentOfRow => sums.value(items, &[], k),
                            PivotShow::PercentOfColumn => sums.value(&[], over, k),
                            _ => sums.value(&[], &[], k),
                        };
                        found.and_then(number).zip(of.and_then(number)).filter(|(_, of)| *of != 0.0).map(|(n, of)| CellValue::Number(n / of))
                    }
                };
                if cell.is_some() || grand {
                    let format = Some(formats[k].as_str()).filter(|f| *f != "general");
                    cells.push((row, (left + m * wide + k) as u32, cell.unwrap_or(CellValue::Blank), style(total, false, false, grand, format)));
                }
            }
        }
    }
    Ok(Layout { rows: rows as u32, columns: columns as u32, cells, body })
}

// ------------------------------------------------------------------ GETPIVOTDATA

/// An item as `GETPIVOTDATA` compares it: numbers and dates by value, text without case.
fn canon(key: Option<&str>) -> String {
    match key {
        None => BLANK.to_string(),
        Some(t) => match number(t).or_else(|| serial(t)) {
            Some(n) => n.to_string(),
            None => t.to_lowercase(),
        },
    }
}

struct Found {
    sheet_id: u32,
    id: String,
    area: CellArea,
    at: u64,
    body: Arc<Indexed>,
}

/// A [`Body`] by its items.
struct Indexed {
    body: Body,
    rows: HashMap<Vec<String>, u32>,
    columns: HashMap<(u32, Vec<String>), u32>,
}

impl Indexed {
    fn new(body: Body) -> Indexed {
        let key = |items: &[Key]| items.iter().map(|k| canon(k.as_deref())).collect::<Vec<_>>();
        let (mut rows, mut columns) = (HashMap::new(), HashMap::new());
        for (at, items) in &body.rows {
            rows.entry(key(items)).or_insert(*at);
        }
        for (at, items, value) in &body.columns {
            columns.entry((*value, key(items))).or_insert(*at);
        }
        Indexed { body, rows, columns }
    }

    /// The cell of a value, from the pivot's first cell.
    fn cell(&self, value: &str, items: &[(String, PivotItem)]) -> Option<(u32, u32)> {
        let value = value.trim();
        let named = |(name, column): &(String, Option<String>)| name.eq_ignore_ascii_case(value) || column.as_ref().is_some_and(|c| c.eq_ignore_ascii_case(value));
        let v = self.body.values.iter().position(|(name, _)| name.eq_ignore_ascii_case(value)).or_else(|| self.body.values.iter().position(named))? as u32;
        let mut sides = [vec![None; self.body.row_fields.len()], vec![None; self.body.column_fields.len()]];
        for (field, item) in items {
            let at = |list: &[String]| list.iter().position(|f| f.eq_ignore_ascii_case(field.trim()));
            let place = match at(&self.body.row_fields) {
                Some(i) => &mut sides[0][i],
                None => &mut sides[1][at(&self.body.column_fields)?],
            };
            let item = match item {
                PivotItem::Number(n) => n.to_string(),
                PivotItem::Text(t) => canon(Some(t.trim())),
                PivotItem::Boolean(b) => b.to_string(),
                PivotItem::Empty => BLANK.to_string(),
            };
            if place.replace(item).is_some() {
                return None;
            }
        }
        // The outer fields first, without a gap: only those totals are shown.
        let prefix = |side: &[Option<String>]| -> Option<Vec<String>> {
            let n = side.iter().take_while(|i| i.is_some()).count();
            side[n..].iter().all(Option::is_none).then(|| side[..n].iter().flatten().cloned().collect())
        };
        Some((*self.rows.get(&prefix(&sides[0])?)?, *self.columns.get(&(v, prefix(&sides[1])?))?))
    }
}

/// Every pivot of the workbook, for the sheet engine.
#[derive(Default)]
pub(crate) struct Shown(Vec<Found>);

impl PivotLookup for Shown {
    fn find(&self, sheet_id: u32, row: i32, column: i32, value: &str, items: &[(String, PivotItem)]) -> Option<(i32, i32)> {
        let (r, c) = (u32::try_from(row - 1).ok()?, u32::try_from(column - 1).ok()?);
        let p = self.0.iter().find(|p| p.sheet_id == sheet_id && inside(&p.area, r, c))?;
        let (dr, dc) = p.body.cell(value, items)?;
        Some(((p.area.row + dr + 1) as i32, (p.area.column + dc + 1) as i32))
    }
}

/// The pivots a stored workbook shows, reusing what `known` has worked out.
pub(crate) fn load(conn: &Connection, known: &Shown) -> Result<Shown> {
    let mut out = Vec::new();
    for (sheet_id, written) in all_written(conn)? {
        for (id, w) in written {
            let body = match known.0.iter().find(|k| k.sheet_id == sheet_id && k.id == id && k.at == w.at) {
                Some(k) => k.body.clone(),
                None => Arc::new(Indexed::new(read_body(conn, sheet_id, &id)?)),
            };
            out.push(Found { sheet_id, id, area: w.area, at: w.at, body });
        }
    }
    Ok(Shown(out))
}

impl Shown {
    fn same(&self, other: &Shown) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&other.0).all(|(a, b)| a.sheet_id == b.sheet_id && a.id == b.id && a.area == b.area && a.at == b.at)
    }

    /// One pivot on the first sheet, as a case of the scoreboard writes it.
    #[cfg(test)]
    pub(crate) fn on_first_sheet(case: &Value) -> Result<Arc<Shown>> {
        let body = Arc::new(Indexed::new(serde_json::from_value(case["body"].clone())?));
        Ok(Arc::new(Shown(vec![Found { sheet_id: 1, id: "p1".into(), area: serde_json::from_value(case["area"].clone())?, at: 1, body }])))
    }

    pub(crate) fn hook(self: Arc<Self>) -> Option<PivotHook> {
        if self.0.is_empty() { None } else { Some(self) }
    }
}

// ------------------------------------------------------------------ storage

const WRITTEN: &str = "pivot_written";

fn body_key(sheet_id: u32, id: &str) -> String {
    format!("pivot_body:{sheet_id}:{id}")
}

fn read_body(conn: &Connection, sheet_id: u32, id: &str) -> Result<Body> {
    Ok(storage::meta_get(conn, &body_key(sheet_id, id))?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

fn all_written(conn: &Connection) -> Result<BTreeMap<u32, AllWritten>> {
    Ok(storage::meta_get(conn, WRITTEN)?.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default())
}

fn definitions(conn: &Connection, sheet_id: u32) -> Result<SheetPivots> {
    Ok(storage::meta_get(conn, &format!("{}:{sheet_id}", SheetPivots::KEY))?.map(|v| serde_json::from_str(&v)).transpose()?.unwrap_or_default())
}

/// Every sheet's pivots rewritten by `f` (a renamed table or column).
fn rewrite(conn: &Connection, f: impl Fn(&mut PivotSpec)) -> Result<()> {
    let mut stmt = conn.prepare("SELECT key, value FROM _rf_meta WHERE starts_with(key, 'sheet_pivots:')")?;
    let all = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
    for (key, value) in all {
        let Ok(mut pivots) = serde_json::from_str::<SheetPivots>(&value) else { continue };
        pivots.0.iter_mut().for_each(|p| f(&mut p.spec));
        let now = serde_json::to_string(&pivots)?;
        if now != value {
            storage::meta_set(conn, &key, &now)?;
        }
    }
    Ok(())
}

pub(crate) fn rename_table(conn: &Connection, from: &str, to: &str) -> Result<()> {
    rewrite(conn, |s| if let PivotSource::Table { table } = &mut s.source {
        if table.eq_ignore_ascii_case(from) {
            *table = to.to_string();
        }
    })
}

pub(crate) fn rename_column(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    rewrite(conn, |s| {
        if !matches!(&s.source, PivotSource::Table { table: t } if t.eq_ignore_ascii_case(table)) {
            return;
        }
        let fields = s.rows.iter_mut().chain(&mut s.columns).chain(&mut s.filters).map(|f| &mut f.column);
        for name in fields.chain(s.values.iter_mut().filter_map(|v| v.column.as_mut())).filter(|n| n.as_str() == from) {
            *name = to.to_string();
        }
    })
}

/// Forget every pivot: the sheets they were on were replaced as a whole.
pub(crate) fn forget_all(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM _rf_meta WHERE key = ? OR starts_with(key, 'sheet_pivots:') OR starts_with(key, 'pivot_body:')", [WRITTEN])?;
    Ok(())
}

// ------------------------------------------------------------------ sources

/// A range's rows with something in them, as typed columns.
fn range_columns(sheets: &crate::sheets::Sheets, sheet_id: u32, area: &CellArea) -> Result<Vec<TypedColumn>> {
    if area.rows == 0 {
        bail!("the cells it reads were deleted");
    }
    let index = sheets.index_of(sheet_id).ok_or_else(|| anyhow!("the sheet it reads was deleted"))?;
    // Whole columns are read as far as they are filled.
    let used = sheets.used(index)?;
    let area = CellArea { rows: area.rows.min(used.0.saturating_sub(area.row)), columns: area.columns.min(used.1.saturating_sub(area.column)), ..*area };
    if area.rows < 2 || area.columns == 0 {
        bail!("a pivot table reads a range with a row of headings and at least one row under it");
    }
    if area.rows as u64 * area.columns as u64 > MAX_RANGE_CELLS {
        bail!(crate::limits::TooLarge(format!("a pivot table reads at most {MAX_RANGE_CELLS} cells of a sheet; make the range a table first")));
    }
    let mut columns = sheets.typed_columns_in(index, &area, true)?;
    let filled: Vec<bool> = (0..columns[0].values.len()).map(|r| columns.iter().any(|c| c.values[r].is_some())).collect();
    for c in &mut columns {
        let mut keep = filled.iter();
        c.values.retain(|_| *keep.next().unwrap_or(&true));
    }
    Ok(columns)
}

fn typed_kinds(columns: &[TypedColumn]) -> Vec<Column> {
    columns.iter().map(|c| Column { name: c.name.clone(), sql_type: c.sql_type.to_string(), kind: Kind::from_sql_type(c.sql_type), formula: None, formula_language: None }).collect()
}

/// A pivot outlives the Table it reads, with its last numbers.
fn expect_there(db: &crate::reads::Db, table: &str) -> Result<()> {
    if !db.table_exists(table)? {
        bail!("the table {table:?} it reads was deleted");
    }
    Ok(())
}

fn source_name(sheets: &crate::sheets::Sheets, source: &PivotSource) -> String {
    match source {
        PivotSource::Table { table } => table.clone(),
        PivotSource::Cells { sheet_id, area } => match sheets.index_of(*sheet_id).and_then(|i| sheets.info(i).ok()) {
            Some(s) if area.rows > 0 => format!("{}!{}", s.name, crate::xlsxparts::area_ref(area)),
            _ => "deleted cells".to_string(),
        },
    }
}

fn overlap(a: &CellArea, b: &CellArea) -> bool {
    a.row < b.row + b.rows && b.row < a.row + a.rows && a.column < b.column + b.columns && b.column < a.column + a.columns
}

fn place(a: &CellArea) -> String {
    crate::xlsxparts::area_ref(a)
}

impl Workbook {
    /// The pivots of a sheet.
    pub fn sheet_pivots(&self, sheet: u32) -> Result<Vec<PlacedPivot>> {
        placed(&self.conn, &self.sheets(), sheet)
    }

    /// Put a pivot on a sheet, or on a new one (`sheet` none).
    pub fn create_pivot(&mut self, sheet: Option<u32>, at: (u32, u32), spec: PivotSpec) -> Result<PlacedPivot> {
        spec.check()?;
        self.mutating("pivot_create", None, |wb| {
            let index = match sheet {
                Some(i) => i,
                None => wb.with_sheets(|s| s.create("Pivot"))?.index,
            };
            wb.expect_unlocked(index)?;
            let mut all: SheetPivots = wb.thing(index)?;
            if all.0.len() >= MAX_SHEET_PIVOTS {
                bail!("a sheet holds at most {MAX_SHEET_PIVOTS} pivot tables");
            }
            let id = wb.next_pivot()?;
            all.0.push(SheetPivot { id: id.clone(), row: at.0, column: at.1, spec });
            wb.store_pivots(index, &all, &id)
        })
    }

    fn next_pivot(&self) -> Result<String> {
        let next = storage::meta_get(&self.conn, "pivot_seq")?.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) + 1;
        storage::meta_set(&self.conn, "pivot_seq", &next.to_string())?;
        Ok(format!("p{next}"))
    }

    /// Change what a pivot shows.
    pub fn set_pivot(&mut self, sheet: u32, id: &str, spec: PivotSpec) -> Result<PlacedPivot> {
        spec.check()?;
        self.change_pivot(sheet, id, |p| p.spec = spec)
    }

    fn change_pivot(&mut self, sheet: u32, id: &str, f: impl FnOnce(&mut SheetPivot)) -> Result<PlacedPivot> {
        self.mutating("pivot_set", None, |wb| {
            wb.expect_unlocked(sheet)?;
            let mut all: SheetPivots = wb.thing(sheet)?;
            f(all.0.iter_mut().find(|p| p.id == id).ok_or_else(gone)?);
            wb.store_pivots(sheet, &all, id)
        })
    }

    /// Move a pivot to another cell, on its sheet or another one.
    pub fn move_pivot(&mut self, sheet: u32, id: &str, to: u32, at: (u32, u32)) -> Result<PlacedPivot> {
        if to == sheet {
            return self.change_pivot(sheet, id, |p| (p.row, p.column) = at);
        }
        self.mutating("pivot_set", None, |wb| {
            wb.expect_unlocked(to)?;
            let pivot = wb.take_pivot(sheet, id)?;
            let mut all: SheetPivots = wb.thing(to)?;
            if all.0.len() >= MAX_SHEET_PIVOTS {
                bail!("a sheet holds at most {MAX_SHEET_PIVOTS} pivot tables");
            }
            // The pivots of a copied sheet have the ids of the original's.
            let id = if all.0.iter().any(|p| p.id == id) { wb.next_pivot()? } else { id.to_string() };
            all.0.push(SheetPivot { id: id.clone(), row: at.0, column: at.1, ..pivot });
            wb.store_pivots(to, &all, &id)
        })
    }

    /// Delete a pivot and its cells.
    pub fn delete_pivot(&mut self, sheet: u32, id: &str) -> Result<()> {
        self.mutating("pivot_delete", None, |wb| wb.take_pivot(sheet, id).map(|_| ()))
    }

    fn take_pivot(&mut self, sheet: u32, id: &str) -> Result<SheetPivot> {
        self.expect_unlocked(sheet)?;
        let mut all: SheetPivots = self.thing(sheet)?;
        let at = all.0.iter().position(|p| p.id == id).ok_or_else(gone)?;
        let pivot = all.0.remove(at);
        let sheet_id = self.sheets().sheet_id(sheet)?;
        if let Some(w) = all_written(&self.conn)?.get(&sheet_id).and_then(|w| w.get(id)) {
            self.expect_open(sheet, &w.area)?;
        }
        self.put_thing(sheet, &all)?;
        self.wipe_pivots(&HashSet::from([(sheet_id, id.to_string())]))?;
        Ok(pivot)
    }

    /// Work pivots out again: one, or all of a sheet. Not a step to undo: the cells follow
    /// from the source.
    pub fn refresh_pivots(&mut self, sheet: u32, id: Option<&str>) -> Result<Vec<PlacedPivot>> {
        self.mutating("pivot_refresh", None, |wb| {
            let sheet_id = wb.sheets().sheet_id(sheet)?;
            let wanted: Vec<SheetPivot> = wb.thing::<SheetPivots>(sheet)?.0.into_iter().filter(|p| id.is_none_or(|i| i == p.id)).collect();
            if wanted.is_empty() {
                bail!(gone());
            }
            for p in &wanted {
                wb.render_pivot(sheet_id, p, id.is_some())?;
            }
            wb.save_sheets()?;
            wb.sheet_pivots(sheet)
        })
    }

    /// Store a sheet's pivots and write the cells of the one that changed, or refuse.
    fn store_pivots(&mut self, sheet: u32, all: &SheetPivots, id: &str) -> Result<PlacedPivot> {
        let sheet_id = self.sheets().sheet_id(sheet)?;
        let pivot = all.0.iter().find(|p| p.id == id).ok_or_else(gone)?;
        self.put_thing(sheet, all)?;
        self.render_pivot(sheet_id, pivot, true)?;
        self.save_sheets()?;
        self.sheet_pivots(sheet)?.into_iter().find(|p| p.id == id).ok_or_else(gone)
    }

    /// A Table, and the Tables its formulas read, in lower case.
    fn tables_behind(&self, table: &str) -> Result<BTreeSet<String>> {
        let readers = self.db().table_readers()?;
        let mut seen = BTreeSet::from([table.to_lowercase()]);
        loop {
            let more: Vec<String> = readers.iter().filter(|(read, by)| !seen.contains(*read) && by.iter().any(|b| seen.contains(b))).map(|(read, _)| read.clone()).collect();
            if more.is_empty() {
                return Ok(seen);
            }
            seen.extend(more);
        }
    }

    /// Whether the Table of this pivot changed again after the pivot read it in this change. The mark of a Table
    /// ([`Self::source_mark`]) is one for the whole change, and a calculated column can read a cell that goes by
    /// another pivot or a data table, which is written later.
    fn read_too_early(&self, sheet_id: u32, p: &SheetPivot) -> Result<bool> {
        let PivotSource::Table { table } = &p.spec.source else { return Ok(false) };
        let Some(read) = self.pivots_read_at.get(&(sheet_id, p.id.clone())).filter(|read| **read < self.link_rounds) else { return Ok(false) };
        Ok(self.tables_behind(table)?.iter().any(|t| self.linked_at.get(t).is_some_and(|at| at > read)))
    }

    /// What a pivot's source holds now, in brief, and whether reading it after every change is
    /// cheap.
    fn source_mark(&self, spec: &PivotSpec, before: Option<&str>) -> Result<(String, bool)> {
        match &spec.source {
            PivotSource::Table { table } => {
                // The table, and the tables its formulas read, each with its last change.
                let seen = self.tables_behind(table)?;
                let mut stmt = self.conn.prepare("SELECT lower(table_name), data_rev FROM _rf_tables ORDER BY 1")?;
                let all = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<duckdb::Result<Vec<_>>>()?;
                let marks: Vec<String> = all.into_iter().filter(|(t, _)| seen.contains(t)).map(|(t, rev)| format!("{t}:{}", if rev < 0 { self.txn_revision as i64 } else { rev })).collect();
                let rows: i64 = match self.table_exists(table)? {
                    true => self.conn.query_row(&format!("SELECT count(*) FROM main.{}", ident(table)), [], |r| r.get(0))?,
                    false => 0,
                };
                // What the slicers keep and how the numbers look count too.
                let mut h = std::collections::hash_map::DefaultHasher::new();
                if self.table_exists(table)? {
                    let sliced = self.sliced(spec)?;
                    let days_first = days_first(&self.conn, table, &sliced)?;
                    let columns = if sliced.is_empty() { vec![] } else { self.db().columns(table)? };
                    let anew = sliced.iter().zip(&days_first).any(|(f, d)| columns.iter().any(|c| c.name == f.column && read_anew(c.kind, f, *d)));
                    serde_json::to_string(&(sliced, self.source_formats(spec)?))?.hash(&mut h);
                    // Up to 0.6.0 such dates were read otherwise, and the mark did not tell. The
                    // marks of other pivots stay as saved.
                    if anew {
                        days_first.hash(&mut h);
                    }
                }
                let marks = marks.join("/");
                // Someone picked in a slicer and waits for the answer, whatever the size.
                let same_data = before.and_then(|b| b.rsplit_once('#')).is_some_and(|(data, _)| data == marks);
                Ok((format!("{marks}#{:x}", h.finish()), same_data || rows as u64 <= READ_WITHIN_CHANGE))
            }
            PivotSource::Cells { sheet_id, area } => {
                let same_sheets = self.sheet_epoch == self.pivots_epoch;
                if let Some(b) = before.filter(|_| same_sheets) {
                    return Ok((b.to_string(), true));
                }
                let used = { let s = self.sheets(); s.index_of(*sheet_id).and_then(|i| s.used(i).ok()).map_or(0, |u| u.0) };
                if area.rows.min(used) as u64 * area.columns as u64 > COMPARED_CELLS {
                    return Ok((format!("changed:{}", self.txn_revision), false));
                }
                let mut h = std::collections::hash_map::DefaultHasher::new();
                match range_columns(&self.sheets(), *sheet_id, area) {
                    Ok(columns) => columns.iter().for_each(|c| (&c.name, c.sql_type, &c.values).hash(&mut h)),
                    Err(e) => e.to_string().hash(&mut h),
                }
                Ok((format!("{:x}", h.finish()), true))
            }
        }
    }

    /// The filters that slicers set on the pivot's Table.
    fn sliced(&self, spec: &PivotSpec) -> Result<Vec<Filter>> {
        let PivotSource::Table { table } = &spec.source else { return Ok(vec![]) };
        if !spec.slicers { return Ok(vec![]); }
        let view = self.sheet_table(table)?.map(|t| t.view.filters).unwrap_or_default();
        sliced(&self.conn, table, view)
    }

    /// The number format of the column behind each value.
    fn source_formats(&self, spec: &PivotSpec) -> Result<Vec<Option<String>>> {
        match &spec.source {
            PivotSource::Table { table } => {
                let look = crate::analysis::presentation(&self.db(), table)?;
                Ok(spec.values.iter().map(|v| v.column.as_ref().and_then(|c| look.formats.get(c)).and_then(crate::xlsxtables::code_of)).collect())
            }
            PivotSource::Cells { sheet_id, area } => {
                let sheets = self.sheets();
                let index = sheets.index_of(*sheet_id).ok_or_else(|| anyhow!("the sheet it reads was deleted"))?;
                let head = sheets.fetch_from(index, area.row, 1, area.column, area.columns)?;
                let names: Vec<&str> = head.rows.first().map(|r| r.iter().map(|c| c.as_ref().map_or("", |c| c.0.trim())).collect()).unwrap_or_default();
                Ok(spec.values.iter().map(|v| {
                    let at = names.iter().position(|n| v.column.as_deref() == Some(*n))? as u32;
                    // As the first of its numbers is written.
                    sheets.cell_style(index, area.row + 1, area.column + at).ok()?.num_fmt
                }).collect())
            }
        }
    }

    fn work_out(&self, spec: &PivotSpec) -> Result<Layout> {
        let sums = match &spec.source {
            PivotSource::Table { table } => {
                let db = self.db();
                expect_there(&db, table)?;
                let (mut relation, columns) = (db.relation(table)?, db.columns(table)?);
                let kept = self.sliced(spec)?.iter().map(|f| filter_sql(&self.conn, table, find(&columns, &f.column)?, f)).collect::<Result<Vec<_>>>()?;
                if !kept.is_empty() { relation = format!("SELECT * FROM ({relation}) WHERE {}", kept.join(" AND ")); }
                summed(&self.conn, &relation, &columns, spec)?
            }
            PivotSource::Cells { sheet_id, area } => {
                let columns = range_columns(&self.sheets(), *sheet_id, area)?;
                stage(&self.conn, &columns)?;
                let sums = summed(&self.conn, &format!("SELECT * FROM temp.{STAGE}"), &typed_kinds(&columns), spec);
                if sums.is_ok() {
                    self.conn.execute_batch(&format!("DROP TABLE temp.{STAGE};"))?;
                }
                sums?
            }
        };
        lay_out(spec, &sums, &self.source_formats(spec)?)
    }

    /// Why a pivot cannot fill `area`, if so.
    fn room_for(&self, sheet_id: u32, id: &str, pivot: &SheetPivot, area: &CellArea, own: Option<&CellArea>) -> Result<()> {
        if area.row as u64 + area.rows as u64 > MAX_ROWS as u64 || area.column as u64 + area.columns as u64 > MAX_COLUMNS as u64 {
            bail!("the pivot table does not fit: it would be {} rows by {} columns", area.rows, area.columns);
        }
        let index = self.sheets().index_of(sheet_id).ok_or_else(gone)?;
        let needs = place(area);
        if let PivotSource::Cells { sheet_id: from, area: read } = &pivot.spec.source {
            if *from == sheet_id && overlap(area, read) {
                bail!("The pivot table would fill {needs}, over the cells it reads. Choose a first cell outside them. Nothing was changed.");
            }
        }
        if let Some((table, ..)) = self.table_spans(index)?.into_iter().find(|(_, first, end)| *first < area.column + area.columns && area.column < *end) {
            bail!("The pivot table needs {needs}, where the table {table:?} is. Choose a first cell in other columns. Nothing was changed.");
        }
        if let Some((_, w)) = all_written(&self.conn)?.get(&sheet_id).into_iter().flatten().find(|(other, w)| *other != id && overlap(&w.area, area)) {
            bail!("There is another pivot table in {}. This one needs {needs}: choose a first cell further away. Nothing was changed.", place(&w.area));
        }
        if let Some((r, c)) = self.sheets().filled_cell(index, area, own)? {
            bail!("The pivot table needs {needs}, and {}{} is filled. Clear those cells, or choose another first cell. Nothing was changed.", column_name(c), r + 1);
        }
        self.expect_open(index, area)
    }

    /// Work a pivot out and write its cells. What stands against it is an error for whoever
    /// asked (`strict`); otherwise the pivot keeps its cells and says so.
    fn render_pivot(&mut self, sheet_id: u32, pivot: &SheetPivot, strict: bool) -> Result<()> {
        let mut all = all_written(&self.conn)?;
        let before = all.get(&sheet_id).and_then(|w| w.get(&pivot.id)).cloned();
        let own = before.as_ref().map(|b| b.area);
        self.pivots_read_at.insert((sheet_id, pivot.id.clone()), self.link_rounds);
        let (source, _) = self.source_mark(&pivot.spec, None)?;
        let outcome = self.work_out(&pivot.spec).and_then(|l| {
            let area = CellArea { row: pivot.row, column: pivot.column, rows: l.rows, columns: l.columns };
            self.room_for(sheet_id, &pivot.id, pivot, &area, own.as_ref()).map(|()| (area, l))
        });
        let index = self.sheets().index_of(sheet_id).ok_or_else(gone)?;
        let mut now = Written { area: own.unwrap_or(CellArea { row: pivot.row, column: pivot.column, rows: 0, columns: 0 }), row: pivot.row, column: pivot.column, spec: serde_json::to_string(&pivot.spec)?, source, stale: false, problem: None, at: 0 };
        match outcome {
            Ok((area, l)) => {
                let cells = l.cells.into_iter().map(|(r, c, v, s)| (area.row + r, area.column + c, v, s)).collect();
                self.sheet_epoch += 1;
                self.sheets().write_pivot(index, own.as_ref(), cells)?;
                storage::meta_set(&self.conn, &body_key(sheet_id, &pivot.id), &serde_json::to_string(&l.body)?)?;
                now.area = area;
                // Also tells one result from the next, within one millisecond too.
                now.at = storage::now_ms().max(before.map_or(0, |b| b.at) + 1);
            }
            // A statement that broke the transaction ends the whole change.
            Err(e) if strict || self.conn.execute_batch("SELECT 1;").is_err() => return Err(e),
            Err(e) => {
                now.problem = Some(format!("{e:#}"));
                now.at = before.map_or(0, |b| b.at);
            }
        }
        all.entry(sheet_id).or_default().insert(pivot.id.clone(), now);
        self.put_written(&all)?;
        self.derived_sheets = true;
        Ok(())
    }

    fn put_written(&self, all: &BTreeMap<u32, AllWritten>) -> Result<()> {
        storage::meta_set(&self.conn, WRITTEN, &serde_json::to_string(all)?)
    }

    /// Clear the cells of pivots that are gone.
    fn wipe_pivots(&mut self, which: &HashSet<(u32, String)>) -> Result<()> {
        let mut all = all_written(&self.conn)?;
        for (sheet_id, id) in which {
            let Some(w) = all.get_mut(sheet_id).and_then(|w| w.remove(id)) else { continue };
            self.conn.execute("DELETE FROM _rf_meta WHERE key = ?", [body_key(*sheet_id, id)])?;
            let index = self.sheets().index_of(*sheet_id);
            if let Some(index) = index.filter(|_| w.area.rows > 0) {
                self.sheet_epoch += 1;
                self.sheets().write_pivot(index, Some(&w.area), Vec::new())?;
            }
        }
        all.retain(|_, w| !w.is_empty());
        self.put_written(&all)?;
        self.derived_sheets = true;
        Ok(())
    }

    /// Bring every pivot in line with its definition and its source. Runs at the end of every
    /// change, inside its transaction.
    pub(crate) fn sync_pivots(&mut self) -> Result<()> {
        // A pivot may read cells that read another pivot: after as many rounds as there are pivots all are
        // right, unless one reads itself. Those over cells that change by themselves, such as RAND, would find
        // other numbers in every round: when no pivot goes by theirs, another round is of no use.
        let mut circles = false;
        for round in 0.. {
            // On hidden sheets, and over their cells, as well.
            let hidden = HiddenToo::new();
            if !any_pivots(&self.conn)? {
                break;
            }
            let Some(written) = self.sync_pivots_once()? else { break };
            #[cfg(test)]
            PIVOT_ROUNDS.with(|n| n.set(n.get().max(round as u32 + 1)));
            let all = cells_of(&self.conn)?.len();
            let last = round > 2 * all + 1;
            if round > all {
                circles |= self.give_up_pivots(&written, last)?;
            }
            // By then every chain has come to its end, unless one that goes by itself, or may, held it up.
            let ends = last || round > all && !circles || round >= 3 && !self.another_round_helps(&written, round <= all)?;
            drop(hidden);
            self.save_sheets()?;
            self.sync_links()?;
            if ends {
                break;
            }
        }
        self.pivots_epoch = self.sheet_epoch;
        Ok(())
    }

    /// Whether a pivot may go by one of these, which have other numbers now, or one may find `room` now.
    fn another_round_helps(&self, written: &[(u32, String)], room: bool) -> Result<bool> {
        let all = all_written(&self.conn)?;
        let waits = |w: &Written| w.problem.is_some() && !is_restless(w.problem.as_deref());
        if written.is_empty() || room && all.values().flat_map(|w| w.values()).any(waits) {
            return Ok(true);
        }
        let areas: Vec<(u32, CellArea)> = written.iter().filter_map(|(sheet, id)| Some((*sheet, all.get(sheet)?.get(id)?.area))).collect();
        let judge = Judge::of(&self.db())?;
        let helps = judge.pivots_go_by(&self.sheets(), &areas);
        Ok(helps)
    }

    /// Say of those of these pivots that go by themselves that they do not come to rest. Of those where that
    /// cannot be told only in the `last` round: they may have followed one that did not come to rest. Returns
    /// whether any goes by itself, or may.
    fn give_up_pivots(&mut self, written: &[(u32, String)], last: bool) -> Result<bool> {
        let (mut any, mut marked) = (false, false);
        let mut all = all_written(&self.conn)?;
        {
            let judge = Judge::of(&self.db())?;
            let s = self.sheets();
            for (sheet_id, id) in written {
                let Some(w) = all.get_mut(sheet_id).and_then(|w| w.get_mut(id)) else { continue };
                let circle = judge.pivot_comes_back(&s, *sheet_id, &w.area);
                any |= circle != Some(false);
                if circle == Some(true) || last && circle.is_none() {
                    w.problem = Some(if circle.is_some() { RESTLESS } else { MAYBE_RESTLESS }.into());
                    marked = true;
                }
            }
        }
        if marked {
            self.put_written(&all)?;
            self.derived_sheets = true;
            // The marks go by this.
            self.sheet_epoch += 1;
        }
        Ok(any)
    }

    /// The pivots that have other cells now; `None` when nothing changed at all.
    fn sync_pivots_once(&mut self) -> Result<Option<Vec<(u32, String)>>> {
        let ids = self.sheets().sheet_ids();
        let mut written = all_written(&self.conn)?;
        // A pivot whose sheet was deleted is written again if undo brings the sheet back.
        let before = written.clone();
        for (sheet_id, w) in written.iter_mut().filter(|(s, _)| !ids.contains(s)) {
            let kept = definitions(&self.conn, *sheet_id)?;
            w.retain(|id, _| kept.0.iter().any(|p| p.id == *id));
            w.values_mut().for_each(|w| w.spec.clear());
        }
        written.retain(|_, w| !w.is_empty());
        if written != before {
            self.put_written(&written)?;
        }
        let mut wanted: Vec<(u32, SheetPivot)> = Vec::new();
        for id in &ids {
            wanted.extend(definitions(&self.conn, *id)?.0.into_iter().map(|p| (*id, p)));
        }
        let gone: HashSet<(u32, String)> = written.iter().filter(|(s, _)| ids.contains(s)).flat_map(|(s, w)| w.keys().map(|id| (*s, id.clone()))).filter(|(s, id)| !wanted.iter().any(|(at, p)| at == s && p.id == *id)).collect();
        let mut changed = !gone.is_empty();
        if changed {
            self.wipe_pivots(&gone)?;
        }
        let mut anew = Vec::new();
        let mut judge = None;
        for (sheet_id, p) in &wanted {
            let w = written.get(sheet_id).and_then(|w| w.get(&p.id));
            let Some(w) = w.filter(|w| (w.row, w.column) == (p.row, p.column) && w.spec == serde_json::to_string(&p.spec).unwrap_or_default()) else {
                self.render_pivot(*sheet_id, p, false)?;
                changed = true;
                anew.push((*sheet_id, p.id.clone()));
                continue;
            };
            if is_restless(w.problem.as_deref()) {
                if judge.is_none() {
                    judge = Some(Judge::of(&self.db())?);
                }
                if judge.as_ref().is_some_and(|j| j.pivot_comes_back(&self.sheets(), *sheet_id, &w.area) != Some(false)) {
                    continue;
                }
            }
            let (source, cheap) = self.source_mark(&p.spec, Some(&w.source))?;
            // What was in the way may be gone.
            let again = w.problem.is_some() && self.sheet_epoch != self.pivots_epoch || source == w.source && self.read_too_early(*sheet_id, p)?;
            if source == w.source && !again {
                continue;
            }
            if cheap {
                let before = w.clone();
                self.render_pivot(*sheet_id, p, false)?;
                let now = all_written(&self.conn)?.get(sheet_id).and_then(|w| w.get(&p.id)).cloned();
                if now.is_some_and(|n| n.at != before.at) {
                    changed = true;
                    judge = None;
                    anew.push((*sheet_id, p.id.clone()));
                }
            } else if !w.stale {
                let mut all = all_written(&self.conn)?;
                if let Some(w) = all.get_mut(sheet_id).and_then(|w| w.get_mut(&p.id)) {
                    w.stale = true;
                }
                self.put_written(&all)?;
                self.derived_sheets = true;
            }
        }
        Ok((self.show_pivots()? || changed).then_some(anew))
    }

    /// Mark the pivots over these Tables as out of date that were written with another reading of
    /// the slicers' dates. True when some of them are small enough to follow with the next change
    /// ([`Self::sync_pivots`]); the others wait for someone to refresh them.
    pub(crate) fn mark_pivots(&mut self, tables: &[String]) -> Result<bool> {
        let mut all = all_written(&self.conn)?;
        let before = all.clone();
        let mut follow = false;
        let ids = self.sheets().sheet_ids();
        for sheet_id in ids {
            for p in definitions(&self.conn, sheet_id)?.0 {
                let PivotSource::Table { table } = &p.spec.source else { continue };
                let Some(w) = all.get_mut(&sheet_id).and_then(|w| w.get_mut(&p.id)) else { continue };
                if !p.spec.slicers || !tables.iter().any(|t| t.eq_ignore_ascii_case(table)) {
                    continue;
                }
                let (source, _) = self.source_mark(&p.spec, None)?;
                let filters = |mark: &str| mark.rsplit_once('#').map(|(_, f)| f.to_string());
                if filters(&source) == filters(&w.source) {
                    continue;
                }
                w.stale = true;
                if self.db().count_rows(table)? <= READ_WITHIN_CHANGE {
                    follow = true;
                } else {
                    w.source = source;
                }
            }
        }
        if all != before {
            self.put_written(&all)?;
        }
        Ok(follow)
    }

    /// Tell the sheet engine where pivots are now; true when that changed.
    fn show_pivots(&mut self) -> Result<bool> {
        let shown = Arc::new(load(&self.conn, &self.pivots)?);
        if shown.same(&self.pivots) {
            return Ok(false);
        }
        self.pivots = shown.clone();
        self.sheet_epoch += 1;
        let mut sheets = self.sheets();
        sheets.set_pivots(shown.hook());
        sheets.reevaluate();
        Ok(true)
    }

    /// Pivots, and the ranges they read, go along with rows and columns that moved.
    pub(crate) fn pivots_follow(&mut self, lines: &[StepLines]) -> Result<()> {
        if !any_pivots(&self.conn)? {
            return Ok(());
        }
        let ids = self.sheets().sheet_ids();
        for id in ids {
            let mut pivots = definitions(&self.conn, id)?;
            if lines.iter().fold(false, |changed, l| changed | sources_follow(&mut pivots, l)) {
                self.put_thing_of(id, &pivots)?;
            }
        }
        self.written_follow(lines)
    }

    fn written_follow(&self, lines: &[StepLines]) -> Result<()> {
        let mut all = all_written(&self.conn)?;
        follow_written(&mut all, lines);
        self.put_written(&all)
    }

    /// After a step that moved rows or columns was undone or redone. A pivot made since has no
    /// part in that step: its definition goes where its cells went.
    pub(crate) fn pivots_follow_step(&mut self, chunks: &[StepDiffs], undo: bool) -> Result<()> {
        if !any_pivots(&self.conn)? {
            return Ok(());
        }
        let lines: Vec<StepLines> = step_order(chunks, undo).into_iter().flat_map(|d| step_lines(d, undo)).collect();
        if lines.is_empty() {
            return Ok(());
        }
        self.written_follow(&lines)?;
        let written = all_written(&self.conn)?;
        for id in lines.iter().map(|l| l.sheet).collect::<HashSet<_>>() {
            let mut pivots = definitions(&self.conn, id)?;
            for p in &mut pivots.0 {
                if let Some(w) = written.get(&id).and_then(|w| w.get(&p.id)) {
                    (p.row, p.column) = (w.row, w.column);
                }
            }
            if pivots != definitions(&self.conn, id)? {
                storage::meta_set(&self.conn, &format!("{}:{id}", SheetPivots::KEY), &serde_json::to_string(&pivots)?)?;
            }
        }
        Ok(())
    }

    /// Refuse what the sheet engine just did when it wrote cells of a pivot, or pulled its rows
    /// or columns apart. The places are those from before anything moved.
    pub(crate) fn check_pivot_cells(&self, cells: &[(StepCell, bool)], lines: &[StepLines]) -> Result<()> {
        if !any_pivots(&self.conn)? {
            return Ok(());
        }
        refuse_pivot_cells(&mut all_written(&self.conn)?, cells, lines)
    }

    /// [`Self::check_pivot_cells`] for a step about to be undone or redone. Each part of it
    /// names its cells where they are once the parts before it are done.
    pub(crate) fn check_pivots_of_step(&self, chunks: &[StepDiffs], undo: bool) -> Result<()> {
        let mut all = all_written(&self.conn)?;
        for d in step_order(chunks, undo) {
            refuse_pivot_cells(&mut all, &d.cells(), &step_lines(d, undo))?;
        }
        Ok(())
    }

    /// Whether any sheet has a pivot, or had one whose cells are still there.
    pub(crate) fn has_pivots(&self) -> Result<bool> {
        any_pivots(&self.conn)
    }

    /// Give a copy of a sheet the pivots of the original. Their cells came with the copy.
    pub(crate) fn copy_pivots(&mut self, from: u32, to: u32) -> Result<()> {
        let pivots = definitions(&self.conn, from)?;
        if pivots.0.is_empty() {
            return Ok(());
        }
        self.put_thing_of(to, &pivots)?;
        let mut all = all_written(&self.conn)?;
        let copy = all.get(&from).cloned().unwrap_or_default();
        for id in copy.keys() {
            let body = storage::meta_get(&self.conn, &body_key(from, id))?.unwrap_or_default();
            storage::meta_set(&self.conn, &body_key(to, id), &body)?;
        }
        all.insert(to, copy);
        self.put_written(&all)
    }
}

/// The parts of a step in the order they take effect.
fn step_order(chunks: &[StepDiffs], undo: bool) -> Vec<&StepDiffs> {
    if undo { chunks.iter().rev().collect() } else { chunks.iter().collect() }
}

/// The rows and columns a part of a step moves when it is redone, or undone.
fn step_lines(diffs: &StepDiffs, undo: bool) -> Vec<StepLines> {
    let lines = diffs.lines();
    if !undo {
        return lines;
    }
    lines.into_iter().rev().map(|l| match l.change {
        LineChange::Inserted => StepLines { change: LineChange::Deleted, ..l },
        LineChange::Deleted => StepLines { change: LineChange::Inserted, ..l },
        LineChange::Moved(by) => StepLines { at: l.at + by, change: LineChange::Moved(-by), ..l },
    }).collect()
}

/// Cells of pivots go along with rows and columns that moved.
fn follow_written(all: &mut BTreeMap<u32, AllWritten>, lines: &[StepLines]) {
    for l in lines {
        for w in all.get_mut(&l.sheet).into_iter().flat_map(|w| w.values_mut()) {
            if let Some(a) = area_after(&w.area, l) {
                w.area = a;
            }
            let at = if l.rows { &mut w.row } else { &mut w.column };
            *at = line_after(*at, l).unwrap_or(*at);
        }
    }
}

fn gone() -> anyhow::Error {
    anyhow!("there is no such pivot table on this sheet")
}

pub(crate) fn any_pivots(conn: &Connection) -> Result<bool> {
    Ok(crate::storage::one(conn, "SELECT count(*) FROM _rf_meta WHERE (starts_with(key, 'sheet_pivots:') AND value <> '[]') OR (key = ? AND value <> '{}')", [WRITTEN], |r| r.get::<_, i64>(0))? > 0)
}

/// The areas that pivots fill on a sheet.
pub(crate) fn written_areas(conn: &Connection, sheet_id: u32) -> Result<Vec<CellArea>> {
    if !any_pivots(conn)? {
        return Ok(Vec::new());
    }
    Ok(all_written(conn)?.get(&sheet_id).map(|w| w.values().map(|w| w.area).filter(|a| a.rows > 0).collect()).unwrap_or_default())
}

/// Whether a pivot of the file did not come to rest.
pub(crate) fn any_restless(conn: &Connection) -> Result<bool> {
    Ok(storage::meta_get(conn, WRITTEN)?.is_some_and(|w| w.contains(RESTLESS) || w.contains(MAYBE_RESTLESS)))
}

/// The cells that each pivot of the workbook fills, by the id of the sheet, what it shows, and whether it did
/// not come to rest.
pub(crate) fn cells_of(conn: &Connection) -> Result<Vec<(u32, CellArea, PivotSpec, bool)>> {
    let mut out = Vec::new();
    if any_pivots(conn)? {
        for (sheet_id, written) in all_written(conn)? {
            for p in definitions(conn, sheet_id)?.0 {
                if let Some(w) = written.get(&p.id).filter(|w| w.area.rows > 0) {
                    out.push((sheet_id, w.area, p.spec, is_restless(w.problem.as_deref())));
                }
            }
        }
    }
    Ok(out)
}

/// Whether a pivot fills this cell.
pub(crate) fn covers(conn: &Connection, sheet_id: u32, row: u32, column: u32) -> Result<bool> {
    Ok(any_pivots(conn)? && all_written(conn)?.get(&sheet_id).is_some_and(|w| w.values().any(|w| inside(&w.area, row, column))))
}

/// The columns of Tables that pivots show, or `None` when one shows an earlier result whose
/// columns nobody can name any more.
pub(crate) fn table_reads(conn: &Connection) -> Result<Option<Vec<(String, String)>>> {
    if !any_pivots(conn)? {
        return Ok(Some(Vec::new()));
    }
    let mut out = Vec::new();
    for (sheet_id, written) in all_written(conn)? {
        if written.values().any(|w| w.problem.is_some() && w.at > 0) {
            return Ok(None);
        }
        for p in definitions(conn, sheet_id)?.0 {
            if let PivotSource::Table { table } = &p.spec.source {
                out.extend(p.spec.reads().map(|c| (table.clone(), c.to_string())));
            }
        }
    }
    Ok(Some(out))
}

/// Refuse a change of cells that pivots fill, or of lines through them; `all` follows the lines.
fn refuse_pivot_cells(all: &mut BTreeMap<u32, AllWritten>, cells: &[(StepCell, bool)], lines: &[StepLines]) -> Result<()> {
    for l in lines {
        let (at, n) = (l.at as u32 - 1, l.count as u32);
        for w in all.get(&l.sheet).into_iter().flat_map(|w| w.values()).filter(|w| w.area.rows > 0) {
            let (start, count) = if l.rows { (w.area.row, w.area.rows) } else { (w.area.column, w.area.columns) };
            let hit = match l.change {
                LineChange::Inserted => at > start && at < start + count,
                LineChange::Deleted => at < start + count && start < at + n,
                LineChange::Moved(by) => {
                    let first = StepLines { sheet: l.sheet, rows: l.rows, at: l.at, count: l.count, change: LineChange::Moved(by) };
                    let to = (line_after(start, &first), line_after(start + count - 1, &first));
                    !matches!(to, (Some(a), Some(b)) if b >= a && b - a == count - 1)
                }
            };
            if hit {
                let what = if l.rows { "rows" } else { "columns" };
                bail!("these {what} go through the pivot table in {}; move or delete the pivot table first. Nothing was changed", place(&w.area));
            }
        }
    }
    // Moved lines carry cells along.
    let moved: HashSet<u32> = lines.iter().map(|l| l.sheet).collect();
    for (cell, _) in cells.iter().filter(|(c, _)| !moved.contains(&c.sheet)) {
        let (row, column) = (cell.row as u32 - 1, cell.column as u32 - 1);
        if all.get(&cell.sheet).is_some_and(|w| w.values().any(|w| inside(&w.area, row, column))) {
            bail!("{}{} belongs to a pivot table and cannot be changed by itself. Change the pivot table's fields, or the data it reads; nothing was changed", column_name(column), row + 1);
        }
    }
    follow_written(all, lines);
    Ok(())
}

/// The cells of a range as a table of this connection.
fn stage(conn: &Connection, columns: &[TypedColumn]) -> Result<()> {
    let texts: Vec<String> = (0..columns.len()).map(|i| format!("c{i} VARCHAR")).collect();
    conn.execute_batch(&format!("DROP TABLE IF EXISTS temp.{STAGE}; CREATE TEMP TABLE {STAGE}_text ({});", texts.join(", ")))?;
    {
        let mut appender = conn.appender(&format!("{STAGE}_text"))?;
        for r in 0..columns.first().map_or(0, |c| c.values.len()) {
            let row = columns.iter().map(|c| c.values[r].clone().map_or(duckdb::types::Value::Null, duckdb::types::Value::Text));
            appender.append_row(duckdb::appender_params_from_iter(row))?;
        }
        appender.flush()?;
    }
    let casts: Vec<String> = columns.iter().enumerate().map(|(i, c)| format!("CAST(c{i} AS {}) AS {}", c.sql_type, ident(&c.name))).collect();
    conn.execute_batch(&format!("CREATE TEMP TABLE {STAGE} AS SELECT {} FROM temp.{STAGE}_text; DROP TABLE temp.{STAGE}_text;", casts.join(", ")))?;
    Ok(())
}

fn placed(conn: &Connection, sheets: &crate::sheets::Sheets, sheet: u32) -> Result<Vec<PlacedPivot>> {
    sheets.info(sheet)?;
    let sheet_id = sheets.sheet_id(sheet)?;
    let pivots = definitions(conn, sheet_id)?;
    if pivots.0.is_empty() {
        return Ok(Vec::new());
    }
    let written = all_written(conn)?.remove(&sheet_id).unwrap_or_default();
    Ok(pivots.0.into_iter().map(|p| {
        let w = written.get(&p.id);
        PlacedPivot {
            sheet,
            row: p.row,
            column: p.column,
            area: w.map_or(CellArea { row: p.row, column: p.column, rows: 0, columns: 0 }, |w| w.area),
            source_name: source_name(sheets, &p.spec.source),
            stale: w.is_some_and(|w| w.stale),
            problem: w.and_then(|w| w.problem.clone()),
            refreshed_at: w.map_or(0, |w| w.at),
            id: p.id,
            spec: p.spec,
        }
    }).collect())
}

impl Reader {
    /// The pivots of a sheet.
    pub fn sheet_pivots(&self, sheet: u32) -> Result<Vec<PlacedPivot>> {
        placed(self.connection(), &self.sheets(), sheet)
    }

    /// The columns a pivot over `source` can use.
    pub fn pivot_columns(&self, source: &PivotSource) -> Result<Vec<PivotColumn>> {
        let columns = match source {
            PivotSource::Table { table } => {
                let db = self.db_for_reports();
                expect_there(&db, table)?;
                db.columns(table)?
            }
            PivotSource::Cells { sheet_id, area } => typed_kinds(&range_columns(&self.sheets(), *sheet_id, area)?),
        };
        Ok(columns.into_iter().map(|c| PivotColumn { name: c.name, kind: c.kind }).collect())
    }

    /// The items of a column of `source`.
    pub fn pivot_items(&self, source: &PivotSource, column: &str) -> Result<PivotItems> {
        let mut items: Vec<Key> = match source {
            PivotSource::Table { table } => {
                let db = self.db_for_reports();
                db.snapshot(|| {
                    expect_there(&db, table)?;
                    let columns = db.columns(table)?;
                    let c = find(&columns, column)?;
                    let sql = format!("SELECT nullif({}, '') AS k FROM ({}) t GROUP BY k ORDER BY min({}) NULLS LAST LIMIT {}", value_text(c), db.relation(table)?, ident(column), MAX_PIVOT_ITEMS + 1);
                    Ok(db.conn.prepare(&sql)?.query_map([], |r| r.get(0))?.collect::<duckdb::Result<Vec<Key>>>()?)
                })?
            }
            PivotSource::Cells { sheet_id, area } => {
                let columns = range_columns(&self.sheets(), *sheet_id, area)?;
                let c = columns.into_iter().find(|c| c.name == column).ok_or_else(|| anyhow!("its source has no column {column:?} any more"))?;
                let numeric = Kind::from_sql_type(c.sql_type).is_numeric();
                let mut seen: Vec<Key> = c.values.into_iter().map(|v| plain(v, c.sql_type)).collect::<HashSet<_>>().into_iter().collect();
                seen.sort_by(|a, b| a.is_none().cmp(&b.is_none()).then_with(|| match (a, b) {
                    (Some(a), Some(b)) if numeric => number(a).partial_cmp(&number(b)).unwrap_or(std::cmp::Ordering::Equal),
                    _ => a.cmp(b),
                }));
                seen
            }
        };
        let truncated = items.len() > MAX_PIVOT_ITEMS;
        items.truncate(MAX_PIVOT_ITEMS);
        Ok(PivotItems { items, truncated })
    }

    /// The rows behind the value in cell (`row`, `column`) of a pivot.
    pub fn pivot_rows(&self, sheet: u32, id: &str, row: u32, column: u32) -> Result<PivotRows> {
        let pivot = self.sheet_pivots(sheet)?.into_iter().find(|p| p.id == id).ok_or_else(gone)?;
        let body = read_body(self.connection(), self.sheets().sheet_id(sheet)?, id)?;
        let (Some(dr), Some(dc)) = (row.checked_sub(pivot.area.row), column.checked_sub(pivot.area.column)) else { bail!(gone()) };
        let line = body.rows.iter().find(|(at, _)| *at == dr).map(|(_, items)| items);
        let over = body.columns.iter().find(|(at, ..)| *at == dc).map(|(_, items, _)| items);
        let (Some(line), Some(over)) = (line, over) else { bail!("choose a value of the pivot table to see its rows") };
        let chosen = |fields: &[String], items: &[Key]| fields.iter().zip(items).map(|(f, i)| PivotField { column: f.clone(), items: Some(vec![i.clone()]), sort: Default::default() }).collect::<Vec<_>>();
        let cell: Vec<PivotField> = chosen(&body.row_fields, line).into_iter().chain(chosen(&body.column_fields, over)).collect();
        let words: Vec<String> = cell.iter().map(|f| format!("{}: {}", f.column, f.items.as_ref().and_then(|i| i[0].as_deref()).unwrap_or(BLANK))).collect();
        let title = if words.is_empty() { "All rows".to_string() } else { words.join(", ") };
        // A field with a chosen item needs no longer list of its own.
        let fields: Vec<&PivotField> = pivot.spec.fields().filter(|f| f.items.is_some() && !cell.iter().any(|c| c.column == f.column)).chain(&cell).collect();
        match &pivot.spec.source {
            PivotSource::Table { table } => {
                expect_there(&self.db_for_reports(), table)?;
                let mut filters: Vec<Filter> = fields.iter().filter_map(|f| kept(f)).collect();
                if pivot.spec.slicers {
                    let view = self.sheet_table(table)?.map(|t| t.view.filters).unwrap_or_default();
                    // A chosen item is within what the slicer keeps already.
                    filters.extend(sliced(self.connection(), table, view)?.into_iter().filter(|f| !cell.iter().any(|c| c.column == f.column)));
                }
                Ok(PivotRows { title, view: Some(ViewSpec { table: table.clone(), filters, ..Default::default() }), columns: vec![], rows: vec![], total: 0 })
            }
            PivotSource::Cells { sheet_id, area } => {
                let columns = range_columns(&self.sheets(), *sheet_id, area)?;
                let mut tests: Vec<(usize, HashSet<Key>)> = Vec::new();
                for f in &fields {
                    let at = columns.iter().position(|c| c.name == f.column).ok_or_else(|| anyhow!("its source has no column {:?} any more", f.column))?;
                    tests.push((at, f.items.iter().flatten().cloned().collect()));
                }
                let (mut rows, mut total) = (Vec::new(), 0);
                for r in 0..columns[0].values.len() {
                    if tests.iter().all(|(c, keep)| keep.contains(&plain(columns[*c].values[r].clone(), columns[*c].sql_type))) {
                        total += 1;
                        if rows.len() < MAX_PIVOT_ROWS {
                            rows.push(columns.iter().map(|c| plain(c.values[r].clone(), c.sql_type)).collect());
                        }
                    }
                }
                Ok(PivotRows { title, view: None, columns: columns.into_iter().map(|c| c.name).collect(), rows, total })
            }
        }
    }

    /// The pivots an agent reading up to `max` sees masked: they show values of a column, or of
    /// cells, that are masked for it.
    pub(crate) fn masked_pivots(&self, max: crate::Label) -> Result<Vec<(u32, CellArea)>> {
        if !any_pivots(self.connection())? {
            return Ok(Vec::new());
        }
        let masks = self.masking_for(max)?;
        let labels = self.sheet_labels()?;
        let ranges = labels.iter().any(|l| l.label > max) || self.sheets_read_masked(max)?;
        let (mut out, mut of_cells) = (Vec::new(), Vec::new());
        for (id, written) in all_written(self.connection())? {
            let pivots = definitions(self.connection(), id)?.0;
            for (pivot, w) in written.iter().filter(|(_, w)| w.area.rows > 0) {
                let Some(p) = pivots.iter().find(|p| p.id == *pivot) else { continue };
                match &p.spec.source {
                    // One that could not be worked out again shows an earlier definition, or a
                    // source whose labels are gone with it.
                    _ if w.problem.is_some() && max < crate::Label::Restricted => out.push((id, w.area)),
                    PivotSource::Table { table } if p.spec.reads().any(|c| masks.get(table, c).is_some()) => out.push((id, w.area)),
                    PivotSource::Table { .. } => {}
                    PivotSource::Cells { .. } => of_cells.push((id, w.area)),
                }
            }
        }
        // Any cell of a range may pass a masked value on.
        if ranges || !out.is_empty() {
            out.append(&mut of_cells);
        }
        Ok(out)
    }
}

/// A value of a range as its label reads in a pivot.
fn plain(v: Option<String>, sql_type: &str) -> Key {
    let v = v.filter(|t| !t.is_empty())?;
    Some(if sql_type == "DOUBLE" { v.strip_suffix(".0").map(str::to_string).unwrap_or(v) } else { v })
}

