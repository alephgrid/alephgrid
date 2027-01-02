//! Sheet cells that table formulas read ("links", F.09).
//!
//! Each linked cell has an anchor: a formula such as `=Settings!$B$2` in column A of a very
//! hidden sheet, written outside the undo history. The sheet engine keeps an anchor pointing
//! at its cell as rows and columns are inserted, deleted or moved, as sheets are renamed, and
//! through undo and redo, exactly as it does for any formula; `Workbook::sync_links` then
//! rewrites the table formulas to match and records each cell's value.
//!
//! Sheet cells that read tables ("table cells") go the other way: the sheet engine holds
//! `=_rf_links!$B$<slot>` for them, column B of the link sheet holds the value Alephgrid
//! computed for the slot's table formula, and the formula is shown in place of the
//! reference. See `crate::links`.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use anyhow::{anyhow, Result};
use ironcalc::base::cell::CellValue as SheetValue;
use ironcalc::base::expressions::lexer::{Lexer, LexerMode};
use ironcalc::base::expressions::token::TokenType;
use ironcalc::base::types::{Cell, CellType};

use super::Sheets;
use crate::table_formula::{CellRef, CellValue, ExprKind};

/// Name of the very hidden sheet holding the anchors. Clients never see it.
pub const LINK_SHEET: &str = "_rf_links";

/// Where an anchor points now.
#[derive(Debug, Clone, PartialEq)]
pub enum Anchor {
    At(CellRef),
    /// Its cell was deleted (the anchor shows `#REF!`).
    Gone,
    /// The anchor itself is missing (the sheets were replaced or never had it).
    Missing,
}

impl Sheets {
    fn link_sheet(&self) -> Option<u32> {
        let m = self.model.as_ref()?;
        m.get_worksheets_properties().iter().position(|p| p.name == LINK_SHEET && p.state != "visible").map(|i| i as u32)
    }

    /// The index and actual name of the visible sheet called `name` (case-insensitive).
    pub fn visible_sheet(&self, name: &str) -> Option<(u32, String)> {
        let wanted = name.to_lowercase();
        // Not through `list`, which measures every sheet: this runs once for each reference.
        let sheets = self.model.as_ref()?.get_worksheets_properties();
        sheets.into_iter().enumerate().find(|(_, p)| p.state == "visible" && p.name.to_lowercase() == wanted).map(|(i, p)| (i as u32, p.name))
    }

    /// Index and name of every sheet that is calculated: all of them, but not those the engine keeps
    /// for itself. A hidden sheet is not shown, and its formulas still count.
    pub(crate) fn calculated_sheets(&self) -> Vec<(u32, String)> {
        let sheets = self.model.as_ref().map(|m| m.get_worksheets_properties()).unwrap_or_default();
        let own = |name: &str| name == LINK_SHEET || name.starts_with(SPILL_PREFIX);
        sheets.into_iter().enumerate().filter(|(_, p)| p.state == "visible" || !own(&p.name)).map(|(i, p)| (i as u32, p.name)).collect()
    }

    /// [`Self::visible_sheet`] for a formula: it reads hidden sheets as well.
    pub(crate) fn calculated_sheet(&self, name: &str) -> Option<(u32, String)> {
        let wanted = name.to_lowercase();
        self.calculated_sheets().into_iter().find(|(_, n)| n.to_lowercase() == wanted)
    }

    /// The stable id of the calculated sheet called `name`.
    pub(crate) fn id_of_sheet(&self, name: &str) -> Option<u32> {
        let (index, _) = self.calculated_sheet(name)?;
        self.model.as_ref()?.get_model().workbook.worksheet(index).ok().map(|w| w.sheet_id)
    }

    /// What the sheet engine holds as the result of a slot: a value, or a formula in which the
    /// ordinary cells have been followed.
    pub(crate) fn slot_content(&self, slot: u32) -> String {
        self.model.as_ref().zip(self.link_sheet()).and_then(|(m, sheet)| m.get_cell_content(sheet, slot as i32, RESULT_COLUMN).ok()).unwrap_or_default()
    }

    /// [`Self::slot_content`], also of a slot whose result fills several cells.
    pub(super) fn held_content(&self, slot: u32) -> String {
        let own = format!("{SPILL_PREFIX}{slot}");
        let spill = self.model.as_ref().and_then(|m| Some((m, m.get_worksheets_properties().iter().position(|p| p.name == own)?)));
        spill.map_or_else(|| self.slot_content(slot), |(m, sheet)| m.get_cell_content(sheet as u32, 1, 1).unwrap_or_default())
    }

    pub fn anchor(&self, anchor: u32) -> Anchor {
        let (Some(m), Some(sheet)) = (self.model.as_ref(), self.link_sheet()) else { return Anchor::Missing };
        let content = m.get_cell_content(sheet, anchor as i32, 1).unwrap_or_default();
        if content.is_empty() {
            return Anchor::Missing;
        }
        match crate::table_formula::parse(&content).map(|e| e.kind) {
            Ok(ExprKind::Cell { cell, .. }) => Anchor::At(cell),
            _ => Anchor::Gone,
        }
    }

