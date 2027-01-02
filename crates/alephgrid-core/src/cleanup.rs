//! Cleaning up in place: remove repeated rows, and split a column of text into several. Each
//! can be looked at first, and is one undo step. Cells and Tables both take them: cells move
//! up as in a sort, records of a Table are deleted; a split Table column gets calculated
//! columns beside it, so the text stays and later records are split too.

use std::collections::{hash_map::Entry, HashMap, HashSet};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetlabels::Along;
use crate::sheets::{is_truth_value, CellArea, SheetInput, Sheets, MAX_COLUMNS, TEXT_FORMAT};
use crate::workbook::Workbook;
use crate::sql::{ident, lit};
use crate::{FormulaLanguage, Reader};

/// Rows read for a preview.
const SAMPLE: u32 = 8;
/// Repeated rows named one by one, with the row each repeats.
const PAIRS: usize = 5;
/// Most columns a split makes.
const MAX_PARTS: usize = 50;
/// Most cells looked at in one go.
const MAX_CELLS: u64 = 1_000_000;

/// Where to look for repeated rows, and which columns make two rows the same.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "in", rename_all = "lowercase")]
pub enum Repeats {
    Table { table: String, columns: Vec<String> },
    /// `columns` count from the left of the area.
    Cells { sheet: u32, area: CellArea, columns: Vec<u32>, header: bool },
}

/// How many rows were looked at, and how many of them repeat an earlier one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RepeatCount {
    #[ts(type = "number")]
    pub rows: u64,
    #[ts(type = "number")]
    pub repeated: u64,
    /// The first few of them, from the top.
    #[serde(default)]
    pub pairs: Vec<RepeatPair>,
}

