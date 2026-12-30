//! One read across a Table's edge: a rectangle of a sheet that may cover the columns of a
//! Table, ordinary cells, or both.
//!
//! A Table's rows are in DuckDB and the ordinary cells beside it are in the sheet engine, so a
//! rectangle that crosses the edge is read from two places. Each read here notes the
//! workbook's revision before and after; when a change was committed in between it starts over,
//! so the two parts always belong together. A Table is read through its shared view: sheet row
//! 0 is its header and row `r` the record at view position `r - 1`.

use std::collections::BTreeSet;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::types::Cell;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::catalog::Materialized;
use crate::limits::TooLarge;
use crate::model::{Column, Kind};
use crate::reads::{error_column, Db};
use crate::sheets::{CellArea, SheetBlock, Sheets, MAX_COLUMNS, MAX_ROWS};
use crate::sheettables::{home_of, table_part, SheetTable, SheetTableBlock};
use crate::sql::ident;
use crate::storage::{ID, ORD};
use crate::wire::{self, Codec};
use crate::workbook::Reader;

/// Most cells one area read returns: what can be copied at once.
pub const MAX_AREA_CELLS: u64 = 100_000;
/// Most bytes of table values one area read returns (estimated JSON).
const MAX_AREA_BYTES: usize = 32 << 20;
/// How often a read starts over when changes are committed while it runs.
const ATTEMPTS: usize = 8;

/// A rectangle of a sheet, zero-based. Its rows may run past what the sheet engine can hold,
/// because a Table's rows do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct GridRange {
    pub row: u64,
    pub column: u32,
    pub rows: u64,
    pub columns: u32,
}

impl GridRange {
    fn check(&self) -> Result<()> {
        if self.rows == 0 || self.columns == 0 || self.column >= MAX_COLUMNS {
            bail!("the area is empty or outside the sheet");
        }
        Ok(())
    }

    fn end_row(&self) -> u64 {
        self.row.saturating_add(self.rows)
    }

    fn end_column(&self) -> u32 {
        self.column.saturating_add(self.columns).min(MAX_COLUMNS)
    }
}

/// Everything in a rectangle, as it was at one revision.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct AreaRead {
    /// The rectangle read: the one asked for, without the rows and columns past the last used
    /// ones. It has no rows when nothing is in the rectangle.
    pub range: GridRange,
    /// The parts of Tables in the rectangle, left to right.
    pub tables: Vec<SheetTableBlock>,
    /// The ordinary cells; empty under a Table.
    pub cells: SheetBlock,
    /// The numbers the ordinary cells hold, row by row like `cells.rows`: `null` for text,
    /// booleans, errors and empty cells.
    pub numbers: Vec<Vec<Option<f64>>>,
    /// The workbook's revision all of it was read at.
    pub revision: u64,
}

type AreaParts = (GridRange, Vec<SheetTableBlock>, SheetBlock, Vec<Vec<Option<f64>>>);

/// Totals over a rectangle, for the status bar.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct AreaStats {
    /// Cells that are not empty; a Table's header cells count as text.
    pub count: u64,
    /// Cells that hold a number, dates not among them.
    pub numbers: u64,
    /// Exact unless a value or the total is too large for that. A number, or its text when a
    /// number would lose digits. Absent when there are no numbers; so are the ones below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "CellValue")]
    pub sum: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "CellValue")]
    pub min: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "CellValue")]
    pub max: Option<Value>,
    /// Cells that hold a date or a time. They are not added up.
    #[serde(default)]
    pub dates: u64,
    /// The first and the last of them, as day numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub earliest: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EdgeDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Where a jump to the edge of the data (Ctrl or Cmd with an arrow) lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AreaEdge {
    pub row: u64,
    pub column: u32,
    /// Nothing more is filled that way: the jump goes to the edge of the grid.
    pub end: bool,
}

/// The records at a stretch of view positions.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ViewRecords {
    #[ts(type = "number[]")]
    pub ids: Vec<i64>,
    /// As [`crate::ViewInfo::generation`].
    pub generation: i64,
    /// The shared view's revision; absent for a view someone opened for themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub view_rev: Option<u64>,
}

