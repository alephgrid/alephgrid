//! Free-form, Excel-compatible sheets powered by IronCalc.
//!
//! All sheets of a Alephgrid workbook live in one IronCalc model, so formulas can
//! reference each other (`=Budget!B4 * 2`). The model is persisted as a blob inside
//! the workbook's DuckDB file, next to the big columnar tables. Rows and columns
//! are 0-based on the wire and 1-based inside IronCalc.

use std::borrow::Cow;

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::formatter::dates::from_excel_date;
use ironcalc::base::formatter::lexer::is_likely_date_number_format;
use ironcalc::base::types::CellType;
use ironcalc::base::{StepCell, StepDiffs, UserModel};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub(crate) mod audit;
pub(crate) mod blind;
mod calculate;
mod editing;
mod find;
mod format;
mod layout;
pub(crate) mod series;
pub use layout::{Axis, ColorFilter, ColorOf, RangeColors, LineSize, MergeMode, SheetLayout, GRID_COLUMN_WIDTH, GRID_ROW_HEIGHT, MAX_LAYOUT_ROWS};
pub use find::{SheetMatches, SheetReplacePreview, SheetReplaced, SheetSearch, SortBy, SortOn};
pub(crate) use find::MAX_LIST;
mod links;
mod pivots;
mod r1c1;
mod linebreaks;
mod shift;
pub(crate) mod times;
pub(crate) mod trace;
mod walk;
pub(crate) mod whatif;
pub(crate) mod weblinks;
pub(crate) use format::is_font_name;
pub use format::{CellFormat, CellLine, CellLines, CellStyle, FormatPreview, LinePatch, LinesPatch, RowHeights, StyledCell, StylePatch};
mod cellstyles;
pub use cellstyles::NamedCellStyle;
pub(crate) use format::is_hex_color;
pub use links::{Anchor, SlotCell, LINK_SHEET, MAX_SPILL_CELLS};
pub(crate) use links::{Feeding, SPILL_PREFIX, mentions_link_sheet, slot_input, slot_of, BLANK_CELL, BLOCK_SHEET, POINT_COLUMN};
pub use editing::{CellArea, CellDetail, CellError, FillDirection, FormulaProblem, NamedRange, PastedBorder, PastedCell, PasteMode, PasteShape};

const LANG: &str = "en";
/// Hard cap on cells written in one go (paste, query → sheet).
pub const MAX_BULK_CELLS: usize = 1_000_000;
/// Excel's grid size, which IronCalc enforces.
pub const MAX_ROWS: u32 = 1_048_576;
pub const MAX_COLUMNS: u32 = 16_384;
/// Largest used range converted to a table in one go.
pub const MAX_CONVERT_CELLS: u64 = 20_000_000;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SheetInfo {
    pub index: u32,
    /// The sheet's stable id: it stays when sheets are moved, renamed or deleted.
    #[serde(default)]
    pub id: u32,
    pub name: String,
    /// Used range, 0-based exclusive bounds.
    pub rows: u32,
    pub columns: u32,
    /// The revision that last inserted, deleted or moved this sheet's rows, columns or
    /// cells, or shifted its index. Send it with changes that address cells by position
    /// (`layout`): they are refused, not misapplied, once it moved on.
    #[serde(default)]
    pub layout: u64,
    /// Columns kept in view while scrolling sideways (S.05).
    #[serde(default)]
    pub frozen_columns: u32,
    /// Rows kept in view while scrolling down (S.05).
    #[serde(default)]
    pub frozen_rows: u32,
    /// The tab's colour, `#RRGGBB` (S.07).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub color: Option<String>,
    /// The tables in this sheet, left to right. Only the list of all sheets (`sheets`) has
    /// them; replies about one sheet leave the field out, meaning nothing about them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tables: Option<Vec<crate::sheettables::SheetTableInfo>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    Right,
    Center,
}

/// One rendered cell: `[display, align, input]`. `input` is present only when it
/// differs from `display` (formulas, formatted numbers), to keep frames small.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SheetCell(pub String, pub Align, #[serde(default, skip_serializing_if = "Option::is_none")] pub Option<String>);

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SheetBlock {
    pub row_start: u32,
    /// `rows[i][j]` is the cell in sheet column `column_start + j`, `null` when empty.
    #[ts(type = "(SheetCell | null)[][]")]
    pub rows: Vec<Vec<Option<SheetCell>>>,
    /// As [`SheetInfo::layout`]: the layout these addresses were read at.
    #[serde(default)]
    pub layout: u64,
    #[serde(default)]
    pub column_start: u32,
    /// Cells of this block whose style is not the default (S.01), empty cells included, by
    /// their row and column in the sheet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<StyledCell>>")]
    pub styles: Vec<StyledCell>,
    /// Cells of this block, as `[row, column]` in the sheet, that show an earlier result
    /// while a new one is calculated (see `recalc.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<(u32, u32)>>")]
    pub stale: Vec<(u32, u32)>,
    /// Numbers their text does not tell exactly (a format rounds or dresses them), as
    /// `[row, column, number]`: colour rules and bars go by them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<(u32, u32, f64)>>")]
    pub numbers: Vec<(u32, u32, f64)>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, TS)]
pub struct SheetInput {
    pub row: u32,
    pub column: u32,
    /// Text exactly as typed: `42`, `hello`, `=SUM(A1:A9)`. Empty clears the cell.
    pub value: String,
    /// What the cell showed in its editor when the user started editing (its input, or
    /// its display when it has no input; empty for an empty cell). When given and the
    /// cell holds something else now, someone else changed it: the whole request is
    /// refused with [`Conflict`](crate::Conflict) and nothing is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base: Option<String>,
}

pub struct Sheets {
    model: Option<UserModel<'static>>,
    /// The cells whose formulas the reader holding the model now does not see. Set each time
    /// the model is taken for reading, and cleared each time it is taken for a change.
    pub(crate) veil: crate::sheetlocks::Veil,
    /// IronCalc keeps one history entry per primitive change; these group them into
    /// user-level steps so one paste is one undo. They cover the change in progress: once it
    /// is made, the workbook takes its entries into the undo log (see `steps.rs`).
    pub(crate) undo_groups: Vec<u32>,
    redo_groups: Vec<u32>,
    /// Bumped whenever the model is about to change (after validation), so a caller can
    /// tell a rejected request from a failure part-way through a change.
    /// Also when a cell stops waiting (`set_waiting`): readers wait for the end of a change that
    /// moved this (`Shared::committed_sheets`).
    changes: u64,
    /// Formulas of the table cells (F.09), by result slot: shown in place of the
    /// `=_rf_links!$B$n` reference the sheet engine holds for them.
    table_cells: std::collections::HashMap<u32, String>,
    /// Table cells made by copying one (fill, drag fill, paste) and not yet stored: the
    /// workbook stores them with these slots in the same change (see `take_copied_table_cells`).
    copied_table_cells: Vec<(u32, String)>,
    /// Cells that moved or were copied by the change in progress, for the labels of ranges.
    carried: Vec<crate::sheetlabels::LabelMove>,
    /// Why table cells show `#CALC!`, by slot.
    refusals: std::collections::HashMap<u32, String>,
    /// Table cells whose result is out of date, by slot (see `recalc.rs`).
    waiting: std::collections::HashSet<u32>,
    /// The data tables: their results count as waiting too when they may be from an earlier state.
    data_tables: Vec<trace::DataTableCells>,
    /// What table cells and pivots go by. Known only while the results of a data table may be from an earlier
    /// state.
    read_through: blind::Through,
    /// Them and every cell that reads one, worked out when asked (see `trace.rs`).
    waiting_cells: std::sync::OnceLock<std::collections::HashSet<(u32, i32, i32)>>,
    /// Where the Tables are and the names pointing into them (see `reads_table_area`).
    table_areas: Vec<(String, u32, u32)>,
    /// Whether anyone has said yet where the Tables are.
    pub(crate) areas_known: bool,
    table_names: Vec<String>,
    /// The layouts when the change in progress began (see [`Sheets::begin`]).
    layouts_at_begin: Vec<u64>,
    /// The sheets' stable ids then.
    ids_at_begin: Vec<u32>,
    /// The highest stable id a sheet of this workbook ever had, also while there is no model:
    /// ids are never given twice, as pivots, rules, comments and undo steps are kept by them.
    ids_used: u32,
    /// The change in progress made or dropped the model as a whole: no step describes that.
    replaced: bool,
    /// The revision of the change in progress.
    stamp: u64,
    /// [`SheetInfo::layout`] of every worksheet, by index (the hidden link sheet included).
    layouts: Vec<u64>,
    /// Worker (Python) functions, evaluated from their result cache (phase 8).
    external: Option<ironcalc::base::external::ExternalHook>,
    /// The pivots `GETPIVOTDATA` finds (see `sheetpivots.rs`).
    pivots: Option<ironcalc::base::PivotHook>,
    /// Cells of locked sheets whose formulas `FORMULATEXT` does not tell (`sheetlocks.rs`).
    hidden_formulas: Vec<ironcalc::base::HiddenFormulas>,
    /// When formulas are calculated (see `calculation.rs`).
    pub(crate) calculation: ironcalc::base::calculation::Calculation,
    /// Formulas over other workbooks that an import took out, until the workbook keeps them
    /// (see `booklinks.rs`).
    outside: Vec<crate::booklinks::TakenLinks>,
    /// Set from outside (a deadline or cancel) to stop a running evaluation (SEC.07).
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

/// What one change did to the sheet model, for the undo log.
#[derive(Default)]
pub(crate) struct SheetChange {
    pub diffs: StepDiffs,
    /// For each name that it gave a sheet, in order: what said that name before.
    pub given: Vec<ironcalc::base::NameGiven>,
    /// Sheets, by stable id, whose rows, columns or cells (or index) moved.
    pub moved: std::collections::BTreeSet<u32>,
    /// The model was made, adopted from a file, or dropped as a whole.
    pub replaced: bool,
}

/// A sheet column converted for a table: its inferred SQL type and canonical text values.
pub struct TypedColumn {
    pub name: String,
    pub sql_type: &'static str,
    pub values: Vec<Option<String>>,
}

thread_local! {
    static HIDDEN_TOO: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// While one is held, this thread also reaches hidden sheets by index: reading and writing a
/// file is about every sheet. Those the engine keeps for itself stay out of reach.
pub(crate) struct HiddenToo;

impl HiddenToo {
    pub(crate) fn new() -> HiddenToo {
        HIDDEN_TOO.with(|n| n.set(n.get() + 1));
        HiddenToo
    }

    fn takes(name: &str) -> bool {
        HIDDEN_TOO.with(|n| n.get()) > 0 && name != LINK_SHEET && !name.starts_with(links::SPILL_PREFIX)
    }
}

impl Drop for HiddenToo {
    fn drop(&mut self) {
        HIDDEN_TOO.with(|n| n.set(n.get() - 1));
    }
}

/// The most characters a sheet's name can have, as in the files it is exported to.
const MAX_NAME: usize = 31;

/// Why `name` cannot name a sheet: the rule the sheet engine keeps, in words.
fn check_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("a sheet needs a name");
    }
    let mut odd: Vec<char> = Vec::new();
    for c in name.chars().filter(|c| "\\/*?:[]".contains(*c)) {
        if !odd.contains(&c) {
            odd.push(c);
        }
    }
    if !odd.is_empty() {
        let said: Vec<String> = odd.iter().map(char::to_string).collect();
        bail!("sheet names cannot contain {}", said.join(" or "));
    }
    let length = name.chars().count();
    if length > MAX_NAME {
        bail!("sheet names can have up to {MAX_NAME} characters; this one has {length}");
    }
    Ok(())
}

impl Sheets {
    pub fn from_bytes(bytes: Option<Vec<u8>>) -> Result<Sheets> {
        let model = match bytes {
            Some(b) => Some(UserModel::from_bytes(&b, LANG).map_err(|e| anyhow!("corrupt sheet data: {e}"))?),
            None => None,
        };
        Ok(Sheets { veil: Default::default(),
            model,
            undo_groups: vec![],
            redo_groups: vec![],
            changes: 0,
            table_cells: Default::default(),
            copied_table_cells: Vec::new(),
            carried: Vec::new(),
            refusals: Default::default(),
            waiting: Default::default(),
            data_tables: Default::default(),
            read_through: Default::default(),
            waiting_cells: Default::default(),
            table_areas: Vec::new(),
            areas_known: false,
            table_names: Vec::new(),
            layouts_at_begin: vec![],
            ids_at_begin: vec![],
            ids_used: 0,
            replaced: false,
            stamp: 0,
            layouts: vec![],
            external: None,
            pivots: None,
            hidden_formulas: Vec::new(),
            calculation: Default::default(),
            outside: Vec::new(),
            cancel: None,
        })
    }

