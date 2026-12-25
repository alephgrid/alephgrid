//! The Excel round trip (docs/SPREADSHEET_FEATURES.md, "Excel round trip").
//!
//! Export: the workbook's sheets go to `.xlsx` with their formulas and formats where the
//! sheet engine can write them (`Sheets::export_xlsx`). With tables included, each table
//! becomes a sheet of its own: a header row of column names, then its rows in the grid's order,
//! up to [`TABLE_CELLS`] cells per table and [`TOTAL_CELLS`] in all (the export says when a table
//! was cut; the file itself has it in the hidden sheet only). Dates and dates with times are written as dates; what a cell cannot say (days before
//! March 1900, a time zone, a time of day alone) is told in the notes.
//! A calculated column written as a spreadsheet formula that reads only its own row
//! (`=[@price] * [@qty]`) is written as a live Excel formula on every row (`=C2*D2`); other
//! calculated columns (SQL, lookups, whole-column references) are written as their values,
//! and the notes say so. A hidden sheet `_alephgrid` records which sheets were tables, how many
//! rows each holds and kept, and each calculated column's formula.
//!
//! Import: sheets keep their formulas (the sheet engine reads them). When the file carries an
//! `_alephgrid` sheet, each sheet that was a table becomes a table again (named after it, or
//! the next free name), its calculated columns get their formulas back, and the sheet and the
//! record are removed. What does not round-trip is said in plain words before the export: see
//! `exportnotes.rs`.

use std::collections::HashMap;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::model::{Column, Kind};
use crate::storage::{ID, ORD};
use crate::workbook::{Reader, Workbook};

/// Cells one table's sheet holds at most (its header included). This crate's own tests cut
/// smaller tables, so that they do not write a large file.
pub const TABLE_CELLS: u64 = if cfg!(test) { 20_000 } else { 500_000 };
/// Cells all table sheets hold at most.
pub const TOTAL_CELLS: u64 = 1_500_000;
/// The hidden sheet that records which sheets were tables.
pub const RECORD_SHEET: &str = "_alephgrid";

/// How the note of a calculated column written as values ends.
pub(crate) const FORMULA_BACK: &str = "; importing the file here gives the formula back";

/// One table as the record sheet keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableRecord {
    pub table: String,
    pub sheet: String,
    pub rows: u64,
    pub kept: u64,
    /// Calculated columns: (name, formula, `sheet` or `sql`).
    pub formulas: Vec<(String, String, String)>,
    /// How it looks: formats, colour rules, totals (`xlsxtables.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<crate::Presentation>,
    /// Its columns, for the rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    /// Its columns of dates, which the file holds as numbers: only for writing the rules.
    #[serde(skip)]
    pub dates: Vec<String>,
    /// Whether a row of totals stands under its records.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub totals: bool,
}

/// What an export of the sheets wrote.
#[derive(Debug, Clone, Default)]
pub struct SheetsExport {
    /// What was cut, left out or written as values.
    pub notes: Vec<String>,
    /// The tables that have a sheet in the file.
    pub tables: Vec<ExportedTable>,
}

/// A table in an exported file: how much of it is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExportedTable {
    pub table: String,
    /// Its sheet in the file.
    pub sheet: String,
    /// Rows the table has.
    pub rows: u64,
    /// Rows the file has: the first ones, in the table's order.
    pub written: u64,
}

impl ExportedTable {
    /// Rows the file does not have.
    pub fn left_out(&self) -> u64 {
        self.rows.saturating_sub(self.written)
    }
}

impl From<TableRecord> for ExportedTable {
    fn from(r: TableRecord) -> ExportedTable {
        ExportedTable { table: r.table, sheet: r.sheet, rows: r.rows, written: r.kept }
    }
}

/// What a file says about a table it holds only in part.
fn cut_warning(r: &TableRecord) -> Option<String> {
    let lost = r.rows.checked_sub(r.kept).filter(|n| *n > 0)?;
    Some(format!(
        "This file holds {} of the {} of table {:?}: the export left out the other {}.",
        crate::words::grouped(r.kept),
        crate::words::counted(r.rows, "row"),
        r.table,
        crate::words::grouped(lost)
    ))
}