/// A total that stays exact while its parts are whole numbers or decimals.
#[derive(Debug, Clone, Default)]
struct Total {
    /// `exact / 10^scale`, or `None` once a part did not fit.
    digits: i128,
    scale: u32,
    inexact: bool,
    float: f64,
}

/// `"-12.50"` → (-125, 1).
fn decimal(text: &str) -> Option<(i128, u32)> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 30 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = format!("{whole}{fraction}").parse::<i128>().ok()?;
    Some((digits, fraction.len() as u32))
}

impl Total {
    fn add(&mut self, text: &str) {
        self.float += text.parse::<f64>().unwrap_or(f64::NAN);
        let sum = decimal(text).and_then(|(digits, scale)| {
            let to = self.scale.max(scale);
            let own = self.digits.checked_mul(10i128.checked_pow(to - self.scale)?)?;
            let other = digits.checked_mul(10i128.checked_pow(to - scale)?)?;
            Some((own.checked_add(other)?, to))
        });
        match sum {
            Some((digits, scale)) if !self.inexact => (self.digits, self.scale) = (digits, scale),
            _ => self.inexact = true,
        }
    }

    fn value(&self) -> Option<Value> {
        if self.inexact {
            return number(self.float);
        }
        let mut text = self.digits.unsigned_abs().to_string();
        if self.scale > 0 {
            let scale = self.scale as usize;
            text = format!("{text:0>width$}", width = scale + 1);
            text.insert(text.len() - scale, '.');
            text = text.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        if self.digits < 0 {
            text.insert(0, '-');
        }
        Some(as_value(text))
    }

    fn float(&self) -> f64 {
        if self.inexact { self.float } else { self.digits as f64 / 10f64.powi(self.scale as i32) }
    }
}

fn number(v: f64) -> Option<Value> {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 9e15 {
        return Some((v as i64).into());
    }
    serde_json::Number::from_f64(v).map(Value::Number)
}

/// A number's text as a number when that loses no digit.
fn as_value(text: String) -> Value {
    match text.parse::<f64>() {
        Ok(v) if format!("{v}") == text => number(v).unwrap_or(Value::String(text)),
        _ => Value::String(text),
    }
}

fn float_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

#[derive(Default)]
struct Totals {
    count: u64,
    numbers: u64,
    sum: Total,
    min: Option<(f64, Value)>,
    max: Option<(f64, Value)>,
    dates: u64,
    days: Option<(f64, f64)>,
}

impl Totals {
    fn low(&mut self, v: Value) {
        if let Some(f) = float_of(&v) {
            if self.min.as_ref().is_none_or(|(m, _)| f < *m) {
                self.min = Some((f, v));
            }
        }
    }

    fn high(&mut self, v: Value) {
        if let Some(f) = float_of(&v) {
            if self.max.as_ref().is_none_or(|(m, _)| f > *m) {
                self.max = Some((f, v));
            }
        }
    }

    fn dated(&mut self, n: u64, low: f64, high: f64) {
        self.dates += n;
        self.days = Some(self.days.map_or((low, high), |(a, b)| (a.min(low), b.max(high))));
    }

