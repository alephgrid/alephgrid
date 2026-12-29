//! Spreadsheet editing on top of IronCalc: named ranges, formula problems and error
//! origins, fill down/right and formula-aware copy, move and paste special.
//!
//! Formula translation reuses IronCalc's parser and stringifier: a formula is parsed in
//! the context of its source cell and written out in the context of its target cell, so
//! relative references shift, absolute ones stay and references qualified with a sheet
//! keep that sheet. Every operation validates its whole area before the first change and
//! is one undo step.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::expressions::parser::stringify::to_localized_string;
use ironcalc::base::expressions::parser::{new_parser_english, Node};
use ironcalc::base::expressions::types::CellReferenceRC;
use ironcalc::base::types::{Cell, FormulaValue};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::series::{Series, SeriesCell};
use crate::sheetlabels::Along;
use super::links::{LINK_SHEET, SPILL_PREFIX};
use super::{SheetInput, Sheets, MAX_BULK_CELLS, MAX_COLUMNS, MAX_ROWS};

/// A named cell or range. `scope` is the sheet index of a sheet-level name, `null` for a
/// workbook-level name. Workbook functions (LAMBDAs) are listed separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct NamedRange {
    pub name: String,
    pub scope: Option<u32>,
    /// What the name refers to, e.g. `=Sheet1!$A$1:$B$4`.
    pub refers_to: String,
}

/// Where an error shown in a cell comes from.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct CellError {
    /// The error as displayed, e.g. `#DIV/0!`.
    pub code: String,
    /// The cell that produced it, e.g. `Sheet1!B3`; empty for a typed error value.
    pub origin: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct CellDetail {
    pub input: String,
    pub display: String,
    pub error: Option<CellError>,
}

/// A formula the parser rejects, with the character offset (in the text as typed,
/// including a leading `=`) where it stopped.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct FormulaProblem {
    pub message: String,
    pub position: u32,
}

/// What the parser says of a sign that stands where a value belongs, without its own word for the
/// sign: `Unexpected token: 'PRODUCT'` is the `/` of `=2*/3`.
fn in_words(message: String, body: &str, position: usize) -> String {
    if !message.starts_with("Unexpected token: '") {
        return message;
    }
    let rest: String = body.chars().skip(position).collect();
    let mut signs = rest.trim_start().chars();
    let Some(first) = signs.next() else { return message };
    let second = signs.next().filter(|c| matches!((first, c), ('<', '=' | '>') | ('>', '=')));
    format!("A value is missing before \"{first}{}\"", second.map(String::from).unwrap_or_default())
}

/// A rectangle of cells, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
pub struct CellArea {
    pub row: u32,
    pub column: u32,
    pub rows: u32,
    pub columns: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum FillDirection {
    Down,
    Right,
}

/// What a paste writes. `all`: values, formulas and formats; `formulas`: values and
/// formulas without formats; `values`: calculated values only; `formats`: formats only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum PasteMode {
    All,
    Formulas,
    Values,
    Formats,
}

/// A cell pasted from another app (F.04b): its value, whether it stays text however it
/// reads (`007`), and the formats to give it.
#[derive(Debug, Clone, Deserialize, Serialize, TS)]
pub struct PastedCell {
    pub value: String,
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub text: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub style: Option<super::StylePatch>,
    /// The cell's formula in the other spreadsheet, in R1C1 notation relative to the cell
    /// (`=R[0]C[-1]*2`), as their HTML clipboard data carries it. Pasted as a formula only
    /// when the paste takes formulas (`all`, `formulas`) and it parses here; else `value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub formula: Option<String>,
}

/// What a pasted cell writes.
enum Pasted {
    Formula(String),
    /// Its value as text.
    Text,
    /// The number that its value is in the format it has after the paste; that format, when neither
    /// the cell nor what is pasted has it yet.
    Number(f64, Option<String>),
    /// Its value as if it was typed.
    Typed,
}

/// Lines around one pasted cell, each a border style (`thin`, `medium`, `thick`, `double`,
/// `dotted`, `mediumdashed`) with a colour after it if it has one: `thin #FF0000`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, TS)]
pub struct PastedBorder {
    /// The cell, counted from the first pasted one.
    pub row: u32,
    pub column: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub top: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub right: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bottom: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub left: Option<String>,
}

/// What pasted cells bring besides their values and formats.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, TS)]
pub struct PasteShape {
    /// Merged areas, counted from the first pasted cell. Merges they meet are taken apart.
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<CellArea>>")]
    pub merged: Vec<CellArea>,
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<PastedBorder>>")]
    pub borders: Vec<PastedBorder>,
    /// Widths of the pasted columns in pixels; `null` leaves a column as it is.
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<Option<u32>>>")]
    pub widths: Vec<Option<u32>>,
}

/// A line of a pasted border.
fn border_item(line: &str) -> Result<ironcalc::base::types::BorderItem> {
    let (style, color) = line.split_once(' ').unwrap_or((line, "#000000"));
    if color.len() != 7 || !color.starts_with('#') || !color[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("a border's colour is written #RRGGBB");
    }
    serde_json::from_value(serde_json::json!({ "style": style, "color": color })).map_err(|_| anyhow!("unknown border {style:?}"))
}

/// One source cell, read before anything is written.
struct Source {
    input: Option<String>,
    is_text: bool,
    value: Option<String>,
    value_is_text: bool,
    /// The format of a date or time.
    date: Option<String>,
}

impl CellArea {
    fn cells(&self) -> u64 {
        self.rows as u64 * self.columns as u64
    }

    pub(crate) fn check(&self, what: &str) -> Result<()> {
        if self.rows == 0 || self.columns == 0 {
            bail!("the {what} area is empty");
        }
        if self.row as u64 + self.rows as u64 > MAX_ROWS as u64 || self.column as u64 + self.columns as u64 > MAX_COLUMNS as u64 {
            bail!("the {what} area extends outside the sheet ({MAX_ROWS} rows × {MAX_COLUMNS} columns)");
        }
        if self.cells() > MAX_BULK_CELLS as u64 {
            bail!(crate::limits::TooLarge(format!("too many cells in one edit (max {MAX_BULK_CELLS})")));
        }
        Ok(())
    }

}

fn is_lambda(formula: &str) -> bool {
    formula.trim().trim_start_matches('=').trim_start().to_ascii_uppercase().starts_with("LAMBDA(")
}

impl Sheets {
    // ------------------------------------------------------------ named ranges