/// A sheet name Excel accepts (at most 31 characters, none of `[]:*?/\`), unique in `taken`.
pub(crate) fn sheet_name(table: &str, taken: &mut Vec<String>) -> String {
    let base: String = table.chars().map(|c| if "[]:*?/\\".contains(c) { '_' } else { c }).collect::<String>().trim_matches('\'').chars().take(31).collect();
    let base = if base.trim().is_empty() || base.eq_ignore_ascii_case(RECORD_SHEET) { "Table".to_string() } else { base };
    let mut name = base.clone();
    let mut n = 2;
    while taken.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
        let suffix = format!(" ({n})");
        name = format!("{}{suffix}", base.chars().take(31 - suffix.chars().count()).collect::<String>());
        n += 1;
    }
    taken.push(name.clone());
    name
}

fn is_date(c: &Column) -> bool {
    matches!(c.kind, Kind::Date | Kind::Datetime)
}

/// The number a cell holds for a date or a date and time as the engine writes it
/// (`2026-12-25 10:11:12.5`, and `+00` after it for a time in UTC): days since the end of 1899.
/// None for what a cell cannot say: a day before March 1900 (the two programs that began this
/// calendar count those differently), after 9999, or finer than a millionth of a second.
pub(crate) fn serial_of(text: &str) -> Option<f64> {
    let t = text.strip_suffix("+00").unwrap_or(text);
    if t.split_once('.').is_some_and(|(_, part)| part.len() > 6) {
        return None;
    }
    crate::ods::date_number(&t.replacen(' ', "T", 1)).filter(|n| (61.0..2_958_466.0).contains(n))
}

impl Reader {
    /// The sheet of a file that holds a table's rows, whether it must be added, and what to say when
    /// it does not have the table's name. `taken` are the sheets of the file so far.
    ///
    /// It is the table's own sheet when nothing else is on it; otherwise a sheet named after the
    /// table, or `orders (table)` when a sheet has that name already.
    pub(crate) fn table_sheet(&self, table: &str, taken: &mut Vec<String>) -> Result<(String, bool, Option<String>)> {
        let home = self.sheet_table(table)?.and_then(|t| self.sheets().info(t.sheet).ok()).filter(|s| taken.contains(&s.name));
        if let Some(sheet) = home.as_ref().filter(|s| s.rows == 0) {
            return Ok((sheet.name.clone(), false, None));
        }
        let other = taken.iter().find(|t| t.eq_ignore_ascii_case(table)).cloned();
        let name = match other {
            Some(_) => sheet_name(&format!("{} (table)", table.chars().take(23).collect::<String>()), taken),
            None => sheet_name(table, taken),
        };
        let note = match (home, other) {
            (Some(home), _) => Some(format!("table {table}: its rows are in sheet {name:?}, because sheet {:?} holds the cells beside it", home.name)),
            (None, Some(other)) => Some(format!("table {table}: its rows are in sheet {name:?}, because there is another sheet {other:?}")),
            (None, None) => None,
        };
        Ok((name, true, note))
    }

    /// What a file will change in the dates and times of a table, said before it is written.
    pub(crate) fn date_notes(&self, table: &str) -> Result<Vec<String>> {
        let db = self.db();
        let mut notes = Vec::new();
        for c in db.columns(table)? {
            if is_date(&c) {
                let v = crate::sql::ident(&c.name);
                let sql = format!("SELECT coalesce(min({v}) < '1900-03-01' OR max({v}) >= '10000-01-01', false) FROM ({})", db.base_select(table)?);
                if self.connection().query_row(&sql, [], |r| r.get::<_, bool>(0))? {
                    notes.push(format!("table {table}: dates of {:?} before March 1900 or after 9999 are written as text", c.name));
                }
            }
            notes.extend(time_note(table, &c));
        }
        Ok(notes)
    }
}