/// A row that goes and the one it repeats, which stays: sheet rows from 0. A record that a
/// Table's filter hides has none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RepeatPair {
    pub removed: Option<u32>,
    pub kept: Option<u32>,
    /// What is in the columns that make them the same.
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "in", rename_all = "lowercase")]
pub enum SplitPlace {
    Table { table: String, column: String },
    /// An area one column wide. With `header` its first row holds the column's name, which is
    /// not split: the new columns get names there.
    Cells { sheet: u32, area: CellArea, #[serde(default)] #[ts(optional, as = "Option<bool>")] header: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "by", rename_all = "lowercase")]
pub enum SplitBy {
    /// At each `text`; `merge` takes several in a row as one.
    Delimiter { text: String, #[serde(default)] merge: bool },
    /// After these many characters, counted from the start of the text.
    Widths { at: Vec<u32> },
}

/// What a split makes of the first rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct SplitPreview {
    pub parts: u32,
    pub rows: Vec<Vec<String>>,
    /// What the columns are called when the call names none: empty for cells without a header.
    #[serde(default)]
    pub names: Vec<String>,
    /// Filled cells right of the column that the split writes over.
    pub replaces: u32,
}

impl SplitBy {
    fn check(&self) -> Result<()> {
        match self {
            SplitBy::Delimiter { text, .. } if text.is_empty() || text.chars().count() > 20 => bail!("name the text to split at, up to 20 characters"),
            SplitBy::Widths { at } if at.is_empty() || at.len() >= MAX_PARTS || at[0] == 0 || at.windows(2).any(|w| w[0] >= w[1]) => bail!("give the places to split at as rising numbers, for example 3, 8"),
            _ => Ok(()),
        }
    }

    fn split(&self, s: &str) -> Vec<String> {
        match self {
            SplitBy::Delimiter { text, merge } => s.split(text.as_str()).map(|p| p.trim().to_string()).filter(|p| !merge || !p.is_empty()).collect(),
            SplitBy::Widths { at } => {
                let chars: Vec<char> = s.chars().collect();
                let ends = at.iter().map(|a| *a as usize).chain([usize::MAX]);
                let mut from = 0;
                ends.map(|e| { let e = e.min(chars.len()); let part = chars[from.min(e)..e].iter().collect::<String>(); from = e; part.trim().to_string() }).collect()
            }
        }
    }

    /// The formula of part `i` (from 1) of `column`, as SQL. Square brackets name columns in
    /// a formula, so parts are not taken with them.
    fn sql(&self, column: &str, i: usize) -> String {
        let c = format!("CAST({} AS VARCHAR)", ident(column));
        let part = match self {
            SplitBy::Delimiter { text, merge: false } => format!("list_extract(string_split({c}, {}), {i})", lit(text)),
            SplitBy::Delimiter { text, merge: true } => format!("list_extract(list_filter(string_split({c}, {}), lambda x: trim(x) <> ''), {i})", lit(text)),
            SplitBy::Widths { at } => {
                let from = if i == 1 { 0 } else { at[i - 2] };
                match at.get(i - 1) { Some(to) => format!("substr({c}, {}, {})", from + 1, to - from), None => format!("substr({c}, {})", from + 1) }
            }
        };
        format!("nullif(trim({part}), '')")
    }
}

impl Sheets {
    /// The rows of an area, each with what is in its cells.
    fn rows_of(&self, sheet: u32, area: &CellArea) -> Result<Vec<Vec<String>>> {
        self.info(sheet)?;
        area.check("read")?;
        // Rows under the last used one hold nothing.
        let used = self.info(sheet)?.rows.saturating_sub(area.row).min(area.rows);
        if used as u64 * area.columns as u64 > MAX_CELLS {
            bail!("select at most {MAX_CELLS} cells");
        }
        let m = self.model()?;
        Ok((area.row..area.row + used).map(|r| (area.column..area.column + area.columns).map(|c| m.get_cell_content(sheet, r as i32 + 1, c as i32 + 1).unwrap_or_default()).collect()).collect())
    }

    /// What a cell holds, and whether it is text.
    fn carried(&self, sheet: u32, row: u32, column: u32) -> (String, bool) {
        self.model().ok().and_then(|m| m.get_cell_content_to_carry(sheet, row as i32 + 1, column as i32 + 1).ok()).unwrap_or_default()
    }

    /// The day and time in a cell that shows one. To a tenth of a millisecond:
    /// a time that was worked out is not another one.
    fn day_in(&self, sheet: u32, row: u32, column: u32) -> Option<String> {
        let m = self.model().ok()?;
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        let code = m.get_cell_style(sheet, r, c).ok()?.num_fmt;
        match m.get_model().get_cell_value_by_index(sheet, r, c) {
            Ok(ironcalc::base::cell::CellValue::Number(n)) if ironcalc::base::formatter::lexer::is_likely_date_number_format(&code) => Some(format!("\0{n:.9}")),
            _ => None,
        }
    }

    fn shown(&self, sheet: u32, row: u32, column: u32) -> String {
        self.model().ok().and_then(|m| m.get_formatted_cell_value(sheet, row as i32 + 1, column as i32 + 1).ok()).unwrap_or_default()
    }

    /// What a formula gives, to tell it from others: as shown, but a number without a format with
    /// all of its 15 digits, of which the cell may show fewer.
    fn result_of(&self, sheet: u32, row: u32, column: u32) -> String {
        let shown = self.shown(sheet, row, column);
        let Ok(m) = self.model() else { return shown };
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        match m.get_model().get_cell_value_by_index(sheet, r, c) {
            Ok(ironcalc::base::cell::CellValue::Number(n)) if m.get_cell_style(sheet, r, c).is_ok_and(|s| s.num_fmt.eq_ignore_ascii_case("general")) => {
                format!("{n:.14e}").parse::<f64>().map_or(shown, |n| n.to_string())
            }
            _ => shown,
        }
    }

    /// Which rows of the area repeat an earlier one: `(rows, from the top, the one each repeats)`.
    #[allow(clippy::type_complexity)]
    fn repeats(&self, sheet: u32, area: &CellArea, columns: &[u32], header: bool) -> Result<(Vec<Vec<String>>, Vec<Option<usize>>)> {
        if columns.is_empty() || columns.iter().any(|c| *c >= area.columns) {
            bail!("choose the columns that make two rows the same");
        }
        let rows = self.rows_of(sheet, area)?;
        let mut seen: HashMap<Vec<String>, usize> = HashMap::new();
        let repeated = rows.iter().enumerate().map(|(i, row)| {
            // Empty rows are no records.
            if (header && i == 0) || row.iter().all(String::is_empty) {
                return None;
            }
            // A formula counts by what it shows.
            let key: Vec<String> = columns.iter().map(|c| {
                let v = &row[*c as usize];
                // `4/1/27` is not the same day in every format.
                if let Some(day) = self.day_in(sheet, area.row + i as u32, area.column + c) {
                    return day;
                }
                if v.starts_with('=') { self.result_of(sheet, area.row + i as u32, area.column + c) } else { v.clone() }
            }).collect();
            match seen.entry(key) {
                Entry::Occupied(first) => Some(*first.get()),
                Entry::Vacant(free) => { free.insert(i); None }
            }
        }).collect();
        Ok((rows, repeated))
    }

    fn remove_repeats(&mut self, sheet: u32, area: &CellArea, columns: &[u32], header: bool) -> Result<u64> {
        let (rows, repeated) = self.repeats(sheet, area, columns, header)?;
        let kept: Vec<usize> = (0..rows.len()).filter(|i| repeated[*i].is_none()).collect();
        let gone = (rows.len() - kept.len()) as u64;
        let mut dates = Vec::new();
        let mut inputs = Vec::new();
        for (i, old) in rows.iter().enumerate() {
            let to = area.row + i as u32;
            for (j, had) in old.iter().enumerate() {
                let column = area.column + j as u32;
                let (mut text, mut moved) = (false, false);
                let value = match kept.get(i) {
                    None => String::new(),
                    Some(from) if *from == i => continue,
                    Some(from) => {
                        let v = &rows[*from][j];
                        if v.starts_with('=') { self.translate(v, (area.row + *from as u32, column), (sheet, to, column))? } else {
                            let (held, is_text) = self.carried(sheet, area.row + *from as u32, column);
                            if (held.clone(), is_text) == self.carried(sheet, to, column) {
                                continue;
                            }
                            if self.day_in(sheet, area.row + *from as u32, column).is_some() {
                                dates.push((to, column, self.number_format(sheet, area.row + *from as u32, column)?));
                            }
                            (text, moved) = (is_text, true);
                            held
                        }
                    }
                };
                if moved || value != *had {
                    inputs.push((SheetInput { row: to, column, value, base: None }, text));
                }
            }
        }
        if !inputs.is_empty() {
            let groups = self.undo_groups.len();
            self.set_values(sheet, &inputs)?;
            self.follow_dates(sheet, dates)?;
            self.merge_groups_since(groups);
            self.carry_values(sheet, *area, *area, Along::Rows)?;
        }
        Ok(gone)
    }

    /// The parts of each row of the area, none for an empty one or the header, and the most there are.
    fn split_area(&self, sheet: u32, area: &CellArea, by: &SplitBy, header: bool) -> Result<(Vec<Vec<String>>, usize)> {
        if area.columns != 1 {
            bail!("select cells of one column to split");
        }
        let rows: Vec<Vec<String>> = self.rows_of(sheet, area)?.iter().enumerate().map(|(i, r)| {
            // A formula and a date are split by what they show; a text's leading quote mark is not part of it.
            let text = if r[0].starts_with('=') || self.day_in(sheet, area.row + i as u32, area.column).is_some() { self.shown(sheet, area.row + i as u32, area.column) } else { r[0].strip_prefix('\'').unwrap_or(&r[0]).to_string() };
            if text.is_empty() || (header && i == 0) { Vec::new() } else { by.split(&text) }
        }).collect();
        let parts = rows.iter().map(Vec::len).max().unwrap_or(0);
        if parts > MAX_PARTS {
            bail!("this makes {parts} columns; at most {MAX_PARTS} fit");
        }
        if area.column + parts as u32 > MAX_COLUMNS {
            bail!("this makes {parts} columns; the sheet has {} from here on", MAX_COLUMNS - area.column.min(MAX_COLUMNS));
        }
        Ok((rows, parts))
    }

    /// What a split into `rows` writes: the rows whose first cell loses its date format before that,
    /// and the values. `boxes`: where the checkboxes are, which take TRUE and FALSE in any format.
    fn split_inputs(&self, sheet: u32, area: &CellArea, rows: &[Vec<String>], parts: usize, boxes: &[CellArea]) -> Result<(Vec<u32>, Vec<SheetInput>)> {
        let (mut plain, mut inputs) = (Vec::new(), Vec::new());
        for (r, row) in rows.iter().zip(area.row..).filter(|(r, _)| !r.is_empty()) {
            let is_day = self.day_in(sheet, row, area.column).is_some();
            // A date that is not split stays what it is.
            let whole = r.len() == 1 && is_day && !self.typed_in(sheet, row, area.column).starts_with('=');
            // What a date was split into: a part that is its day stays that day, and a part that
            // is no date, such as the `4` of `4 Jan 2027`, does not show as one of 1900.
            let mut date = None;
            if r.len() > 1 && is_day {
                let code = self.number_format(sheet, row, area.column)?;
                if crate::sheets::times::date_in(&r[0], &code).is_none_or(|n| n < 1.0) {
                    plain.push(row);
                }
                let day = self.held(sheet, row, area.column)?.number().and_then(|n| ironcalc::base::formatter::dates::from_excel_date(n as i64).ok());
                date = day.map(|day| (code, day.format("%Y-%m-%d").to_string()));
            }
            for j in usize::from(whole)..parts {
                let column = area.column + j as u32;
                let v = r.get(j).cloned().unwrap_or_default();
                let v = match &date {
                    Some((code, day)) if !v.contains(':') && crate::sheets::times::date_in(&v, code).is_some() && self.number_format(sheet, row, column)? != TEXT_FORMAT => day.clone(),
                    _ => v,
                };
                // A part is a value, never a formula, and one with zeros at its start is a code.
                let marked = v.starts_with(['=', '\'']) || leading_zeros(&v);
                let boxed = is_truth_value(&v) && boxes.iter().any(|a| crate::sheetrules::inside(a, row, column));
                let input = SheetInput { row, column, value: if marked { format!("'{v}") } else { v }, base: None };
                // In a cell with the format Text it stays text, as if it was typed there.
                inputs.push(if marked || boxed { input } else { self.kept_as_text(sheet, &[input]).into_owned().remove(0) });
            }
        }
        Ok((plain, inputs))
    }

    /// The first rows that a split makes, as their cells will show them.
    fn split_shown(&self, sheet: u32, area: &CellArea, mut rows: Vec<Vec<String>>, parts: usize, boxes: &[CellArea]) -> Result<Vec<Vec<String>>> {
        let seen: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| !r.is_empty()).map(|(i, _)| i).take(SAMPLE as usize).collect();
        rows.truncate(seen.last().map_or(0, |i| i + 1));
        let (plain, inputs) = self.split_inputs(sheet, area, &rows, parts, boxes)?;
        // They are entered in a sheet of their own, in cells of the same formats.
        let mut trial = Sheets::from_bytes(None)?;
        let index = trial.create("Sheet1")?.index;
        let mut at = Vec::new();
        let (mut formats, mut cells) = (Vec::new(), Vec::new());
        for mut i in inputs {
            let (n, j) = ((i.row - area.row) as usize, i.column - area.column);
            if j > 0 || !plain.contains(&i.row) {
                formats.push((n as u32, j, self.number_format(sheet, i.row, i.column)?));
            }
            at.push((n, j));
            (i.row, i.column) = (n as u32, j);
            cells.push((i, false));
        }
        trial.follow_dates(index, formats)?;
        trial.set_values(index, &cells)?;
        for (n, j) in at {
            if let Some(part) = rows[n].get_mut(j as usize) {
                *part = trial.shown(index, n as u32, j);
            }
        }
        Ok(rows.into_iter().filter(|r| !r.is_empty()).collect())
    }

    /// Filled cells the parts after the first would replace.
    fn in_the_way(&self, sheet: u32, area: &CellArea, rows: &[Vec<String>], parts: usize) -> Result<u32> {
        if parts < 2 || area.column + 1 >= MAX_COLUMNS {
            return Ok(0);
        }
        let beside = CellArea { column: area.column + 1, columns: parts as u32 - 1, rows: rows.len().max(1) as u32, ..*area };
        Ok(self.rows_of(sheet, &beside)?.iter().flatten().filter(|v| !v.is_empty()).count() as u32)
    }
}

/// Whether a part is a number with zeros before it, which the number would lose: `014`.
fn leading_zeros(part: &str) -> bool {
    part.strip_prefix('0').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) && part.parse::<f64>().is_ok()
}