    fn finish(self) -> AreaStats {
        let any = self.numbers > 0;
        AreaStats {
            count: self.count,
            numbers: self.numbers,
            sum: if any { self.sum.value() } else { None },
            avg: any.then(|| self.sum.float() / self.numbers as f64).filter(|v| v.is_finite()),
            min: self.min.map(|(_, v)| v),
            max: self.max.map(|(_, v)| v),
            dates: self.dates,
            earliest: self.days.map(|d| d.0),
            latest: self.days.map(|d| d.1),
        }
    }
}

fn is_text(column: &Column) -> bool {
    column.kind == Kind::Text
}

/// SQL that is true where a column's cell shows nothing.
fn blank(db: &Db, table: &str, column: &Column) -> Result<String> {
    let c = format!("b.{}", ident(&column.name));
    if is_text(column) {
        return Ok(format!("({c} IS NULL OR CAST({c} AS VARCHAR) = '')"));
    }
    // A formula that failed shows its error; its value is NULL.
    Ok(if db.sheet_formulas(table)?.contains(&column.name) {
        format!("({c} IS NULL AND b.{} IS NULL)", ident(&error_column(&column.name)))
    } else {
        format!("({c} IS NULL)")
    })
}

/// The first position from `from` on (towards the end, or the start when `up`) whose cell in
/// `column` is blank, or is not.
fn find_position(db: &Db, m: &Materialized, column: &Column, from: u64, up: bool, wanted_blank: bool) -> Result<Option<u64>> {
    if from >= m.row_count {
        return Ok(None);
    }
    let table = &m.spec.table;
    let mut test = blank(db, table, column)?;
    if !wanted_blank {
        test = format!("NOT {test}");
    }
    let base = db.view_base(m, true)?;
    let (pick, side) = if up { ("max", "<=") } else { ("min", ">=") };
    if let Some(p) = &m.perm {
        let at: Option<i64> = db.conn.query_row(
            &format!("SELECT {pick}(p._rf_pos) FROM ({base}) b JOIN {} p USING ({ID}) WHERE p._rf_pos {side} {from} AND {test}", p.qualified()),
            [],
            |r| r.get(0),
        )?;
        return Ok(at.map(|p| p as u64));
    }
    let from = db.index(table)?.ord_at(db.conn, table, from)?;
    let ord: Option<i64> = db.conn.query_row(&format!("SELECT {pick}(b.{ORD}) FROM ({base}) b WHERE b.{ORD} {side} {from} AND {test}"), [], |r| r.get(0))?;
    let Some(ord) = ord else { return Ok(None) };
    let before: i64 = db.conn.query_row(&format!("SELECT count(*) FROM main.{} WHERE {ORD} < {ord}", ident(table)), [], |r| r.get(0))?;
    Ok(Some(before as u64))
}

/// Where a jump from `at` lands. `find(from, blank)` gives the first cell from `from` on, in
/// the jump's direction, that is blank (or is not). `None`: nothing more is filled that way.
fn jump(at: u64, back: bool, filled: impl Fn(u64) -> Result<bool>, find: impl Fn(u64, bool) -> Result<Option<u64>>) -> Result<Option<u64>> {
    let Some(next) = (if back { at.checked_sub(1) } else { Some(at + 1) }) else { return Ok(None) };
    if filled(at)? && filled(next)? {
        // The last cell before the first blank one.
        return Ok(match find(next, true)? {
            Some(blank) => Some(if back { blank + 1 } else { blank - 1 }),
            // Filled up to the first cell of the grid.
            None => back.then_some(0),
        });
    }
    find(next, false)
}

/// A cell that shows or holds something.
pub(crate) fn is_filled(cell: &Cell) -> bool {
    !matches!(cell, Cell::EmptyCell { .. })
}

fn sheet_totals(sheets: &Sheets, sheet: u32, range: &GridRange, totals: &mut Totals) -> Result<()> {
    let (rows, _) = sheets.used(sheet)?;
    let end = range.end_row().min(rows as u64) as u32;
    let first = range.row.min(end as u64) as u32;
    for row in first..end {
        for (column, value) in sheets.row_values(sheet, row, range.column, range.end_column())? {
            totals.count += 1;
            if let Some(v) = value {
                if sheets.shows_date(sheet, row, column)? {
                    totals.dated(1, v, v);
                    continue;
                }
                totals.numbers += 1;
                totals.sum.add(&format!("{v}"));
                if let Some(v) = number(v) {
                    totals.low(v.clone());
                    totals.high(v);
                }
            }
        }
    }
    Ok(())
}

/// A date or time as the number an ordinary cell holds for it: days since 1899-12-30, with
/// the time of day as a fraction.
fn date_serial(x: &str, kind: Kind) -> Option<String> {
    match kind {
        Kind::Date => Some(format!("CAST(date_diff('day', DATE '1899-12-30', {x}) AS DOUBLE)")),
        Kind::Datetime => Some(format!("(epoch({x}) / 86400.0 + 25569)")),
        _ => None,
    }
}

/// Add a Table's part of a rectangle to the totals, with one aggregate query.
fn table_totals(db: &Db, m: &Materialized, home_column: u32, range: &GridRange, totals: &mut Totals) -> Result<()> {
    let first = range.column.max(home_column);
    let last = range.end_column().min(home_column.saturating_add(m.columns.len() as u32));
    if first >= last {
        return Ok(());
    }
    let columns = &m.columns[(first - home_column) as usize..(last - home_column) as usize];
    if range.row == 0 {
        totals.count += columns.len() as u64;
    }
    let start = range.row.max(1) - 1;
    let end = range.end_row().saturating_sub(1).min(m.row_count);
    if start >= end {
        return Ok(());
    }
    let condition = if start > 0 || end < m.row_count {
        db.range_condition(m, start, end)?
    } else {
        match &m.perm {
            None => "TRUE".to_string(),
            Some(p) => format!("{ID} IN (SELECT {ID} FROM {})", p.qualified()),
        }
    };
    let mut parts = Vec::new();
    for c in columns {
        let q = format!("b.{}", ident(&c.name));
        if let Some(serial) = date_serial(&q, c.kind) {
            parts.push(format!("count({q}), NULL::VARCHAR, min({serial}), max({serial})"));
            continue;
        }
        if !c.kind.is_numeric() {
            parts.push(format!("count(*) FILTER (WHERE NOT {}), NULL::VARCHAR, NULL, NULL", blank(db, &m.spec.table, c)?));
            continue;
        }
        let sum = match (c.kind, wire::codec(&c.sql_type)) {
            (Kind::Int, _) | (_, Codec::ExactText) => format!("sum({q})::VARCHAR"),
            _ => format!("sum({q})::DOUBLE::VARCHAR"),
        };
        parts.push(format!("count({q}), {sum}, {}, {}", wire::projection(c, &format!("min({q})")), wire::projection(c, &format!("max({q})"))));
    }
    let sql = format!("SELECT {} FROM ({}) b WHERE {condition}", parts.join(", "), db.view_base(m, true)?);
    let mut stmt = db.conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let row = rows.next()?.ok_or_else(|| anyhow!("no totals row"))?;
    for (i, c) in columns.iter().enumerate() {
        let n = row.get::<_, i64>(i * 4)? as u64;
        totals.count += n;
        let date = matches!(c.kind, Kind::Date | Kind::Datetime);
        if n == 0 || !(date || c.kind.is_numeric()) {
            continue;
        }
        if date {
            totals.dated(n, row.get(i * 4 + 2)?, row.get(i * 4 + 3)?);
            continue;
        }
        totals.numbers += n;
        if let Some(sum) = row.get::<_, Option<String>>(i * 4 + 1)? {
            // DuckDB writes large doubles as 1e+20; the plain digits add up the same way.
            totals.sum.add(&match sum.parse::<f64>() {
                Ok(v) if sum.contains(['e', 'E']) => format!("{v}"),
                _ => sum,
            });
        }
        let codec = wire::codec(&c.sql_type);
        totals.low(wire::decode(codec, row.get_ref(i * 4 + 2)?));
        totals.high(wire::decode(codec, row.get_ref(i * 4 + 3)?));
    }
    Ok(())
}

impl Reader {
    /// Run `f` until no change was committed while it ran.
    fn settled<T>(&self, f: impl Fn() -> Result<T>) -> Result<(T, u64)> {
        for _ in 0..ATTEMPTS {
            let before = self.revision()?;
            let out = f();
            if self.revision()? == before {
                return Ok((out?, before));
            }
        }
        bail!("the workbook kept changing while the area was read; try again")
    }