    /// Every anchor on the link sheet by its row, also one that no formula is known to need.
    pub(crate) fn anchors_there(&self) -> Vec<(u32, CellRef)> {
        let Some(ws) = self.model.as_ref().zip(self.link_sheet()).and_then(|(m, sheet)| m.get_model().workbook.worksheet(sheet).ok()) else { return Vec::new() };
        let rows: BTreeSet<u32> = ws.sheet_data.cells().filter(|(_, column, _)| *column == 1).map(|(row, ..)| row as u32).collect();
        rows.into_iter().filter_map(|row| match self.anchor(row) { Anchor::At(c) => Some((row, c)), _ => None }).collect()
    }

    /// Point anchors at cells (`None` clears one), creating the link sheet when needed. Not
    /// recorded in the undo history; evaluated once at the end.
    pub fn set_anchors(&mut self, changes: &[(u32, Option<CellRef>)]) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let m = self.model_mut()?;
        let sheet = m.ensure_unrecorded_sheet(LINK_SHEET).map_err(|e| anyhow!(e))?;
        m.pause_evaluation();
        let out = changes.iter().try_for_each(|(anchor, cell)| {
            let input = cell.as_ref().map(|c| format!("={}", c.text((true, true)))).unwrap_or_default();
            m.set_unrecorded_input(sheet, *anchor as i32, 1, &input)
        });
        m.resume_evaluation();
        m.evaluate();
        out.map_err(|e| anyhow!(e))
    }

    /// The computed value of a cell, also on a hidden sheet; `None` when there is no such sheet.
    pub fn cell_value(&self, cell: &CellRef) -> Option<CellValue> {
        let (index, _) = self.calculated_sheet(&cell.sheet)?;
        self.value_at(index, cell.row, cell.column)
    }

    fn value_at(&self, index: u32, row: u32, column: u32) -> Option<CellValue> {
        let m = self.model.as_ref()?;
        let model = m.get_model();
        let (row, column) = (row as i32, column as i32);
        let present = model.workbook.worksheet(index).ok()?.cell(row, column).is_some_and(|c| !matches!(*c, Cell::EmptyCell { .. }));
        if !present {
            return Some(CellValue::Blank);
        }
        Some(match (m.get_cell_type(index, row, column), model.get_cell_value_by_index(index, row, column)) {
            (Ok(CellType::ErrorValue), _) => CellValue::Error(m.get_formatted_cell_value(index, row, column).unwrap_or_else(|_| "#ERROR!".into())),
            (_, Ok(SheetValue::Number(n))) => CellValue::Number(n),
            (_, Ok(SheetValue::Boolean(b))) => CellValue::Bool(b),
            (_, Ok(SheetValue::String(s))) => CellValue::Text(s),
            _ => CellValue::Blank,
        })
    }
}

/// Column of the link sheet holding table-cell results; anchors are in column A.
const RESULT_COLUMN: i32 = 2;
/// Column holding, for a slot whose formula names ranges, a formula that names the same
/// ranges: the sheet engine moves it as rows and columns move (see `formula_route::tracker`).
const TRACK_COLUMN: i32 = 3;
/// A cell of the link sheet that is never filled: column D stays empty.
pub(crate) const BLANK_CELL: &str = "_rf_links!$D$1";
/// First column of the link sheet holding single Table cells a slot's formula reads.
pub(crate) const POINT_COLUMN: u32 = 5;
/// Very hidden sheet holding the values of small Table ranges, side by side. Row 1 labels
/// each: `width|height|range`.
pub(crate) const BLOCK_SHEET: &str = "_rf_spill_blocks";

/// A sheet cell holding a table formula, and its result slot.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotCell {
    pub cell: CellRef,
    pub slot: u32,
}

/// What the sheet engine holds for the table cell of `slot`: a reference to its value, or for
/// a table result (`spills`) a spill reference to the array in its own very hidden sheet.
pub(crate) fn slot_input(slot: u32, spills: bool) -> String {
    if spills { format!("={SPILL_PREFIX}{slot}!$A$1#") } else { format!("={LINK_SHEET}!$B${slot}") }
}

/// Very hidden sheets holding table results, `_rf_spill_<slot>`, one array each at A1.
pub(crate) const SPILL_PREFIX: &str = "_rf_spill_";
/// Most cells a table result may spill into a sheet.
pub const MAX_SPILL_CELLS: usize = 10_000;

/// The slot of a cell whose content is exactly a slot reference (either form).
pub(crate) fn slot_of(content: &str) -> Option<u32> {
    let (sheet, cell) = content.strip_prefix('=')?.split_once('!')?;
    let sheet = sheet.trim_matches('\'');
    if sheet.eq_ignore_ascii_case(LINK_SHEET) {
        return cell.strip_prefix("$B$")?.parse().ok().filter(|n| *n >= 1);
    }
    let n = sheet.get(..SPILL_PREFIX.len()).filter(|p| p.eq_ignore_ascii_case(SPILL_PREFIX)).map(|_| &sheet[SPILL_PREFIX.len()..])?;
    (cell == "$A$1#").then(|| n.parse().ok()).flatten().filter(|n| *n >= 1)
}