/// Each record of `table` with its place among the ones like it (`_rf_n`, from 1) and the first
/// of those (`_rf_first`).
fn ranked(table: &str, columns: &[String]) -> String {
    let keys = columns.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ");
    format!("SELECT _rf_id, row_number() OVER w AS _rf_n, first_value(_rf_id) OVER w AS _rf_first FROM main.{} WINDOW w AS (PARTITION BY {keys} ORDER BY _rf_ord, _rf_id)", ident(table))
}

/// The records of `table` that repeat an earlier one, as a condition on them.
fn repeated_records(conn: &duckdb::Connection, table: &str, columns: &[String], stored: &[String]) -> Result<(String, RepeatCount)> {
    if columns.is_empty() || columns.iter().any(|c| !stored.contains(c)) {
        bail!("choose stored columns of the table that make two records the same");
    }
    let ranked = ranked(table, columns);
    let (rows, repeated) = conn.query_row(&format!("SELECT count(*), count(*) FILTER (WHERE _rf_n > 1) FROM ({ranked})"), [], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))?;
    Ok((format!("_rf_id IN (SELECT _rf_id FROM ({ranked}) WHERE _rf_n > 1)"), RepeatCount { rows, repeated, pairs: Vec::new() }))
}

fn stored_columns(columns: Vec<crate::Column>) -> Vec<String> {
    columns.into_iter().filter(|c| c.formula.is_none()).map(|c| c.name).collect()
}