    /// Evaluate worker functions in cells through `hook` (on every model this holds).
    pub fn set_external(&mut self, hook: Option<ironcalc::base::external::ExternalHook>) {
        self.external = hook;
        self.attach();
    }

    /// Stop evaluations when `flag` becomes true (see [`crate::Workbook::sheet_cancel`]).
    pub fn set_cancel(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.cancel = Some(flag);
        self.attach();
    }

    /// The formulas over other workbooks that the last import took out.
    pub(crate) fn take_outside(&mut self) -> Vec<crate::booklinks::TakenLinks> {
        std::mem::take(&mut self.outside)
    }

    /// What a cell holds, as typed.
    pub(crate) fn typed_in(&self, index: u32, row: u32, column: u32) -> String {
        self.model.as_ref().and_then(|m| m.get_cell_content(index, row as i32 + 1, column as i32 + 1).ok()).unwrap_or_default()
    }

    pub(crate) fn attach(&mut self) {
        if let Some(m) = self.model.as_mut() {
            m.keep_sheet_ids(self.ids_used);
            m.set_external_functions(self.external.clone());
            m.set_pivots(self.pivots.clone());
            m.set_hidden_formulas(self.hidden_formulas.clone());
            // Every evaluation is bounded (SEC.07): cells read, arrays held, and a cancel.
            m.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, self.cancel.clone());
            m.set_calculation(self.calculation);
            // Nothing reads the engine's queue of changes for a remote copy: keep none (SEC.12).
            m.set_queue_changes(false);
        }
        self.guard_tables();
    }

    /// The formulas that no formula may tell, as they were stored; evaluates nothing.
    pub(crate) fn restore_hidden_formulas(&mut self, cells: Vec<ironcalc::base::HiddenFormulas>) {
        self.hidden_formulas = cells;
        self.attach();
    }

    /// [`Self::restore_hidden_formulas`] after the locks changed or moved: cells that tell a
    /// formula are worked out again, also when the workbook calculates by hand.
    pub(crate) fn set_hidden_formulas(&mut self, cells: Vec<ironcalc::base::HiddenFormulas>) -> bool {
        if self.hidden_formulas == cells {
            return false;
        }
        self.restore_hidden_formulas(cells);
        if !self.tells_formulas() {
            return false;
        }
        self.clear_cancel();
        if let Some(m) = self.model.as_mut() {
            m.calculate_now();
        }
        self.changes += 1;
        true
    }

    pub(crate) fn hidden_formulas(&self) -> Vec<ironcalc::base::HiddenFormulas> {
        self.hidden_formulas.clone()
    }

    /// Whether some formula of the sheets reads the text of another.
    pub(crate) fn tells_formulas(&self) -> bool {
        let tells = |f: &str| f.to_ascii_uppercase().contains("FORMULATEXT");
        self.table_cells.values().any(|f| tells(f)) || self.model.as_ref().is_some_and(|m| {
            let book = &m.get_model().workbook;
            book.defined_names.iter().any(|n| tells(&n.formula)) || book.worksheets.iter().any(|w| w.shared_formulas.iter().any(|f| tells(f)))
        })
    }

    /// Take `zone` as the one of `TODAY()` and `NOW()`, and work the sheets out again when they
    /// use them: the day they were saved on can be over. Not a change of the workbook: it is
    /// stored with the next one.
    pub(crate) fn follow_clock(&mut self, zone: &str) -> Result<()> {
        let Some(m) = self.model.as_mut() else { return Ok(()) };
        m.follow_timezone(zone).map_err(|e| anyhow!(e))?;
        let tells = |f: &str| { let f = f.to_ascii_uppercase(); f.contains("TODAY(") || f.contains("NOW(") };
        let book = &m.get_model().workbook;
        if book.defined_names.iter().any(|n| tells(&n.formula)) || book.worksheets.iter().any(|w| w.shared_formulas.iter().any(|f| tells(f))) {
            self.reevaluate();
        }
        Ok(())
    }

    /// Evaluate every formula again (worker results arrived). No input changes, nothing
    /// enters the undo history. False when there are no sheets.
    pub fn reevaluate(&mut self) -> bool {
        self.clear_cancel();
        self.attach();
        match self.model.as_mut() {
            Some(m) => {
                m.evaluate();
                true
            }
            None => false,
        }
    }

    /// Start a change that will commit as revision `stamp`.
    pub fn begin(&mut self, stamp: u64) {
        if let Some(c) = &self.cancel {
            c.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        self.forget_history();
        self.stamp = stamp;
        self.replaced = false;
        self.layouts_at_begin = self.layouts.clone();
        self.ids_at_begin = self.sheet_ids();
    }

    /// After a change: give new worksheets a layout.
    pub fn finish(&mut self) {
        self.settle_layouts();
    }

    /// Values of `source` are now in `target` as well, or instead: labels go along.
    pub(crate) fn carry_values(&mut self, index: u32, source: CellArea, target: CellArea, along: crate::sheetlabels::Along) -> Result<()> {
        let sheet = self.sheet_id(index)?;
        self.carried.push(crate::sheetlabels::LabelMove::Copy { sheet, source, target, along });
        Ok(())
    }

    /// What moved or was copied since the last call.
    pub(crate) fn take_carried(&mut self) -> Vec<crate::sheetlabels::LabelMove> {
        std::mem::take(&mut self.carried)
    }

    /// What the change in progress did, taken out of the engine's history for the undo log.
    pub(crate) fn take_step(&mut self) -> SheetChange {
        self.undo_groups.clear();
        self.redo_groups.clear();
        let before = std::mem::take(&mut self.ids_at_begin);
        let (diffs, given) = match self.model.as_mut() {
            Some(m) if !self.replaced => (m.take_step(before.clone()), m.take_names_given()),
            _ => Default::default(),
        };
        let was: std::collections::HashMap<u32, u64> = before.into_iter().zip(self.layouts_at_begin.iter().copied()).collect();
        let moved = self.sheet_ids().into_iter().zip(self.layouts.iter()).filter(|(id, l)| was.get(id).is_some_and(|w| w != *l)).map(|(id, _)| id).collect();
        SheetChange { diffs, given, moved, replaced: self.replaced }
    }

    /// Undo or redo a step of the log. `moves`: it moves rows, columns, cells or sheets, so
    /// addresses read before now name other content. `along` says for each name that it gives a sheet what
    /// goes along, and the result what said that name before (see [`UserModel::replay_step`]).
    /// `follow`: names and addresses in Tables follow rows and columns (see `UserModel::replay_lines`).
    pub(crate) fn replay(&mut self, diffs: &StepDiffs, undo: bool, moves: bool, along: &[ironcalc::base::Along], follow: bool) -> Result<ironcalc::base::StepReplayed> {
        let replayed = self.model_mut()?.replay_lines(diffs, undo, along, follow).map_err(|e| anyhow!(crate::Conflict::moved(e)))?;
        if moves {
            self.moved_all();
        }
        Ok(replayed)
    }

    /// Marks of what these cells say, whatever they look like and show.
    pub(crate) fn text_marks(&self, cells: &[Option<StepCell>]) -> Vec<u64> {
        self.model.as_ref().map_or_else(|| vec![0; cells.len()], |m| m.text_marks(cells))
    }

    /// What a defined name says; `sheet`: the stable id of the sheet that it belongs to.
    pub(crate) fn name_says(&self, sheet: Option<u32>, name: &str) -> Option<String> {
        self.model.as_ref()?.name_says(sheet, name)
    }

    /// Marks of what cells hold now (see `UserModel::cell_marks`). A table cell has two forms
    /// of the same reference, by the shape of its result.
    pub(crate) fn cell_marks(&self, cells: &[(StepCell, bool)]) -> Vec<u64> {
        let Some(m) = &self.model else { return vec![0; cells.len()] };
        m.cell_marks(cells, |text| match links::slot_of(&text) {
            Some(slot) => links::slot_input(slot, false),
            None => text,
        })
    }

    fn worksheet_count(&self) -> usize {
        self.model.as_ref().map(|m| m.get_worksheets_properties().len()).unwrap_or(0)
    }

    /// New worksheets (created, imported, the link sheet) get the current stamp; a list
    /// that does not match (another model) is stamped as a whole.
    fn settle_layouts(&mut self) {
        let n = self.worksheet_count();
        if self.layouts.len() > n {
            self.layouts = vec![self.stamp; n];
        }
        self.layouts.resize(n, self.stamp);
    }

    /// Layouts as stored (`stored`), or every sheet at `revision` when they do not fit the
    /// model (a workbook from before layouts were kept).
    pub fn set_layouts(&mut self, stored: Option<Vec<u64>>, revision: u64) {
        let n = self.worksheet_count();
        self.layouts = match stored {
            Some(l) if l.len() == n => l,
            _ => vec![revision; n],
        };
    }

    pub fn layouts(&self) -> &[u64] {
        &self.layouts
    }

    fn layout_of(&self, index: u32) -> u64 {
        self.layouts.get(index as usize).copied().unwrap_or(0)
    }

    fn moved(&mut self, index: u32) {
        self.settle_layouts();
        if let Some(l) = self.layouts.get_mut(index as usize) {
            *l = self.stamp;
        }
    }

    fn moved_all(&mut self) {
        let n = self.worksheet_count();
        self.layouts = vec![self.stamp; n];
    }

    /// A sheet was put in at `index`: it and every later position hold another sheet than before.
    /// Earlier positions keep their layout, so what is on its way to them is still taken.
    fn moved_from(&mut self, index: u32) {
        self.settle_layouts();
        for l in self.layouts.iter_mut().skip(index as usize) {
            *l = self.stamp;
        }
    }

    /// Refuse with [`Conflict`](crate::Conflict) unless sheet `index` still has layout
    /// `expected`.
    pub fn expect_layout(&self, index: u32, expected: u64) -> Result<()> {
        self.check_index(index)?;
        if self.layout_of(index) != expected {
            let name = self.name_of(index).unwrap_or_default();
            bail!(crate::Conflict::moved(format!(
                "rows, columns or cells of sheet {name:?} were inserted, deleted or moved since you read them (or the sheet's position changed); refresh and try again"
            )));
        }
        Ok(())
    }

    /// Record that the last user operation added `entries` IronCalc history entries.
    fn record(&mut self, entries: u32) {
        if entries > 0 {
            self.undo_groups.push(entries);
            self.redo_groups.clear();
        }
    }

    /// Undo steps the engine keeps (none between changes: the undo log has them).
    #[cfg(test)]
    pub fn engine_undo_len(&self) -> usize {
        self.model.as_ref().map(|m| m.undo_len()).unwrap_or(0)
    }

    /// Changes queued for a remote model (always none: nothing is sent, SEC.12).
    #[cfg(test)]
    pub fn queued_changes(&self) -> usize {
        self.model.as_ref().map(|m| m.queued_changes()).unwrap_or(0)
    }

    pub fn has_function_name(&self, name: &str) -> bool {
        self.model.as_ref().is_some_and(|m| m.get_model().workbook.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(name)))
    }

    pub fn has_function_definition(&self, d: &crate::functions::FunctionDefinition) -> bool {
        self.model.as_ref().is_some_and(|m| m.get_model().workbook.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(&d.name) && n.sheet_id.is_none() && n.formula == crate::functions::canonical_lambda(d)) && !m.get_model().workbook.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(&d.name) && n.sheet_id.is_some()))
    }

    /// Registry changes stay out of the undo log so undo cannot change a function pin.
    pub fn install_function(&mut self, d: &crate::functions::FunctionDefinition) -> Result<()> {
        if self.model.as_ref().is_some_and(|m| m.get_model().workbook.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(&d.name) && n.sheet_id.is_some())) {
            bail!("sheet-local imported name conflicts with workbook function {}", d.name);
        }
        if self.has_function_definition(d) { return Ok(()); }
        if self.model.is_none() { self.create("Sheet1")?; }
        let model = self.model_mut()?;
        let exists = model.get_model().workbook.defined_names.iter().any(|n| n.name.eq_ignore_ascii_case(&d.name));
        let formula = crate::functions::lambda(d);
        if exists { model.update_defined_name(&d.name, None, &d.name, None, &formula).map_err(|e| anyhow!(e))?; }
        else { model.new_defined_name(&d.name, None, &formula).map_err(|e| anyhow!(e))?; }
        model.evaluate();
        self.forget_history();
        Ok(())
    }

    /// Take a formula function's name out of the sheets.
    pub(crate) fn remove_function(&mut self, name: &str) -> Result<()> {
        let Some(found) = self.model.as_ref().and_then(|m| m.get_model().workbook.defined_names.iter().find(|n| n.name.eq_ignore_ascii_case(name) && n.sheet_id.is_none()).map(|n| n.name.clone())) else {
            return Ok(());
        };
        let model = self.model_mut()?;
        model.delete_defined_name(&found, None).map_err(|e| anyhow!(e))?;
        model.evaluate();
        self.forget_history();
        Ok(())
    }

    /// Defined names, other than `name` itself, whose formula calls it.
    pub(crate) fn names_using(&self, name: &str) -> Vec<String> {
        let Ok(m) = self.model() else { return vec![] };
        m.get_model().workbook.defined_names.iter().filter(|n| !n.name.eq_ignore_ascii_case(name) && crate::functions::formula_calls(&n.formula, name)).map(|n| n.name.clone()).collect()
    }

    /// Cells calling `name` on sheets a person hid (Alephgrid's own hidden sheets hold only
    /// copies of what stands in visible cells).
    pub(crate) fn hidden_cells_using(&self, name: &str) -> usize {
        let Ok(m) = self.model() else { return 0 };
        let mut n = 0;
        for (i, p) in m.get_worksheets_properties().iter().enumerate() {
            if p.state == "visible" || p.name == LINK_SHEET || p.name.starts_with(links::SPILL_PREFIX) {
                continue;
            }
            let Ok(sheet) = m.get_model().workbook.worksheet(i as u32) else { continue };
            n += sheet.sheet_data.cells().filter(|(row, column, _)| m.get_cell_content(i as u32, *row, *column).is_ok_and(|c| c.starts_with('=') && crate::functions::formula_calls(&c, name))).count();
        }
        n
    }

    /// Forget what the engine recorded of the change in progress.
    fn forget_history(&mut self) {
        if let Some(m) = self.model.as_mut() {
            m.clear_history();
        }
        self.undo_groups.clear();
        self.redo_groups.clear();
    }

    /// Add the sheet a new table lives in, after the others, and return its stable id.
    pub(crate) fn add_table_sheet(&mut self, table: &str) -> Result<u32> {
        let mut taken: Vec<String> = self.model.as_ref().map(|m| m.get_worksheets_properties().into_iter().map(|p| p.name).collect()).unwrap_or_default();
        let sheet = self.create(&crate::xlsx::sheet_name(table, &mut taken))?;
        self.sheet_id(sheet.index)
    }

    /// The stable id of every worksheet, by index (hidden ones included).
    pub(crate) fn sheet_ids(&self) -> Vec<u32> {
        self.every_sheet().into_iter().map(|(id, _)| id).collect()
    }

    /// The highest stable id a sheet has or had.
    pub(crate) fn ids_used(&self) -> u32 {
        self.model.as_ref().map_or(0, |m| m.sheet_ids_used()).max(self.ids_used)
    }

    /// Give new sheets ids above `used`.
    pub(crate) fn keep_ids(&mut self, used: u32) {
        self.ids_used = self.ids_used.max(used);
        self.attach();
    }

    /// Take the place of `earlier` in revision `stamp`: whoever waits for a change to commit sees
    /// that there is one. Any position may hold another sheet or other cells now.
    pub(crate) fn continue_from(&mut self, earlier: &Sheets, stamp: u64) {
        self.changes = earlier.changes + 1;
        self.stamp = stamp;
        self.moved_all();
    }

    /// Every sheet by index: id, name, and whether it is hidden.
    pub(crate) fn tabs(&self) -> crate::sheetlocks::Tabs {
        self.model.as_ref().map(|m| m.get_model().workbook.worksheets.iter().map(|w| (w.sheet_id, w.name.clone(), w.state != ironcalc::base::types::SheetState::Visible)).collect()).unwrap_or_default()
    }

    /// Id and name of every sheet by index, hidden ones included ([`Self::list`] leaves them out).
    pub(crate) fn every_sheet(&self) -> Vec<(u32, String)> {
        self.model.as_ref().map(|m| m.get_model().workbook.worksheets.iter().map(|w| (w.sheet_id, w.name.clone())).collect()).unwrap_or_default()
    }

    /// Hide or show a sheet by its id, whether it is hidden or not.
    pub(crate) fn set_hidden_by_id(&mut self, id: u32, hidden: bool) {
        if let Some(m) = self.model.as_mut() {
            m.set_hidden_by_id(id, hidden);
            self.changes += 1;
        }
    }

    /// The formulas that undoing or redoing a step writes ([`UserModel::step_formulas`]).
    pub(crate) fn step_formulas(&self, diffs: &StepDiffs, undo: bool) -> Vec<ironcalc::base::StepFormula> {
        self.model.as_ref().map(|m| m.step_formulas(diffs, undo)).unwrap_or_default()
    }

    /// The defined names that belong to these sheets, with what they say. Those of a deleted sheet are
    /// kept, for undo.
    pub(crate) fn names_of_sheets(&self, ids: &std::collections::BTreeSet<u32>) -> Vec<(String, String)> {
        let Some(m) = &self.model else { return Vec::new() };
        let names = m.get_model().workbook.defined_names.iter();
        names.filter(|n| n.sheet_id.is_some_and(|id| ids.contains(&id))).map(|n| (n.name.clone(), n.formula.clone())).collect()
    }

    /// Give sheets other names in what the defined names of a sheet say (see [`UserModel::names_say`]).
    pub(crate) fn names_say(&mut self, of: u32, called: &[(String, String)]) -> Result<()> {
        self.model_mut()?.names_say(of, called);
        Ok(())
    }

    /// Whether a cell or a defined name `says` something: each formula that a cell holds is asked as the sheet
    /// engine keeps it. Not those on the engine's own sheets, and not the names that wait with a deleted sheet.
    pub(crate) fn any_formula(&self, says: impl Fn(&str) -> bool) -> bool {
        let Some(m) = &self.model else { return false };
        let book = &m.get_model().workbook;
        let waits = |sheet: u32| !book.worksheets.iter().any(|w| w.sheet_id == sheet);
        book.defined_names.iter().any(|name| !name.sheet_id.is_some_and(waits) && says(&name.formula))
            || book.worksheets.iter().filter(|w| !w.name.starts_with("_rf_")).any(|w| {
                let used: std::collections::BTreeSet<i32> = w.sheet_data.cells().filter_map(|(_, _, cell)| cell.get_formula()).collect();
                used.into_iter().filter_map(|f| w.shared_formulas.get(usize::try_from(f).ok()?)).any(|text| says(text))
            })
    }

    /// Every tracker that the ranges of formulas over Tables ever had, as `ROWS(Plan!R2C2:R3C2)`: a formula stays
    /// in the list of its sheet when no cell holds it any more. One that lost an edge says `ROWS(#REF!:R2C2)`.
    pub(crate) fn past_trackers(&self) -> Vec<String> {
        let Some(m) = &self.model else { return Vec::new() };
        let links = m.get_model().workbook.worksheets.iter().find(|w| w.name == LINK_SHEET);
        links.into_iter().flat_map(|w| &w.shared_formulas).filter(|f| f.starts_with("ROWS(")).cloned().collect()
    }

    /// The result of calling `d` with `args` as cell inputs, as displayed, and its kind.
    pub fn test_function_call(&mut self, d: &crate::functions::FunctionDefinition, args: &[crate::functions::TestValue]) -> Result<(String, crate::functions::TestValueKind)> {
        use crate::functions::{TestValue, TestValueKind, TypedTestValue, TEST_ERRORS};
        // Scratch model only. Values cannot inject formulas; ranges are entered in real sheets.
        let mut inputs = Vec::new();
        for (i, value) in args.iter().enumerate() {
            let input = match value {
                TestValue::Entered(v) if v.starts_with('=') => format!("'{v}"),
                TestValue::Entered(v) => v.clone(),
                TestValue::Typed(TypedTestValue::Blank) => String::new(),
                // Empty text is a formula's result (`=""`), which is not a blank cell.
                TestValue::Typed(TypedTestValue::Text { value }) if value.is_empty() => "=\"\"".into(),
                TestValue::Typed(TypedTestValue::Text { value }) => format!("'{value}"),
                // Only a known error literal: `=#N/A` evaluates to that error.
                TestValue::Typed(TypedTestValue::Error { value }) if TEST_ERRORS.contains(&value.as_str()) => format!("={value}"),
                TestValue::Typed(TypedTestValue::Error { value }) => bail!("{value:?} is not an error value"),
            };
            inputs.push(SheetInput { row: 0, column: i as u32, value: input, base: None });
        }
        let refs = (0..args.len()).map(|i| format!("{}1", column_name(i as u32))).collect::<Vec<_>>().join(",");
        inputs.push(SheetInput { row: 1, column: 0, value: format!("={}({refs})", d.name), base: None });
        self.set(0, &inputs)?;
        let m = self.model()?;
        let shown = m.get_formatted_cell_value(0, 2, 1).map_err(|e| anyhow!(e))?;
        let kind = match m.get_cell_type(0, 2, 1) {
            Ok(CellType::Text) => TestValueKind::Text,
            Ok(CellType::LogicalValue) => TestValueKind::Boolean,
            Ok(CellType::ErrorValue) => TestValueKind::Error,
            Ok(CellType::Number) => TestValueKind::Number,
            _ => TestValueKind::Other,
        };
        Ok((shown, kind))
    }

    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        self.model.as_ref().map(|m| m.to_bytes())
    }

    pub(crate) fn model(&self) -> Result<&UserModel<'static>> {
        self.model.as_ref().ok_or_else(|| anyhow!("this workbook has no sheets"))
    }

    /// A cancel is for the evaluation running when it arrives: a stale one (left by an
    /// interrupt that came after its evaluation ended) must not stop the next one (SEC.07).
    fn clear_cancel(&self) {
        if let Some(c) = &self.cancel {
            c.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn model_mut(&mut self) -> Result<&mut UserModel<'static>> {
        self.changes += 1;
        self.waiting_cells.take();
        self.clear_cancel();
        self.attach();
        self.model.as_mut().ok_or_else(|| anyhow!("this workbook has no sheets"))
    }

    /// Number of (attempted) changes so far; see `changes` above.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Only visible sheets can be addressed; the link sheet (see `links.rs`) is internal.
    fn check_index(&self, index: u32) -> Result<()> {
        let visible = self.model()?.get_worksheets_properties().get(index as usize).is_some_and(|p| p.state == "visible" || HiddenToo::takes(&p.name));
        if !visible {
            bail!("unknown sheet {index}");
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<SheetInfo> {
        let Some(m) = &self.model else { return vec![] };
        m.get_worksheets_properties()
            .into_iter()
            .enumerate()
            .filter(|(_, p)| p.state == "visible" || HiddenToo::takes(&p.name))
            .map(|(i, p)| self.describe(m, i as u32, p.name))
            .collect()
    }

    /// A sheet as [`Self::list`] tells it. Its size walks every cell it holds: for the name
    /// alone there is [`Self::name_of`].
    fn describe(&self, m: &UserModel<'static>, index: u32, name: String) -> SheetInfo {
        let (rows, columns) = used_size(m, index);
        let ws = m.get_model().workbook.worksheet(index).ok();
        let frozen_columns = ws.map(|w| w.frozen_columns.max(0) as u32).unwrap_or(0);
        let frozen_rows = ws.map(|w| w.frozen_rows.max(0) as u32).unwrap_or(0);
        let color = ws.and_then(|w| format::rgb(&w.color));
        let id = ws.map(|w| w.sheet_id).unwrap_or(0);
        SheetInfo { index, id, name, rows, columns, layout: self.layout_of(index), frozen_columns, frozen_rows, color, tables: None }
    }

    /// One sheet of [`Self::list`]; the others are not measured.
    pub fn info(&self, index: u32) -> Result<SheetInfo> {
        let name = self.name_of(index)?;
        Ok(self.describe(self.model()?, index, name))
    }

    /// The name of a sheet that can be addressed, without looking at its cells.
    pub fn name_of(&self, index: u32) -> Result<String> {
        self.model
            .as_ref()
            .and_then(|m| m.get_worksheets_properties().into_iter().nth(index as usize))
            .filter(|p| p.state == "visible" || HiddenToo::takes(&p.name))
            .map(|p| p.name)
            .ok_or_else(|| anyhow!("unknown sheet {index}"))
    }

    pub fn create(&mut self, name: &str) -> Result<SheetInfo> {
        let name = name.trim();
        if !name.is_empty() {
            check_name(name)?;
        }
        let mut entries = 0;
        self.changes += 1;
        let index = match &mut self.model {
            None => {
                let mut model = ironcalc::base::Model::new_empty("workbook", "en", crate::clock::zone(), LANG).map_err(|e| anyhow!(e))?;
                model.number_sheets_after(self.ids_used);
                self.model = Some(UserModel::from_model(model));
                self.attach();
                self.replaced = true;
                self.undo_groups.clear();
                self.redo_groups.clear();
                self.moved_all();
                0
            }
            Some(m) => {
                let index = m.get_worksheets_properties().len() as u32;
                let unique = self.unique_name(name, index);
                let m = self.model_mut()?;
                if name.is_empty() { m.new_sheet() } else { m.new_sheet_called(&unique) }.map_err(|e| anyhow!(e))?;
                entries += 1;
                index
            }
        };
        if !name.is_empty() {
            let unique = self.unique_name(name, index);
            entries += self.rename_raw(index, &unique)?;
        }
        self.record(entries);
        self.info(index)
    }

    /// Rename without recording; returns the number of history entries added.
    fn rename_raw(&mut self, index: u32, name: &str) -> Result<u32> {
        let m = self.model_mut()?;
        if m.get_worksheets_properties()[index as usize].name == name {
            return Ok(0);
        }
        m.rename_sheet(index, name).map_err(|e| anyhow!(e))?;
        Ok(1)
    }

    fn unique_name(&self, base: &str, skip: u32) -> String {
        let taken: Vec<String> = self
            .model
            .as_ref()
            .map(|m| {
                m.get_worksheets_properties()
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| *i as u32 != skip)
                    .map(|(_, p)| p.name.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let mut name = base.to_string();
        let mut i = 2;
        while taken.contains(&name.to_lowercase()) {
            name = format!("{base} {i}");
            i += 1;
        }
        name
    }

    pub fn rename(&mut self, index: u32, name: &str) -> Result<()> {
        self.check_index(index)?;
        let name = name.trim();
        check_name(name)?;
        if self.unique_name(name, index) != name {
            bail!("there is already a sheet named “{name}”");
        }
        let n = self.rename_raw(index, name)?;
        self.record(n);
        Ok(())
    }

    pub fn delete(&mut self, index: u32) -> Result<()> {
        self.check_index(index)?;
        if self.list().len() == 1 {
            let hidden = self.hidden_sheets().len();
            if hidden > 0 {
                bail!("this is the last sheet shown, and deleting it would also delete {}; show one of them first", if hidden == 1 { "a hidden sheet".into() } else { format!("{hidden} hidden sheets") });
            }
            // IronCalc needs at least one worksheet; drop the whole model instead.
            self.changes += 1;
            self.ids_used = self.ids_used();
            self.model = None;
            self.replaced = true;
            self.undo_groups.clear();
            self.redo_groups.clear();
            self.layouts.clear();
            return Ok(());
        }
        self.model_mut()?.delete_sheet(index).map_err(|e| anyhow!(e))?;
        self.record(1);
        // Every later sheet moved down one index.
        if (index as usize) < self.layouts.len() {
            self.layouts.remove(index as usize);
            for l in &mut self.layouts[index as usize..] {
                *l = self.stamp;
            }
        }
        self.settle_layouts();
        Ok(())
    }

    pub fn fetch(&self, index: u32, row_start: u32, row_count: u32, column_count: u32) -> Result<SheetBlock> {
        self.fetch_from(index, row_start, row_count, 0, column_count)
    }

    /// The cells of a range; rows and columns past the grid's edge are left out.
    pub fn fetch_from(&self, index: u32, row_start: u32, row_count: u32, column_start: u32, column_count: u32) -> Result<SheetBlock> {
        self.check_index(index)?;
        self.fetch_any(index, row_start, row_count, column_start, column_count)
    }

    /// [`Self::fetch_from`] of a sheet that may be hidden: the caller names it by its stable id.
    pub(crate) fn fetch_any(&self, index: u32, row_start: u32, row_count: u32, column_start: u32, column_count: u32) -> Result<SheetBlock> {
        let m = self.model()?;
        let ws = m.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        // Clamp before allocating: rows by the fetch limits for this width, the range at
        // the grid's edge.
        let columns = column_count.min(MAX_COLUMNS.saturating_sub(column_start));
        let row_count = crate::limits::fetch_rows(row_count as u64, columns as usize) as u32;
        let end = row_start.saturating_add(row_count).min(MAX_ROWS);
        let mut rows = Vec::with_capacity(end.saturating_sub(row_start) as usize);
        let mut styles = Vec::new();
        let mut stale = Vec::new();
        let mut numbers = Vec::new();
        let waiting = self.waiting_cells();
        let own_font = self.own_font();
        for r in row_start..end {
            let mut out: Vec<Option<SheetCell>> = Vec::new();
            let mut any = false;
            for (c, _) in ws.sheet_data.cells_in_row(r as i32 + 1) {
                let column = (c - 1) as u32;
                let Some(ci) = column.checked_sub(column_start).filter(|i| *i < columns) else { continue };
                let (row, col) = (r as i32 + 1, c);
                if let Ok(st) = m.get_cell_style(index, row, col) {
                    let style = CellStyle::of(&st).beside(&own_font);
                    if !style.is_default() {
                        styles.push(StyledCell { row: r, column, style });
                    }
                }
                let display = m.get_formatted_cell_value(index, row, col).unwrap_or_default();
                let content = self.seen_content(index, row, col);
                if !waiting.is_empty() && waiting.contains(&(index, row, col)) {
                    stale.push((r, column));
                }
                let input = self.shown_input(index, content);
                if display.is_empty() && input.is_empty() {
                    continue;
                }
                let align = match m.get_cell_type(index, row, col) {
                    Ok(CellType::Number) => Align::Right,
                    Ok(CellType::LogicalValue) | Ok(CellType::ErrorValue) => Align::Center,
                    _ => Align::Left,
                };
                if matches!(align, Align::Right) {
                    if let Ok(ironcalc::base::cell::CellValue::Number(n)) = m.get_model().get_cell_value_by_index(index, row, col) {
                        if display.parse::<f64>().ok() != Some(n) {
                            numbers.push((r, column, n));
                        }
                    }
                }
                let input = (input != display).then_some(input);
                // Rows are only as wide as their last cell; the client pads.
                if out.len() <= ci as usize {
                    out.resize(ci as usize + 1, None);
                }
                out[ci as usize] = Some(SheetCell(display, align, input));
                any = true;
            }
            rows.push(if any { out } else { vec![] });
        }
        Ok(SheetBlock { row_start, rows, layout: self.layout_of(index), column_start, styles, stale, numbers })
    }

    /// The cells of a block that a formula elsewhere fills with its result.
    pub(crate) fn spilled(&self, index: u32, r0: u32, c0: u32, r1: u32, c1: u32) -> Result<std::collections::HashSet<(u32, u32)>> {
        self.check_index(index)?;
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let mut out = std::collections::HashSet::new();
        for r in r0..=r1.min(MAX_ROWS - 1) {
            for (c, cell) in ws.sheet_data.cells_in_row(r as i32 + 1) {
                let column = (c - 1) as u32;
                if (c0..=c1).contains(&column) && matches!(&*cell, ironcalc::base::types::Cell::SpillCell { .. }) {
                    out.insert((r, column));
                }
            }
        }
        Ok(out)
    }

    /// Write cell inputs as one undoable step. Every coordinate is validated before the
    /// first change; if IronCalc still fails part-way, the caller (`Workbook::with_sheets`)
    /// restores the last saved model, so a batch is all-or-nothing.
    pub fn set(&mut self, index: u32, inputs: &[SheetInput]) -> Result<()> {
        // Whatever points into a Table must have become a slot (`Workbook::set_sheet_cells`):
        // the sheet engine would read blanks there. Copies, imports and replaced text are
        // looked through afterwards (`Workbook::sync_links`).
        #[cfg(debug_assertions)]
        if let Ok(name) = self.name_of(index) {
            for i in inputs {
                debug_assert!(!self.reads_table_area(&name, &i.value), "an unrouted formula reached the sheet engine: {}", i.value);
            }
        }
        self.set_inputs(index, inputs, &[], true)
    }

    /// [`Sheets::set`], except that inputs flagged in `never_formula` that IronCalc stores as
    /// a formula (`+A1`, `-a:B`) are written as text instead, before anything is evaluated:
    /// evaluating such an accidental formula could refuse the whole edit (a range too large).
    /// `typed`: the values are as a person types them, so a time of day becomes one. The values
    /// flagged in `never_formula` are pasted or copied, not text, and read the same way.
    fn set_inputs(&mut self, index: u32, inputs: &[SheetInput], never_formula: &[bool], typed: bool) -> Result<()> {
        self.check_index(index)?;
        if inputs.is_empty() {
            return Ok(());
        }
        if inputs.len() > MAX_BULK_CELLS {
            bail!(crate::limits::TooLarge(format!("too many cells in one edit (max {MAX_BULK_CELLS})")));
        }
        for i in inputs {
            if i.row >= MAX_ROWS || i.column >= MAX_COLUMNS {
                bail!("cell row {} column {} is outside the sheet ({MAX_ROWS} rows × {MAX_COLUMNS} columns)", i.row + 1, i.column + 1);
            }
            // Table cells hold exactly a slot reference; nothing else may read the link sheet.
            if i.value.starts_with('=') && links::slot_of(&i.value).is_none() && links::mentions_link_sheet(&i.value) {
                bail!("{}{}: {LINK_SHEET} is reserved for Alephgrid's own use", column_name(i.column), i.row + 1);
            }
        }
        self.check_bases(index, inputs)?;
        let m = self.model_mut()?;
        m.pause_evaluation();
        let mut entries = 0;
        let result = (|| -> Result<()> {
            for (k, i) in inputs.iter().enumerate() {
                let (row, column) = (i.row as i32 + 1, i.column as i32 + 1);
                let time = (typed || never_formula.get(k) == Some(&true)) && i.value.contains(':');
                if let Some(value) = time.then(|| times::counted_time(m, index, i.row, i.column, &i.value)).flatten() {
                    m.set_user_input(index, row, column, &value.to_string()).map_err(|e| anyhow!("{}{}: {e}", column_name(i.column), i.row + 1))?;
                    entries += 1;
                    continue;
                }
                let now = if time { m.get_cell_style(index, row, column).map_err(|e| anyhow!(e))?.num_fmt } else { String::new() };
                if let Some((value, format)) = time.then(|| times::typed_time(&i.value, ironcalc::base::formatter::format::is_day_first_date_format(&now))).flatten() {
                    // In a cell of text it stays text.
                    if now != "@" {
                        m.set_user_input(index, row, column, &format!("{value}")).map_err(|e| anyhow!("{}{}: {e}", column_name(i.column), i.row + 1))?;
                        entries += 1;
                        if !ironcalc::base::formatter::lexer::is_likely_date_number_format(&now) {
                            let cell = ironcalc::base::expressions::types::Area { sheet: index, row, column, width: 1, height: 1 };
                            m.update_range_style(&cell, "num_fmt", &format).map_err(|e| anyhow!(e))?;
                            entries += 1;
                        }
                        continue;
                    }
                }
                m.set_user_input(index, row, column, &i.value).map_err(|e| anyhow!("{}{}: {e}", column_name(i.column), i.row + 1))?;
                entries += 1;
                if never_formula.get(k) == Some(&true) && m.get_cell_content(index, row, column).is_ok_and(|c| c.starts_with('=')) {
                    m.set_user_input(index, row, column, &format!("'{}", i.value))
                        .map_err(|e| anyhow!("{}{}: {e}", column_name(i.column), i.row + 1))?;
                    entries += 1;
                }
            }
            Ok(())
        })();
        m.resume_evaluation();
        m.evaluate();
        // An edit whose formulas cannot be evaluated within the limits is taken back
        // whole: its cells return to what they held, and nothing enters the history (SEC.07).
        if let Some(reason) = m.evaluation_stopped().map(str::to_string) {
            for _ in 0..entries {
                m.undo().map_err(|e| anyhow!(e))?;
            }
            m.evaluate();
            self.redo_groups.clear();
            bail!(crate::limits::TooLarge(format!("this edit was not applied: {reason}")));
        }
        self.record(entries);
        result
    }

    /// `inputs` as a person enters them: in a cell with the format Text, what would be read as
    /// something else (`007`, `15%`, `TRUE`, `+A1`) is marked as text. Only `=` begins a formula there.
    pub(crate) fn kept_as_text<'a>(&self, index: u32, inputs: &'a [SheetInput]) -> Cow<'a, [SheetInput]> {
        let mut out = Cow::Borrowed(inputs);
        for (k, i) in inputs.iter().enumerate() {
            let v = i.value.as_str();
            let other = v.starts_with(['+', '-', '#']) || is_truth_value(v) || reads_as_value(v) || times::typed_time(v, false).is_some();
            if other && self.number_format(index, i.row, i.column).is_ok_and(|f| f == TEXT_FORMAT) {
                out.to_mut()[k].value = format!("'{v}");
            }
        }
        out
    }

    /// Like [`Sheets::set`], but cells flagged as text are forced to stay text (a quote
    /// prefix is added when IronCalc would otherwise read them as numbers, dates or
    /// booleans). Used when copying query results, where `"00123"` must not become 123.
    /// Values are cell inputs: a leading apostrophe is a quote prefix (callers holding
    /// literal text use [`literal_text`]). A value not starting with `=` never becomes a formula either: IronCalc reads `+A1`
    /// or `-A1` as one, so such a value is written as text.
    pub fn set_values(&mut self, index: u32, inputs: &[(SheetInput, bool)]) -> Result<()> {
        // Text that IronCalc could read as a formula (`=…`, and `+…`/`-…` that are not
        // numbers) is written as text from the start: written as it is, a formula whose
        // result is text (`+""`) would stay a live formula (SEC.13).
        let plain: Vec<SheetInput> = inputs
            .iter()
            .map(|(i, text)| {
                if *text && (i.value.starts_with(['=', '+', '-']) || reads_as_value(&i.value)) {
                    SheetInput { value: format!("'{}", i.value), ..i.clone() }
                } else {
                    i.clone()
                }
            })
            .collect();
        let never_formula: Vec<bool> = inputs.iter().map(|(i, text)| !*text && !i.value.starts_with('=')).collect();
        self.set_inputs(index, &plain, &never_formula, false)?;
        let m = self.model()?;
        let fix: Vec<SheetInput> = inputs
            .iter()
            .filter(|(i, text)| {
                let (row, column) = (i.row as i32 + 1, i.column as i32 + 1);
                // Typed values that came out as formulas were already rewritten by `set_inputs`.
                *text
                    && (!matches!(m.get_cell_type(index, row, column), Ok(CellType::Text))
                        || m.get_cell_content(index, row, column).is_ok_and(|c| c.starts_with('=')))
            })
            .map(|(i, _)| SheetInput { value: format!("'{}", i.value), base: None, ..i.clone() })
            .collect();
        if !fix.is_empty() {
            self.set_inputs(index, &fix, &[], false)?;
            // Both writes form one user step.
            let second = self.undo_groups.pop().unwrap_or(0);
            if let Some(first) = self.undo_groups.last_mut() {
                *first += second;
            }
        }
        Ok(())
    }

    /// Give cells that took a date as its number the format it was shown in. A format
    /// that a person gave a cell stays. Cells below each other with one format are done together.
    pub(crate) fn follow_dates(&mut self, index: u32, mut dates: Vec<(u32, u32, String)>) -> Result<()> {
        let m = self.model_mut()?;
        dates.retain(|(r, c, _)| m.get_cell_style(index, *r as i32 + 1, *c as i32 + 1).is_ok_and(|s| s.num_fmt.eq_ignore_ascii_case("general")));
        dates.sort_unstable_by_key(|(r, c, _)| (*c, *r));
        let mut entries = 0;
        for run in dates.chunk_by(|a, b| a.1 == b.1 && a.0 + 1 == b.0 && a.2 == b.2) {
            let (row, column, code) = &run[0];
            let area = ironcalc::base::expressions::types::Area { sheet: index, row: *row as i32 + 1, column: *column as i32 + 1, width: 1, height: run.len() as i32 };
            m.update_range_style(&area, "num_fmt", code).map_err(|e| anyhow!(e))?;
            entries += 1;
        }
        if entries > 0 {
            self.record(entries);
        }
        Ok(())
    }

    /// Refuse a write over cells whose content is no longer the `base` the user saw.
    fn check_bases(&self, index: u32, inputs: &[SheetInput]) -> Result<()> {
        let Some(m) = self.model.as_ref() else { return Ok(()) };
        let mut changed = Vec::new();
        for i in inputs {
            let Some(base) = &i.base else { continue };
            let (row, col) = (i.row as i32 + 1, i.column as i32 + 1);
            let input = self.shown_input(index, m.get_cell_content(index, row, col).unwrap_or_default());
            let now = if input.is_empty() { m.get_formatted_cell_value(index, row, col).unwrap_or_default() } else { input };
            if !same_text(base, &now) {
                changed.push(format!("{}{}", column_name(i.column), i.row + 1));
            }
        }
        if !changed.is_empty() {
            let more = if changed.len() > 5 { format!(" and {} more", changed.len() - 5) } else { String::new() };
            changed.truncate(5);
            bail!(crate::Conflict::values(format!("someone else changed {}{more} since you started editing; nothing was changed", changed.join(", "))));
        }
        Ok(())
    }

    /// Take back the last group of the change in progress. Steps already made are undone
    /// through the workbook's undo log (`Workbook::undo_step`).
    pub fn undo(&mut self) -> Result<bool> {
        self.replay_group(true)
    }

    pub fn redo(&mut self) -> Result<bool> {
        self.replay_group(false)
    }

    fn replay_group(&mut self, undo: bool) -> Result<bool> {
        let from = if undo { &mut self.undo_groups } else { &mut self.redo_groups };
        let Some(n) = from.pop() else { return Ok(false) };
        let m = self.model_mut()?;
        for _ in 0..n {
            if undo { m.undo() } else { m.redo() }.map_err(|e| anyhow!(e))?;
        }
        m.evaluate();
        if undo { &mut self.redo_groups } else { &mut self.undo_groups }.push(n);
        self.moved_all();
        Ok(true)
    }

    fn check_span(&self, at: u32, count: u32, max: u32, what: &str) -> Result<()> {
        if count == 0 || count > max || at >= max || at as u64 + count as u64 > max as u64 {
            bail!("invalid {what} range {} + {count}", at + 1);
        }
        Ok(())
    }

    pub fn insert_rows(&mut self, index: u32, at: u32, count: u32) -> Result<()> {
        self.check_index(index)?;
        self.check_span(at, count, MAX_ROWS, "row")?;
        self.model_mut()?.insert_rows(index, at as i32 + 1, count as i32).map_err(|e| anyhow!(e))?;
        self.record(1);
        self.moved(index);
        Ok(())
    }

    pub fn delete_rows(&mut self, index: u32, at: u32, count: u32) -> Result<()> {
        self.check_index(index)?;
        self.check_span(at, count, MAX_ROWS, "row")?;
        self.model_mut()?.delete_rows(index, at as i32 + 1, count as i32).map_err(|e| anyhow!(e))?;
        self.record(1);
        self.moved(index);
        Ok(())
    }

    pub fn insert_columns(&mut self, index: u32, at: u32, count: u32) -> Result<()> {
        self.check_index(index)?;
        self.check_span(at, count, MAX_COLUMNS, "column")?;
        self.model_mut()?.insert_columns(index, at as i32 + 1, count as i32).map_err(|e| anyhow!(e))?;
        self.record(1);
        self.moved(index);
        Ok(())
    }

    pub fn delete_columns(&mut self, index: u32, at: u32, count: u32) -> Result<()> {
        self.check_index(index)?;
        self.check_span(at, count, MAX_COLUMNS, "column")?;
        self.model_mut()?.delete_columns(index, at as i32 + 1, count as i32).map_err(|e| anyhow!(e))?;
        self.record(1);
        self.moved(index);
        Ok(())
    }

    /// Import every sheet of an .xlsx file. Into an empty workbook the IronCalc model
    /// is adopted as-is (styles kept); otherwise cell inputs are copied into new sheets.
    /// Returns the new sheets and plain-language notes about what did not come across.
    pub fn import_xlsx(&mut self, path: &std::path::Path) -> Result<(Vec<SheetInfo>, Vec<String>)> {
        self.import_xlsx_sheets(path, None)
    }

    /// [`Sheets::import_xlsx`], bringing in only the sheets named in `only`. A formula that
    /// reads a sheet that was left out shows `#REF!`; the notes say so.
    pub fn import_xlsx_sheets(&mut self, path: &std::path::Path, only: Option<&[String]>) -> Result<(Vec<SheetInfo>, Vec<String>)> {
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "import".into());
        let bytes = std::fs::read(path)?;
        check_xlsx_size(&bytes)?;
        let mut warnings = xlsx_part_warnings(&bytes);
        let (books, calculation) = crate::xlsxparts::outside_and_calculation(&bytes);
        let bytes = crate::xlsxparts::without_comments(&bytes)?.unwrap_or(bytes);
        let (mut workbook, left_out) = unless_it_stops(|| {
            let mut workbook = ironcalc::import::load_from_xlsx_bytes(&bytes, &name, "en", crate::clock::zone())
                .map_err(|e| anyhow!("could not read xlsx: {e}"))?;
            let left_out = crate::xlsxstyles::mend(&mut workbook);
            crate::xlsxstyles::read(&bytes, &mut workbook.styles);
            Ok((workbook, left_out))
        })?;
        if left_out > 0 {
            warnings.push(format!("{left_out} number format{} longer than 1,000 characters {} left out: the cells show plain numbers.", if left_out == 1 { "" } else { "s" }, if left_out == 1 { "was" } else { "were" }));
        }
        drop(bytes);
        weblinks::drop_script_links(&mut workbook);
        // The page setup of each sheet keeps these (`xlsxpage.rs`); they are no names of cells.
        workbook.defined_names.retain(|n| !crate::xlsxpage::is_print_name(&n.name));
        let cells: usize = workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum();
        if cells > crate::limits::XLSX_MAX_CELLS {
            bail!(crate::limits::TooLarge(format!(
                "this .xlsx holds {cells} cells; sheets take at most {} (import large data as a table from CSV or Parquet)",
                crate::limits::XLSX_MAX_CELLS
            )));
        }
        check_shared_text(&workbook)?;
        // Nothing here reads another workbook: the cells that did hold their last values.
        let taken = workbook.formulas_to_values(crate::booklinks::reads_outside);
        let sheet_names: Vec<String> = workbook.worksheets.iter().map(|w| w.name.clone()).collect();
        self.outside = crate::booklinks::record(taken, &sheet_names, &books);
        let mut imported = unless_it_stops(|| ironcalc::base::Model::from_workbook(workbook, LANG).map_err(|e| anyhow!(e)))?;
        if let Some(only) = only {
            warnings.extend(keep_sheets(&mut imported, only)?);
        }
        // The file's own ids say nothing here, and may be ids that sheets of this workbook had.
        imported.number_sheets_after(self.ids_used());
        let mut imported = UserModel::from_model(imported);
        imported.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, self.cancel.clone());
        // Calculated once whatever the file says: not every program writes results.
        let calculation: ironcalc::base::calculation::Calculation = if self.model.is_none() { calculation.unwrap_or_default().into() } else { self.calculation };
        imported.set_calculation(ironcalc::base::calculation::Calculation { manual: false, ..calculation });
        imported.evaluate();
        if let Some(reason) = imported.evaluation_stopped() {
            bail!(crate::limits::TooLarge(format!("this .xlsx could not be calculated: {reason}")));
        }
        warnings.extend(unsupported_function_warning(&imported));
        if self.model.is_none() {
            self.changes += 1;
            self.model = Some(imported);
            self.calculation = calculation;
            self.attach();
            self.replaced = true;
            self.undo_groups.clear();
            self.redo_groups.clear();
            self.moved_all();
            return Ok((self.list(), warnings));
        }
        let groups_before = self.undo_groups.len();
        // Give clashing sheets unique names inside the imported model first: IronCalc
        // rewrites references on rename, so formulas keep pointing at the copied sheet.
        let props = imported.get_worksheets_properties();
        let mut taken: Vec<String> = self.list().into_iter().map(|s| s.name.to_lowercase()).collect();
        for (i, p) in props.iter().enumerate() {
            let mut name = p.name.clone();
            let mut n = 2;
            while taken.contains(&name.to_lowercase()) {
                name = format!("{} {n}", p.name);
                n += 1;
            }
            taken.push(name.to_lowercase());
            if name != p.name {
                imported.rename_sheet(i as u32, &name).map_err(|e| anyhow!(e))?;
            }
        }
        // Create every sheet before writing cells, so cross-sheet references resolve.
        let mut targets = Vec::new();
        for p in imported.get_worksheets_properties() {
            targets.push(self.create(&p.name)?.index);
        }
        let mut created = Vec::new();
        for (i, target) in targets.into_iter().enumerate() {
            let ws = imported.get_model().workbook.worksheet(i as u32).map_err(|e| anyhow!(e))?;
            let (mut inputs, mut dates) = (Vec::new(), Vec::new());
            for (row, col, cell) in ws.sheet_data.cells() {
                // What the cell holds, and not what it shows: `4/1/27` may be read as another day here.
                let Ok((value, text)) = imported.get_cell_content_to_carry(i as u32, row, col) else { continue };
                if value.is_empty() {
                    continue;
                }
                let (row, column) = (row as u32 - 1, col as u32 - 1);
                if matches!(*cell, ironcalc::base::types::Cell::NumberCell { .. }) {
                    let code = imported.get_cell_style(i as u32, row as i32 + 1, col).map_err(|e| anyhow!(e))?.num_fmt;
                    if is_likely_date_number_format(&code) {
                        dates.push((row, column, code));
                    }
                }
                inputs.push((SheetInput { row, column, value, base: None }, text));
            }
            self.set_values(target, &inputs)?;
            self.follow_dates(target, dates)?;
            created.push(self.info(target)?);
        }
        // The whole import is one undo step.
        let total: u32 = self.undo_groups.drain(groups_before..).sum();
        self.record(total);
        warnings.push("Cell values and formulas were copied into new sheets; only the date formats of the formatting are kept. All of it is kept when importing into a workbook without sheets.".into());
        Ok((created, warnings))
    }

    /// The names in the file of the sheets an import brings in, in the order it returns them.
    pub(crate) fn names_in_xlsx(path: &std::path::Path, only: Option<&[String]>) -> Result<Vec<String>> {
        let names = crate::xlsxparts::sheet_names(path)?;
        Ok(names.into_iter().filter(|n| only.is_none_or(|o| o.contains(n)) || n == crate::xlsx::RECORD_SHEET).collect())
    }

    /// The sheets an .xlsx file would add, and its compatibility notes, without importing.
    pub fn preview_xlsx(path: &std::path::Path) -> Result<(Vec<SheetInfo>, Vec<String>)> {
        unless_it_stops(|| {
            let mut read = Sheets::from_bytes(None)?;
            let (sheets, mut warnings) = read.import_xlsx(path)?;
            // Rows an export left out are nowhere in the file: say so before it is taken in.
            warnings.splice(0..0, crate::xlsx::cut_tables(&read));
            Ok((sheets, warnings))
        })
    }

    /// Without the internal link sheet. Table cells (F.09), which other spreadsheets cannot
    /// compute, are written as their current values; each one is listed in the returned
    /// notes, so the replacement is never silent.
    pub fn export_xlsx(&self, path: &std::path::Path) -> Result<Vec<String>> {
        if !self.veil.is_empty() {
            return self.export_xlsx_cached(path, &[]);
        }
        self.export_model(self.model()?, path)
    }

    /// Cells whose formula calls one of `functions` (worker functions): (sheet index, row,
    /// column, formula).
    pub fn cells_calling(&self, functions: &[String]) -> Vec<(u32, i32, i32, String)> {
        let Ok(m) = self.model() else { return vec![] };
        let mut out = Vec::new();
        for (i, p) in m.get_worksheets_properties().iter().enumerate() {
            if p.state != "visible" {
                continue;
            }
            let Ok(sheet) = m.get_model().workbook.worksheet(i as u32) else { continue };
            for (row, column, _) in sheet.sheet_data.cells() {
                let content = m.get_cell_content(i as u32, row, column).unwrap_or_default();
                if !content.starts_with('=') {
                    continue;
                }
                let upper = content.to_uppercase();
                if functions.iter().any(|f| upper.match_indices(&format!("{f}(")).any(|(k, _)| !upper[..k].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))) {
                    out.push((i as u32, row, column, content));
                }
            }
        }
        out
    }

    /// Whether the formula of a cell (from 1) is kept from the reader holding the model.
    pub(crate) fn is_veiled(&self, index: u32, row: i32, column: i32) -> bool {
        if self.veil.is_empty() {
            return false;
        }
        let id = self.model.as_ref().and_then(|m| m.get_model().workbook.worksheet(index).ok()).map(|w| w.sheet_id);
        id.is_none_or(|id| self.veil.covers(id, row as u32 - 1, column as u32 - 1))
    }

    /// What was typed into a cell (from 1), as the reader holding the model may see it: a hidden
    /// formula is its value.
    pub(crate) fn seen_content(&self, index: u32, row: i32, column: i32) -> String {
        let Some(m) = self.model.as_ref() else { return String::new() };
        let content = m.get_cell_content(index, row, column).unwrap_or_default();
        if content.starts_with('=') && self.is_veiled(index, row, column) {
            return m.get_formatted_cell_value(index, row, column).unwrap_or_default();
        }
        content
    }

    /// Every hidden formula, as [`Self::cells_calling`], and the cells its result fills.
    fn veiled_cells(&self) -> Vec<(u32, i32, i32, String)> {
        let Some(m) = self.model.as_ref().filter(|_| !self.veil.is_empty()) else { return vec![] };
        let mut out = Vec::new();
        for (i, ws) in m.get_model().workbook.worksheets.iter().enumerate() {
            for (row, column, cell) in ws.sheet_data.cells() {
                let anchor = match &*cell {
                    ironcalc::base::types::Cell::SpillCell { a, .. } => *a,
                    _ => (row, column),
                };
                if self.is_veiled(i as u32, anchor.0, anchor.1) && m.get_cell_content(i as u32, anchor.0, anchor.1).is_ok_and(|c| c.starts_with('=')) {
                    out.push((i as u32, row, column, "a hidden formula".to_string()));
                }
            }
        }
        // The first cell of a result comes first: writing it frees the cells beside it.
        out.sort_by_key(|(i, r, c, _)| (*i, *r, *c));
        out
    }

    /// Cells whose formula calls `name` outside quoted text: (sheet name, address,
    /// formula), the first `limit` of them, and how many there are.
    pub fn cells_using(&self, name: &str, limit: usize) -> (Vec<(String, String, String)>, usize) {
        let Ok(m) = self.model() else { return (vec![], 0) };
        let props = m.get_worksheets_properties();
        let all: Vec<_> = self.cells_calling(&[name.to_uppercase()]).into_iter().filter(|(i, row, column, f)| crate::functions::formula_calls(f, name) && !self.is_veiled(*i, *row, *column)).collect();
        let count = all.len();
        let cells = all
            .into_iter()
            .take(limit)
            .map(|(i, row, column, formula)| (props.get(i as usize).map(|p| p.name.clone()).unwrap_or_default(), format!("{}{}", column_name(column as u32 - 1), row), formula))
            .collect();
        (cells, count)
    }

    /// Export with the cells that call `functions` (Python functions, which Excel does not
    /// have) written as their current values (8.11).
    pub fn export_xlsx_cached(&self, path: &std::path::Path, functions: &[String]) -> Result<Vec<String>> {
        let m = self.model()?;
        let mut copy = UserModel::from_bytes(&m.to_bytes(), LANG).map_err(|e| anyhow!(e))?;
        copy.set_hidden_formulas(self.hidden_formulas.clone());
        let mut notes = Vec::new();
        let mut as_values = self.veiled_cells();
        let calling = if functions.is_empty() { vec![] } else { self.cells_calling(functions) };
        as_values.extend(calling.into_iter().filter(|(i, r, c, _)| !self.is_veiled(*i, *r, *c)));
        for (i, row, column, formula) in as_values {
            let shown = m.get_formatted_cell_value(i, row, column).unwrap_or_default();
            let value = match (m.get_cell_type(i, row, column), m.get_model().get_cell_value_by_index(i, row, column)) {
                (Ok(CellType::ErrorValue), _) => shown.clone(),
                (_, Ok(CellValue::Number(n))) => format!("{n}"),
                (_, Ok(CellValue::Boolean(b))) => if b { "TRUE".into() } else { "FALSE".into() },
                (_, Ok(CellValue::String(t))) => format!("'{t}"),
                _ => String::new(),
            };
            copy.set_user_input(i, row, column, &value).map_err(|e| anyhow!(e))?;
            if notes.len() < 100 {
                let name = m.get_worksheets_properties().get(i as usize).map(|p| p.name.clone()).unwrap_or_default();
                notes.push(format!("{name}!{}{}: {formula} is exported as its value {shown:?}", column_name(column as u32 - 1), row));
            }
        }
        let mut notes2 = self.export_model(&copy, path)?;
        notes.append(&mut notes2);
        Ok(notes)
    }

    fn export_model(&self, m: &UserModel<'static>, path: &std::path::Path) -> Result<Vec<String>> {
        let file = std::fs::File::create(path)?;
        let hidden = m.get_worksheets_properties().iter().position(|p| p.name == LINK_SHEET && p.state != "visible");
        let mut notes = Vec::new();
        match hidden {
            None => ironcalc::export::save_xlsx_to_writer(m.get_model(), file),
            Some(i) => {
                let mut copy = UserModel::from_bytes(&m.to_bytes(), LANG).map_err(|e| anyhow!(e))?;
                copy.set_hidden_formulas(self.hidden_formulas.clone());
                for placed in self.slot_cells() {
                    let Some((index, _)) = self.calculated_sheet(&placed.cell.sheet) else { continue };
                    let (row, column) = (placed.cell.row as i32, placed.cell.column as i32);
                    let shown = m.get_formatted_cell_value(index, row, column).unwrap_or_default();
                    let value = match (m.get_cell_type(index, row, column), m.get_model().get_cell_value_by_index(index, row, column)) {
                        (Ok(CellType::ErrorValue), _) => shown.clone(),
                        (_, Ok(CellValue::Number(n))) => format!("{n}"),
                        (_, Ok(CellValue::Boolean(b))) => if b { "TRUE".into() } else { "FALSE".into() },
                        (_, Ok(CellValue::String(t))) => format!("'{t}"),
                        _ => String::new(),
                    };
                    let content = m.get_cell_content(index, row, column).unwrap_or_default();
                    let formula = if self.is_veiled(index, row, column) { "in a hidden cell".to_string() } else { self.shown_input(index, content.clone()) };
                    // A table result: every spilled cell becomes its value.
                    let (rows, columns) = if content.ends_with('#') {
                        let spill = m.get_worksheets_properties().iter().position(|p| p.name == format!("{}{}", links::SPILL_PREFIX, placed.slot));
                        match spill.and_then(|k| m.get_model().workbook.worksheet(k as u32).ok()).map(|w| w.dimension()) {
                            Some(d) => (d.max_row, d.max_column),
                            None => (1, 1),
                        }
                    } else {
                        (1, 1)
                    };
                    if rows == 1 && columns == 1 {
                        copy.set_user_input(index, row, column, &value).map_err(|e| anyhow!(e))?;
                    }
                    for r in 0..rows {
                        for c in 0..columns {
                            if rows == 1 && columns == 1 { continue; }
                            let (rr, cc) = (row + r, column + c);
                            let v = match (m.get_cell_type(index, rr, cc), m.get_model().get_cell_value_by_index(index, rr, cc)) {
                                (Ok(CellType::ErrorValue), _) => m.get_formatted_cell_value(index, rr, cc).unwrap_or_default(),
                                (_, Ok(CellValue::Number(n))) => format!("{n}"),
                                (_, Ok(CellValue::Boolean(b))) => if b { "TRUE".into() } else { "FALSE".into() },
                                (_, Ok(CellValue::String(t))) => format!("'{t}"),
                                _ => String::new(),
                            };
                            copy.set_user_input(index, rr, cc, &v).map_err(|e| anyhow!(e))?;
                        }
                    }
                    let place = if rows == 1 && columns == 1 {
                        placed.cell.text((false, false))
                    } else {
                        format!("{}:{}{}", placed.cell.text((false, false)), column_name((column + columns - 2) as u32), row + rows - 1)
                    };
                    let what = if rows == 1 && columns == 1 { format!("its value {shown:?}") } else { format!("its {rows}×{columns} values") };
                    notes.push(format!("{place}: the table formula {formula} is exported as {what}; other spreadsheets cannot read Alephgrid tables"));
                }
                // Without the hidden sheets: table results, then the link sheet.
                let hidden: Vec<usize> = copy.get_worksheets_properties().iter().enumerate()
                    .filter(|(_, p)| p.name.starts_with(links::SPILL_PREFIX) && p.state != "visible").map(|(k, _)| k).collect();
                for k in hidden.into_iter().rev() {
                    copy.delete_sheet(k as u32).map_err(|e| anyhow!(e))?;
                }
                let i = copy.get_worksheets_properties().iter().position(|p| p.name == LINK_SHEET).unwrap_or(i);
                copy.delete_sheet(i as u32).map_err(|e| anyhow!(e))?;
                ironcalc::export::save_xlsx_to_writer(copy.get_model(), file)
            }
        }
        .map_err(|e| anyhow!("could not write xlsx: {e}"))?;
        Ok(notes)
    }

    /// The formulas of the sheets that Excel reads in another way: dynamic arrays that need
    /// Excel 365/2021 to spill, and functions Excel does not have.
    pub(crate) fn formulas_for_excel(&self) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        let m = self.model()?;
        for info in self.list() {
            let Ok(ws) = m.get_model().workbook.worksheet(info.index) else { continue };
            for (row, column, cell) in ws.sheet_data.cells() {
                let array = matches!(*cell, ironcalc::base::types::Cell::ArrayFormula { .. });
                if !array && !matches!(*cell, ironcalc::base::types::Cell::CellFormula { .. }) || self.is_veiled(info.index, row, column) {
                    continue;
                }
                let content = m.get_cell_content(info.index, row, column).unwrap_or_default();
                if links::slot_of(&content).is_some() {
                    continue;
                }
                let at = format!("{}!{}{}", info.name, column_name(column as u32 - 1), row);
                if array {
                    notes.push(format!("{at}: {content} is a dynamic array formula; Excel 365 or 2021 spills it, older versions show one value"));
                }
                let upper = content.to_uppercase();
                for f in NOT_IN_EXCEL {
                    let hit = upper.match_indices(&format!("{f}(")).any(|(i, _)| i == 0 || !upper.as_bytes()[i - 1].is_ascii_alphanumeric() && upper.as_bytes()[i - 1] != b'.' && upper.as_bytes()[i - 1] != b'_');
                    if hit {
                        notes.push(format!("{at}: {f} is not an Excel function; Excel will show #NAME?"));
                    }
                }
            }
        }
        Ok(notes)
    }

    /// The used range as typed table columns (first row = header). Reads every row,
    /// independent of viewport fetch limits.
    ///
    /// Type rules per column, over the data rows: all numbers with a date format →
    /// DATE (whole days) or TIMESTAMP; all whole numbers within ±(2^53 − 1) → BIGINT;
    /// all numbers → DOUBLE; all booleans → BOOLEAN; anything else (including errors)
    /// → VARCHAR holding the displayed text. Empty cells become NULL.
    pub fn typed_columns(&self, index: u32) -> Result<Vec<TypedColumn>> {
        let info = self.info(index)?;
        if info.rows < 2 {
            bail!("the sheet needs a header row and at least one data row");
        }
        self.typed_columns_in(index, &CellArea { row: 0, column: 0, rows: info.rows, columns: info.columns }, true)
    }

    /// [`Self::typed_columns`] of a range, whose first row names the columns when `header`.
    pub(crate) fn typed_columns_in(&self, index: u32, info: &CellArea, named: bool) -> Result<Vec<TypedColumn>> {
        if info.rows <= named as u32 || info.columns == 0 {
            bail!("the range needs {}at least one row with data", if named { "a header row and " } else { "" });
        }
        if info.rows as u64 * info.columns as u64 > MAX_CONVERT_CELLS {
            bail!("the range is too large to convert ({} rows × {} columns)", info.rows, info.columns);
        }
        let m = self.model()?;
        let model = m.get_model();
        let ws = model.workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let width = info.columns as usize;
        let data_rows = info.rows as usize - named as usize;
        // The first row with data, and the first column, from 1.
        let (top, left) = ((info.row + 1 + named as u32) as i32, info.column as i32 + 1);
        #[derive(Clone)]
        enum Cell {
            Empty,
            Number(f64, bool),
            Bool(bool),
            Text(String),
        }
        let mut cells: Vec<Vec<Cell>> = vec![vec![Cell::Empty; data_rows]; width];
        let mut header: Vec<String> = vec![String::new(); width];
        for r in info.row as i32 + 1..=(info.row + info.rows) as i32 {
            for (c, _) in ws.sheet_data.cells_in_row(r) {
                let ci = (c - left) as usize;
                if ci >= width {
                    continue;
                }
                let display = m.get_formatted_cell_value(index, r, c).unwrap_or_default();
                if r < top {
                    header[ci] = display;
                    continue;
                }
                let cell = match (m.get_cell_type(index, r, c), model.get_cell_value_by_index(index, r, c)) {
                    (Ok(CellType::ErrorValue), _) => Cell::Text(display),
                    (_, Ok(CellValue::Number(n))) => {
                        let fmt = m.get_cell_style(index, r, c).map(|s| s.num_fmt).unwrap_or_default();
                        Cell::Number(n, is_likely_date_number_format(&fmt))
                    }
                    (_, Ok(CellValue::Boolean(b))) => Cell::Bool(b),
                    (_, Ok(CellValue::String(s))) if s.is_empty() => Cell::Empty,
                    (_, Ok(CellValue::String(_))) => Cell::Text(display),
                    _ => Cell::Empty,
                };
                cells[ci][(r - top) as usize] = cell;
            }
        }
        let names = column_names(&header);
        let mut out = Vec::with_capacity(width);
        for (ci, column) in cells.into_iter().enumerate() {
            let filled: Vec<&Cell> = column.iter().filter(|c| !matches!(c, Cell::Empty)).collect();
            let all = |f: fn(&Cell) -> bool| !filled.is_empty() && filled.iter().all(|c| f(c));
            let sql_type = if all(|c| matches!(c, Cell::Number(_, true))) {
                if all(|c| matches!(c, Cell::Number(n, _) if n.fract() == 0.0)) { "DATE" } else { "TIMESTAMP" }
            } else if all(|c| matches!(c, Cell::Number(n, _) if n.fract() == 0.0 && n.abs() <= crate::wire::MAX_SAFE_INTEGER as f64)) {
                "BIGINT"
            } else if all(|c| matches!(c, Cell::Number(..))) {
                "DOUBLE"
            } else if all(|c| matches!(c, Cell::Bool(_))) {
                "BOOLEAN"
            } else {
                "VARCHAR"
            };
            let values = column
                .into_iter()
                .map(|c| match c {
                    Cell::Empty => Ok(None),
                    Cell::Number(n, _) if sql_type == "DATE" => Ok(Some(serial_to_date(n)?)),
                    Cell::Number(n, _) if sql_type == "TIMESTAMP" => Ok(Some(serial_to_timestamp(n)?)),
                    Cell::Number(n, _) if sql_type == "BIGINT" => Ok(Some((n as i64).to_string())),
                    // Rust prints the shortest text that parses back to the same double.
                    Cell::Number(n, _) if sql_type == "DOUBLE" => Ok(Some(format!("{n:?}"))),
                    Cell::Number(n, _) => Ok(Some(format_general(n))),
                    Cell::Bool(b) => Ok(Some(if sql_type == "BOOLEAN" { b.to_string() } else { b.to_string().to_uppercase() })),
                    Cell::Text(s) => Ok(Some(s)),
                })
                .collect::<Result<Vec<_>>>()?;
            out.push(TypedColumn { name: names[ci].clone(), sql_type, values });
        }
        Ok(out)
    }
}