    /// Named cells and ranges, sorted by name then scope. LAMBDA definitions (workbook
    /// functions) are not named ranges and are left out.
    pub fn names(&self) -> Vec<NamedRange> {
        let Some(m) = &self.model else { return vec![] };
        let mut out: Vec<NamedRange> = m
            .get_defined_name_list()
            .into_iter()
            .filter(|(_, _, f)| !is_lambda(f))
            .map(|(name, scope, f)| NamedRange { name, scope, refers_to: if f.starts_with('=') { f } else { format!("={f}") } })
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.scope.cmp(&b.scope)));
        out
    }

    fn check_name(&self, name: &str, scope: Option<u32>, refers_to: &str) -> Result<()> {
        if name.is_empty() {
            bail!("a name cannot be empty");
        }
        if let Some(s) = scope {
            self.check_index(s)?;
        }
        if super::links::mentions_link_sheet(refers_to) {
            bail!("{} is reserved for Alephgrid's own use", super::LINK_SHEET);
        }
        if ironcalc::base::language::get_default_language().functions.lookup(name).is_some() {
            bail!("{name} is a built-in function name; choose another name");
        }
        let m = self.model()?;
        if m.get_defined_name_list().iter().any(|(n, _, f)| n.eq_ignore_ascii_case(name) && is_lambda(f)) {
            bail!("{name} is a workbook function; choose another name");
        }
        if is_lambda(refers_to) {
            bail!("a named range must refer to cells; define functions in the Functions panel");
        }
        Ok(())
    }

    /// IronCalc accepts any reference or LAMBDA; this API accepts references only.
    fn name_error(e: String, refers_to: &str) -> anyhow::Error {
        match e.split_once(": ") {
            Some(("Formula", _)) => anyhow!("{refers_to:?} is not a cell or range reference (use e.g. =Sheet1!$A$1:$B$4)"),
            Some(("Name", "Invalid defined name")) => anyhow!("invalid name: use letters, digits, _ or ., starting with a letter or _, and not a cell reference such as A1"),
            Some(("Name", "Defined name already exists")) => anyhow!("that name already exists in this scope"),
            Some((_, rest)) => anyhow!("{rest}"),
            None => anyhow!(e),
        }
    }

    pub fn define_name(&mut self, name: &str, scope: Option<u32>, refers_to: &str) -> Result<()> {
        let name = name.trim();
        let refers_to = refers_to.trim();
        self.check_name(name, scope, refers_to)?;
        // IronCalc takes the reference without the leading `=` that users type.
        let target = refers_to.strip_prefix('=').unwrap_or(refers_to);
        let groups = self.undo_groups.len();
        self.model_mut()?.new_defined_name(name, scope, target).map_err(|e| Self::name_error(e, refers_to))?;
        self.record(1);
        let result = self.respill_array_results();
        self.merge_groups_since(groups);
        result
    }

    /// IronCalc fixes a cell's scalar/array kind when the formula is entered, so a formula
    /// typed before its name referred to several cells shows #VALUE! afterwards. Enter such
    /// cells again (same text) so they spill as they would if typed now. Bounded by the
    /// used cells of the workbook; the caller folds these writes into its undo step.
    fn respill_array_results(&mut self) -> Result<()> {
        let mut redo = Vec::new();
        {
            let m = self.model()?;
            for (index, ws) in m.get_model().workbook.worksheets.iter().enumerate() {
                for row in ws.sheet_data.rows() {
                    for (column, cell) in ws.sheet_data.cells_in_row(row) {
                        if let Cell::CellFormula { v: FormulaValue::Error { d, .. }, .. } = cell.as_ref() {
                            if d.m == "Array result in scalar context" {
                                redo.push((index as u32, row, column, m.get_cell_content(index as u32, row, column).map_err(|e| anyhow!(e))?));
                            }
                        }
                    }
                }
            }
        }
        if redo.is_empty() {
            return Ok(());
        }
        let m = self.model_mut()?;
        m.pause_evaluation();
        let mut entries = 0;
        let result = (|| -> Result<()> {
            for (index, row, column, content) in &redo {
                m.set_user_input(*index, *row, *column, content).map_err(|e| anyhow!(e))?;
                entries += 1;
            }
            Ok(())
        })();
        m.resume_evaluation();
        m.evaluate();
        self.record(entries);
        result
    }

    /// Rename, rescope or repoint a name. Formulas using it follow a rename.
    pub fn update_name(&mut self, name: &str, scope: Option<u32>, new_name: &str, new_scope: Option<u32>, refers_to: &str) -> Result<()> {
        let new_name = new_name.trim();
        let refers_to = refers_to.trim();
        if !self.names().iter().any(|n| n.name.eq_ignore_ascii_case(name) && n.scope == scope) {
            bail!("no named range {name:?} in that scope");
        }
        self.check_name(new_name, new_scope, refers_to)?;
        let target = refers_to.strip_prefix('=').unwrap_or(refers_to);
        let groups = self.undo_groups.len();
        self.model_mut()?.update_defined_name(name, scope, new_name, new_scope, target).map_err(|e| Self::name_error(e, refers_to))?;
        self.record(1);
        let result = self.respill_array_results();
        self.merge_groups_since(groups);
        result
    }

    /// Formulas that used the name show #NAME? afterwards, as in other spreadsheets.
    pub fn delete_name(&mut self, name: &str, scope: Option<u32>) -> Result<()> {
        if !self.names().iter().any(|n| n.name.eq_ignore_ascii_case(name) && n.scope == scope) {
            bail!("no named range {name:?} in that scope");
        }
        self.model_mut()?.delete_defined_name(name, scope).map_err(|e| anyhow!(e))?;
        self.record(1);
        Ok(())
    }

    // ------------------------------------------------------------ problems and origins

    /// The input, display and (for an error) its origin and message.
    pub fn cell_detail(&self, index: u32, row: u32, column: u32) -> Result<CellDetail> {
        self.check_index(index)?;
        let m = self.model()?;
        let (r, c) = (row as i32 + 1, column as i32 + 1);
        let display = m.get_formatted_cell_value(index, r, c).map_err(|e| anyhow!(e))?;
        let content = self.seen_content(index, r, c);
        let refusal = self.refusal(&content).cloned();
        let input = self.shown_input(index, content);
        let cell = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?.cell(r, c).map(|c| c.into_owned());
        let error = match cell {
            Some(Cell::CellFormula { v: FormulaValue::Error { d, .. }, .. } | Cell::ArrayFormula { v: FormulaValue::Error { d, .. }, .. }) => {
                Some(CellError { code: display.clone(), origin: d.o.clone(), message: d.m.clone() })
            }
            Some(Cell::ErrorCell { .. }) => Some(CellError { code: display.clone(), origin: String::new(), message: "Typed error value".into() }),
            _ => None,
        };
        // A refused formula says why, in place of what the sheet engine makes of its slot.
        let error = match (error, refusal) {
            (Some(e), Some(message)) => Some(CellError { origin: String::new(), message, ..e }),
            (e, _) => e,
        };
        // The sheets that hold what table cells work out are not ones to go to, or to name.
        let ours = |text: &str| text.contains(LINK_SHEET) || text.contains(SPILL_PREFIX);
        let told = |text: String| if ours(&text) { String::new() } else { text };
        let error = error.map(|e| CellError { origin: told(e.origin), message: told(e.message), ..e });
        Ok(CellDetail { input, display, error })
    }

    /// Parse `formula` as if typed into the cell; `None` when it parses (or is not a formula).
    pub fn check_formula(&self, index: u32, row: u32, column: u32, formula: &str) -> Result<Option<FormulaProblem>> {
        self.check_index(index)?;
        let lead = formula.len() - formula.trim_start().len();
        let Some(body) = formula.trim_start().strip_prefix('=') else { return Ok(None) };
        let m = self.model()?.get_model();
        let wb = &m.workbook;
        let mut parser = new_parser_english(wb.get_worksheet_names(), wb.get_defined_names_with_scope(), wb.tables.clone());
        let context = CellReferenceRC { sheet: wb.worksheet(index).map_err(|e| anyhow!(e))?.get_name(), row: row as i32 + 1, column: column as i32 + 1 };
        let first = parser.parse(body, &context);
        // IronCalc completes one missing final `)` when it stores a formula; accept what it stores.
        if matches!(first, Node::ParseErrorKind { .. }) && !matches!(parser.parse(&format!("{body})"), &context), Node::ParseErrorKind { .. }) {
            return Ok(None);
        }
        Ok(match first {
            Node::ParseErrorKind { message, position, .. } => {
                // `position` counts characters of `body`; report it in the typed text.
                let before = formula[..lead].chars().count() + 1;
                let message = in_words(message, body, position);
                Some(FormulaProblem { message, position: (before + position.min(body.chars().count())) as u32 })
            }
            _ => None,
        })
    }

    // ------------------------------------------------------------ fill, copy, move

    /// Read the source cells of a copy before anything changes.
    fn read_area(&self, index: u32, area: &CellArea) -> Result<Vec<Vec<Source>>> {
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = Vec::with_capacity(area.rows as usize);
        for dr in 0..area.rows {
            let mut row = Vec::with_capacity(area.columns as usize);
            for dc in 0..area.columns {
                let (r, c) = ((area.row + dr) as i32 + 1, (area.column + dc) as i32 + 1);
                let cell = ws.cell(r, c).map(|c| c.into_owned());
                let source = match cell {
                    None | Some(Cell::EmptyCell { .. }) => Source { input: None, is_text: false, value: None, value_is_text: false, date: None },
                    // Spilled values belong to their anchor formula, which is copied instead.
                    Some(Cell::SpillCell { .. }) => Source { input: None, is_text: false, value: None, value_is_text: false, date: None },
                    Some(cell) => {
                        let (input, is_text) = m.get_cell_content_to_carry(index, r, c).map_err(|e| anyhow!(e))?;
                        let date = match cell {
                            Cell::NumberCell { .. } => Some(m.get_cell_style(index, r, c).map_err(|e| anyhow!(e))?.num_fmt),
                            _ => None,
                        }.filter(|f| ironcalc::base::formatter::lexer::is_likely_date_number_format(f));
                        let value = m.get_model().get_cell_value_by_index(index, r, c).map_err(|e| anyhow!(e))?;
                        let (value, value_is_text) = match value {
                            ironcalc::base::cell::CellValue::None => (None, false),
                            ironcalc::base::cell::CellValue::String(s) => {
                                // Error results read back as their code and paste as that error.
                                let is_error = matches!(&cell, Cell::CellFormula { v: FormulaValue::Error { .. }, .. } | Cell::ErrorCell { .. });
                                (Some(s), !is_error)
                            }
                            ironcalc::base::cell::CellValue::Number(n) => (Some(format!("{n}")), false),
                            ironcalc::base::cell::CellValue::Boolean(b) => (Some(if b { "TRUE" } else { "FALSE" }.to_string()), false),
                        };
                        Source { input: Some(input), is_text, value, value_is_text, date }
                    }
                };
                row.push(source);
            }
            out.push(row);
        }
        Ok(out)
    }

    /// The formula `input`, typed at source cell `from`, as it reads when copied to `to`
    /// (sheet, row, column). The source sheet does not matter: see below.
    pub(crate) fn translate(&self, input: &str, from: (u32, u32), to: (u32, u32, u32)) -> Result<String> {
        let Some(body) = input.strip_prefix('=') else { return Ok(input.to_string()) };
        let m = self.model()?.get_model();
        let wb = &m.workbook;
        let mut parser = new_parser_english(wb.get_worksheet_names(), wb.get_defined_names_with_scope(), wb.tables.clone());
        let sheet_name = |i: u32| wb.worksheet(i).map(|w| w.get_name()).map_err(|e| anyhow!(e));
        // Parse as if the source cell were on the target sheet: unqualified references then
        // stay unqualified (relative to the destination sheet), as in other spreadsheets,
        // while references naming a sheet keep naming it.
        let source = CellReferenceRC { sheet: sheet_name(to.0)?, row: from.0 as i32 + 1, column: from.1 as i32 + 1 };
        let target = CellReferenceRC { sheet: sheet_name(to.0)?, row: to.1 as i32 + 1, column: to.2 as i32 + 1 };
        let node = parser.parse(body, &source);
        if let Node::ParseErrorKind { .. } = node {
            // An unparsable formula is copied as typed, as IronCalc stores it.
            return Ok(input.to_string());
        }
        let language = ironcalc::base::language::get_default_language();
        let locale = ironcalc::base::locale::get_default_locale();
        Ok(format!("={}", to_localized_string(&node, &target, locale, language)))
    }

    pub(super) fn style_grid(&self, index: u32, area: &CellArea) -> Result<Vec<Vec<ironcalc::base::types::Style>>> {
        let m = self.model()?;
        (0..area.rows)
            .map(|dr| (0..area.columns).map(|dc| m.get_cell_style(index, (area.row + dr) as i32 + 1, (area.column + dc) as i32 + 1).map_err(|e| anyhow!(e))).collect())
            .collect()
    }

    /// Write `inputs` (text flags keep text text) and optionally `styles` over `target`,
    /// as one undo step.
    pub(super) fn write(&mut self, index: u32, inputs: Vec<(SheetInput, bool)>, styles: Option<(CellArea, Vec<Vec<ironcalc::base::types::Style>>)>) -> Result<()> {
        let groups = self.undo_groups.len();
        let result = (|| {
            self.set_values(index, &inputs)?;
            if let Some((area, styles)) = styles {
                let m = self.model_mut()?;
                m.set_selected_sheet(index).map_err(|e| anyhow!(e))?;
                let (r0, c0) = (area.row as i32 + 1, area.column as i32 + 1);
                m.set_selected_cell(r0, c0).map_err(|e| anyhow!(e))?;
                m.set_selected_range(r0, c0, r0 + area.rows as i32 - 1, c0 + area.columns as i32 - 1).map_err(|e| anyhow!(e))?;
                m.on_paste_styles(&styles).map_err(|e| anyhow!(e))?;
                self.record(1);
            }
            Ok(())
        })();
        self.merge_groups_since(groups);
        result
    }

    /// Fold the undo groups recorded since `len` into one user step.
    pub(crate) fn merge_groups_since(&mut self, len: usize) {
        if self.undo_groups.len() > len + 1 {
            let total: u32 = self.undo_groups.drain(len..).sum();
            self.undo_groups.push(total);
        }
    }

    /// Ctrl+D / Ctrl+R: copy the first row (down) or first column (right) of `area` over
    /// the rest of it, translating formulas and copying formats.
    pub fn fill(&mut self, index: u32, area: CellArea, direction: FillDirection) -> Result<()> {
        self.check_index(index)?;
        area.check("fill")?;
        let (span, len) = match direction {
            FillDirection::Down => (CellArea { rows: 1, ..area }, area.rows),
            FillDirection::Right => (CellArea { columns: 1, ..area }, area.columns),
        };
        if len < 2 {
            return Ok(());
        }
        let sources = self.read_area(index, &span)?;
        let source_styles = self.style_grid(index, &span)?;
        let mut inputs = Vec::new();
        let mut styles = vec![vec![ironcalc::base::types::Style::default(); area.columns as usize]; area.rows as usize];
        for dr in 0..area.rows {
            for dc in 0..area.columns {
                let (sr, sc) = match direction { FillDirection::Down => (0, dc), FillDirection::Right => (dr, 0) };
                let s = &sources[sr as usize][sc as usize];
                styles[dr as usize][dc as usize] = source_styles[sr as usize][sc as usize].clone();
                if (dr, dc) == (sr, sc) {
                    continue;
                }
                let (row, column) = (area.row + dr, area.column + dc);
                let value = match s.input.clone() {
                    Some(i) => self.copy_input(&i, (span.row + sr, span.column + sc), (index, row, column))?,
                    None => String::new(),
                };
                inputs.push((SheetInput { row, column, value, base: None }, s.is_text));
            }
        }
        self.write(index, inputs, Some((area, styles)))?;
        self.carry_values(index, span, area, if direction == FillDirection::Down { Along::Rows } else { Along::Columns })
    }

    /// Drag the fill handle: extend `source` to `target`, which contains it and grows it in
    /// one direction (down, up, right or left). Along each line a run of two or more plain
    /// numbers continues as a linear trend (1, 2 → 3, 4; 10, 7 → 4, 1), and a single text
    /// cell ending in a whole number counts on (Item 1 → Item 2). Weekday, month and
    /// quarter names continue by name (Mon → Tue, Jan → Feb, Q4 → Q1; two names set the
    /// step). Dates (numbers with a date format) count on by day from one cell, by month
    /// when the cells share their day of the month (2024-01-15, 2024-02-15 → 2024-03-15),
    /// and otherwise follow the trend. Anything else repeats the source pattern,
    /// translating formulas as a copy would. Text in cells with the format Text goes on as
    /// [`Series::of_written`] says. Formats repeat too. One undo step; the source
    /// cells are not rewritten.
    pub fn drag_fill(&mut self, index: u32, source: CellArea, target: CellArea) -> Result<()> {
        self.check_index(index)?;
        source.check("fill source")?;
        target.check("fill")?;
        let same_columns = target.column == source.column && target.columns == source.columns;
        let same_rows = target.row == source.row && target.rows == source.rows;
        let end = |a: u32, n: u32| a + n;
        let vertical = same_columns && target.rows > source.rows
            && (target.row == source.row || end(target.row, target.rows) == end(source.row, source.rows));
        let horizontal = same_rows && target.columns > source.columns
            && (target.column == source.column || end(target.column, target.columns) == end(source.column, source.columns));
        if !vertical && !horizontal {
            if target == source {
                return Ok(());
            }
            bail!("a fill extends the selected cells in one direction");
        }
        let sources = self.read_area(index, &source)?;
        let source_styles = self.style_grid(index, &source)?;
        // Position along the fill axis relative to the source's first line; negative when
        // filling up or left.
        let (n, offset) = if vertical {
            (source.rows as i64, target.row as i64 - source.row as i64)
        } else {
            (source.columns as i64, target.column as i64 - source.column as i64)
        };
        let lines = if vertical { source.columns } else { source.rows };
        let cell = |line: u32, k: usize| -> &Source { if vertical { &sources[k][line as usize] } else { &sources[line as usize][k] } };
        let style = |line: u32, k: usize| -> &ironcalc::base::types::Style {
            if vertical { &source_styles[k][line as usize] } else { &source_styles[line as usize][k] }
        };
        let plans: Vec<Series> = (0..lines)
            .map(|line| {
                let written: Option<Vec<&str>> = (0..n as usize).map(|k| cell(line, k).value.as_deref().filter(|_| cell(line, k).is_text && style(line, k).num_fmt == super::TEXT_FORMAT)).collect();
                if let Some(series) = written.and_then(|texts| Series::of_written(&texts)) {
                    return series;
                }
                let cells: Vec<SeriesCell> = (0..n as usize)
                    .map(|k| {
                        let s = cell(line, k);
                        SeriesCell { text: s.input.as_deref().filter(|_| s.is_text), number: plain_number(s) }
                    })
                    .collect();
                let dates = (0..n as usize).all(|k| ironcalc::base::formatter::lexer::is_likely_date_number_format(&style(line, k).num_fmt));
                Series::of(&cells, dates)
            })
            .collect();
        let mut inputs = Vec::new();
        let mut styles = vec![vec![ironcalc::base::types::Style::default(); target.columns as usize]; target.rows as usize];
        for dr in 0..target.rows {
            for dc in 0..target.columns {
                let (row, column) = (target.row + dr, target.column + dc);
                let (line, along) = if vertical { (dc, dr as i64) } else { (dr, dc as i64) };
                let k = along + offset; // index relative to the source's first line
                let src = k.rem_euclid(n) as usize;
                let (sr, sc) = if vertical { (src, line as usize) } else { (line as usize, src) };
                styles[dr as usize][dc as usize] = source_styles[sr][sc].clone();
                if (0..n).contains(&k) {
                    continue;
                }
                let s = &sources[sr][sc];
                let (value, text) = match plans[line as usize].at(k) {
                    Some(v) => v,
                    None => match s.input.clone() {
                        Some(i) => {
                            let from = (source.row + sr as u32, source.column + sc as u32);
                            (self.copy_input(&i, from, (index, row, column))?, s.is_text)
                        }
                        None => (String::new(), false),
                    },
                };
                inputs.push((SheetInput { row, column, value, base: None }, text));
            }
        }
        self.write(index, inputs, Some((target, styles)))?;
        self.carry_values(index, source, target, if vertical { Along::Rows } else { Along::Columns })
    }

    /// The block of filled cells around `(row, column)`, bounded by empty rows and columns
    /// (what Ctrl+A selects first). A lone empty cell is its own region.
    pub fn current_region(&self, index: u32, row: u32, column: u32) -> Result<CellArea> {
        self.check_index(index)?;
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let filled = |r: i64, c: i64| -> bool {
            r >= 0 && c >= 0 && r < MAX_ROWS as i64 && c < MAX_COLUMNS as i64
                && !matches!(ws.cell(r as i32 + 1, c as i32 + 1).as_deref(), None | Some(Cell::EmptyCell { .. }))
        };
        let (mut r0, mut r1, mut c0, mut c1) = (row as i64, row as i64, column as i64, column as i64);
        loop {
            let mut grew = false;
            if (c0 - 1..=c1 + 1).any(|c| filled(r0 - 1, c)) { r0 -= 1; grew = true; }
            if (c0 - 1..=c1 + 1).any(|c| filled(r1 + 1, c)) { r1 += 1; grew = true; }
            if (r0 - 1..=r1 + 1).any(|r| filled(r, c0 - 1)) { c0 -= 1; grew = true; }
            if (r0 - 1..=r1 + 1).any(|r| filled(r, c1 + 1)) { c1 += 1; grew = true; }
            if !grew { break; }
        }
        Ok(CellArea { row: r0 as u32, column: c0 as u32, rows: (r1 - r0 + 1) as u32, columns: (c1 - c0 + 1) as u32 })
    }

    /// The rows and columns of `area` that are shown (offsets from its corner): copies
    /// leave hidden ones out, as filtered rows are in other spreadsheets.
    fn shown_lines(&self, index: u32, area: &CellArea) -> Result<(Vec<u32>, Vec<u32>)> {
        let m = self.model()?.get_model();
        let mut rows = Vec::with_capacity(area.rows as usize);
        for dr in 0..area.rows {
            if !m.is_row_hidden(index, (area.row + dr) as i32 + 1).map_err(|e| anyhow!(e))? {
                rows.push(dr);
            }
        }
        let mut columns = Vec::with_capacity(area.columns as usize);
        for dc in 0..area.columns {
            if !m.is_column_hidden(index, (area.column + dc) as i32 + 1).map_err(|e| anyhow!(e))? {
                columns.push(dc);
            }
        }
        Ok((rows, columns))
    }

    /// Paste the `source` area of sheet `from` at `at` on sheet `index`. Formulas are
    /// translated as when copying; `transpose` swaps rows and columns. Hidden rows and
    /// columns of the source (a filter's hidden rows included) are left out, so the shown
    /// cells land next to each other.
    pub fn paste(&mut self, from: u32, source: CellArea, index: u32, at: (u32, u32), mode: PasteMode, transpose: bool) -> Result<CellArea> {
        self.paste_over(from, source, index, at, mode, transpose, None)
    }

    /// As [`Sheets::paste`]; with a size (rows, columns) the copied cells are repeated until
    /// they fill it, and cut off at its edge.
    #[allow(clippy::too_many_arguments)]
    pub fn paste_over(&mut self, from: u32, source: CellArea, index: u32, at: (u32, u32), mode: PasteMode, transpose: bool, size: Option<(u32, u32)>) -> Result<CellArea> {
        self.check_index(from)?;
        self.check_index(index)?;
        source.check("copied")?;
        let (rows, columns) = self.shown_lines(from, &source)?;
        if rows.is_empty() || columns.is_empty() {
            bail!("every copied cell is hidden: show the rows or columns first");
        }
        let (n_rows, n_columns) = (rows.len() as u32, columns.len() as u32);
        let once = if transpose { (n_columns, n_rows) } else { (n_rows, n_columns) };
        let (t_rows, t_columns) = size.unwrap_or(once);
        let target = CellArea { row: at.0, column: at.1, rows: t_rows, columns: t_columns };
        target.check("paste")?;
        let sources = self.read_area(from, &source)?;
        let source_styles = if matches!(mode, PasteMode::All | PasteMode::Formats) { Some(self.style_grid(from, &source)?) } else { None };
        let mut inputs = Vec::new();
        let mut dates = Vec::new();
        let mut styles = vec![vec![ironcalc::base::types::Style::default(); target.columns as usize]; target.rows as usize];
        for tr in 0..target.rows {
            for tc in 0..target.columns {
                let (i, j) = if transpose { (tc % n_rows, tr % n_columns) } else { (tr % n_rows, tc % n_columns) };
                let (dr, dc) = (rows[i as usize], columns[j as usize]);
                if let Some(st) = &source_styles {
                    styles[tr as usize][tc as usize] = st[dr as usize][dc as usize].clone();
                }
                if mode == PasteMode::Formats {
                    continue;
                }
                let s = &sources[dr as usize][dc as usize];
                let (row, column) = (target.row + tr, target.column + tc);
                let (value, text) = match mode {
                    PasteMode::Values => (s.value.clone().unwrap_or_default(), s.value_is_text),
                    _ => match &s.input {
                        Some(i) => (self.copy_input(i, (source.row + dr, source.column + dc), (index, row, column))?, s.is_text),
                        None => (String::new(), false),
                    },
                };
                if let (PasteMode::Formulas, Some(code)) = (mode, &s.date) {
                    dates.push((row, column, code.clone()));
                }
                inputs.push((SheetInput { row, column, value, base: None }, text));
            }
        }
        let styles = source_styles.map(|_| (target, styles));
        let groups = self.undo_groups.len();
        self.write(index, inputs, styles)?;
        // A date without its format would be a number that nobody knows.
        self.follow_dates(index, dates)?;
        self.merge_groups_since(groups);
        Ok(target)
    }

    /// [`Self::paste_over`], and the pasted columns take the widths of the copied ones; one
    /// undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn paste_with_widths(&mut self, from: u32, source: CellArea, index: u32, at: (u32, u32), mode: PasteMode, size: Option<(u32, u32)>) -> Result<CellArea> {
        let groups = self.undo_groups.len();
        let (_, shown) = self.shown_lines(from, &source)?;
        let set = self.layout(from)?.columns;
        let widths: Vec<u32> = shown.iter().map(|c| set.iter().find(|l| l.index == source.column + *c).map_or(super::layout::GRID_COLUMN_WIDTH as u32, |l| l.size)).collect();
        let target = self.paste_over(from, source, index, at, mode, false, size)?;
        for c in 0..target.columns {
            self.resize(index, super::Axis::Columns, target.column + c, 1, widths[c as usize % widths.len()])?;
        }
        self.merge_groups_since(groups);
        Ok(target)
    }

    /// Paste cells that come from another app at `at` (F.04b) as `mode` says: `all` writes
    /// each one's value (as typed unless `text` keeps it text) and replaces the target's
    /// formats with its own; `formulas` and `values` write values and leave formats alone;
    /// `formats` changes formats only. With `all` and `formulas` a cell's R1C1 `formula`
    /// becomes an A1 formula when it parses and calls only functions this workbook has;
    /// otherwise its value is pasted. Text starting with `=` stays text. Every format is
    /// checked before the first change; one undo step.
    pub fn paste_cells(&mut self, index: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode) -> Result<CellArea> {
        self.paste_shaped(index, at, cells, mode, &PasteShape::default())
    }

    /// [`Self::paste_cells`] with merges, borders and column widths. Merges come with `all`,
    /// borders with every mode that takes formats, widths whenever they are given.
    pub fn paste_shaped(&mut self, index: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode, shape: &PasteShape) -> Result<CellArea> {
        self.paste_beside(index, at, cells, mode, shape, &[])
    }

    /// Whether a pasted cell stays the text it is, because the cell has the format Text after the
    /// paste. The checkboxes in `boxes` take TRUE and FALSE.
    fn pasted_as_text(&self, index: u32, row: u32, column: u32, cell: &PastedCell, mode: PasteMode, boxes: &[CellArea]) -> bool {
        if cell.value.is_empty() || super::is_truth_value(&cell.value) && boxes.iter().any(|a| crate::sheetrules::inside(a, row, column)) {
            return false;
        }
        if mode == PasteMode::All {
            return cell.style.as_ref().and_then(|s| s.num_fmt.as_deref()) == Some(super::TEXT_FORMAT);
        }
        self.number_format(index, row, column).is_ok_and(|f| f == super::TEXT_FORMAT)
    }

    /// How [`Self::paste_beside`] writes a pasted cell.
    fn pasted_as(&self, index: u32, row: u32, column: u32, cell: &PastedCell, mode: PasteMode, boxes: &[CellArea]) -> Pasted {
        let formula = cell.formula.as_deref().filter(|_| matches!(mode, PasteMode::All | PasteMode::Formulas));
        if let Some(f) = formula.and_then(|f| self.pasted_formula(index, row, column, f)) {
            return Pasted::Formula(f);
        }
        // It clears the cell, also as text.
        if cell.value.is_empty() {
            return Pasted::Typed;
        }
        // A cell for text takes a number or a date as the text it was.
        if cell.text || cell.value.starts_with('=') || self.pasted_as_text(index, row, column, cell, mode, boxes) {
            return Pasted::Text;
        }
        let now = || self.number_format(index, row, column).unwrap_or_default();
        let Some(code) = cell.style.as_ref().and_then(|s| s.num_fmt.as_deref()) else {
            // A cell for text has no format in the end. Only a time would be kept as text there now.
            let time = (mode == PasteMode::All && cell.value.contains(':') && now() == super::TEXT_FORMAT).then(|| super::times::typed_time(&cell.value, false)).flatten();
            return time.map_or(Pasted::Typed, |(n, shown)| Pasted::Number(n, Some(shown)));
        };
        // A date was written by its own format, and is read by it.
        let is_date = ironcalc::base::formatter::lexer::is_likely_date_number_format;
        if let Some(n) = is_date(code).then(|| super::times::date_in(cell.value.trim(), code)).flatten() {
            return Pasted::Number(n, None);
        }
        // The cell has the pasted format in the end, and not the one that would read the text now.
        if mode == PasteMode::All {
            if let Some(n) = super::times::counted_in(&cell.value, code) {
                return Pasted::Number(n, None);
            }
            let now = now();
            if now == super::TEXT_FORMAT || is_date(&now) {
                return match crate::sheetrules::typed_number(&cell.value, ironcalc::base::formatter::format::is_day_first_date_format(code)) {
                    Some(n) => Pasted::Number(n, None),
                    None if cell.value.contains(':') => Pasted::Text,
                    None => Pasted::Typed,
                };
            }
        }
        Pasted::Typed
    }

    /// The pasted values as cell inputs, with how each is read, for a check before they are written.
    pub(crate) fn pasted_inputs(&self, index: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode, boxes: &[CellArea]) -> Result<Vec<(SheetInput, crate::sheetrules::ReadAs)>> {
        self.check_index(index)?;
        let mut out = Vec::new();
        for (dr, line) in cells.iter().enumerate() {
            for (dc, p) in line.iter().enumerate() {
                let (row, column) = (at.0.saturating_add(dr as u32), at.1.saturating_add(dc as u32));
                let mut input = SheetInput { row, column, value: p.value.clone(), base: None };
                let mut read = self.read_as(index, &input);
                let day_first = ironcalc::base::formatter::format::is_day_first_date_format;
                match self.pasted_as(index, row, column, p, mode, boxes) {
                    Pasted::Formula(_) => {}
                    Pasted::Text => (input.value, read.number) = (format!("'{}", p.value), None),
                    Pasted::Number(n, _) => read.number = Some(n),
                    // Not typed, so no formula.
                    Pasted::Typed if p.value.starts_with(['+', '-']) && read.number.is_none() && crate::sheetrules::typed_number(&p.value, read.day_first).is_none() => {
                        input.value = format!("'{}", p.value);
                    }
                    Pasted::Typed => {}
                }
                if let (PasteMode::All, Some(code)) = (mode, p.style.as_ref().and_then(|s| s.num_fmt.as_deref())) {
                    read.day_first = day_first(code);
                }
                out.push((input, read));
            }
        }
        Ok(out)
    }

    /// [`Self::paste_shaped`] on a sheet with checkboxes in `boxes`.
    pub(crate) fn paste_beside(&mut self, index: u32, at: (u32, u32), cells: &[Vec<PastedCell>], mode: PasteMode, shape: &PasteShape, boxes: &[CellArea]) -> Result<CellArea> {
        self.check_index(index)?;
        let columns = cells.iter().map(|r| r.len()).max().unwrap_or(0);
        if columns == 0 {
            bail!("there is nothing to paste");
        }
        let target = CellArea { row: at.0, column: at.1, rows: cells.len() as u32, columns: columns as u32 };
        target.check("paste")?;
        let (values, formats) = match mode {
            PasteMode::All => (true, true),
            PasteMode::Formulas | PasteMode::Values => (true, false),
            PasteMode::Formats => (false, true),
        };
        let inside = |row: u32, column: u32, rows: u32, columns: u32| {
            row as u64 + rows as u64 <= target.rows as u64 && column as u64 + columns as u64 <= target.columns as u64
        };
        if shape.merged.iter().any(|a| a.rows == 0 || a.columns == 0 || !inside(a.row, a.column, a.rows, a.columns))
            || shape.borders.iter().any(|b| !inside(b.row, b.column, 1, 1))
            || shape.widths.len() > columns
        {
            bail!("merged cells, borders and widths belong to the pasted cells");
        }
        if shape.widths.iter().flatten().any(|w| !(4..=2000).contains(w)) {
            bail!("sizes are 4 to 2000 pixels");
        }
        let mut borders = Vec::new();
        if formats {
            for b in &shape.borders {
                let line = |s: &Option<String>| s.as_deref().map(border_item).transpose();
                borders.push((b.row as usize, b.column as usize, line(&b.top)?, line(&b.right)?, line(&b.bottom)?, line(&b.left)?));
            }
        }
        let mut patches = Vec::new();
        let mut dates = Vec::new();
        let mut inputs = Vec::with_capacity(if values { target.cells() as usize } else { 0 });
        for (dr, row) in cells.iter().enumerate() {
            for dc in 0..columns {
                let (r, c) = (at.0 + dr as u32, at.1 + dc as u32);
                let cell = row.get(dc);
                if formats {
                    if let Some(style) = cell.and_then(|p| p.style.as_ref()) {
                        patches.push((r, c, self.style_paths(style)?));
                    }
                }
                if !values {
                    continue;
                }
                let (value, text) = match cell.map(|p| (p, self.pasted_as(index, r, c, p, mode, boxes))) {
                    None => (String::new(), false),
                    Some((_, Pasted::Formula(f))) => (f, false),
                    Some((p, Pasted::Text)) => (super::literal_text(&p.value), true),
                    Some((_, Pasted::Number(n, Some(shown)))) => {
                        patches.push((r, c, vec![("num_fmt", shown)]));
                        (n.to_string(), false)
                    }
                    Some((p, Pasted::Number(n, None))) => {
                        if let (false, Some(code)) = (formats, p.style.as_ref().and_then(|s| s.num_fmt.clone())) {
                            dates.push((r, c, code));
                        }
                        (n.to_string(), false)
                    }
                    Some((p, Pasted::Typed)) => (p.value.clone(), false),
                };
                inputs.push((SheetInput { row: r, column: c, value, base: None }, text));
            }
        }
        let groups = self.undo_groups.len();
        let result = (|| {
            // Merges in the way go first: a covered cell would hide what is pasted into it.
            let merges = if mode == PasteMode::All { &shape.merged[..] } else { &[] };
            if !merges.is_empty() {
                self.merge(index, &target, super::MergeMode::Unmerge)?;
            }
            if values {
                self.set_values(index, &inputs)?;
                self.follow_dates(index, dates)?;
            }
            let m = self.model_mut()?;
            let mut entries = 0;
            if formats {
                // The target's formats are replaced: cleared, then the pasted ones applied.
                // A quote prefix is part of the cell's input, not its format (IronCalc keeps
                // it in the style): a cell holding `'=A1` or `'00123` keeps it, or its input
                // would read `=A1` and become a formula when edited again.
                let mut plain = vec![vec![ironcalc::base::types::Style::default(); columns]; cells.len()];
                for (dr, line) in plain.iter_mut().enumerate() {
                    for (dc, style) in line.iter_mut().enumerate() {
                        let (r, c) = (target.row as i32 + 1 + dr as i32, target.column as i32 + 1 + dc as i32);
                        let filled = !m.get_cell_content(index, r, c).unwrap_or_default().is_empty();
                        let Some(now) = m.get_cell_style(index, r, c).ok().filter(|_| filled) else { continue };
                        style.quote_prefix = now.quote_prefix;
                        // A pasted date or time is a number now: without its format it would show as one.
                        let written = cells[dr].get(dc).is_some_and(|p| !p.text && p.value.trim().parse::<f64>().is_err());
                        if values && written && ironcalc::base::formatter::lexer::is_likely_date_number_format(&now.num_fmt) {
                            style.num_fmt = now.num_fmt;
                        }
                    }
                }
                for (r, c, top, right, bottom, left) in &borders {
                    let b = &mut plain[*r][*c].border;
                    (b.top, b.right, b.bottom, b.left) = (top.clone(), right.clone(), bottom.clone(), left.clone());
                }
                m.set_selected_sheet(index).map_err(|e| anyhow!(e))?;
                let (r0, c0) = (target.row as i32 + 1, target.column as i32 + 1);
                m.set_selected_cell(r0, c0).map_err(|e| anyhow!(e))?;
                m.set_selected_range(r0, c0, r0 + target.rows as i32 - 1, c0 + target.columns as i32 - 1).map_err(|e| anyhow!(e))?;
                m.on_paste_styles(&plain).map_err(|e| anyhow!(e))?;
                entries += 1;
            }
            for (r, c, paths) in &patches {
                let cell = super::format::area(index, &CellArea { row: *r, column: *c, rows: 1, columns: 1 });
                for (path, value) in paths {
                    m.update_range_style(&cell, path, value).map_err(|e| anyhow!(e))?;
                    entries += 1;
                }
            }
            if entries > 0 {
                self.record(entries);
            }
            for a in merges.iter().filter(|a| a.rows as u64 * a.columns as u64 > 1) {
                self.merge(index, &CellArea { row: at.0 + a.row, column: at.1 + a.column, ..*a }, super::MergeMode::Merge)?;
            }
            for (i, width) in shape.widths.iter().enumerate() {
                if let Some(width) = width {
                    self.resize(index, super::Axis::Columns, at.1 + i as u32, 1, *width)?;
                }
            }
            Ok(())
        })();
        self.merge_groups_since(groups);
        result.map(|()| target)
    }

    /// A formula from another spreadsheet (R1C1, see [`PastedCell::formula`]) as it reads in
    /// cell (`row`, `column`) of sheet `index`, when it parses and every function it calls
    /// exists here (a built-in or a workbook function); `None` pastes the value instead.
    fn pasted_formula(&self, index: u32, row: u32, column: u32, r1c1: &str) -> Option<String> {
        let a1 = super::r1c1::r1c1_to_a1(r1c1.trim(), row, column).ok()?;
        let body = a1.strip_prefix('=')?;
        if body.trim().is_empty() || self.check_formula(index, row, column, &a1).ok()?.is_some() {
            return None;
        }
        let m = self.model().ok()?.get_model();
        let wb = &m.workbook;
        let mut parser = new_parser_english(wb.get_worksheet_names(), wb.get_defined_names_with_scope(), wb.tables.clone());
        let context = CellReferenceRC { sheet: wb.worksheet(index).ok()?.get_name(), row: row as i32 + 1, column: column as i32 + 1 };
        let node = parser.parse(body, &context);
        let known = |name: &str| wb.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(name));
        (!calls_unknown(&node, &known)).then_some(a1)
    }

    /// Cut and paste: the `source` cells of sheet `from` move to `at` on sheet `index` (the
    /// same sheet or another one) with their formats; formulas elsewhere that refer to them
    /// follow (to the other sheet too), references inside the moved area keep pointing at the
    /// same cells, and references from moved formulas to cells left behind keep pointing at
    /// those (naming their sheet after a move to another one). Uses IronCalc's own cut/paste
    /// (patched for other sheets, see vendor/ironcalc_base/ALEPHGRID_PATCHES.md): the target
    /// is written first and the source cleared after it, in one undo step; the caller's
    /// transaction makes the two one commit.
    pub fn move_cells(&mut self, from: u32, source: CellArea, index: u32, at: (u32, u32)) -> Result<CellArea> {
        self.check_index(from)?;
        self.check_index(index)?;
        source.check("moved")?;
        let target = CellArea { row: at.0, column: at.1, ..source };
        target.check("paste")?;
        let (rows, columns) = self.shown_lines(from, &source)?;
        if rows.len() < source.rows as usize || columns.len() < source.columns as usize {
            bail!("the cut cells include hidden rows or columns, which would move unseen: show them first, or copy the shown cells and clear the originals");
        }
        if from == index && (target.row, target.column) == (source.row, source.column) {
            return Ok(target);
        }
        let m = self.model_mut()?;
        m.set_selected_sheet(from).map_err(|e| anyhow!(e))?;
        let (r0, c0) = (source.row as i32 + 1, source.column as i32 + 1);
        let (r1, c1) = (r0 + source.rows as i32 - 1, c0 + source.columns as i32 - 1);
        m.set_selected_cell(r0, c0).map_err(|e| anyhow!(e))?;
        m.set_selected_range(r0, c0, r1, c1).map_err(|e| anyhow!(e))?;
        let clipboard = serde_json::to_value(m.copy_to_clipboard().map_err(|e| anyhow!(e))?)?;
        let data = serde_json::from_value(clipboard["data"].clone())?;
        // The clipboard's range is clamped to the used area; pass the full source range
        // so the whole area moves (empty cells included).
        m.set_selected_sheet(index).map_err(|e| anyhow!(e))?;
        m.set_selected_cell(target.row as i32 + 1, target.column as i32 + 1).map_err(|e| anyhow!(e))?;
        m.paste_from_clipboard(from, (r0, c0, r1, c1), &data, true).map_err(|e| anyhow!(e))?;
        self.record(1);
        // Cells moved: addresses read before now name other content.
        self.moved(from);
        if index != from {
            self.moved(index);
        }
        let (from, to) = (self.sheet_id(from)?, self.sheet_id(index)?);
        self.carried.push(crate::sheetlabels::LabelMove::Cells { from, source, to, target });
        Ok(target)
    }
}