/// An array as an array constant the sheet engine spills (blanks become "").
fn array_constant(rows: &[Vec<CellValue>]) -> String {
    let one = |v: &CellValue| match v {
        CellValue::Number(n) => format!("{n}"),
        CellValue::Text(t) => format!("\"{}\"", t.replace('"', "\"\"")),
        CellValue::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
        CellValue::Error(e) => e.clone(),
        CellValue::Refused(_) => "#CALC!".into(),
        CellValue::Blank | CellValue::Array(_) | CellValue::Formula { .. } => "\"\"".into(),
    };
    format!("={{{}}}", rows.iter().map(|r| r.iter().map(one).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join(";"))
}

pub(super) fn tokens(formula: &str) -> Vec<TokenType> {
    let (Ok(locale), Ok(language)) = (ironcalc::base::locale::get_locale("en"), ironcalc::base::language::get_language("en")) else { return Vec::new() };
    let body = formula.trim_start().strip_prefix('=').unwrap_or(formula);
    let mut lexer = Lexer::new(body, LexerMode::A1, locale, language);
    let mut out = Vec::new();
    loop {
        match lexer.next_token() {
            TokenType::EOF | TokenType::Illegal(_) => return out,
            t => out.push(t),
        }
    }
}

/// What a value is typed as, so that the sheet engine holds exactly it.
pub(super) fn typed(v: &CellValue) -> String {
    match v {
        CellValue::Blank | CellValue::Array(_) => String::new(),
        // Shortest text that reads back as the same number.
        CellValue::Number(n) => format!("{n}"),
        CellValue::Text(t) => format!("'{t}"),
        CellValue::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
        CellValue::Error(e) => format!("={e}"),
        CellValue::Refused(_) => "=#CALC!".into(),
        CellValue::Formula { content, .. } => content.clone(),
    }
}

/// Whether a formula refers to the link sheet by name.
pub(crate) fn mentions_link_sheet(formula: &str) -> bool {
    tokens(formula).iter().any(|t| match t {
        TokenType::Reference { sheet: Some(s), .. } | TokenType::Range { sheet: Some(s), .. } => {
            s.eq_ignore_ascii_case(LINK_SHEET) || s.get(..SPILL_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(SPILL_PREFIX))
        }
        _ => false,
    })
}

/// Cells visited at most while looking for what a sheet cell depends on.
pub(crate) const MAX_PRECEDENT_CELLS: usize = 200_000;
/// Different cells looked at in ranges for it, most of them plain values.
const MAX_PASSED_CELLS: usize = 1_000_000;

/// The first and the last of rows or columns.
type Stretch = (i32, i32);

/// The rows of each column of a sheet that ranges covered so far, as stretches (last row by first), or the
/// other way round the columns of each row.
#[derive(Default)]
pub(super) struct Covered(HashMap<(u32, i32), std::collections::BTreeMap<i32, i32>>);

impl Covered {
    /// Cover rows `from` to `to` of a column. Gives the stretches that were not covered before.
    pub(super) fn add(&mut self, sheet: u32, column: i32, from: i32, to: i32) -> Vec<Stretch> {
        let rows = self.0.entry((sheet, column)).or_default();
        let (mut first, mut last, mut next, mut new) = (from, to, from, Vec::new());
        // Those that touch it become one with it, so each is gone through once.
        let start = rows.range(..from).next_back().filter(|(_, end)| **end + 1 >= from).map_or(from, |(start, _)| *start);
        let touched: Vec<(i32, i32)> = rows.range(start..=to.saturating_add(1)).map(|(a, b)| (*a, *b)).collect();
        for (a, b) in touched {
            rows.remove(&a);
            if a > next {
                new.push((next, (a - 1).min(to)));
            }
            next = next.max(b + 1);
            (first, last) = (first.min(a), last.max(b));
        }
        if next <= to {
            new.push((next, to));
        }
        rows.insert(first, last);
        new
    }
}

/// See [`Sheets::slots_feeding`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Feeding {
    pub slots: BTreeSet<u32>,
    pub refused: Option<String>,
    /// Not all were visited.
    pub partly: bool,
    /// One of the cells that were looked for is among what was visited ([`Sheets::feeding`]).
    pub met: bool,
    /// With cells to look for: a formula that was visited works out a reference while it runs.
    pub computed: bool,
}

impl Sheets {
    /// Table-cell formulas by slot, shown in place of their slot references.
    pub(crate) fn set_table_cells(&mut self, formulas: HashMap<u32, String>) {
        self.table_cells = formulas;
        if self.data_tables.iter().any(|t| t.behind) {
            // A mark goes on through them.
            self.waiting_cells.take();
        }
    }

    /// Why table cells show `#CALC!`, by slot.
    pub(crate) fn set_refusals(&mut self, refusals: HashMap<u32, String>) {
        self.refusals = refusals;
    }

    pub(crate) fn has_data_tables(&self) -> bool {
        !self.data_tables.is_empty()
    }

    /// The data tables as they are now, and what table cells and pivots go by (see
    /// `read_through`). Returns whether they are others than before.
    pub(crate) fn set_data_tables(&mut self, tables: Vec<super::trace::DataTableCells>, through: super::blind::Through) -> bool {
        if self.read_through != through {
            self.read_through = through;
            self.waiting_cells.take();
        }
        let other = self.data_tables != tables;
        if other {
            self.changes += 1;
            self.data_tables = tables;
            self.waiting_cells.take();
        }
        other
    }