    fn tables_in(&self, sheet: u32, range: &GridRange) -> Result<Vec<SheetTable>> {
        let mut tables = self.sheet_tables(Some(sheet))?;
        tables.retain(|t| t.column < range.end_column() && range.column < t.column.saturating_add(t.shown_columns().len() as u32));
        Ok(tables)
    }

    /// Everything in a rectangle of a sheet: the parts of its Tables and the ordinary cells,
    /// at one revision. At most [`MAX_AREA_CELLS`] cells, not counting rows and columns past
    /// the last used ones; a larger rectangle is refused, never cut short.
    pub fn area_read(&self, sheet: u32, range: GridRange) -> Result<AreaRead> {
        range.check()?;
        let ((range, tables, cells, numbers), revision) = self.settled(|| self.read_area_once(sheet, range))?;
        Ok(AreaRead { range, tables, cells, numbers, revision })
    }

    fn read_area_once(&self, sheet: u32, asked: GridRange) -> Result<AreaParts> {
        let db = self.db();
        let tables = self.tables_in(sheet, &asked)?;
        let (mut used_rows, mut used_columns) = {
            let (rows, columns) = self.sheets().used(sheet)?;
            (rows as u64, columns)
        };
        let mut counted = Vec::new();
        for t in &tables {
            let view = db.shared.table_view(&t.table).id;
            let (rows, columns) = db.with_view(view, |m| Ok((m.row_count, m.columns.len() as u32)))?;
            used_rows = used_rows.max(rows + 1);
            used_columns = used_columns.max(t.column.saturating_add(columns));
            counted.push(view);
        }
        let range = GridRange {
            row: asked.row,
            column: asked.column,
            rows: asked.end_row().min(used_rows).saturating_sub(asked.row),
            columns: asked.end_column().min(used_columns).saturating_sub(asked.column),
        };
        let cells = range.rows.saturating_mul(range.columns as u64);
        if cells > MAX_AREA_CELLS {
            bail!(TooLarge(format!("the area has {cells} cells; at most {MAX_AREA_CELLS} can be read or copied at once. Select a smaller area, or export the table")));
        }
        let mut blocks = Vec::new();
        let mut bytes = 0;
        for view in counted {
            let block = db.with_view(view, |m| {
                let home = home_of(db.conn, &m.spec.table)?.ok_or_else(|| anyhow!("unknown table {:?}", m.spec.table))?;
                let Some(mut block) = table_part(&db, m, &home, view, range.row, range.rows, range.column, range.end_column())? else { return Ok(None) };
                // One page holds a part of the rows at most.
                let first = range.row.max(1) - 1;
                let end = range.end_row().saturating_sub(1).min(m.row_count).max(first);
                let mut size = 0;
                loop {
                    let have = first + block.records.rows.len() as u64;
                    if have >= end {
                        break;
                    }
                    let columns = block.header.as_ref().map(Vec::len).unwrap_or_else(|| block.records.rows.first().map_or(0, Vec::len)) as u32;
                    let page = db.fetch_page(m, have, end - have, block.records.column_start, Some(columns))?;
                    if page.rows.is_empty() {
                        bail!("the table changed during the read");
                    }
                    size += page.rows.iter().flatten().map(crate::limits::json_size).sum::<usize>();
                    if size > MAX_AREA_BYTES {
                        return Ok(Some((block, size)));
                    }
                    let shift = block.records.rows.len() as u32;
                    block.records.errors.extend(page.errors.into_iter().map(|e| crate::model::CellErrorMark { row: e.row + shift, ..e }));
                    block.records.rows.extend(page.rows);
                    block.records.ids.extend(page.ids);
                }
                block.records.truncated = false;
                Ok(Some((block, size)))
            })?;
            let Some((block, size)) = block else { continue };
            bytes += size;
            if bytes > MAX_AREA_BYTES {
                bail!(TooLarge("the area holds too much text to read or copy at once. Select a smaller area, or export the table".into()));
            }
            blocks.push(block);
        }
        let sheets = self.sheets();
        let mut cells = sheets.fetch_from(sheet, range.row.min(MAX_ROWS as u64) as u32, 0, range.column, range.columns)?;
        let end = range.end_row().min(sheets.used(sheet)?.0 as u64) as u32;
        let mut row = cells.row_start;
        while row < end {
            let page = sheets.fetch_from(sheet, row, end - row, range.column, range.columns)?;
            if page.rows.is_empty() {
                break;
            }
            row += page.rows.len() as u32;
            cells.rows.extend(page.rows);
            cells.styles.extend(page.styles);
            cells.stale.extend(page.stale);
        }
        // Read here, not on their own, so they belong to the same revision as the cells.
        let numbers = if cells.rows.is_empty() || range.columns == 0 {
            vec![Vec::new(); cells.rows.len()]
        } else {
            sheets.range_numbers(sheet, &CellArea { row: cells.row_start, column: range.column, rows: cells.rows.len() as u32, columns: range.columns })?
        };
        Ok((range, blocks, cells, numbers))
    }