/// Parts of an .xlsx package that sheets do not carry over, by package path prefix.
const UNSUPPORTED_PARTS: &[(&str, &str)] = &[
    ("xl/pivotTables/", "Pivot tables were imported as their last calculated values; they no longer refresh."),
    ("xl/drawings/", "Rectangles, ellipses, lines, arrows, callouts and text boxes are kept, and so are charts and PNG, JPEG, GIF and WebP pictures. Other shapes and grouped ones are left out."),
    ("xl/vbaProject.bin", "Macros (VBA) were ignored; Alephgrid never runs them."),
    ("xl/externalLinks/", "Links to other workbooks are not followed; their cells keep the last saved values, and Links lists them."),
    ("xl/connections.xml", "Data connections and queries were ignored."),
    ("xl/slicers/", "Slicers were not imported."),
];

/// Read part of a file. The reader is a library, and a file can hold what it does not expect:
/// where it stops without an answer, this says so in words for the person whose file it is.
fn unless_it_stops<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_else(|_| {
        Err(anyhow!("something in this file cannot be read here, so nothing was brought in. Open it in the program it comes from, save it again as .xlsx, and try that file; or bring in one sheet of it as CSV"))
    })
}

/// Refuse an .xlsx before it is parsed when its parts would expand beyond what a sheet
/// import may hold (SEC.08): the archive must state its sizes, and they must stay within
/// [`crate::limits::XLSX_MAX_EXPANDED_BYTES`] and a ratio of the file's own size.
pub(crate) fn check_xlsx_size(bytes: &[u8]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
    let Some(expanded) = archive.decompressed_size() else {
        bail!("could not read xlsx: the archive does not state the size of its parts");
    };
    let cap = (crate::limits::XLSX_MAX_EXPANDED_BYTES as u128)
        .min((bytes.len() as u128).saturating_mul(crate::limits::XLSX_MAX_RATIO as u128).max(crate::limits::XLSX_MIN_ALLOWANCE as u128));
    if expanded > cap {
        bail!(crate::limits::TooLarge(format!(
            "this .xlsx expands to {} MB, more than a sheet import may hold ({} MB); import large data as a table from CSV or Parquet",
            expanded >> 20,
            cap >> 20
        )));
    }
    // What the archive states can be wrong, and its text says little about the memory it takes:
    // the parts are read through once, without keeping them, before a tree is built of any.
    let mut seen = XmlCount::default();
    for i in 0..archive.len() {
        let part = archive.by_index(i).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
        let cells = part.name().is_ok_and(|n| n.contains("worksheets/"));
        seen.read(part, cells, cap as u64, crate::limits::XLSX_MAX_CELLS, crate::limits::XLSX_MAX_NODES)?;
    }
    Ok(())
}