    /// The table cells that wait for a new result, by slot.
    ///
    /// A mark that goes counts as a change of the sheets, also when no value is written: until the
    /// change commits, a reader would get the earlier value and nothing that says so. A mark that
    /// comes does not count. An earlier value with a mark misleads nobody.
    pub(crate) fn set_waiting(&mut self, slots: HashSet<u32>) {
        if !self.waiting.is_subset(&slots) {
            self.changes += 1;
        }
        self.waiting = slots;
        self.waiting_cells.take();
    }

    /// Why the cell holding `content` has no value, if its formula was refused.
    pub(crate) fn refusal(&self, content: &str) -> Option<&String> {
        self.refusals.get(&slot_of(content)?)
    }

    /// Where the Tables are, `(sheet in lower case, first column, last column)` from 1, and
    /// the names (lower case) that point into them.
    ///
    /// True when they moved and a formula works out what it reads as it runs: its value may
    /// be another one now ([`Self::reevaluate`]).
    pub(crate) fn set_table_areas(&mut self, areas: Vec<(String, u32, u32)>, names: Vec<String>) -> bool {
        self.table_names = names;
        let moved = self.table_areas != areas;
        self.table_areas = areas;
        self.areas_known = true;
        self.guard_tables();
        moved && self.model.as_ref().is_some_and(|m| {
            m.get_model().workbook.worksheets.iter().flat_map(|w| &w.shared_formulas).any(|f| f.contains("INDIRECT") || f.contains("OFFSET"))
        })
    }

    /// Have the sheet engine refuse an `INDIRECT` or `OFFSET` that comes out inside a Table:
    /// its cells are not there, and an empty value would look like an answer.
    pub(crate) fn guard_tables(&mut self) {
        let areas = &self.table_areas;
        let Some(m) = self.model.as_mut() else { return };
        let ids: Vec<(String, u32)> = m.get_worksheets_properties().into_iter().map(|p| (p.name.to_lowercase(), p.sheet_id)).collect();
        let guarded = areas.iter().filter_map(|(sheet, first, last)| ids.iter().find(|(n, _)| n == sheet).map(|(_, id)| (*id, *first as i32, *last as i32))).collect();
        m.set_guarded_columns(guarded);
    }

    /// Whether a formula on sheet `on` points into a Table, where the sheet engine would
    /// read blanks.
    pub(crate) fn reads_table_area(&self, on: &str, input: &str) -> bool {
        if self.table_areas.is_empty() || !input.trim_start().starts_with('=') {
            return false;
        }
        let hits = |sheet: &Option<String>, c1: i32, c2: i32| {
            let sheet = sheet.as_deref().unwrap_or(on).to_lowercase();
            self.table_areas.iter().any(|(s, first, last)| *s == sheet && c1.min(c2) <= *last as i32 && c1.max(c2) >= *first as i32)
        };
        tokens(input).iter().any(|t| match t {
            TokenType::Reference { sheet, column, .. } => hits(sheet, *column, *column),
            TokenType::Range { sheet, left, right } => hits(sheet, left.column, right.column),
            TokenType::Ident(name) => self.table_names.contains(&name.to_lowercase()),
            _ => false,
        })
    }

    /// Formulas on the sheets, hidden ones included, that point into a Table without being table cells:
    /// those a paste, a fill, a sheet operation or an import put there.
    pub(crate) fn stray_formulas(&self) -> Vec<(u32, CellRef, String)> {
        let Some(m) = self.model.as_ref().filter(|_| !self.table_areas.is_empty()) else { return Vec::new() };
        let mut out = Vec::new();
        for (index, name) in self.calculated_sheets() {
            let Ok(ws) = m.get_model().workbook.worksheet(index) else { continue };
            for (row, column, cell) in ws.sheet_data.cells() {
                if !matches!(*cell, Cell::CellFormula { .. } | Cell::ArrayFormula { .. }) {
                    continue;
                }
                let content = m.get_cell_content(index, row, column).unwrap_or_default();
                if slot_of(&content).is_none() && self.reads_table_area(&name, &content) {
                    out.push((index, CellRef { sheet: name.clone(), row: row as u32, column: column as u32 }, content));
                }
            }
        }
        out
    }

    /// Put slot references where stray formulas were. Outside the undo history: undoing what
    /// brought a formula in restores the cell as it was before that.
    pub(crate) fn hold_slots(&mut self, cells: &[(u32, CellRef, String)]) -> Result<()> {
        let m = self.model_mut()?;
        m.pause_evaluation();
        let out = cells.iter().try_for_each(|(index, cell, input)| m.set_unrecorded_input(*index, cell.row as i32, cell.column as i32, input));
        m.resume_evaluation();
        m.evaluate();
        out.map_err(|e| anyhow!(e))
    }

    /// What the slots' range trackers say now.
    pub(crate) fn trackers(&self, slots: &[u32]) -> HashMap<u32, String> {
        let (Some(m), Some(sheet)) = (self.model.as_ref(), self.link_sheet()) else { return HashMap::new() };
        slots.iter().filter_map(|s| m.get_cell_content(sheet, *s as i32, TRACK_COLUMN).ok().filter(|c| !c.is_empty()).map(|c| (*s, c))).collect()
    }