    /// Count, sum, average, smallest and largest over a rectangle of any size. A Table's part
    /// is one aggregate query; its rows are never fetched.
    pub fn area_stats(&self, sheet: u32, range: GridRange) -> Result<AreaStats> {
        range.check()?;
        let (stats, _) = self.settled(|| {
            let db = self.db();
            let mut totals = Totals::default();
            for t in self.tables_in(sheet, &range)? {
                let part = db.with_view(db.shared.table_view(&t.table).id, |m| {
                    let mut part = Totals::default();
                    table_totals(&db, m, t.column, &range, &mut part)?;
                    Ok(part)
                })?;
                totals.count += part.count;
                totals.numbers += part.numbers;
                if part.numbers > 0 {
                    totals.sum.merge(&part.sum);
                }
                part.min.into_iter().for_each(|(_, v)| totals.low(v));
                part.max.into_iter().for_each(|(_, v)| totals.high(v));
                if let Some((low, high)) = part.days {
                    totals.dated(part.dates, low, high);
                }
            }
            sheet_totals(&self.sheets(), sheet, &range, &mut totals)?;
            Ok(totals.finish())
        })?;
        Ok(stats)
    }

    /// Where Ctrl or Cmd with an arrow lands from a cell: the last filled cell before a blank
    /// one, or the next filled cell when the cell or its neighbour is blank. A Table is plain
    /// data here: its header and records are cells like any other.
    pub fn area_edge(&self, sheet: u32, row: u64, column: u32, direction: EdgeDirection) -> Result<AreaEdge> {
        if column >= MAX_COLUMNS {
            bail!("the cell is outside the sheet");
        }
        let back = matches!(direction, EdgeDirection::Up | EdgeDirection::Left);
        let vertical = matches!(direction, EdgeDirection::Up | EdgeDirection::Down);
        let (to, _) = self.settled(|| if vertical { self.vertical_edge(sheet, row, column, back) } else { self.horizontal_edge(sheet, row, column, back) })?;
        let grid = |max: u64| if back { 0 } else { max - 1 };
        Ok(match (to, vertical) {
            (Some(to), true) => AreaEdge { row: to, column, end: false },
            (Some(to), false) => AreaEdge { row, column: to as u32, end: false },
            (None, true) => AreaEdge { row: grid(MAX_ROWS as u64), column, end: true },
            (None, false) => AreaEdge { row, column: grid(MAX_COLUMNS as u64) as u32, end: true },
        })
    }