impl Reader {
    pub fn count_repeats(&self, place: &Repeats) -> Result<RepeatCount> {
        match place {
            Repeats::Table { table, columns } => {
                let (_, mut count) = repeated_records(&self.conn, table, columns, &stored_columns(self.db().columns(table)?))?;
                if count.repeated == 0 {
                    return Ok(count);
                }
                let shown = columns.iter().map(|c| format!("coalesce(CAST(t.{} AS VARCHAR), '')", ident(c))).collect::<Vec<_>>().join(", ");
                let sql = format!("SELECT r._rf_id, r._rf_first, CAST(to_json([{shown}]) AS VARCHAR) FROM ({}) r JOIN main.{} t ON t._rf_id = r._rf_id
                    WHERE r._rf_n > 1 ORDER BY t._rf_ord, t._rf_id LIMIT {PAIRS}", ranked(table, columns), ident(table));
                let found = self.conn.prepare(&sql)?.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?.collect::<Result<Vec<_>, _>>()?;
                let records: Vec<i64> = found.iter().flat_map(|(removed, kept, _)| [*removed, *kept]).collect();
                let rows = self.view_places(table, &records)?;
                let row = |i: usize| rows.get(i).copied().flatten().map(|r| r as u32);
                for (i, (_, _, values)) in found.iter().enumerate() {
                    count.pairs.push(RepeatPair { removed: row(2 * i), kept: row(2 * i + 1), values: serde_json::from_str(values)? });
                }
                Ok(count)
            }
            Repeats::Cells { sheet, area, columns, header } => {
                let s = self.sheets();
                let (rows, repeated) = s.repeats(*sheet, area, columns, *header)?;
                let filled = rows.iter().skip(usize::from(*header)).filter(|r| r.iter().any(|v| !v.is_empty())).count();
                let pairs = repeated.iter().enumerate().filter_map(|(i, first)| Some((area.row + i as u32, area.row + (*first)? as u32))).take(PAIRS)
                    .map(|(removed, kept)| RepeatPair { removed: Some(removed), kept: Some(kept), values: columns.iter().map(|c| s.shown(*sheet, removed, area.column + c)).collect() }).collect();
                Ok(RepeatCount { rows: filled as u64, repeated: repeated.iter().flatten().count() as u64, pairs })
            }
        }
    }

    pub fn preview_split(&self, place: &SplitPlace, by: &SplitBy) -> Result<SplitPreview> {
        by.check()?;
        match place {
            SplitPlace::Cells { sheet, area, header } => {
                let boxes = self.checkbox_areas(*sheet)?;
                let s = self.sheets();
                let (rows, parts) = s.split_area(*sheet, area, by, *header)?;
                let name = if *header { s.shown(*sheet, area.row, area.column) } else { String::new() };
                let names = if name.is_empty() { Vec::new() } else { (1..=parts).map(|i| if i == 1 { name.clone() } else { format!("{name} {i}") }).collect() };
                Ok(SplitPreview { parts: parts as u32, replaces: s.in_the_way(*sheet, area, &rows, parts)?, rows: s.split_shown(*sheet, area, rows, parts, &boxes)?, names })
            }
            SplitPlace::Table { table, column } => {
                if !stored_columns(self.db().columns(table)?).contains(column) {
                    bail!("split a column that holds values, not a calculated one");
                }
                let parts = table_parts(&self.conn, table, column, by)?;
                let c = format!("CAST({} AS VARCHAR)", ident(column));
                let mut stmt = self.conn.prepare(&format!("SELECT {c} FROM main.{} WHERE {c} <> '' ORDER BY _rf_ord LIMIT {SAMPLE}", ident(table)))?;
                let texts = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
                let mut taken: HashSet<String> = self.db().columns(table)?.into_iter().map(|c| c.name.to_lowercase()).collect();
                let names = (1..=parts).map(|i| {
                    let mut name = format!("{column} {i}");
                    while !taken.insert(name.to_lowercase()) {
                        name.push('_');
                    }
                    name
                }).collect();
                Ok(SplitPreview { parts: parts as u32, rows: texts.iter().map(|t| by.split(t)).collect(), replaces: 0, names })
            }
        }
    }
}

fn table_parts(conn: &duckdb::Connection, table: &str, column: &str, by: &SplitBy) -> Result<usize> {
    let c = format!("CAST({} AS VARCHAR)", ident(column));
    let parts = match by {
        SplitBy::Widths { at } => at.len() + 1,
        SplitBy::Delimiter { text, merge } => {
            let list = format!("string_split({c}, {})", lit(text));
            let list = if *merge { format!("list_filter({list}, lambda x: trim(x) <> '')") } else { list };
            conn.query_row(&format!("SELECT coalesce(max(len({list})), 0) FROM main.{}", ident(table)), [], |r| r.get::<_, i64>(0))? as usize
        }
    };
    if parts > MAX_PARTS {
        bail!("this makes {parts} columns; at most {MAX_PARTS} fit");
    }
    Ok(parts)
}

impl Workbook {
    /// Remove the rows that repeat an earlier one; the first of each stays.
    pub fn remove_repeats(&mut self, place: &Repeats) -> Result<RepeatCount> {
        let count = self.reader()?.count_repeats(place)?;
        if count.repeated == 0 {
            return Ok(count);
        }
        match place {
            Repeats::Cells { sheet, area, columns, header } => {
                self.refuse_area_over_tables(*sheet, area.column, area.columns, "removing repeated rows")?;
                self.mutating("remove_repeats", None, |wb| wb.with_sheets(|s| s.remove_repeats(*sheet, area, columns, *header)))?;
            }
            Repeats::Table { table, columns } => self.mutating("remove_repeats", None, |wb| {
                let (cond, _) = repeated_records(&wb.conn, table, columns, &stored_columns(wb.columns(table)?))?;
                let capture = wb.undo_begin(table, &cond)?;
                wb.conn.execute(&format!("DELETE FROM main.{} WHERE {cond}", ident(table)), [])?;
                wb.undo_finish(table, capture, "false", Default::default())?;
                crate::storage::update_table(&wb.conn, table, None, Some(false))
            })?,
        }
        Ok(count)
    }