/// Whether `node` calls a function that is neither built in nor one of the workbook's
/// (`known`): such a pasted formula would only show #NAME?.
fn calls_unknown(node: &Node, known: &dyn Fn(&str) -> bool) -> bool {
    let any = |nodes: &[Node]| nodes.iter().any(|n| calls_unknown(n, known));
    match node {
        Node::NamedFunctionKind { name, args, .. } => !known(name) || any(args),
        Node::FunctionKind { args, .. } => any(args),
        Node::LambdaCallKind { lambda, args } => calls_unknown(lambda, known) || any(args),
        Node::LambdaDefKind { body, .. } => calls_unknown(body, known),
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => calls_unknown(left, known) || calls_unknown(right, known),
        Node::ImplicitIntersection { child, .. } | Node::SpillRangeOperator { child } => calls_unknown(child, known),
        Node::UnaryKind { right, .. } => calls_unknown(right, known),
        _ => false,
    }
}

/// A constant number cell (not text, a formula or a boolean), for series fills.
fn plain_number(s: &Source) -> Option<f64> {
    let input = s.input.as_deref()?;
    if s.is_text || s.value_is_text || input.starts_with('=') {
        return None;
    }
    s.value.as_deref()?.parse::<f64>().ok().filter(|v| v.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::StylePatch;
    use ironcalc::base::expressions::types::Area;

    fn sheets() -> Sheets {
        let mut s = Sheets::from_bytes(None).unwrap();
        s.create("Data").unwrap();
        s
    }

    fn input(row: u32, column: u32, value: &str) -> SheetInput {
        SheetInput { row, column, value: value.to_string(), base: None }
    }

    fn content(s: &Sheets, sheet: u32, row: u32, column: u32) -> String {
        s.model().unwrap().get_cell_content(sheet, row as i32 + 1, column as i32 + 1).unwrap()
    }

    fn display(s: &Sheets, sheet: u32, row: u32, column: u32) -> String {
        s.model().unwrap().get_formatted_cell_value(sheet, row as i32 + 1, column as i32 + 1).unwrap()
    }

    #[test]
    fn formula_problems_report_where_parsing_stopped() {
        let s = sheets();
        assert!(s.check_formula(0, 0, 0, "=SUM(A1:A3)").unwrap().is_none());
        assert!(s.check_formula(0, 0, 0, "plain text").unwrap().is_none());
        // Positions count characters of the text as typed, including `=`.
        // A missing final parenthesis is completed when stored, so it is not a problem.
        assert!(s.check_formula(0, 0, 0, "=SUM(A1").unwrap().is_none());
        assert!(s.check_formula(0, 0, 0, "=SUM(MAX(A1,2)").unwrap().is_none());
        assert!(s.check_formula(0, 0, 0, "=SUM(1,,").unwrap().is_none(), "stored as =SUM(1,,)");
        for (formula, position) in [("=1+)", 3), ("=SUM(1,+", 8), ("=SUM((A1", 8), ("=1 +* 2", 4), ("=1+2)", 4), ("=1 2", 2), ("  =\"abc", 7)] {
            let p = s.check_formula(0, 0, 0, formula).unwrap().unwrap_or_else(|| panic!("{formula} should not parse"));
            assert!(!p.message.is_empty());
            assert_eq!(p.position, position, "{formula}: {p:?}");
        }
    }

    /// Input after a complete expression used to be dropped silently (`=1 2` showed 1).
    #[test]
    fn trailing_input_is_an_error_not_a_shorter_formula() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "=1+2)"), input(1, 0, "=1 2"), input(2, 0, "=SUM(1,2"), input(3, 0, "=1+)")]).unwrap();
        assert_eq!((content(&s, 0, 0, 0), display(&s, 0, 0, 0)), ("=1+2)".into(), "#ERROR!".into()));
        assert_eq!((content(&s, 0, 1, 0), display(&s, 0, 1, 0)), ("=1 2".into(), "#ERROR!".into()));
        // A missing closing parenthesis at the end is still completed, as before.
        assert_eq!((content(&s, 0, 2, 0), display(&s, 0, 2, 0)), ("=SUM(1,2)".into(), "3".into()));
        assert_eq!(display(&s, 0, 3, 0), "#ERROR!");
    }

    fn reopen(s: &Sheets) -> Sheets {
        Sheets::from_bytes(s.to_bytes()).unwrap()
    }

    #[test]
    fn named_ranges_follow_renames_survive_reopen_and_undo() {
        let mut s = sheets();
        s.set(0, &[input(0, 1, "10"), input(1, 1, "20"), input(2, 1, "30"), input(0, 3, "=SUM(Sales)"), input(1, 3, "=Sales")]).unwrap();
        assert_eq!(display(&s, 0, 0, 3), "#NAME?");
        s.define_name("Sales", None, "=Data!$B$1:$B$3").unwrap();
        assert_eq!(display(&s, 0, 0, 3), "60");
        // A formula typed before the name existed spills like one typed now.
        assert_eq!((display(&s, 0, 1, 3), display(&s, 0, 2, 3), display(&s, 0, 3, 3)), ("10".into(), "20".into(), "30".into()));
        assert_eq!(s.names(), vec![NamedRange { name: "Sales".into(), scope: None, refers_to: "=Data!$B$1:$B$3".into() }]);
        s.update_name("Sales", None, "Revenue", None, "=Data!$B$1:$B$2").unwrap();
        assert_eq!(content(&s, 0, 0, 3), "=SUM(Revenue)");
        assert_eq!(display(&s, 0, 0, 3), "30");
        assert_eq!((display(&s, 0, 2, 3), display(&s, 0, 3, 3)), ("20".into(), "".into()), "the spill shrinks with the range");
        let reopened = reopen(&s);
        assert_eq!(reopened.names()[0].name, "Revenue");
        assert_eq!(display(&reopened, 0, 0, 3), "30");
        s.delete_name("Revenue", None).unwrap();
        assert!(s.names().is_empty());
        assert_eq!(display(&s, 0, 0, 3), "#NAME?");
        assert!(s.undo().unwrap());
        assert_eq!(display(&s, 0, 0, 3), "30");
        assert!(s.undo().unwrap());
        assert_eq!((s.names()[0].name.as_str(), display(&s, 0, 0, 3).as_str()), ("Sales", "60"));
        assert!(s.redo().unwrap());
        assert_eq!(content(&s, 0, 0, 3), "=SUM(Revenue)");
    }

    #[test]
    fn sheet_scoped_names_shadow_workbook_names_on_their_sheet() {
        let mut s = sheets();
        s.create("Other").unwrap();
        s.set(0, &[input(0, 0, "1"), input(0, 1, "2"), input(1, 0, "=Pick")]).unwrap();
        s.set(1, &[input(0, 0, "=Pick")]).unwrap();
        s.define_name("Pick", None, "=Data!$A$1").unwrap();
        s.define_name("Pick", Some(0), "=Data!$B$1").unwrap();
        assert_eq!(display(&s, 0, 1, 0), "2", "the sheet's own name wins on that sheet");
        assert_eq!(display(&s, 1, 0, 0), "1", "other sheets use the workbook name");
        assert_eq!(s.names().len(), 2);
        assert!(s.define_name("pick", Some(0), "=Data!$A$1").is_err(), "names are case-insensitive within a scope");
    }

    #[test]
    fn names_refuse_functions_constants_and_cell_like_names() {
        let mut s = sheets();
        s.model_mut().unwrap().new_defined_name("DOUBLE", None, "=LAMBDA(x,x*2)").unwrap();
        let err = |r: Result<()>| r.unwrap_err().to_string();
        assert!(err(s.define_name("Double", None, "=Data!$A$1")).contains("workbook function"));
        assert!(err(s.define_name("SUM", None, "=Data!$A$1")).contains("built-in function"));
        assert!(err(s.define_name("Half", None, "=LAMBDA(x,x/2)")).contains("must refer to cells"));
        let e = err(s.define_name("TaxRate", None, "=5")); assert!(e.contains("not a cell or range reference"), "{e}");
        assert!(err(s.define_name("A1", None, "=Data!$A$1")).contains("invalid name"));
        assert!(err(s.define_name("", None, "=Data!$A$1")).contains("empty"));
        assert!(err(s.define_name("Ok", Some(7), "=Data!$A$1")).contains("unknown sheet"));
        assert!(err(s.delete_name("DOUBLE", None)).contains("no named range"), "functions are not managed as names");
        assert!(s.names().is_empty(), "LAMBDAs are not listed as named ranges");
        s.define_name("Ok", None, "=Data!$A$1").unwrap();
        assert!(err(s.define_name("OK", None, "=Data!$A$2")).contains("already exists"));
    }

    #[test]
    fn fill_down_and_right_copy_the_first_row_or_column() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "1"), input(0, 1, "=A1*2"), input(0, 2, "'007"), input(0, 3, "=$A$1+A$1")]).unwrap();
        s.fill(0, CellArea { row: 0, column: 0, rows: 4, columns: 4 }, FillDirection::Down).unwrap();
        for r in 1..4 {
            // Ctrl+D copies; it does not extend a series.
            assert_eq!(display(&s, 0, r, 0), "1");
            assert_eq!(content(&s, 0, r, 1), format!("=A{}*2", r + 1));
            assert_eq!(display(&s, 0, r, 1), "2");
            assert_eq!(display(&s, 0, r, 2), "007", "text stays text");
            assert_eq!(content(&s, 0, r, 3), "=$A$1+A$1");
        }
        assert!(s.undo().unwrap(), "one undo step");
        assert!((1..4).all(|r| content(&s, 0, r, 1).is_empty() && content(&s, 0, r, 0).is_empty()));
        assert_eq!(content(&s, 0, 0, 1), "=A1*2", "the source row stays");
        s.set(0, &[input(2, 0, "=A1+$A1"), input(3, 0, "x")]).unwrap();
        s.fill(0, CellArea { row: 2, column: 0, rows: 2, columns: 3 }, FillDirection::Right).unwrap();
        assert_eq!(content(&s, 0, 2, 1), "=B1+$A1");
        assert_eq!(content(&s, 0, 2, 2), "=C1+$A1");
        assert_eq!(display(&s, 0, 3, 2), "x");
        assert!(s.fill(0, CellArea { row: 0, column: 0, rows: MAX_ROWS, columns: 2 }, FillDirection::Down).is_err(), "bounded");
        assert!(s.fill(0, CellArea { row: MAX_ROWS - 1, column: 0, rows: 2, columns: 1 }, FillDirection::Down).is_err());
    }

    #[test]
    fn drag_fill_extends_series_counts_text_and_repeats_patterns() {
        let mut s = sheets();
        let a = |row, column, rows, columns| CellArea { row, column, rows, columns };
        // Column A: 1, 3 → 5, 7, 9. Column B: one number copies. Column C: Item 9 counts on
        // and keeps its digit width. Column D: a formula repeats, shifted.
        s.set(0, &[input(0, 0, "1"), input(1, 0, "3"), input(0, 1, "4"), input(0, 2, "Item 09"), input(0, 3, "=A1*2")]).unwrap();
        s.drag_fill(0, a(0, 0, 2, 1), a(0, 0, 5, 1)).unwrap();
        assert_eq!((2..5).map(|r| content(&s, 0, r, 0)).collect::<Vec<_>>(), ["5", "7", "9"]);
        s.drag_fill(0, a(0, 1, 1, 3), a(0, 1, 3, 3)).unwrap();
        assert_eq!((content(&s, 0, 1, 1), content(&s, 0, 2, 1)), ("4".into(), "4".into()));
        assert_eq!((display(&s, 0, 1, 2), display(&s, 0, 2, 2)), ("Item 10".into(), "Item 11".into()));
        assert_eq!((content(&s, 0, 1, 3), content(&s, 0, 2, 3)), ("=A2*2".into(), "=A3*2".into()));
        assert_eq!(display(&s, 0, 2, 3), "10", "=A3*2 with A3 = 5");
        assert!(s.undo().unwrap(), "one undo step per drag");
        assert!(content(&s, 0, 1, 2).is_empty() && content(&s, 0, 0, 2) == "Item 09");

        // Decreasing run filled right; 0.1 steps without binary noise.
        s.set(0, &[input(10, 0, "10"), input(10, 1, "7"), input(11, 0, "0.1"), input(11, 1, "0.2")]).unwrap();
        s.drag_fill(0, a(10, 0, 2, 2), a(10, 0, 2, 5)).unwrap();
        assert_eq!((2..5).map(|c| content(&s, 0, 10, c)).collect::<Vec<_>>(), ["4", "1", "-2"]);
        assert_eq!((2..5).map(|c| content(&s, 0, 11, c)).collect::<Vec<_>>(), ["0.3", "0.4", "0.5"]);

        // Up: the trend runs backwards from the first cell; a text pair repeats.
        s.set(0, &[input(25, 5, "100"), input(26, 5, "110"), input(25, 6, "a"), input(26, 6, "b")]).unwrap();
        s.drag_fill(0, a(25, 5, 2, 2), a(22, 5, 5, 2)).unwrap();
        assert_eq!((22..25).map(|r| content(&s, 0, r, 5)).collect::<Vec<_>>(), ["70", "80", "90"]);
        assert_eq!((22..25).map(|r| display(&s, 0, r, 6)).collect::<Vec<_>>(), ["b", "a", "b"]);

        // Uneven runs follow the least-squares line: 1, 2, 4 → slope 1.5, intercept 0.8333…
        s.set(0, &[input(40, 0, "1"), input(41, 0, "2"), input(42, 0, "4")]).unwrap();
        s.drag_fill(0, a(40, 0, 3, 1), a(40, 0, 4, 1)).unwrap();
        assert_eq!(content(&s, 0, 43, 0), "5.333333333333");

        let e = s.drag_fill(0, a(0, 0, 1, 1), a(0, 0, 2, 2)).unwrap_err().to_string();
        assert!(e.contains("one direction"), "{e}");
        assert!(s.drag_fill(0, a(0, 0, 1, 1), a(0, 0, MAX_ROWS, 1)).is_err(), "bounded");
    }

    /// F.04c: weekday, month and quarter names continue by name, keeping their case, and
    /// wrap around; dates (numbers with a date format) continue by day, or by month when
    /// the cells share their day of the month. Expected values worked out on a calendar.
    #[test]
    fn drag_fill_continues_named_and_date_series() {
        let mut s = sheets();
        let a = |row, column, rows, columns| CellArea { row, column, rows, columns };
        let shown = |s: &Sheets, rows: std::ops::Range<u32>, column: u32| rows.map(|r| display(s, 0, r, column)).collect::<Vec<_>>();
        s.set(0, &[input(0, 0, "Mon"), input(0, 1, "Friday"), input(0, 2, "Nov"), input(0, 3, "December"),
            input(0, 4, "MON"), input(0, 5, "q3"), input(0, 6, "Mon"), input(1, 6, "Wed")]).unwrap();
        s.drag_fill(0, a(0, 0, 1, 6), a(0, 0, 4, 6)).unwrap();
        assert_eq!(shown(&s, 1..4, 0), ["Tue", "Wed", "Thu"]);
        assert_eq!(shown(&s, 1..4, 1), ["Saturday", "Sunday", "Monday"], "wraps after Sunday");
        assert_eq!(shown(&s, 1..4, 2), ["Dec", "Jan", "Feb"]);
        assert_eq!(shown(&s, 1..4, 3), ["January", "February", "March"]);
        assert_eq!(shown(&s, 1..4, 4), ["TUE", "WED", "THU"], "capitals stay capitals");
        assert_eq!(shown(&s, 1..4, 5), ["q4", "q1", "q2"], "quarters wrap, not Q5");
        // Two names set the step: Mon, Wed → Fri, Sun, Tue.
        s.drag_fill(0, a(0, 6, 2, 1), a(0, 6, 5, 1)).unwrap();
        assert_eq!(shown(&s, 2..5, 6), ["Fri", "Sun", "Tue"]);
        // Filling up runs backwards; filling right works the same way.
        s.set(0, &[input(12, 0, "Wed"), input(20, 0, "Mar")]).unwrap();
        s.drag_fill(0, a(12, 0, 1, 1), a(10, 0, 3, 1)).unwrap();
        assert_eq!(shown(&s, 10..12, 0), ["Mon", "Tue"]);
        s.drag_fill(0, a(20, 0, 1, 1), a(20, 0, 1, 3)).unwrap();
        assert_eq!((display(&s, 0, 20, 1), display(&s, 0, 20, 2)), ("Apr".into(), "May".into()));
        // Text that only looks like a name still counts on or repeats as before.
        s.set(0, &[input(30, 0, "Monday 1"), input(30, 1, "Mo")]).unwrap();
        s.drag_fill(0, a(30, 0, 1, 2), a(30, 0, 2, 2)).unwrap();
        assert_eq!((display(&s, 0, 31, 0), display(&s, 0, 31, 1)), ("Monday 2".into(), "Mo".into()));
        assert!(s.undo().unwrap(), "one undo step per drag");
        assert!(content(&s, 0, 31, 0).is_empty());

        // Dates: serial numbers shown as yyyy-mm-dd (2024-01-30 is serial 45321).
        let date = |s: &mut Sheets, row: u32, column: u32, serial: &str| {
            s.set(0, &[input(row, column, serial)]).unwrap();
            let cell = Area { sheet: 0, row: row as i32 + 1, column: column as i32 + 1, width: 1, height: 1 };
            s.model_mut().unwrap().update_range_style(&cell, "num_fmt", "yyyy-mm-dd").unwrap();
        };
        date(&mut s, 40, 0, "45321");
        assert_eq!(display(&s, 0, 40, 0), "2024-01-30");
        // One date counts on by day, across the month end.
        s.drag_fill(0, a(40, 0, 1, 1), a(40, 0, 4, 1)).unwrap();
        assert_eq!(shown(&s, 41..44, 0), ["2024-01-31", "2024-02-01", "2024-02-02"]);
        // 2024-01-15, 2024-02-15 (same day, one month apart) → the 15th of each month.
        date(&mut s, 40, 1, "45306");
        date(&mut s, 41, 1, "45337");
        s.drag_fill(0, a(40, 1, 2, 1), a(40, 1, 5, 1)).unwrap();
        assert_eq!(shown(&s, 42..45, 1), ["2024-03-15", "2024-04-15", "2024-05-15"]);
        // 2023-12-31, 2024-01-31: the day is kept where the month has it, else its last day.
        date(&mut s, 40, 2, "45291");
        date(&mut s, 41, 2, "45322");
        s.drag_fill(0, a(40, 2, 2, 1), a(40, 2, 4, 1)).unwrap();
        assert_eq!(shown(&s, 42..44, 2), ["2024-02-29", "2024-03-31"]);
        // A year apart: yearly.
        date(&mut s, 40, 3, "44985");
        date(&mut s, 41, 3, "45350");
        assert_eq!((display(&s, 0, 40, 3), display(&s, 0, 41, 3)), ("2023-02-28".into(), "2024-02-28".into()));
        s.drag_fill(0, a(40, 3, 2, 1), a(40, 3, 3, 1)).unwrap();
        assert_eq!(display(&s, 0, 42, 3), "2025-02-28");
        // Upwards from 2024-02-15, 2024-03-15: back one month per row.
        s.drag_fill(0, a(41, 1, 2, 1), a(39, 1, 4, 1)).unwrap();
        assert_eq!((display(&s, 0, 39, 1), display(&s, 0, 40, 1)), ("2023-12-15".into(), "2024-01-15".into()));
        // Dates a week apart continue the week (the trend), still shown as dates.
        date(&mut s, 50, 0, "45292");
        date(&mut s, 51, 0, "45299");
        s.drag_fill(0, a(50, 0, 2, 1), a(50, 0, 3, 1)).unwrap();
        assert_eq!(display(&s, 0, 52, 0), "2024-01-15");
    }

    #[test]
    fn current_region_stops_at_empty_rows_and_columns() {
        let mut s = sheets();
        let a = |row, column, rows, columns| CellArea { row, column, rows, columns };
        // B2:D4 filled except C3, plus E5 touching it diagonally; G1 is separate.
        s.set(0, &[input(1, 1, "x"), input(1, 2, "x"), input(1, 3, "x"), input(2, 1, "x"), input(2, 3, "x"),
            input(3, 1, "x"), input(3, 2, "x"), input(3, 3, "x"), input(4, 4, "x"), input(0, 6, "y")]).unwrap();
        assert_eq!(s.current_region(0, 2, 2).unwrap(), a(1, 1, 4, 4), "from the empty middle cell");
        assert_eq!(s.current_region(0, 0, 6).unwrap(), a(0, 6, 1, 1));
        assert_eq!(s.current_region(0, 20, 20).unwrap(), a(20, 20, 1, 1), "an empty cell alone");
    }

    #[test]
    fn paste_special_modes_and_transpose() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "2"), input(0, 1, "=A1*10"), input(1, 0, "'05"), input(1, 1, "=1/0")]).unwrap();
        let bold = Area { sheet: 0, row: 1, column: 2, width: 1, height: 1 };
        s.model_mut().unwrap().update_range_style(&bold, "font.b", "true").unwrap();
        let src = CellArea { row: 0, column: 0, rows: 2, columns: 2 };
        let is_bold = |s: &Sheets, r: u32, c: u32| s.model().unwrap().get_cell_style(0, r as i32 + 1, c as i32 + 1).unwrap().font.b;
        // Values: calculated results, errors kept as errors, text kept as text, no formats.
        s.paste(0, src, 0, (4, 0), PasteMode::Values, false).unwrap();
        assert_eq!((content(&s, 0, 4, 0), content(&s, 0, 4, 1)), ("2".into(), "20".into()));
        assert_eq!(display(&s, 0, 5, 0), "05");
        assert_eq!(display(&s, 0, 5, 1), "#DIV/0!");
        assert!(!is_bold(&s, 4, 1));
        // Formulas: translated formulas, no formats.
        s.paste(0, src, 0, (8, 2), PasteMode::Formulas, false).unwrap();
        assert_eq!(content(&s, 0, 8, 3), "=C9*10");
        assert!(!is_bold(&s, 8, 3));
        // All: formulas and formats.
        s.paste(0, src, 0, (12, 0), PasteMode::All, false).unwrap();
        assert_eq!(content(&s, 0, 12, 1), "=A13*10");
        assert!(is_bold(&s, 12, 1));
        // Formats only leave the target's values alone.
        s.set(0, &[input(20, 1, "keep")]).unwrap();
        s.paste(0, src, 0, (20, 0), PasteMode::Formats, false).unwrap();
        assert_eq!(display(&s, 0, 20, 1), "keep");
        assert!(is_bold(&s, 20, 1));
        // Transpose: A1:B2 at C31 swaps rows and columns; each formula is translated like
        // an ordinary copy to the cell it lands in (B1 → C32 shifts A1 to B32).
        let t = s.paste(0, src, 0, (30, 2), PasteMode::All, true).unwrap();
        assert_eq!((t.row, t.column, t.rows, t.columns), (30, 2, 2, 2));
        assert_eq!(content(&s, 0, 30, 2), "2");
        assert_eq!(display(&s, 0, 30, 3), "05");
        assert_eq!(content(&s, 0, 31, 2), "=B32*10");
        assert!(!is_bold(&s, 30, 3) && is_bold(&s, 31, 2));
        // A reference shifted off the grid becomes #REF!, as when copying.
        s.paste(0, CellArea { row: 0, column: 1, rows: 1, columns: 1 }, 0, (40, 0), PasteMode::All, false).unwrap();
        assert_eq!(content(&s, 0, 40, 0), "=#REF!*10");
        // Each paste is one undo step.
        assert!(s.undo().unwrap());
        assert!(s.undo().unwrap());
        assert!(content(&s, 0, 31, 2).is_empty() && content(&s, 0, 20, 1) == "keep");
    }

    /// F.04a: a copy of a filtered range pastes only the rows that are shown, one after the
    /// other, as other spreadsheets do; hidden columns are left out the same way. Formulas
    /// are translated from where each copied cell really is. A cut cannot move hidden cells
    /// that the person cannot see.
    #[test]
    fn copies_leave_out_hidden_rows_and_columns() {
        let mut s = sheets();
        let a = |row, column, rows, columns| CellArea { row, column, rows, columns };
        s.set(0, &[input(0, 0, "kind"), input(0, 1, "n"), input(1, 0, "x"), input(1, 1, "1"), input(2, 0, "y"), input(2, 1, "2"),
            input(3, 0, "x"), input(3, 1, "=B2+2"), input(4, 0, "y"), input(4, 1, "4")]).unwrap();
        // Keep the "x" rows of A1:B5: rows 3 and 5 are hidden.
        assert_eq!(s.filter_range(0, &a(0, 0, 5, 2), true, 0, Some(&["x".to_string()])).unwrap(), 2);
        let t = s.paste(0, a(0, 0, 5, 2), 0, (0, 3), PasteMode::All, false).unwrap();
        assert_eq!(t, a(0, 3, 3, 2), "three shown rows");
        assert_eq!((0..3).map(|r| content(&s, 0, r, 3)).collect::<Vec<_>>(), ["kind", "x", "x"]);
        assert_eq!((content(&s, 0, 1, 4), content(&s, 0, 2, 4)), ("1".into(), "=E1+2".into()), "B4 lands in E3: up one row, right three columns");
        assert!(content(&s, 0, 3, 3).is_empty(), "nothing pasted below the shown rows");
        // Values and transpose skip them too.
        let t = s.paste(0, a(0, 0, 5, 2), 0, (10, 0), PasteMode::Values, true).unwrap();
        assert_eq!(t, a(10, 0, 2, 3));
        assert_eq!((0..3).map(|c| display(&s, 0, 11, c)).collect::<Vec<_>>(), ["n", "1", "3"]);
        // A hidden column is left out as well: A1:D2 with B hidden copies A, C and D.
        s.set_hidden(0, crate::sheets::Axis::Columns, 1, 1, true).unwrap();
        let t = s.paste(0, a(0, 0, 2, 4), 0, (20, 0), PasteMode::All, false).unwrap();
        assert_eq!(t, a(20, 0, 2, 3));
        assert_eq!((0..3).map(|c| content(&s, 0, 20, c)).collect::<Vec<_>>(), ["kind", "", "kind"]);
        assert_eq!((content(&s, 0, 21, 0), content(&s, 0, 21, 2)), ("x".into(), "x".into()));
        // Only hidden cells: nothing to paste, and nothing changes.
        let e = s.paste(0, a(2, 1, 1, 1), 0, (30, 0), PasteMode::All, false).unwrap_err().to_string();
        assert!(e.contains("hidden"), "{e}");
        // A cut over hidden rows is refused rather than moving cells nobody can see.
        let e = s.move_cells(0, a(0, 0, 5, 1), 0, (40, 0)).unwrap_err().to_string();
        assert!(e.contains("hidden"), "{e}");
        assert_eq!(content(&s, 0, 2, 0), "y");
    }

    /// F.04b: cells pasted from another app (its HTML table clipboard data, read by the
    /// browser) keep raw numbers, text that stays text, number formats, bold, italic and
    /// colours. Formulas are never made from pasted text. Formats replace the target's.
    /// One undo step; a bad format changes nothing.
    #[test]
    fn pasted_cells_keep_values_text_and_formats() {
        let mut s = sheets();
        let a = |row, column, rows, columns| CellArea { row, column, rows, columns };
        let cell = |value: &str, text: bool, style: Option<StylePatch>| PastedCell { value: value.into(), text, style, formula: None };
        let fmt = |f: &str| StylePatch { num_fmt: Some(f.into()), ..Default::default() };
        s.set(0, &[input(1, 1, "old"), input(2, 1, "old")]).unwrap();
        let bold_b2 = Area { sheet: 0, row: 2, column: 2, width: 1, height: 1 };
        s.model_mut().unwrap().update_range_style(&bold_b2, "font.b", "true").unwrap();
        let cells = vec![
            vec![cell("1234.5", false, Some(StylePatch { b: Some(true), ..fmt("\"$\"#,##0.00") })), cell("007", true, None)],
            vec![cell("0.125", false, Some(fmt("0.00%"))), cell("=1+1", false, None)],
            vec![cell("45306", false, Some(StylePatch { i: Some(true), color: Some("#ff0000".into()), fill: Some("#FFFF00".into()), ..fmt("yyyy-mm-dd") })), cell("", false, None)],
        ];
        let t = s.paste_cells(0, (0, 0), &cells, PasteMode::All).unwrap();
        assert_eq!(t, a(0, 0, 3, 2));
        let style = |s: &Sheets, r: u32, c: u32| s.model().unwrap().get_cell_style(0, r as i32 + 1, c as i32 + 1).unwrap();
        assert_eq!(display(&s, 0, 0, 0), "$1,234.50");
        assert!(style(&s, 0, 0).font.b);
        // The input keeps its quote prefix (as for any text cell that would read as a number):
        // an input of `007` would become the number 7 when edited again.
        assert_eq!((content(&s, 0, 0, 1), display(&s, 0, 0, 1)), ("'007".into(), "007".into()), "text keeps its leading zeros");
        assert_eq!(display(&s, 0, 1, 0), "12.50%");
        assert_eq!(display(&s, 0, 1, 1), "=1+1", "pasted text never becomes a formula");
        assert!(!style(&s, 1, 1).font.b, "the target's bold is replaced");
        assert_eq!(display(&s, 0, 2, 0), "2024-01-15");
        let st = crate::sheets::CellStyle::of(&style(&s, 2, 0));
        assert!(st.i);
        assert_eq!((st.color.as_deref(), st.fill.as_deref()), (Some("#FF0000"), Some("#FFFF00")));
        assert!(content(&s, 0, 2, 1).is_empty(), "an empty pasted cell clears the target");
        assert!(s.undo().unwrap(), "one undo step");
        assert_eq!((content(&s, 0, 1, 1), content(&s, 0, 2, 1)), ("old".into(), "old".into()));
        assert!(style(&s, 1, 1).font.b && content(&s, 0, 0, 0).is_empty());
        // A colour that is not #RRGGBB is refused before anything is written.
        let bad = vec![vec![cell("1", false, None), cell("2", false, Some(StylePatch { color: Some("red".into()), ..Default::default() }))]];
        assert!(s.paste_cells(0, (0, 0), &bad, PasteMode::All).is_err());
        assert!(content(&s, 0, 0, 0).is_empty());
        assert!(s.paste_cells(0, (0, 0), &[], PasteMode::All).is_err(), "nothing to paste");
    }

    #[test]
    fn copied_cells_paste_with_their_column_widths_in_one_step() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "a"), input(0, 1, "b")]).unwrap();
        s.resize(0, super::super::Axis::Columns, 0, 1, 200).unwrap();
        let steps = s.undo_groups.len();
        s.paste_with_widths(0, CellArea { row: 0, column: 0, rows: 1, columns: 2 }, 0, (3, 4), PasteMode::All, None).unwrap();
        assert_eq!(s.undo_groups.len(), steps + 1, "one step");
        assert_eq!((display(&s, 0, 3, 4), display(&s, 0, 3, 5)), ("a".into(), "b".into()));
        assert_eq!(s.layout(0).unwrap().columns.iter().map(|l| (l.index, l.size)).collect::<Vec<_>>(), vec![(0, 200), (4, 200)]);
    }

    #[test]
    fn a_pasted_table_keeps_its_merges_borders_and_widths_in_one_step() {
        let mut s = sheets();
        s.set(0, &[input(1, 1, "old")]).unwrap();
        s.merge(0, &CellArea { row: 1, column: 1, rows: 1, columns: 2 }, super::super::MergeMode::Merge).unwrap();
        let steps = s.undo_groups.len();
        let cell = |v: &str| PastedCell { value: v.into(), text: false, style: None, formula: None };
        let cells = vec![vec![cell("Title"), cell("")], vec![cell("1"), cell("2")]];
        let shape = PasteShape {
            merged: vec![CellArea { row: 0, column: 0, rows: 1, columns: 2 }],
            borders: vec![PastedBorder { row: 1, column: 0, top: Some("thin #FF0000".into()), left: Some("double".into()), ..Default::default() }],
            widths: vec![Some(200), None],
        };
        s.paste_shaped(0, (0, 1), &cells, PasteMode::All, &shape).unwrap();
        assert_eq!(s.undo_groups.len(), steps + 1, "one step");
        let layout = s.layout(0).unwrap();
        assert_eq!(layout.merged, vec![CellArea { row: 0, column: 1, rows: 1, columns: 2 }]);
        assert_eq!(layout.columns.iter().map(|l| (l.index, l.size)).collect::<Vec<_>>(), vec![(1, 200)]);
        assert_eq!((display(&s, 0, 1, 1), display(&s, 0, 1, 2)), ("1".into(), "2".into()));
        let border = s.model().unwrap().get_cell_style(0, 2, 2).unwrap().border;
        assert!(border.top.is_some() && border.left.is_some() && border.right.is_none(), "{border:?}");
        // What does not belong to the pasted cells is refused before anything changes.
        for bad in [
            PasteShape { merged: vec![CellArea { row: 1, column: 0, rows: 2, columns: 1 }], ..Default::default() },
            PasteShape { borders: vec![PastedBorder { row: 0, column: 0, top: Some("thin red".into()), ..Default::default() }], ..Default::default() },
            PasteShape { widths: vec![Some(1)], ..Default::default() },
        ] {
            assert!(s.paste_shaped(0, (5, 0), &cells, PasteMode::All, &bad).is_err(), "{bad:?}");
        }
        assert_eq!(s.undo_groups.len(), steps + 1);
    }

    #[test]
    fn overlapping_paste_reads_sources_before_writing() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "1"), input(1, 0, "2"), input(2, 0, "=A1+A2")]).unwrap();
        s.paste(0, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, 0, (1, 0), PasteMode::All, false).unwrap();
        assert_eq!((display(&s, 0, 1, 0), display(&s, 0, 2, 0)), ("1".into(), "2".into()));
        assert_eq!(content(&s, 0, 3, 0), "=A2+A3");
        assert_eq!(display(&s, 0, 3, 0), "3");
    }

    #[test]
    fn move_updates_references_to_the_moved_cells() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "5"), input(1, 0, "=A1*2"), input(0, 1, "=A1+1"), input(0, 2, "=SUM(A1:A2)")]).unwrap();
        let t = s.move_cells(0, CellArea { row: 0, column: 0, rows: 2, columns: 1 }, 0, (4, 3)).unwrap();
        assert_eq!((t.row, t.column), (4, 3));
        assert!(content(&s, 0, 0, 0).is_empty() && content(&s, 0, 1, 0).is_empty());
        assert_eq!(content(&s, 0, 4, 3), "5");
        assert_eq!(content(&s, 0, 5, 3), "=D5*2", "references inside the moved area move with it");
        assert_eq!(content(&s, 0, 0, 1), "=D5+1", "references from outside follow the moved cell");
        assert_eq!(display(&s, 0, 0, 2), "15");
        assert!(s.undo().unwrap());
        assert_eq!((content(&s, 0, 0, 0), content(&s, 0, 0, 1)), ("5".into(), "=A1+1".into()));
        assert!(content(&s, 0, 4, 3).is_empty());
    }

    #[test]
    fn errors_report_their_origin() {
        let mut s = sheets();
        s.set(0, &[input(0, 0, "=1/0"), input(0, 1, "=A1+1"), input(0, 2, "#N/A"), input(0, 3, "7")]).unwrap();
        let d = s.cell_detail(0, 0, 1).unwrap();
        let e = d.error.expect("error detail");
        assert_eq!((e.code.as_str(), e.origin.as_str()), ("#DIV/0!", "Data!A1"));
        assert!(!e.message.is_empty());
        assert_eq!(d.input, "=A1+1");
        let typed = s.cell_detail(0, 0, 2).unwrap().error.expect("typed error");
        assert_eq!((typed.code.as_str(), typed.origin.as_str()), ("#N/A", ""));
        assert!(s.cell_detail(0, 0, 3).unwrap().error.is_none());
        assert!(s.cell_detail(3, 0, 0).is_err());
    }

    #[test]
    fn copy_translation_keeps_absolute_and_qualified_references() {
        let mut s = sheets();
        s.create("Other").unwrap();
        s.set(0, &[input(0, 1, "=A1+$A$1+A$1+$A1+Data!A1+Other!B2")]).unwrap();
        s.paste(0, CellArea { row: 0, column: 1, rows: 1, columns: 1 }, 0, (2, 3), PasteMode::All, false).unwrap();
        assert_eq!(content(&s, 0, 2, 3), "=C3+$A$1+C$1+$A3+Data!C3+Other!D4");
        // Into another sheet: unqualified references are relative to the new sheet.
        s.paste(0, CellArea { row: 0, column: 1, rows: 1, columns: 1 }, 1, (0, 1), PasteMode::All, false).unwrap();
        assert_eq!(content(&s, 1, 0, 1), "=A1+$A$1+A$1+$A1+Data!A1+Other!B2");
    }

    /// F.04b: formulas from another spreadsheet's clipboard (R1C1, relative to their cell)
    /// become A1 formulas relative to where they land when the paste takes formulas; one
    /// that does not parse, refers outside the sheet or calls a function this workbook does
    /// not have pastes as its value. Values mode never takes them. Expected texts by hand.
    #[test]
    fn pasted_formulas_from_other_spreadsheets() {
        let mut s = sheets();
        s.model_mut().unwrap().new_defined_name("DOUBLE", None, "LAMBDA(x,x*2)").unwrap();
        s.set(0, &[input(0, 1, "3"), input(2, 1, "4")]).unwrap();
        let cell = |value: &str, formula: Option<&str>| PastedCell { value: value.into(), text: false, style: None, formula: formula.map(str::to_string) };
        let row = vec![
            cell("6", Some("=R[0]C[-1]*2")),
            cell("x", Some("=STOCKQUOTE(\"X\")")),
            cell("7", Some("=1+*2")),
            cell("9", Some("=R[-1]C[0]")),
            cell("12", Some("=DOUBLE(RC[-5])+SUM(R1C2:R3C2)")),
            cell("=1+1", None),
        ];
        let t = s.paste_cells(0, (0, 2), std::slice::from_ref(&row), PasteMode::All).unwrap();
        assert_eq!(t, CellArea { row: 0, column: 2, rows: 1, columns: 6 });
        assert_eq!((content(&s, 0, 0, 2), display(&s, 0, 0, 2)), ("=B1*2".into(), "6".into()));
        assert_eq!(content(&s, 0, 0, 3), "x", "a function Alephgrid lacks: the value");
        assert_eq!(content(&s, 0, 0, 4), "7", "a formula that does not parse: the value");
        assert_eq!(content(&s, 0, 0, 5), "9", "above row 1: the value");
        // (The engine writes a workbook function's name in lower case.)
        assert_eq!((content(&s, 0, 0, 6).to_uppercase(), display(&s, 0, 0, 6)), ("=DOUBLE(B1)+SUM($B$1:$B$3)".into(), "13".into()), "workbook functions count");
        assert_eq!(display(&s, 0, 0, 7), "=1+1", "plain text starting with = stays text");
        assert!(s.undo().unwrap(), "one undo step");
        assert!(content(&s, 0, 0, 2).is_empty());
        // One row down, the same formula reads the cell left of its new place.
        s.paste_cells(0, (2, 2), std::slice::from_ref(&row), PasteMode::Formulas).unwrap();
        assert_eq!((content(&s, 0, 2, 2), display(&s, 0, 2, 2)), ("=B3*2".into(), "8".into()));
        assert_eq!(content(&s, 0, 2, 5), "=F2", "row 3 has a row above");
        // Values: never a formula.
        s.paste_cells(0, (5, 2), &[row], PasteMode::Values).unwrap();
        assert_eq!(content(&s, 0, 5, 2), "6");
    }

    /// F.04d with cells from another app: `formats` changes formats only, `values` and
    /// `formulas` leave the target's formats alone, `all` replaces them; each one step.
    #[test]
    fn paste_modes_for_cells_from_other_apps() {
        let mut s = sheets();
        let style = |s: &Sheets, r: u32, c: u32| crate::sheets::CellStyle::of(&s.model().unwrap().get_cell_style(0, r as i32 + 1, c as i32 + 1).unwrap());
        s.set(0, &[input(0, 0, "old"), input(1, 0, "keep")]).unwrap();
        s.set_style(0, CellArea { row: 0, column: 0, rows: 1, columns: 1 }, &StylePatch { b: Some(true), ..Default::default() }).unwrap();
        s.set_style(0, CellArea { row: 1, column: 0, rows: 1, columns: 1 }, &StylePatch { i: Some(true), ..Default::default() }).unwrap();
        let italic = Some(StylePatch { i: Some(true), ..Default::default() });
        let bold = Some(StylePatch { b: Some(true), ..Default::default() });
        // Formats only: the value stays, the bold is replaced by the pasted italic.
        s.paste_cells(0, (0, 0), &[vec![PastedCell { value: "new".into(), text: false, style: italic.clone(), formula: None }]], PasteMode::Formats).unwrap();
        assert_eq!(content(&s, 0, 0, 0), "old");
        assert!(style(&s, 0, 0).i && !style(&s, 0, 0).b);
        assert!(s.undo().unwrap());
        assert!(style(&s, 0, 0).b && !style(&s, 0, 0).i);
        // Values only: the value changes, the italic of A2 stays and no bold is added.
        s.paste_cells(0, (1, 0), &[vec![PastedCell { value: "new".into(), text: false, style: bold.clone(), formula: Some("=1".into()) }]], PasteMode::Values).unwrap();
        assert_eq!(content(&s, 0, 1, 0), "new");
        assert!(style(&s, 1, 0).i && !style(&s, 1, 0).b);
        // Formulas: values or formulas, formats alone.
        s.paste_cells(0, (1, 1), &[vec![PastedCell { value: "new!".into(), text: false, style: bold.clone(), formula: Some("=RC[-1]&\"!\"".into()) }]], PasteMode::Formulas).unwrap();
        assert_eq!((content(&s, 0, 1, 1), display(&s, 0, 1, 1)), ("=A2&\"!\"".into(), "new!".into()));
        assert!(style(&s, 1, 1).is_default());
        // All: value and the pasted formats, which replace the target's.
        s.paste_cells(0, (1, 0), &[vec![PastedCell { value: "all".into(), text: false, style: bold, formula: None }]], PasteMode::All).unwrap();
        assert_eq!(content(&s, 0, 1, 0), "all");
        assert!(style(&s, 1, 0).b && !style(&s, 1, 0).i);
    }

    /// F.04b/d: a cut pasted on another sheet moves the cells there as one undo step:
    /// values, formats, references inside the moved area, references from moved formulas to
    /// cells left behind (now naming their sheet), formulas elsewhere that refer to the moved
    /// cells (on the source sheet, the target sheet and a third one), and names. Hidden,
    /// oversized and out-of-sheet cuts are refused with nothing changed. Expected texts and
    /// values worked out by hand.
    #[test]
    fn cut_to_another_sheet_moves_cells_and_references() {
        let mut s = sheets();
        s.create("Other").unwrap();
        s.create("Third").unwrap();
        s.set(0, &[input(0, 0, "5"), input(1, 0, "=A1*2"), input(2, 0, "=C1+A1"), input(0, 2, "100"), input(0, 1, "=A1+A2")]).unwrap();
        s.set(1, &[input(0, 0, "=Data!A2*10")]).unwrap();
        s.set(2, &[input(0, 0, "=SUM(Data!A1:A2)"), input(0, 1, "=SUM(Data!A1:A5)")]).unwrap();
        s.define_name("Total", None, "=Data!$A$1").unwrap();
        s.set_style(0, CellArea { row: 0, column: 0, rows: 1, columns: 1 }, &StylePatch { b: Some(true), ..Default::default() }).unwrap();
        let bold = |s: &Sheets, sheet: u32, r: u32, c: u32| s.model().unwrap().get_cell_style(sheet, r as i32 + 1, c as i32 + 1).unwrap().font.b;
        let total = |s: &Sheets| s.names().into_iter().find(|n| n.name == "Total").unwrap().refers_to;
        let before = |s: &Sheets| {
            assert_eq!((content(s, 0, 0, 0), content(s, 0, 1, 0), content(s, 0, 2, 0)), ("5".into(), "=A1*2".into(), "=C1+A1".into()));
            assert_eq!((content(s, 0, 0, 1), content(s, 1, 0, 0), content(s, 2, 0, 0)), ("=A1+A2".into(), "=Data!A2*10".into(), "=SUM(Data!A1:A2)".into()));
            assert!(bold(s, 0, 0, 0) && content(s, 1, 4, 3).is_empty());
            assert_eq!(total(s), "=Data!$A$1");
        };
        before(&s);

        // Data!A1:A3 → Other!D5.
        let t = s.move_cells(0, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, 1, (4, 3)).unwrap();
        assert_eq!(t, CellArea { row: 4, column: 3, rows: 3, columns: 1 });
        let after = |s: &Sheets| {
            assert!((0..3).all(|r| content(s, 0, r, 0).is_empty()), "the source is cleared");
            assert!(!bold(s, 0, 0, 0), "and its format moved");
            assert_eq!((content(s, 1, 4, 3), display(s, 1, 4, 3)), ("5".into(), "5".into()));
            assert!(bold(s, 1, 4, 3));
            assert_eq!((content(s, 1, 5, 3), display(s, 1, 5, 3)), ("=D5*2".into(), "10".into()), "inside the moved area");
            assert_eq!((content(s, 1, 6, 3), display(s, 1, 6, 3)), ("=Data!C1+D5".into(), "105".into()), "C1 stayed on Data");
            assert_eq!((content(s, 0, 0, 1), display(s, 0, 0, 1)), ("=Other!D5+Other!D6".into(), "15".into()), "from the source sheet");
            assert_eq!((content(s, 1, 0, 0), display(s, 1, 0, 0)), ("=D6*10".into(), "100".into()), "from the target sheet");
            assert_eq!((content(s, 2, 0, 0), display(s, 2, 0, 0)), ("=SUM(Other!D5:D6)".into(), "15".into()), "a range wholly moved");
            assert_eq!((content(s, 2, 0, 1), display(s, 2, 0, 1)), ("=SUM(Data!A1:A5)".into(), "0".into()), "a range partly moved stays");
            assert_eq!(total(s), "=Other!$D$5");
        };
        after(&s);
        assert!(s.undo().unwrap(), "one undo step");
        before(&s);
        assert!(s.redo().unwrap());
        after(&s);
        assert!(s.undo().unwrap());

        // Refused, with nothing changed: hidden rows, more cells than one edit, off the sheet.
        s.set_hidden(0, crate::sheets::Axis::Rows, 1, 1, true).unwrap();
        let e = s.move_cells(0, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, 1, (4, 3)).unwrap_err().to_string();
        assert!(e.contains("hidden"), "{e}");
        s.set_hidden(0, crate::sheets::Axis::Rows, 1, 1, false).unwrap();
        let e = s.move_cells(0, CellArea { row: 0, column: 0, rows: 1001, columns: 1000 }, 1, (0, 0)).unwrap_err().to_string();
        assert!(e.contains("too many cells"), "{e}");
        let e = s.move_cells(0, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, 1, (MAX_ROWS - 1, 0)).unwrap_err().to_string();
        assert!(e.contains("outside the sheet"), "{e}");
        assert!(s.move_cells(0, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, 7, (0, 0)).is_err(), "no such sheet");
        before(&s);
    }
}