    fn vertical_edge(&self, sheet: u32, row: u64, column: u32, up: bool) -> Result<Option<u64>> {
        let db = self.db();
        let one = GridRange { row, column, rows: 1, columns: 1 };
        let Some(table) = self.tables_in(sheet, &one)?.pop() else {
            let sheets = self.sheets();
            let used = sheets.used(sheet)?.0 as u64;
            let filled = |r: u64| -> Result<bool> { Ok(r < used && sheets.filled(sheet, r as u32, column)?) };
            return jump(row, up, filled, |from, blank| {
                let mut rows: Box<dyn Iterator<Item = u64>> = if up { Box::new((0..=from.min(used)).rev()) } else { Box::new(from..=used.max(from)) };
                for r in &mut rows {
                    if filled(r)? != blank {
                        return Ok(Some(r));
                    }
                }
                Ok(None)
            });
        };
        db.with_view(db.shared.table_view(&table.table).id, |m| {
            let Some(c) = column.checked_sub(table.column).and_then(|i| m.columns.get(i as usize)) else { bail!("the table changed during the read") };
            // Row 0 is the header, and always filled; row r is position r - 1.
            let find = |from: u64, blank: bool| -> Result<Option<u64>> {
                if from > m.row_count {
                    // Below the last record everything is blank.
                    if blank {
                        return Ok(Some(from));
                    }
                    if !up {
                        return Ok(None);
                    }
                }
                if from == 0 {
                    return if !blank { Ok(Some(0)) } else if up { Ok(None) } else { Ok(find_position(&db, m, c, 0, false, true)?.map(|p| p + 1).or(Some(m.row_count + 1))) };
                }
                let start = from.min(m.row_count);
                let at = if start == 0 { None } else { find_position(&db, m, c, start - 1, up, blank)?.map(|p| p + 1) };
                Ok(match (at, up, blank) {
                    (Some(r), _, _) => Some(r),
                    (None, true, false) => Some(0),
                    (None, false, true) => Some(m.row_count + 1),
                    _ => None,
                })
            };
            let filled = |r: u64| -> Result<bool> {
                if r == 0 || r > m.row_count {
                    return Ok(r == 0);
                }
                let page = db.fetch_page(m, r - 1, 1, column - table.column, Some(1))?;
                Ok(!page.errors.is_empty() || page.rows.first().and_then(|v| v.first()).is_some_and(shows))
            };
            jump(row, up, filled, find)
        })
    }