/// Counts of the XML in an .xlsx, taken without parsing it: every element starts with a `<` that
/// can stand nowhere else in well-formed XML, and every attribute has `=` before a quote. Text
/// can only make the counts too high.
#[derive(Default)]
struct XmlCount {
    bytes: u64,
    cells: usize,
    nodes: usize,
}

impl XmlCount {
    fn read(&mut self, mut part: impl std::io::Read, sheet: bool, max_bytes: u64, max_cells: usize, max_nodes: usize) -> Result<()> {
        #[derive(PartialEq)]
        enum At {
            Text,
            /// Right after `<`.
            Open,
            /// In an element's name: whether what was read of it (after a prefix) is just `c`.
            Name(bool, bool),
        }
        let (mut at, mut equals) = (At::Text, false);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let n = part.read(&mut buf).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
            if n == 0 {
                return Ok(());
            }
            self.bytes += n as u64;
            for &b in &buf[..n] {
                at = match at {
                    _ if b == b'<' => At::Open,
                    At::Open if matches!(b, b'/' | b'!' | b'?') => At::Text,
                    At::Open => {
                        self.nodes += 1;
                        At::Name(b == b'c', false)
                    }
                    At::Name(..) if b == b':' => At::Name(false, true),
                    At::Name(c, first) if !(b.is_ascii_whitespace() || b == b'>' || b == b'/') => At::Name(!c && first && b == b'c', false),
                    At::Name(c, _) => {
                        self.cells += usize::from(c && sheet);
                        At::Text
                    }
                    At::Text => At::Text,
                };
                if b == b'=' {
                    equals = true;
                } else if equals && !b.is_ascii_whitespace() {
                    self.nodes += usize::from(b == b'"' || b == b'\'');
                    equals = false;
                }
            }
            let what = if self.cells > max_cells {
                format!("more than {max_cells} cells")
            } else if self.nodes > max_nodes {
                "more cells and formatting than a sheet import may hold".to_string()
            } else if self.bytes > max_bytes {
                format!("more than the {} MB a sheet import may hold", max_bytes >> 20)
            } else {
                continue;
            };
            bail!(crate::limits::TooLarge(format!("this .xlsx holds {what}; import large data as a table from CSV or Parquet")));
        }
    }
}