    pub(crate) fn set_trackers(&mut self, trackers: &[(u32, String)]) -> Result<()> {
        if trackers.is_empty() {
            return Ok(());
        }
        let m = self.model_mut()?;
        let sheet = m.ensure_unrecorded_sheet(LINK_SHEET).map_err(|e| anyhow!(e))?;
        m.pause_evaluation();
        let out = trackers.iter().try_for_each(|(slot, f)| m.set_unrecorded_input(sheet, *slot as i32, TRACK_COLUMN, f));
        m.resume_evaluation();
        m.evaluate();
        out.map_err(|e| anyhow!(e))
    }

    fn block_sheet(&self) -> Option<u32> {
        self.model.as_ref()?.get_worksheets_properties().iter().position(|p| p.name == BLOCK_SHEET).map(|i| i as u32)
    }

    /// The labels of the hidden sheet of range values: first column to (range, width).
    pub(crate) fn block_labels(&self) -> std::collections::BTreeMap<u32, (String, u32)> {
        self.raw_block_labels().into_iter().map(|(c, (width, _, key))| (c, (key, width))).collect()
    }

    fn raw_block_labels(&self) -> std::collections::BTreeMap<u32, (u32, u32, String)> {
        let mut out = std::collections::BTreeMap::new();
        let (Some(m), Some(sheet)) = (self.model.as_ref(), self.block_sheet()) else { return out };
        let Ok(ws) = m.get_model().workbook.worksheet(sheet) else { return out };
        for (column, _) in ws.sheet_data.cells_in_row(1) {
            if let Ok(SheetValue::String(label)) = m.get_model().get_cell_value_by_index(sheet, 1, column) {
                let mut parts = label.splitn(3, '|');
                if let (Some(Ok(w)), Some(Ok(h)), Some(key)) = (parts.next().map(str::parse), parts.next().map(str::parse), parts.next()) {
                    out.insert(column as u32, (w, h, key.to_string()));
                }
            }
        }
        out
    }

    /// Used rows of a sheet, by name.
    pub(crate) fn used_rows(&self, sheet: &str) -> u32 {
        self.model.as_ref().zip(self.calculated_sheet(sheet)).map_or(0, |(m, (index, _))| super::used_size(m, index).0)
    }

    /// Append the values of columns `first..=last` of a sheet to `rows`, from row `row` down.
    pub(crate) fn append_values(&self, sheet: &str, row: u32, first: u32, last: u32, rows: &mut [Vec<CellValue>]) {
        let index = self.calculated_sheet(sheet).map(|(i, _)| i);
        for (i, out) in rows.iter_mut().enumerate() {
            for column in first..=last {
                out.push(index.and_then(|s| self.value_at(s, row + i as u32, column)).unwrap_or(CellValue::Blank));
            }
        }
    }

    /// A copied cell's input at its destination. A table cell (whose formula the sheet engine
    /// cannot read) becomes a new table cell with its sheet references shifted like any
    /// copied formula, so a filled `=XLOOKUP(A2, customers[id], …)` reads A3, A4, …; the new
    /// cell is queued for the workbook to store. Other formulas are translated as usual.
    pub(crate) fn copy_input(&mut self, input: &str, from: (u32, u32), to: (u32, u32, u32)) -> Result<String> {
        let Some(slot) = slot_of(input.trim()) else { return self.translate(input, from, to) };
        if input.contains(SPILL_PREFIX) {
            anyhow::bail!("copying a table formula that spills into several cells is not supported yet: type it in the destination cell");
        }
        let formula = self.table_cells.get(&slot).cloned().ok_or_else(|| anyhow::anyhow!("a copied table formula is missing; reload and try again"))?;
        let (rows, columns) = (to.1 as i64 - from.0 as i64, to.2 as i64 - from.1 as i64);
        let shifted = crate::table_formula::shift_cells(&formula, rows, columns)
            .map_err(|e| anyhow::anyhow!("cannot copy {formula}: {}", e.message))?
            .unwrap_or(formula);
        let next = self.table_cells.keys().chain(self.copied_table_cells.iter().map(|(s, _)| s)).max().copied().unwrap_or(0) + 1;
        self.table_cells.insert(next, shifted.clone());
        self.copied_table_cells.push((next, shifted));
        Ok(slot_input(next, false))
    }

    /// The table cells made by copies since the last call (slot, formula), for the workbook
    /// to store in the same change.
    pub(crate) fn take_copied_table_cells(&mut self) -> Vec<(u32, String)> {
        std::mem::take(&mut self.copied_table_cells)
    }

    /// What a cell's content on sheet `index` is shown as: a table cell's formula instead of
    /// its reference, with cells on that sheet written without the sheet's name.
    pub(crate) fn shown_input(&self, index: u32, content: String) -> String {
        match slot_of(&content).and_then(|s| self.table_cells.get(&s)) {
            Some(f) => {
                let home = self.name_of(index).unwrap_or_default();
                format!("={}", crate::table_formula::unqualify_cells(f, &home))
            }
            None => content,
        }
    }