    /// Split a column. Cells: the parts go over the column and the ones right of it; `replace`
    /// allows writing over filled cells. Table: calculated columns beside it. `names` are what
    /// the columns are called, first to last; without them, what the preview says.
    pub fn split_column(&mut self, place: &SplitPlace, by: &SplitBy, replace: bool, names: Option<&[String]>) -> Result<SplitPreview> {
        let mut preview = self.reader()?.preview_split(place, by)?;
        if preview.parts < 2 {
            bail!("nothing to split: every text stays in one part");
        }
        if let Some(names) = names {
            if names.len() != preview.parts as usize {
                bail!("the split makes {} columns, and {} names were given", preview.parts, names.len());
            }
            if matches!(place, SplitPlace::Cells { header: false, .. }) {
                bail!("names go into the first row of the cells: say that it is a header");
            }
            preview.names = names.iter().map(|n| n.trim().to_string()).collect();
        }
        match place {
            SplitPlace::Cells { sheet, area, header } => {
                if preview.replaces > 0 && !replace {
                    bail!("the split writes over {} filled cells to the right; clear them or allow it", preview.replaces);
                }
                self.refuse_area_over_tables(*sheet, area.column, preview.parts, "splitting cells")?;
                // The parts of what a formula gave are plain values.
                let worked_out = self.sheets().holds_formula(*sheet, area)?;
                let label = if worked_out { self.label_of_values(*sheet, area, crate::labelcarry::Taken::Derived)? } else { None };
                let boxes = self.checkbox_areas(*sheet)?;
                self.mutating("split_column", None, |wb| { wb.with_sheets(|s| {
                    let (mut rows, parts) = s.split_area(*sheet, area, by, *header)?;
                    if let (true, Some(first)) = (*header && !preview.names.is_empty(), rows.first_mut()) {
                        first.clone_from(&preview.names);
                    }
                    let (plain, inputs) = s.split_inputs(*sheet, area, &rows, parts, &boxes)?;
                    let groups = s.undo_groups.len();
                    for row in plain {
                        let general = crate::StylePatch { num_fmt: Some("general".into()), ..Default::default() };
                        s.set_style(*sheet, CellArea { row, column: area.column, rows: 1, columns: 1 }, &general)?;
                    }
                    s.set_values(*sheet, &inputs.into_iter().map(|i| (i, false)).collect::<Vec<_>>())?;
                    s.merge_groups_since(groups);
                    s.carry_values(*sheet, *area, CellArea { columns: parts as u32, ..*area }, Along::Columns)
                })?;
                wb.carry_label(label, *sheet, &CellArea { columns: preview.parts, ..*area }, "split from worked-out cells") })?;
            }
            SplitPlace::Table { table, column } => {
                self.mutating("split_column", None, |wb| {
                    for (i, name) in preview.names.iter().enumerate() {
                        wb.add_formula_column_as(table, name, &by.sql(column, i + 1), FormulaLanguage::Sql)?;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_split_by_mark_or_place() {
        let by = |merge| SplitBy::Delimiter { text: ",".into(), merge };
        assert_eq!(by(false).split("a, b,,c"), ["a", "b", "", "c"]);
        assert_eq!(by(true).split("a, b,,c"), ["a", "b", "c"]);
        assert_eq!(SplitBy::Widths { at: vec![2, 4] }.split("éàbcdef"), ["éà", "bc", "def"]);
        assert_eq!(SplitBy::Widths { at: vec![2, 4] }.split("a"), ["a", "", ""]);
        assert!(SplitBy::Widths { at: vec![4, 2] }.check().is_err());
    }
}