/// What a cell cannot say about a column of times.
fn time_note(table: &str, c: &Column) -> Option<String> {
    if c.sql_type.to_ascii_uppercase().contains("TIMESTAMP WITH TIME ZONE") {
        return Some(format!("table {table}: the times of {:?} are in UTC: a cell has no time zone", c.name));
    }
    (c.kind == Kind::Time).then(|| format!("table {table}: the times of day of {:?} are written as text", c.name))
}

/// `=[@price] * [@qty]` as an Excel formula on row `row` (1-based), when it reads only its own
/// row: each reference becomes the cell of that column. None when it reads anything else.
pub fn row_formula(formula: &str, columns: &HashMap<String, u32>, row: u32) -> Option<String> {
    let refs = crate::table_formula::references(formula).ok()?;
    let chars: Vec<char> = formula.chars().collect();
    let mut edits = Vec::new();
    for r in refs {
        match r {
            crate::table_formula::Reference::Own { column, span } => {
                let c = *columns.get(&column.to_lowercase())?;
                edits.push((span.start, span.end, format!("{}{row}", crate::sheets::column_name(c))));
            }
            _ => return None,
        }
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = chars;
    for (start, end, text) in edits {
        if start > end || end > out.len() {
            return None;
        }
        out.splice(start..end, text.chars());
    }
    let s: String = out.into_iter().collect();
    Some(if s.starts_with('=') { s } else { format!("={s}") })
}

impl Reader {
    /// Export the sheets (cells calling `functions` as values, when given) and, with `tables`,
    /// every table as a sheet, to `path`. Returns the notes: what was cut or written as values.
    pub fn export_xlsx_round_trip(&self, path: &std::path::Path, functions: &[String], tables: bool) -> Result<Vec<String>> {
        Ok(self.export_xlsx_report(path, functions, tables)?.notes)
    }

    /// [`Reader::export_xlsx_round_trip`], saying also how much of each table the file holds.
    pub fn export_xlsx_report(&self, path: &std::path::Path, functions: &[String], tables: bool) -> Result<SheetsExport> {
        let (mut notes, records) = self.export_xlsx_cells(path, functions, tables)?;
        if !records.is_empty() {
            let hidden = format!("a hidden sheet, {RECORD_SHEET}, keeps what that needs");
            notes.push(if records.len() == 1 {
                format!("1 table is a sheet of its own; importing this file here makes it a table again ({hidden})")
            } else {
                format!("{} are sheets of their own; importing this file here makes them tables again ({hidden})", crate::words::counted(records.len() as u64, "table"))
            });
        }
        notes.extend(self.write_xlsx_parts(path, &records)?);
        Ok(SheetsExport { notes, tables: records.into_iter().map(ExportedTable::from).collect() })
    }

    /// The cells of the export; returns the notes and which tables have a sheet.
    pub(crate) fn export_xlsx_cells(&self, path: &std::path::Path, functions: &[String], tables: bool) -> Result<(Vec<String>, Vec<TableRecord>)> {
        // A pivot is written as its values, so nothing in the file could answer this function.
        let mut functions = functions.to_vec();
        if crate::sheetpivots::any_pivots(self.connection())? {
            functions.push("GETPIVOTDATA".into());
        }
        let functions = functions.as_slice();
        let mut notes = if functions.is_empty() { self.sheets().export_xlsx(path)? } else { self.sheets().export_xlsx_cached(path, functions)? };
        if !tables {
            return Ok((notes, Vec::new()));
        }
        let bytes = std::fs::read(path)?;
        let wb = ironcalc::import::load_from_xlsx_bytes(&bytes, "export", "en", crate::clock::zone()).map_err(|e| anyhow!("could not read the exported sheets back: {e}"))?;
        drop(bytes);
        let mut model = ironcalc::base::Model::from_workbook(wb, "en").map_err(|e| anyhow!(e))?;
        model.set_calculation(self.sheets().calculation);
        let mut taken: Vec<String> = model.get_worksheets_properties().iter().map(|p| p.name.clone()).collect();
        let db = self.db();
        let mut records = Vec::new();
        let listed = db.list_tables()?;
        let fits = crate::exportnotes::rows_that_fit(&listed.iter().map(|t| (t.column_count.max(1) as u64, t.row_count)).collect::<Vec<_>>());
        for (info, kept) in listed.into_iter().zip(fits) {
            let cols = db.columns(&info.name)?;
            let formulas: HashMap<String, String> = db.formulas(&info.name)?.into_iter().map(|(n, f)| (n.to_lowercase(), f)).collect();
            let sheet_lang = db.sheet_formulas(&info.name)?;
            let (name, new, note) = self.table_sheet(&info.name, &mut taken)?;
            notes.extend(note);
            if new {
                model.add_sheet(&name).map_err(|e| anyhow!(e))?;
            }
            let index = model.get_worksheets_properties().iter().position(|p| p.name == name).ok_or_else(|| anyhow!("the sheet {name:?} vanished"))? as u32;
            let positions: HashMap<String, u32> = cols.iter().enumerate().map(|(i, c)| (c.name.to_lowercase(), i as u32)).collect();
            let mut record = TableRecord { table: info.name.clone(), sheet: name.clone(), rows: info.row_count, kept, formulas: Vec::new(), look: None, columns: cols.iter().map(|c| c.name.clone()).collect(), dates: cols.iter().filter(|c| is_date(c)).map(|c| c.name.clone()).collect(), totals: false };
            let look = crate::analysis::presentation(&db, &info.name)?;
            let plain = model.get_style_for_cell(index, 1, 1).map_err(|e| anyhow!(e))?;
            let block = if kept > 0 {
                let select = format!("SELECT * EXCLUDE ({ID}, {ORD}) FROM ({}) ORDER BY {ORD} LIMIT {kept}", db.base_select(&info.name)?);
                Some(db.run_select(&select, kept as usize)?)
            } else {
                None
            };
            let places: Vec<Option<usize>> = cols.iter().map(|c| block.as_ref()?.columns.iter().position(|b| b.name.eq_ignore_ascii_case(&c.name))).collect();
            // Cells written into a column take its style. The names above are plain.
            for (i, c) in cols.iter().enumerate() {
                let col = i as i32 + 1;
                model.update_cell_with_text(index, 1, col, &c.name).map_err(|e| anyhow!(e))?;
                let mut style = crate::xlsxtables::style_of(&look, &c.name, i == 0, &plain).unwrap_or_else(|| plain.clone());
                if is_date(c) {
                    let texts = || block.iter().flat_map(|b| &b.rows).filter_map(|r| r.get(places[i]?)?.as_str());
                    let parts = texts().any(|t| t.contains('.'));
                    if style.num_fmt == plain.num_fmt {
                        style.num_fmt = match (c.kind, parts) { (Kind::Date, _) => "yyyy-mm-dd", (_, false) => "yyyy-mm-dd hh:mm:ss", _ => "yyyy-mm-dd hh:mm:ss.000" }.into();
                    }
                    // A date that does not fit in its column is shown as ####.
                    let wide = match (c.kind, parts) { (Kind::Date, _) => 90.0, (_, false) => 150.0, _ => 180.0 };
                    if model.get_column_width(index, col).map_err(|e| anyhow!(e))? < wide { model.set_column_width(index, col, wide).map_err(|e| anyhow!(e))?; }
                    let odd = texts().filter(|t| serial_of(t).is_none()).count() as u64;
                    if odd > 0 {
                        notes.push(format!("table {}: {} of {:?} {} written as text: a cell holds dates from March 1900 to the end of 9999, to a millionth of a second", info.name, crate::words::counted(odd, "value"), c.name, crate::words::either(odd, "is", "are")));
                    }
                }
                notes.extend(time_note(&info.name, c));
                if style != plain { model.set_column_style(index, col, &style).map_err(|e| anyhow!(e))?; }
            }
            let mut as_values = Vec::new();
            for c in &cols {
                if let Some(f) = formulas.get(&c.name.to_lowercase()) {
                    let lang = if sheet_lang.contains(&c.name) { "sheet" } else { "sql" };
                    record.formulas.push((c.name.clone(), f.clone(), lang.to_string()));
                    if lang == "sql" || row_formula(f, &positions, 2).is_none() {
                        as_values.push(c.name.clone());
                    }
                }
            }
            if let Some(block) = block {
                for (r, row) in block.rows.iter().enumerate() {
                    let excel_row = r as u32 + 2;
                    for (i, c) in cols.iter().enumerate() {
                        let col = i as i32 + 1;
                        let key = c.name.to_lowercase();
                        if let (Some(f), true) = (formulas.get(&key), sheet_lang.contains(&c.name) && !as_values.contains(&c.name)) {
                            if let Some(x) = row_formula(f, &positions, excel_row) {
                                model.update_cell_with_formula(index, excel_row as i32, col, x).map_err(|e| anyhow!(e))?;
                                continue;
                            }
                        }
                        let Some(at) = places[i] else { continue };
                        match row.get(at).unwrap_or(&Value::Null) {
                            Value::Null => {}
                            Value::Bool(b) => model.update_cell_with_bool(index, excel_row as i32, col, *b).map_err(|e| anyhow!(e))?,
                            Value::Number(n) => model.update_cell_with_number(index, excel_row as i32, col, n.as_f64().unwrap_or(0.0)).map_err(|e| anyhow!(e))?,
                            Value::String(s) => match if is_date(c) { serial_of(s) } else if c.kind.is_numeric() { s.parse().ok() } else { None } {
                                Some(n) => model.update_cell_with_number(index, excel_row as i32, col, n).map_err(|e| anyhow!(e))?,
                                _ => model.update_cell_with_text(index, excel_row as i32, col, s).map_err(|e| anyhow!(e))?,
                            },
                            other => model.update_cell_with_text(index, excel_row as i32, col, &other.to_string()).map_err(|e| anyhow!(e))?,
                        }
                    }
                }
            }
            let totals: Vec<(usize, crate::tablelook::TotalKind)> = cols.iter().enumerate().filter_map(|(i, c)| Some((i, *look.totals.get(&c.name)?))).collect();
            if !totals.is_empty() && kept > 0 {
                if kept == info.row_count {
                    let row = kept as i32 + 2;
                    for (i, kind) in &totals {
                        model.update_cell_with_formula(index, row, *i as i32 + 1, crate::xlsxtables::total_formula(*kind, *i as u32, kept + 1)).map_err(|e| anyhow!(e))?;
                    }
                    if totals.iter().all(|(i, _)| *i != 0) { model.update_cell_with_text(index, row, 1, "Total").map_err(|e| anyhow!(e))?; }
                    for i in 0..cols.len() as i32 {
                        let mut style = model.get_style_for_cell(index, row, i + 1).map_err(|e| anyhow!(e))?;
                        style.font.b = true;
                        model.set_cell_style(index, row, i + 1, &style).map_err(|e| anyhow!(e))?;
                    }
                    record.totals = true;
                } else {
                    notes.push(format!("table {}: its row of totals is not in the file, which does not hold every row", info.name));
                }
            }
            let lost = crate::xlsxtables::left_out(&look, &record.columns);
            if lost > 0 {
                notes.push(format!(
                    "table {}: {} more than {} own row and {} only when the file is imported here",
                    info.name,
                    if lost == 1 { "1 color rule reads".to_string() } else { format!("{} read", crate::words::counted(lost as u64, "color rule")) },
                    crate::words::either(lost as u64, "its", "their"),
                    crate::words::either(lost as u64, "shows", "show")
                ));
            }
            if serde_json::to_value(&look)? != serde_json::to_value(crate::Presentation::default())? { record.look = Some(look); }
            if kept < info.row_count {
                notes.push(format!(
                    "table {}: {} of its {} rows are in sheet {name:?} (an export holds at most {} cells per table and {} in all)",
                    info.name,
                    crate::words::grouped(kept),
                    crate::words::grouped(info.row_count),
                    crate::words::grouped(TABLE_CELLS),
                    crate::words::grouped(TOTAL_CELLS)
                ));
            }
            for c in &as_values {
                notes.push(format!("table {}: the calculated column {c:?} is exported as values (its formula reads more than its own row, or is SQL){FORMULA_BACK}", info.name));
            }
            records.push(record);
        }
        if records.is_empty() {
            return Ok((notes, records));
        }
        // The record: which sheets were tables, kept hidden.
        model.add_sheet(RECORD_SHEET).map_err(|e| anyhow!(e))?;
        let rec = model.get_worksheets_properties().iter().position(|p| p.name == RECORD_SHEET).ok_or_else(|| anyhow!("the record sheet vanished"))? as u32;
        model.update_cell_with_text(rec, 1, 1, "alephgrid tables v1").map_err(|e| anyhow!(e))?;
        for (i, r) in records.iter().enumerate() {
            model.update_cell_with_text(rec, i as i32 + 2, 1, &serde_json::to_string(r)?).map_err(|e| anyhow!(e))?;
        }
        model.set_sheet_state(rec, ironcalc::base::types::SheetState::Hidden).map_err(|e| anyhow!(e))?;
        model.evaluate();
        let file = std::fs::File::create(path)?;
        ironcalc::export::save_xlsx_to_writer(&model, file).map_err(|e| anyhow!("could not write xlsx: {e}"))?;
        Ok((notes, records))
    }
}

/// What a file of sheets says about tables it holds only in part, by its record sheet.
pub(crate) fn cut_tables(sheets: &crate::sheets::Sheets) -> Vec<String> {
    let Ok(m) = sheets.model() else { return Vec::new() };
    let Some(at) = m.get_worksheets_properties().iter().position(|p| p.name == RECORD_SHEET) else { return Vec::new() };
    let texts: Vec<String> = (1..).map(|row| m.get_cell_content(at as u32, row, 1).unwrap_or_default()).take_while(|t| !t.is_empty()).collect();
    records_of(&texts).iter().filter_map(cut_warning).collect()
}

/// The table records of an imported file's `_alephgrid` sheet (by its cell texts), if any.
pub fn records_of(texts: &[String]) -> Vec<TableRecord> {
    if texts.first().map(String::as_str) != Some("alephgrid tables v1") {
        return Vec::new();
    }
    texts.iter().skip(1).filter_map(|t| serde_json::from_str(t).ok()).collect()
}

impl Workbook {
    /// After an `.xlsx` import: sheets the record says were tables become tables again, with
    /// their formulas; the record sheet goes. Returns the notes, and the name each table had
    /// with the one it has now.
    #[allow(clippy::type_complexity)]
    pub fn restore_tables_from_xlsx(&mut self) -> Result<(Vec<String>, Vec<(String, String)>)> {
        // Taken in with the file's other sheets, the record is still hidden.
        if self.sheets().hidden_sheets().iter().any(|n| n == RECORD_SHEET) {
            self.with_sheets(|s| s.unhide_sheet(RECORD_SHEET))?;
        }
        let Some(rec) = self.sheets().list().into_iter().find(|s| s.name == RECORD_SHEET || s.name.starts_with(&format!("{RECORD_SHEET} "))) else { return Ok(Default::default()) };
        let texts: Vec<String> = {
            let s = self.sheets();
            let block = s.fetch(rec.index, 0, rec.rows.max(1), 1)?;
            block.rows.iter().map(|row| row.first().and_then(|c| c.as_ref()).map(|c| c.0.clone()).unwrap_or_default()).collect()
        };
        let records = records_of(&texts);
        let (mut notes, mut tables) = (Vec::new(), Vec::new());
        for r in &records {
            let Some(sheet) = self.sheets().list().into_iter().find(|s| s.name == r.sheet) else {
                notes.push(format!("sheet {:?} (table {}) is not in the file any more; nothing to restore", r.sheet, r.table));
                continue;
            };
            if r.totals { self.drop_totals_row(sheet.index)?; }
            let made = match self.sheet_to_table(sheet.index, &r.table) {
                Ok(t) => t,
                Err(e) => {
                    notes.push(format!("sheet {:?} stays a sheet: it could not become table {} ({e:#})", r.sheet, r.table));
                    continue;
                }
            };
            tables.push((r.table.clone(), made.name.clone()));
            // Calculated columns get their formulas back (the sheet held their values).
            for (name, formula, lang) in &r.formulas {
                let language = if lang == "sheet" { crate::model::FormulaLanguage::Sheet } else { crate::model::FormulaLanguage::Sql };
                if self.columns(&made.name)?.iter().any(|c| c.name == *name) {
                    let _ = self.drop_column(&made.name, name);
                }
                if let Err(e) = self.add_formula_column_as(&made.name, name, formula, language) {
                    notes.push(format!("table {}: the calculated column {name:?} came back as values ({e:#})", made.name));
                }
            }
            if let Err(e) = self.restore_look(&made.name, r) {
                notes.push(format!("table {}: its formats and color rules were not kept ({e:#})", made.name));
            }
            let idx = self.sheets().list().into_iter().find(|s| s.name == r.sheet).map(|s| s.index);
            if let Some(i) = idx {
                self.delete_sheet(i)?;
                // The new table's sheet takes the name the imported one had.
                if let Some(home) = self.sheet_table(&made.name)? {
                    self.with_sheets(|s| s.rename(home.sheet, &r.sheet))?;
                }
            }
            let cut = if r.kept < r.rows { format!(" (the export held {} of its {} rows)", crate::words::grouped(r.kept), crate::words::grouped(r.rows)) } else { String::new() };
            notes.push(format!("sheet {:?} is table {} again{cut}", r.sheet, made.name));
        }
        let record = self.sheets().list().into_iter().find(|s| s.name == rec.name).map(|s| s.index);
        if let Some(i) = record {
            self.delete_sheet(i)?;
        }
        Ok((notes, tables))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_row_formulas_become_cell_formulas() {
        let cols: HashMap<String, u32> = [("price".to_string(), 1), ("qty".to_string(), 2)].into_iter().collect();
        assert_eq!(row_formula("=[@price] * [@qty]", &cols, 7).as_deref(), Some("=B7 * C7"));
        assert_eq!(row_formula("=ROUND([@price], 2)", &cols, 2).as_deref(), Some("=ROUND(B2, 2)"));
        assert_eq!(row_formula("=SUM(Orders[price])", &cols, 2), None, "a whole column is not one row");
        assert_eq!(row_formula("=[@missing]", &cols, 2), None);
    }

    #[test]
    fn sheet_names_fit_excel() {
        let mut taken = vec!["Sheet1".to_string()];
        assert_eq!(sheet_name("orders", &mut taken), "orders");
        assert_eq!(sheet_name("orders", &mut taken), "orders (2)");
        assert_eq!(sheet_name("a/b:c", &mut taken), "a_b_c");
        assert!(sheet_name(&"x".repeat(40), &mut taken).chars().count() <= 31);
        assert_eq!(sheet_name(RECORD_SHEET, &mut taken), "Table");
    }

    #[test]
    fn dates_are_the_numbers_of_a_sheet() {
        for (text, n) in [("1900-03-01", 61.0), ("2026-12-25", 46_381.0), ("2026-12-25 12:00:00", 46_381.5), ("2026-12-25 06:00:00+00", 46_381.25), ("9999-12-31", 2_958_465.0)] {
            assert_eq!(serial_of(text), Some(n), "{text}");
        }
        for none in ["1900-02-28", "infinity", "10000-01-01", "2026-01-05 (BC)", "2026-01-05 10:00:00.1234567", "10:00:00", ""] {
            assert_eq!(serial_of(none), None, "{none}");
        }
    }

    #[test]
    fn records_need_their_header() {
        let r = TableRecord { table: "t".into(), sheet: "t".into(), rows: 3, kept: 3, formulas: vec![], look: None, columns: vec![], dates: vec![], totals: false };
        let texts = vec!["alephgrid tables v1".to_string(), serde_json::to_string(&r).unwrap()];
        assert_eq!(records_of(&texts).len(), 1);
        assert!(records_of(&texts[1..]).is_empty());
    }
}