    /// `(row, column, formula as typed)`, from 0, of the cells of a sheet whose formula calls
    /// `function`. Cells are looked at only when some formula of the sheet does.
    pub(crate) fn typed_calls(&self, index: u32, function: &str) -> Result<Vec<(u32, u32, String)>> {
        let call = format!("{function}(");
        let calls = |f: &str| f.to_ascii_uppercase().contains(&call);
        let in_slots = self.table_cells.values().any(|f| calls(f));
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let wanted: HashSet<i32> = ws.shared_formulas.iter().enumerate()
            .filter(|(_, f)| calls(f) || in_slots && f.contains("_rf_"))
            .map(|(i, _)| i as i32).collect();
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        for (row, column, cell) in ws.sheet_data.cells() {
            if cell.get_formula().is_none_or(|f| !wanted.contains(&f)) {
                continue;
            }
            let shown = self.shown_input(index, m.get_cell_content(index, row, column).unwrap_or_default());
            if calls(&shown) {
                out.push((row as u32 - 1, column as u32 - 1, shown));
            }
        }
        Ok(out)
    }

    /// Every table cell on the sheets, hidden ones included, in sheet, row, column order.
    pub fn slot_cells(&self) -> Vec<SlotCell> {
        let Some(m) = self.model.as_ref() else { return Vec::new() };
        let mut out = Vec::new();
        for (index, name) in self.calculated_sheets() {
            let Ok(ws) = m.get_model().workbook.worksheet(index) else { continue };
            for (row, column, cell) in ws.sheet_data.cells() {
                if !matches!(*cell, Cell::CellFormula { .. } | Cell::ArrayFormula { .. }) {
                    continue;
                }
                let content = m.get_cell_content(index, row, column).unwrap_or_default();
                if let Some(slot) = slot_of(&content) {
                    out.push(SlotCell { cell: CellRef { sheet: name.clone(), row: row as u32, column: column as u32 }, slot });
                }
            }
        }
        out
    }

    /// Create the very hidden sheet of table result `slot` (before anything refers to it).
    pub(crate) fn ensure_spill_sheet(&mut self, slot: u32) -> Result<()> {
        self.model_mut()?.ensure_unrecorded_sheet(&format!("{SPILL_PREFIX}{slot}")).map_err(|e| anyhow!(e))?;
        Ok(())
    }

    /// Write table-cell results into their slots, with the Table values their formulas read,
    /// outside the undo history, and evaluate once.
    pub(crate) fn set_slot_values(&mut self, values: &[(u32, CellValue)], inputs: &[(u32, crate::formula_route::Inputs)]) -> Result<()> {
        if values.is_empty() {
            return Ok(());
        }
        let labels = self.raw_block_labels();
        let m = self.model_mut()?;
        let sheet = m.ensure_unrecorded_sheet(LINK_SHEET).map_err(|e| anyhow!(e))?;
        let mut blocks: Vec<&crate::formula_route::Block> = inputs.iter().flat_map(|(_, i)| &i.blocks).collect();
        blocks.sort_by_key(|b| b.column);
        blocks.dedup_by_key(|b| b.column);
        let shapes: HashSet<u32> = m.get_worksheets_properties().iter().filter_map(|p| p.name.strip_prefix(SPILL_PREFIX)?.parse().ok()).collect();
        m.pause_evaluation();
        let out = (|| -> std::result::Result<(), String> {
            for b in &blocks {
                let hidden = m.ensure_unrecorded_sheet(BLOCK_SHEET)?;
                let width = b.rows.first().map_or(1, Vec::len) as u32;
                // Labels and rows of a block that had these columns before.
                for (c, (w, h, _)) in labels.range(..b.column + width).filter(|(c, (w, ..))| **c + *w > b.column) {
                    if *c != b.column {
                        m.set_unrecorded_input(hidden, 1, *c as i32, "")?;
                    }
                    for column in b.column.max(*c)..(b.column + width).min(c + w) {
                        for row in b.rows.len() as u32..*h {
                            m.set_unrecorded_input(hidden, row as i32 + 2, column as i32, "")?;
                        }
                    }
                }
                m.set_unrecorded_input(hidden, 1, b.column as i32, &format!("'{width}|{}|{}", b.rows.len(), b.key))?;
                for (r, row) in b.rows.iter().enumerate() {
                    for (c, v) in row.iter().enumerate() {
                        m.set_unrecorded_input(hidden, r as i32 + 2, b.column as i32 + c as i32, &typed(v))?;
                    }
                }
            }
            for (slot, i) in inputs {
                for (k, v) in i.points.iter().enumerate() {
                    m.set_unrecorded_input(sheet, *slot as i32, POINT_COLUMN as i32 + k as i32, &typed(v))?;
                }
            }
            for (slot, v) in values {
                // A cell that shows a spilled result reads it from its own sheet.
                if matches!(v, CellValue::Array(_)) || shapes.contains(slot) {
                    let input = match v {
                        CellValue::Array(rows) => array_constant(rows),
                        CellValue::Formula { content, .. } => content.clone(),
                        v => array_constant(&[vec![v.clone()]]),
                    };
                    let spill = m.ensure_unrecorded_sheet(&format!("{SPILL_PREFIX}{slot}"))?;
                    m.set_unrecorded_input(spill, 1, 1, &input)?;
                    continue;
                }
                m.set_unrecorded_input(sheet, *slot as i32, RESULT_COLUMN, &typed(v))?;
            }
            Ok(())
        })();
        m.resume_evaluation();
        m.evaluate();
        out.map_err(|e| anyhow!(e))
    }