/// Refuse an .xlsx whose cells share so much text that writing each cell out would not fit: a
/// text or a formula is in the file once, for any number of cells.
fn check_shared_text(workbook: &ironcalc::base::types::Workbook) -> Result<()> {
    use ironcalc::base::types::Cell;
    let len = |list: &[String], i: i32| usize::try_from(i).ok().and_then(|i| list.get(i)).map_or(0, String::len) as u64;
    let mut bytes = 0u64;
    for ws in &workbook.worksheets {
        for (_, _, cell) in ws.sheet_data.cells() {
            bytes = bytes.saturating_add(match &*cell {
                Cell::SharedString { si, .. } => len(&workbook.shared_strings, *si),
                Cell::CellFormula { f, .. } | Cell::ArrayFormula { f, .. } => len(&ws.shared_formulas, *f),
                _ => 0,
            });
        }
    }
    if bytes > crate::limits::XLSX_MAX_EXPANDED_BYTES {
        bail!(crate::limits::TooLarge(format!(
            "the cells of this .xlsx hold {} MB of text and formulas, more than a sheet import may hold ({} MB); import large data as a table from CSV or Parquet",
            bytes >> 20,
            crate::limits::XLSX_MAX_EXPANDED_BYTES >> 20
        )));
    }
    Ok(())
}