    fn horizontal_edge(&self, sheet: u32, row: u64, column: u32, left: bool) -> Result<Option<u64>> {
        let db = self.db();
        let mut filled: BTreeSet<u64> = BTreeSet::new();
        if row < MAX_ROWS as u64 {
            filled.extend(self.sheets().filled_columns(sheet, row as u32)?.into_iter().map(u64::from));
        }
        for t in self.sheet_tables(Some(sheet))? {
            let columns = db.with_view(db.shared.table_view(&t.table).id, |m| {
                if row == 0 {
                    return Ok((0..m.columns.len() as u32).collect::<Vec<u32>>());
                }
                let page = db.fetch_page(m, row - 1, 1, 0, None)?;
                let mut shown: Vec<u32> = page.errors.iter().map(|e| e.column).collect();
                shown.extend(page.rows.iter().flatten().enumerate().filter(|(_, v)| shows(v)).map(|(i, _)| i as u32));
                Ok(shown)
            })?;
            filled.extend(columns.into_iter().map(|c| (t.column + c) as u64));
        }
        jump(column as u64, left, |c| Ok(filled.contains(&c)), |from, blank| {
            Ok(match (blank, left) {
                (false, true) => filled.range(..=from).next_back().copied(),
                (false, false) => filled.range(from..).next().copied(),
                (true, true) => (0..=from).rev().find(|c| !filled.contains(c)),
                (true, false) => (from..=MAX_COLUMNS as u64).find(|c| !filled.contains(c)),
            })
        })
    }

    /// Where records of `table` stand in its own order, before any sort or filter: how many
    /// rows are above each, or `None` for a record it no longer has. A record's id does not
    /// say this once rows were inserted or deleted.
    pub fn record_places(&self, table: &str, records: &[i64]) -> Result<Vec<Option<u64>>> {
        if records.len() > MAX_PLACES {
            bail!(TooLarge(format!("at most {MAX_PLACES} records can be placed at once")));
        }
        let db = self.db();
        db.snapshot(|| {
            if !db.table_exists(table)? {
                bail!("no table named {table:?}");
            }
            if records.is_empty() {
                return Ok(Vec::new());
            }
            let index = db.index(table)?;
            let list = records.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
            let mut stmt = db.conn.prepare(&format!("SELECT _rf_id, _rf_ord FROM main.{} WHERE _rf_id IN ({list})", crate::sql::ident(table)))?;
            let ords: std::collections::HashMap<i64, i64> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
            records.iter().map(|id| ords.get(id).map(|&ord| index.position(db.conn, table, ord)).transpose()).collect()
        })
    }