    /// The slots whose values the given cells depend on through the sheet engine's
    /// formulas: references, ranges, defined names and spilled arrays, followed
    /// transitively. `refused` says why when more than [`MAX_PRECEDENT_CELLS`] formulas would be
    /// visited. What is behind a hidden sheet is visited last, and too many there refuse
    /// nothing: versions up to 0.6.0 did not follow it. Then the slots found are not all.
    /// References computed while evaluating (`INDIRECT`, `OFFSET`) are not followed.
    pub(crate) fn slots_feeding(&self, cells: &[CellRef], ranges: &[crate::table_formula::RangeRef]) -> Feeding {
        self.feeding(cells, ranges, &[])
    }

    /// [`Self::slots_feeding`], which also says whether the cells `sought` (from 1) feed the given ones.
    pub(crate) fn feeding(&self, cells: &[CellRef], ranges: &[crate::table_formula::RangeRef], sought: &[(u32, i32, i32)]) -> Feeding {
        let mut out = Feeding::default();
        let Some(m) = self.model.as_ref() else { return out };
        let model = m.get_model();
        let wb = &model.workbook;
        let names = wb.get_defined_names_with_scope();
        let calculated: HashMap<String, u32> = self.calculated_sheets().into_iter().map(|(i, n)| (n.to_lowercase(), i)).collect();
        let sheet_index = |name: &str| -> Option<u32> { calculated.get(&name.to_lowercase()).copied() };
        let is_hidden = |sheet: u32| wb.worksheet(sheet).is_ok_and(|ws| ws.state != ironcalc::base::types::SheetState::Visible);
        let mut seen: HashSet<(u32, i32, i32)> = HashSet::new();
        // What is reached without a hidden sheet, and what is reached through one.
        let mut queues: [VecDeque<(u32, i32, i32)>; 2] = Default::default();
        for c in cells {
            if let Some(i) = sheet_index(&c.sheet) {
                queues[usize::from(is_hidden(i))].push_back((i, c.row as i32, c.column as i32));
            }
        }
        let mut dims: HashMap<u32, (i32, i32, i32, i32)> = HashMap::new();
        // Formula texts to scan, with the sheet they are read on.
        let mut texts: Vec<(u32, String)> = ranges.iter().map(|r| (0, format!("={}", r.text()))).collect();
        if !texts.is_empty() {
            // No cell: only the ranges are looked at.
            queues[0].push_back((u32::MAX, 0, 0));
        }
        let mut names_done: HashSet<(String, Option<u32>)> = HashSet::new();
        // Ranges that overlap, like those of a rolling average, read the same cells, which count once: in tall
        // ranges, and once more in wide ones. So a range costs its shorter side and the cells new in it.
        let (mut tall, mut wide) = (Covered::default(), Covered::default());
        // Formulas visited and different cells passed over in ranges, by queue.
        let (mut visited, mut passed) = ([0usize; 2], [0usize; 2]);
        let over = |visited: &[usize; 2], passed: &[usize; 2], i: usize| visited[i] > MAX_PRECEDENT_CELLS || passed[i] > MAX_PASSED_CELLS;
        loop {
            let behind = usize::from(queues[0].is_empty());
            if over(&visited, &passed, behind) {
                break;
            }
            let Some((s, r, c)) = queues[behind].pop_front() else { break };
            if !seen.insert((s, r, c)) {
                continue;
            }
            out.met |= sought.contains(&(s, r, c));
            match wb.worksheet(s).ok().and_then(|ws| ws.cell(r, c).map(|c| c.into_owned())) {
                Some(Cell::CellFormula { .. } | Cell::ArrayFormula { .. }) => {
                    let content = m.get_cell_content(s, r, c).unwrap_or_default();
                    if let Some(slot) = slot_of(&content) {
                        out.slots.insert(slot);
                        continue;
                    }
                    visited[behind] += 1;
                    texts.push((s, content));
                }
                Some(Cell::SpillCell { a, .. }) => queues[behind].push_back((s, a.0, a.1)),
                _ => {}
            }
            while let Some((on, text)) = texts.pop() {
                out.computed |= !sought.is_empty() && super::trace::computes(&text);
                for t in tokens(&text) {
                    match t {
                        TokenType::Reference { sheet, row, column, .. } => {
                            let target = match &sheet { Some(n) => sheet_index(n), None => Some(on) };
                            if let Some(t) = target {
                                queues[behind.max(usize::from(is_hidden(t)))].push_back((t, row, column));
                            }
                        }
                        TokenType::Range { sheet, left, right } => {
                            let Some(t) = (match &sheet { Some(n) => sheet_index(n), None => Some(on) }) else { continue };
                            let Ok(ws) = wb.worksheet(t) else { continue };
                            out.met |= sought.iter().any(|(s, r, c)| *s == t && (left.row.min(right.row)..=left.row.max(right.row)).contains(r) && (left.column.min(right.column)..=left.column.max(right.column)).contains(c));
                            let dim = *dims.entry(t).or_insert_with(|| { let d = ws.dimension(); (d.min_row, d.max_row, d.min_column, d.max_column) });
                            let (r1, r2) = (left.row.min(right.row).max(dim.0), left.row.max(right.row).min(dim.1));
                            let (c1, c2) = (left.column.min(right.column).max(dim.2), left.column.max(right.column).min(dim.3));
                            if r1 > r2 || c1 > c2 {
                                continue;
                            }
                            let to = behind.max(usize::from(is_hidden(t)));
                            let mut parts: Vec<(i32, i32, Vec<Stretch>)> = Vec::new();
                            if r2 - r1 >= c2 - c1 {
                                // Neighbouring columns with the same new rows are read together.
                                for column in c1..=c2 {
                                    let new = tall.add(t, column, r1, r2);
                                    match parts.last_mut() {
                                        Some((_, last, rows)) if *rows == new => *last = column,
                                        _ => parts.push((column, column, new)),
                                    }
                                }
                            } else {
                                (r1..=r2).for_each(|row| parts.extend(wide.add(t, row, c1, c2).into_iter().map(|(first, last)| (first, last, vec![(row, row)]))));
                            }
                            for (first, last, row) in parts.iter().flat_map(|(a, b, rows)| rows.iter().flat_map(move |(from, until)| (*from..=*until).map(move |row| (*a, *b, row)))) {
                                for (col, cell) in ws.sheet_data.cells_in_row_between(row, first, last) {
                                    passed[to] += 1;
                                    // Nothing feeds a plain value.
                                    if matches!(*cell, Cell::CellFormula { .. } | Cell::ArrayFormula { .. } | Cell::SpillCell { .. }) {
                                        queues[to].push_back((t, row, col));
                                    }
                                }
                                if passed[to] > MAX_PASSED_CELLS {
                                    break;
                                }
                            }
                        }
                        TokenType::Ident(name) => {
                            // A defined name: the sheet's own first, then the workbook's.
                            let lower = name.to_lowercase();
                            let found_name = names.iter().find(|(n, scope, _)| n.to_lowercase() == lower && *scope == Some(on))
                                .or_else(|| names.iter().find(|(n, scope, _)| n.to_lowercase() == lower && scope.is_none()));
                            if let Some((n, scope, f)) = found_name {
                                if names_done.insert((n.to_lowercase(), *scope)) {
                                    texts.push((on, f.clone()));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if over(&visited, &passed, 0) {
            out.refused = Some(format!("more than {MAX_PRECEDENT_CELLS} sheet cells feed this table formula; Alephgrid cannot check it for circular references"));
        }
        out.partly = over(&visited, &passed, 0) || over(&visited, &passed, 1);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{Covered, Feeding};
    use crate::table_formula::CellRef;
    use crate::tests::{sheet_input, TempWb};

    /// What feeds the last formula on a sheet with `ones` cells of 1, in rows and columns, and these formulas.
    fn feeds(ones: (u32, u32), formulas: &[(u32, u32, String)]) -> Feeding {
        let mut t = TempWb::new();
        let sheet = t.wb.with_sheets(|s| Ok(s.create("Data")?.index)).unwrap();
        let ones: Vec<_> = (0..ones.0).flat_map(|r| (0..ones.1).map(move |c| sheet_input(r, c, "1"))).collect();
        t.wb.set_sheet_cells(sheet, &ones).unwrap();
        t.wb.set_sheet_cells(sheet, &formulas.iter().map(|(r, c, f)| sheet_input(*r, *c, f)).collect::<Vec<_>>()).unwrap();
        let (row, column, _) = formulas.last().unwrap();
        let cell = CellRef { sheet: "Data".into(), row: row + 1, column: column + 1 };
        let sheets = t.wb.sheets();
        sheets.slots_feeding(&[cell], &[])
    }

    #[test]
    fn wide_ranges_that_overlap_count_each_cell_once() {
        // 1,100 averages of 1,000 columns each, over the same row.
        let name = |c: u32| ironcalc::base::expressions::utils::number_to_column(c as i32).unwrap();
        let sums: Vec<_> = (1..=1100).map(|c| (1, c - 1, if c == 1 { "=A1".into() } else { format!("={}2+AVERAGE({}1:{}1)", name(c - 1), name(c), name(c + 999)) })).collect();
        let found = feeds((1, 2100), &sums);
        assert!(found.refused.is_none() && !found.partly);
    }

    #[test]
    fn rows_of_a_column_are_new_once() {
        let mut c = Covered::default();
        assert_eq!(c.add(1, 1, 5, 10), [(5, 10)]);
        assert_eq!(c.add(1, 1, 6, 9), []);
        assert_eq!(c.add(1, 1, 6, 11), [(11, 11)]);
        assert_eq!(c.add(1, 1, 20, 30), [(20, 30)]);
        assert_eq!(c.add(1, 1, 1, 40), [(1, 4), (12, 19), (31, 40)]);
        assert_eq!(c.add(1, 1, 1, 40), []);
        assert_eq!(c.add(1, 2, 3, 3), [(3, 3)], "another column");
        // A rolling window leaves one stretch behind, so the next one costs no more.
        for row in 100..5000 {
            assert_eq!(c.add(2, 1, row, row + 30).iter().map(|(a, b)| b - a + 1).sum::<i32>(), if row == 100 { 31 } else { 1 });
        }
        assert_eq!(c.0[&(2, 1)].len(), 1);
    }
}