fn xlsx_part_warnings(bytes: &[u8]) -> Vec<String> {
    let Ok(archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else { return vec![] };
    let names: Vec<String> = archive.file_names().filter_map(|n| n.ok().map(|n| n.into_owned())).collect();
    // The .vml drawings are only the boxes that notes are shown in.
    UNSUPPORTED_PARTS
        .iter()
        .filter(|(prefix, _)| names.iter().any(|n| n.starts_with(prefix) && !n.ends_with(".vml")))
        .map(|(_, msg)| msg.to_string())
        .collect()
}

/// Take every sheet out of `m` that is not named in `only` (the record of which sheets were
/// tables stays: `xlsx.rs` reads and removes it). Returns a note when any went.
fn keep_sheets(m: &mut ironcalc::base::Model<'static>, only: &[String]) -> Result<Option<String>> {
    let names: Vec<String> = m.get_worksheets_properties().into_iter().map(|p| p.name).collect();
    if let Some(missing) = only.iter().find(|o| !names.contains(o)) {
        bail!("the file has no sheet {missing:?}");
    }
    let left: Vec<usize> = (0..names.len()).filter(|&i| !only.contains(&names[i]) && names[i] != crate::xlsx::RECORD_SHEET).collect();
    for &i in left.iter().rev() {
        m.delete_sheet(i as u32).map_err(|e| anyhow!(e))?;
    }
    Ok(match left.len() {
        0 => None,
        1 => Some(format!("The sheet {:?} was left out; formulas that read it show an error.", names[left[0]])),
        n => Some(format!("{n} sheets were left out; formulas that read them show an error.")),
    })
}

/// Cells that evaluate to #NAME? usually call a function the engine does not have.
fn unsupported_function_warning(m: &UserModel<'static>) -> Option<String> {
    let mut count = 0usize;
    let mut names: Vec<String> = Vec::new();
    for (index, _) in m.get_worksheets_properties().iter().enumerate() {
        let Ok(ws) = m.get_model().workbook.worksheet(index as u32) else { continue };
        for (row, col, _) in ws.sheet_data.cells() {
            let index = index as u32;
            if !matches!(m.get_cell_type(index, row, col), Ok(CellType::ErrorValue)) {
                continue;
            }
            if m.get_formatted_cell_value(index, row, col).ok().as_deref() != Some("#NAME?") {
                continue;
            }
            count += 1;
            // For the message only: the identifiers called in the formula text.
            let formula = m.get_cell_content(index, row, col).unwrap_or_default();
            for name in called_names(&formula) {
                if !names.contains(&name) && names.len() < 5 {
                    names.push(name);
                }
            }
        }
    }
    (count > 0).then(|| {
        let list = if names.is_empty() { String::new() } else { format!(" (for example {})", names.join(", ")) };
        let what = if count == 1 { "cell shows #NAME? because it uses" } else { "cells show #NAME? because they use" };
        format!("{count} {what} functions or names Alephgrid does not support yet{list}.")
    })
}

/// Upper-cased identifiers directly followed by `(` outside string literals.
fn called_names(formula: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_string = false;
    for c in formula.chars() {
        if c == '"' {
            in_string = !in_string;
            word.clear();
            continue;
        }
        if in_string {
            continue;
        }
        if c.is_alphanumeric() || c == '_' || c == '.' {
            word.push(c);
        } else {
            if c == '(' && !word.is_empty() && !word.chars().next().unwrap().is_ascii_digit() {
                out.push(word.to_uppercase());
            }
            word.clear();
        }
    }
    out
}

fn format_general(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn serial_to_date(n: f64) -> Result<String> {
    Ok(from_excel_date(n as i64).map_err(|e| anyhow!("invalid date serial {n}: {e}"))?.to_string())
}

fn serial_to_timestamp(n: f64) -> Result<String> {
    let days = n.floor();
    let date = from_excel_date(days as i64).map_err(|e| anyhow!("invalid date serial {n}: {e}"))?;
    // The number is good to a millionth of a second. Arithmetic on times is not: what is that near
    // to a whole second is one.
    let micros = ((n - days) * 86_400e6).round() as i64;
    let whole = (micros + 500_000).div_euclid(1_000_000) * 1_000_000;
    let micros = if (micros - whole).abs() <= 3 { whole } else { micros }.min(86_400_000_000 - 1);
    let (secs, part) = (micros / 1_000_000, micros % 1_000_000);
    let part = if part == 0 { String::new() } else { format!(".{part:06}") };
    Ok(format!("{date} {:02}:{:02}:{:02}{part}", secs / 3600, secs / 60 % 60, secs % 60))
}

/// Table column names from header cells: blanks become `column_N`, duplicates get a
/// suffix, and the internal row id name is never produced.
fn column_names(header: &[String]) -> Vec<String> {
    let mut taken: Vec<String> = Vec::new();
    header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let base = match h.trim() {
                "" => format!("column_{}", i + 1),
                h if h.eq_ignore_ascii_case("_rf_id") => "rf_id".to_string(),
                h if h.eq_ignore_ascii_case("_rf_ord") => "rf_ord".to_string(),
                h => h.to_string(),
            };
            let mut name = base.clone();
            let mut n = 2;
            while taken.contains(&name.to_lowercase()) {
                name = format!("{base}_{n}");
                n += 1;
            }
            taken.push(name.to_lowercase());
            name
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How often this thread measured a sheet, for tests that bound it.
    pub(crate) static MEASURED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The used size of a sheet. It walks every cell: never call it once per cell written.
fn used_size(m: &UserModel<'static>, index: u32) -> (u32, u32) {
    #[cfg(test)]
    MEASURED.with(|n| n.set(n.get() + 1));
    match m.get_model().workbook.worksheet(index) {
        Ok(ws) if !ws.sheet_data.is_empty() => {
            let d = ws.dimension();
            (d.max_row as u32, d.max_column as u32)
        }
        _ => (0, 0),
    }
}

/// Functions of other spreadsheets that Excel does not have. Named one by one: the catalog's
/// `sources` say where a description came from, not who has the function.
const NOT_IN_EXCEL: &[&str] = &[
    "ADD", "AI", "ARRAYFORMULA", "ARRAY_CONSTRAIN", "AVERAGE.WEIGHTED", "COUNTUNIQUE", "COUNTUNIQUEIFS", "DAYSINMONTH", "DAYSINYEAR",
    "DIVIDE", "EASTERSUNDAY", "EPOCHTODATE", "EQ", "FLATTEN", "GOOGLEFINANCE", "GOOGLETRANSLATE", "GT", "GTE", "IMCOTH", "IMLOG", "IMPORTDATA", "IMPORTFEED",
    "IMPORTHTML", "IMPORTRANGE", "IMPORTXML", "IMTANH", "ISBETWEEN", "ISDATE", "ISEMAIL", "ISLEAPYEAR", "ISURL", "JOIN", "LT", "LTE", "MARGINOFERROR",
    "MINUS", "MONTHS", "MULTIPLY", "NE", "PERCENTIF", "POW", "QUERY", "REGEXMATCH", "ROT13", "SORTN", "SPARKLINE", "SPLIT", "TO_DATE", "TO_DOLLARS", "TO_PERCENT",
    "TO_PURE_NUMBER", "TO_TEXT", "UMINUS", "UNARY_PERCENT", "UPLUS", "WEEKS", "WEEKSINYEAR", "YEARS",
];

/// `A`, `Z`, `AA`, … for a 0-based column index.
/// Whether text would be a number or a date if it were typed, which also gives the cell a format.
fn reads_as_value(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_digit())
        && ironcalc::base::locale::get_locale("en").is_ok_and(|en| ironcalc::base::formatter::format::number_typed(text, en).is_some())
}

/// The number format Text.
pub(crate) const TEXT_FORMAT: &str = "@";

/// Whether typed text is TRUE or FALSE.
pub(crate) fn is_truth_value(text: &str) -> bool {
    ["true", "false"].iter().any(|b| text.eq_ignore_ascii_case(b))
}

/// Literal text as a cell input that keeps it text: a leading apostrophe would otherwise be
/// read as the quote prefix and dropped (`'90s` would show as `90s`), so it gets one more.
pub fn literal_text(text: &str) -> String {
    if text.starts_with('\'') { format!("'{text}") } else { text.to_string() }
}

pub fn column_name(index: u32) -> String {
    crate::table_formula::column_letters(index + 1)
}

/// Cell texts that mean the same: equal, or the same number written differently (the
/// sheet engine may store `1.50` as `1.5`).
fn same_text(a: &str, b: &str) -> bool {
    a == b || matches!((a.trim().parse::<f64>(), b.trim().parse::<f64>()), (Ok(x), Ok(y)) if x == y)
}


#[cfg(test)]
mod size_tests {
    use super::*;

    fn count(xml: &str) -> (usize, usize) {
        let mut c = XmlCount::default();
        c.read(xml.as_bytes(), true, 1 << 20, 100, 1000).unwrap();
        (c.cells, c.nodes)
    }

    #[test]
    fn cells_and_nodes_are_counted_without_parsing() {
        assert_eq!(count("<?xml version='1.0'?><row r=\"1\"><c r=\"A1\" t = 's'><v>1</v></c><c/><x:c></x:c></row>"), (3, 9));
        assert_eq!(count("<cols><col/><xc/><cc/><c:x/></cols>"), (0, 5), "only elements named c are cells");
        assert_eq!(count("<!-- \" --><c/><c/>"), (2, 2), "a quote in a comment hides nothing");
        let many = "<c/>".repeat(101);
        let mut c = XmlCount::default();
        let e = c.read(many.as_bytes(), true, 1 << 20, 100, 1000).unwrap_err();
        assert!(e.is::<crate::limits::TooLarge>() && e.to_string().contains("more than 100 cells"), "{e}");
        assert!(XmlCount::default().read("<a/>".repeat(1001).as_bytes(), true, 1 << 20, 100, 1000).is_err());
        assert!(XmlCount::default().read(&[b' '; 2048][..], true, 1024, 100, 1000).is_err(), "the size is measured, not taken from the archive");
    }

    #[test]
    fn a_sheet_with_too_many_cells_is_refused_before_it_is_parsed() {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("xl/worksheets/sheet1.xml", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
        // Not even closed: a parser would say something else.
        zip.write_all(b"<worksheet><sheetData><row>").unwrap();
        zip.write_all("<c/>".repeat(crate::limits::XLSX_MAX_CELLS + 1).as_bytes()).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let e = check_xlsx_size(&bytes).unwrap_err();
        assert!(e.is::<crate::limits::TooLarge>() && e.to_string().contains("more than 2000000 cells"), "{e}");
    }
}