    /// The ids of the records at view positions `[start, start + count)`, with the state of the
    /// view they were read under. Changes to those rows are then sent by id.
    pub fn view_records(&self, view: u64, start: u64, count: u64) -> Result<ViewRecords> {
        if count > MAX_AREA_CELLS {
            bail!(TooLarge(format!("at most {MAX_AREA_CELLS} records can be named at once")));
        }
        let db = self.db();
        let shared = db.shared.view(view)?.of_table;
        db.with_view(view, |m| {
            let view_rev = if shared { home_of(db.conn, &m.spec.table)?.map(|h| h.view_rev) } else { None };
            Ok(ViewRecords { ids: db.ids_for_range(m, start, start.saturating_add(count))?, generation: m.gen, view_rev })
        })
    }
}

/// Most records [`Reader::record_places`] places in one call.
pub(crate) const MAX_PLACES: usize = 200;

/// Whether a table value shows anything in the grid.
fn shows(v: &Value) -> bool {
    !(v.is_null() || v.as_str().is_some_and(str::is_empty))
}

impl Total {
    fn merge(&mut self, other: &Total) {
        if other.inexact {
            self.float += other.float;
            self.inexact = true;
            return;
        }
        if let Some(v) = other.value() {
            self.add(&v.as_str().map_or_else(|| v.to_string(), str::to_string));
        }
    }
}

impl Sheets {
    /// Rows and columns up to the last used ones.
    pub(crate) fn used(&self, index: u32) -> Result<(u32, u32)> {
        let info = self.info(index)?;
        Ok((info.rows, info.columns))
    }

    /// Whether no cell holds anything or is formatted. Cells that were cleared (or whose step was
    /// undone) stay in the engine as empty ones, and [`Self::used`] counts those.
    pub(crate) fn is_blank(&self, index: u32) -> Result<bool> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let blank = ws.sheet_data.cells().all(|(_, _, cell)| matches!(*cell, Cell::EmptyCell { s: 0 }));
        Ok(blank)
    }

    /// The filled cells of a row between two columns, each with its number if it holds one.
    pub(crate) fn row_values(&self, index: u32, row: u32, first: u32, end: u32) -> Result<Vec<(u32, Option<f64>)>> {
        let m = self.model()?;
        let base = m.get_model();
        let ws = base.workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = Vec::new();
        for (c, cell) in ws.sheet_data.cells_in_row(row as i32 + 1) {
            let column = (c - 1) as u32;
            if column < first || column >= end || !is_filled(&cell) {
                continue;
            }
            if m.get_formatted_cell_value(index, row as i32 + 1, c).unwrap_or_default().is_empty() {
                continue;
            }
            let area = CellArea { row, column, rows: 1, columns: 1 };
            out.push((column, self.range_numbers(index, &area)?[0][0]));
        }
        Ok(out)
    }

    /// Whether a number in this cell is shown as a date or a time.
    fn shows_date(&self, index: u32, row: u32, column: u32) -> Result<bool> {
        let style = self.model()?.get_cell_style(index, row as i32 + 1, column as i32 + 1).map_err(|e| anyhow!(e))?;
        Ok(ironcalc::base::formatter::lexer::is_likely_date_number_format(&style.num_fmt))
    }

    fn filled(&self, index: u32, row: u32, column: u32) -> Result<bool> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        Ok(ws.cell(row as i32 + 1, column as i32 + 1).is_some_and(|c| is_filled(&c)))
    }

    pub(crate) fn filled_columns(&self, index: u32, row: u32) -> Result<Vec<u32>> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        Ok(ws.sheet_data.cells_in_row(row as i32 + 1).into_iter().filter(|(_, c)| is_filled(c)).map(|(c, _)| (c - 1) as u32).collect())
    }
}

impl Sheets {
    pub(crate) fn has_cells(&self, index: u32) -> bool {
        self.model().ok().and_then(|m| m.get_model().workbook.worksheet(index).ok()).is_some_and(|ws| !ws.sheet_data.is_empty())
    }

    /// The first filled cell (row, column) of a sheet from column `first` up to `end`.
    pub(crate) fn first_filled_between(&self, index: u32, first: u32, end: u32) -> Result<Option<(u32, u32)>> {
        if first >= end {
            return Ok(None);
        }
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        for row in 1..=ws.dimension().max_row {
            let cells = ws.sheet_data.cells_in_row_between(row, first as i32 + 1, end as i32);
            if let Some((column, _)) = cells.into_iter().find(|(_, c)| is_filled(c)) {
                return Ok(Some((row as u32 - 1, column as u32 - 1)));
            }
        }
        Ok(None)
    }
}
