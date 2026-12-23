//! Free-form, Excel-compatible sheets powered by IronCalc.
//!
//! All sheets of a Alephgrid workbook live in one IronCalc model, so formulas can
//! reference each other (`=Budget!B4 * 2`). The model is persisted as a blob inside
//! the workbook's DuckDB file, next to the big columnar tables. Rows and columns
//! are 0-based on the wire and 1-based inside IronCalc.

use anyhow::{anyhow, bail, Result};
use ironcalc::base::cell::CellValue;
use ironcalc::base::formatter::dates::from_excel_date;
use ironcalc::base::formatter::lexer::is_likely_date_number_format;
use ironcalc::base::types::CellType;
use ironcalc::base::{StepCell, StepDiffs, UserModel};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

mod editing;
mod find;
mod format;
mod layout;
pub(crate) mod series;
pub use layout::{Axis, LineSize, MergeMode, SheetLayout, GRID_COLUMN_WIDTH, GRID_ROW_HEIGHT, MAX_LAYOUT_ROWS};
pub use find::{SheetMatches, SheetSearch, SortBy};
mod links;
mod r1c1;
pub(crate) mod trace;
pub(crate) mod weblinks;
pub use format::{CellStyle, StyledCell, StylePatch};
pub(crate) use format::is_hex_color;
pub use links::{Anchor, SlotCell, LINK_SHEET, MAX_SPILL_CELLS};
pub(crate) use links::{mentions_link_sheet, slot_input, slot_of, BLANK_CELL, BLOCK_SHEET, POINT_COLUMN};
pub use editing::{CellArea, CellDetail, CellError, FillDirection, FormulaProblem, NamedRange, PastedCell, PasteMode};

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

#[derive(Debug, Clone, Deserialize, TS)]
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
    /// IronCalc keeps one history entry per primitive change; these group them into
    /// user-level steps so one paste is one undo. They cover the change in progress: once it
    /// is made, the workbook takes its entries into the undo log (see `steps.rs`).
    undo_groups: Vec<u32>,
    redo_groups: Vec<u32>,
    /// Bumped whenever the model is about to change (after validation), so a caller can
    /// tell a rejected request from a failure part-way through a change.
    changes: u64,
    /// Formulas of the table cells (F.09), by result slot: shown in place of the
    /// `=_rf_links!$B$n` reference the sheet engine holds for them.
    table_cells: std::collections::HashMap<u32, String>,
    /// Table cells made by copying one (fill, drag fill, paste) and not yet stored: the
    /// workbook stores them with these slots in the same change (see `take_copied_table_cells`).
    copied_table_cells: Vec<(u32, String)>,
    /// Why table cells show `#CALC!`, by slot.
    refusals: std::collections::HashMap<u32, String>,
    /// Table cells whose result is out of date, by slot (see `recalc.rs`).
    waiting: std::collections::HashSet<u32>,
    /// Them and every cell that reads one, worked out when asked (see `trace.rs`).
    waiting_cells: std::sync::OnceLock<std::collections::HashSet<(u32, i32, i32)>>,
    /// Where the Tables are and the names pointing into them (see `reads_table_area`).
    table_areas: Vec<(String, u32, u32)>,
    table_names: Vec<String>,
    /// The layouts when the change in progress began (see [`Sheets::begin`]).
    layouts_at_begin: Vec<u64>,
    /// The sheets' stable ids then.
    ids_at_begin: Vec<u32>,
    /// The change in progress made or dropped the model as a whole: no step describes that.
    replaced: bool,
    /// The revision of the change in progress.
    stamp: u64,
    /// [`SheetInfo::layout`] of every worksheet, by index (the hidden link sheet included).
    layouts: Vec<u64>,
    /// Worker (Python) functions, evaluated from their result cache (phase 8).
    external: Option<ironcalc::base::external::ExternalHook>,
    /// Set from outside (a deadline or cancel) to stop a running evaluation (SEC.07).
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

/// What one change did to the sheet model, for the undo log.
#[derive(Default)]
pub(crate) struct SheetChange {
    pub diffs: StepDiffs,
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

impl Sheets {
    pub fn from_bytes(bytes: Option<Vec<u8>>) -> Result<Sheets> {
        let model = match bytes {
            Some(b) => Some(UserModel::from_bytes(&b, LANG).map_err(|e| anyhow!("corrupt sheet data: {e}"))?),
            None => None,
        };
        Ok(Sheets {
            model,
            undo_groups: vec![],
            redo_groups: vec![],
            changes: 0,
            table_cells: Default::default(),
            copied_table_cells: Vec::new(),
            refusals: Default::default(),
            waiting: Default::default(),
            waiting_cells: Default::default(),
            table_areas: Vec::new(),
            table_names: Vec::new(),
            layouts_at_begin: vec![],
            ids_at_begin: vec![],
            replaced: false,
            stamp: 0,
            layouts: vec![],
            external: None,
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

    fn attach(&mut self) {
        if let Some(m) = self.model.as_mut() {
            m.set_external_functions(self.external.clone());
            // Every evaluation is bounded (SEC.07): cells read, arrays held, and a cancel.
            m.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, self.cancel.clone());
            // Nothing reads the engine's queue of changes for a remote copy: keep none (SEC.12).
            m.set_queue_changes(false);
        }
        self.guard_tables();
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

    /// What the change in progress did, taken out of the engine's history for the undo log.
    pub(crate) fn take_step(&mut self) -> SheetChange {
        self.undo_groups.clear();
        self.redo_groups.clear();
        let before = std::mem::take(&mut self.ids_at_begin);
        let diffs = match self.model.as_mut() {
            Some(m) if !self.replaced => m.take_step(before.clone()),
            _ => StepDiffs::default(),
        };
        let was: std::collections::HashMap<u32, u64> = before.into_iter().zip(self.layouts_at_begin.iter().copied()).collect();
        let moved = self.sheet_ids().into_iter().zip(self.layouts.iter()).filter(|(id, l)| was.get(id).is_some_and(|w| w != *l)).map(|(id, _)| id).collect();
        SheetChange { diffs, moved, replaced: self.replaced }
    }

    /// Undo or redo a step of the log. `moves`: it moves rows, columns, cells or sheets, so
    /// addresses read before now name other content.
    pub(crate) fn replay(&mut self, diffs: &StepDiffs, undo: bool, moves: bool) -> Result<()> {
        self.model_mut()?.replay_step(diffs, undo).map_err(|e| anyhow!(crate::Conflict::moved(e)))?;
        if moves {
            self.moved_all();
        }
        Ok(())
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

    /// Refuse with [`Conflict`](crate::Conflict) unless sheet `index` still has layout
    /// `expected`.
    pub fn expect_layout(&self, index: u32, expected: u64) -> Result<()> {
        self.check_index(index)?;
        if self.layout_of(index) != expected {
            let name = self.info(index).map(|i| i.name).unwrap_or_default();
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

    /// Id and name of every sheet by index, hidden ones included ([`Self::list`] leaves them out).
    pub(crate) fn every_sheet(&self) -> Vec<(u32, String)> {
        self.model.as_ref().map(|m| m.get_model().workbook.worksheets.iter().map(|w| (w.sheet_id, w.name.clone())).collect()).unwrap_or_default()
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
        let visible = self.model()?.get_worksheets_properties().get(index as usize).is_some_and(|p| p.state == "visible");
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
            .filter(|(_, p)| p.state == "visible")
            .map(|(i, p)| {
                let (rows, columns) = used_size(m, i as u32);
                let ws = m.get_model().workbook.worksheet(i as u32).ok();
                let frozen_columns = ws.map(|w| w.frozen_columns.max(0) as u32).unwrap_or(0);
                let frozen_rows = ws.map(|w| w.frozen_rows.max(0) as u32).unwrap_or(0);
                let color = ws.and_then(|w| format::rgb(&w.color));
                let id = ws.map(|w| w.sheet_id).unwrap_or(0);
                SheetInfo { index: i as u32, id, name: p.name, rows, columns, layout: self.layout_of(i as u32), frozen_columns, frozen_rows, color, tables: None }
            })
            .collect()
    }

    pub fn info(&self, index: u32) -> Result<SheetInfo> {
        self.list().into_iter().find(|s| s.index == index).ok_or_else(|| anyhow!("unknown sheet {index}"))
    }

    pub fn create(&mut self, name: &str) -> Result<SheetInfo> {
        let name = name.trim();
        let mut entries = 0;
        self.changes += 1;
        let index = match &mut self.model {
            None => {
                self.model = Some(UserModel::new_empty("workbook", "en", "UTC", LANG).map_err(|e| anyhow!(e))?);
                self.attach();
                self.replaced = true;
                self.undo_groups.clear();
                self.redo_groups.clear();
                self.moved_all();
                0
            }
            Some(m) => {
                m.new_sheet().map_err(|e| anyhow!(e))?;
                entries += 1;
                m.get_worksheets_properties().len() as u32 - 1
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
        if name.is_empty() {
            bail!("sheet name cannot be empty");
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
        for r in row_start..end {
            let mut out: Vec<Option<SheetCell>> = Vec::new();
            let mut any = false;
            for (c, _) in ws.sheet_data.cells_in_row(r as i32 + 1) {
                let column = (c - 1) as u32;
                let Some(ci) = column.checked_sub(column_start).filter(|i| *i < columns) else { continue };
                let (row, col) = (r as i32 + 1, c);
                if let Ok(st) = m.get_cell_style(index, row, col) {
                    let style = CellStyle::of(&st);
                    if !style.is_default() {
                        styles.push(StyledCell { row: r, column, style });
                    }
                }
                let display = m.get_formatted_cell_value(index, row, col).unwrap_or_default();
                let content = m.get_cell_content(index, row, col).unwrap_or_default();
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

    /// Write cell inputs as one undoable step. Every coordinate is validated before the
    /// first change; if IronCalc still fails part-way, the caller (`Workbook::with_sheets`)
    /// restores the last saved model, so a batch is all-or-nothing.
    pub fn set(&mut self, index: u32, inputs: &[SheetInput]) -> Result<()> {
        // Whatever points into a Table must have become a slot (`Workbook::set_sheet_cells`):
        // the sheet engine would read blanks there. Copies, imports and replaced text are
        // looked through afterwards (`Workbook::sync_links`).
        #[cfg(debug_assertions)]
        if let Ok(info) = self.info(index) {
            for i in inputs {
                debug_assert!(!self.reads_table_area(&info.name, &i.value), "an unrouted formula reached the sheet engine: {}", i.value);
            }
        }
        self.set_inputs(index, inputs, &[])
    }

    /// [`Sheets::set`], except that inputs flagged in `never_formula` that IronCalc stores as
    /// a formula (`+A1`, `-a:B`) are written as text instead, before anything is evaluated:
    /// evaluating such an accidental formula could refuse the whole edit (a range too large).
    fn set_inputs(&mut self, index: u32, inputs: &[SheetInput], never_formula: &[bool]) -> Result<()> {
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
                if *text && i.value.starts_with(['=', '+', '-']) {
                    SheetInput { value: format!("'{}", i.value), ..i.clone() }
                } else {
                    i.clone()
                }
            })
            .collect();
        let never_formula: Vec<bool> = inputs.iter().map(|(i, text)| !*text && !i.value.starts_with('=')).collect();
        self.set_inputs(index, &plain, &never_formula)?;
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
            self.set_inputs(index, &fix, &[])?;
            // Both writes form one user step.
            let second = self.undo_groups.pop().unwrap_or(0);
            if let Some(first) = self.undo_groups.last_mut() {
                *first += second;
            }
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
        let bytes = crate::xlsxparts::without_comments(&bytes)?.unwrap_or(bytes);
        let mut workbook = ironcalc::import::load_from_xlsx_bytes(&bytes, &name, "en", "UTC")
            .map_err(|e| anyhow!("could not read xlsx: {e}"))?;
        drop(bytes);
        weblinks::drop_script_links(&mut workbook);
        let cells: usize = workbook.worksheets.iter().map(|w| w.sheet_data.cells().count()).sum();
        if cells > crate::limits::XLSX_MAX_CELLS {
            bail!(crate::limits::TooLarge(format!(
                "this .xlsx holds {cells} cells; sheets take at most {} (import large data as a table from CSV or Parquet)",
                crate::limits::XLSX_MAX_CELLS
            )));
        }
        check_shared_text(&workbook)?;
        let mut imported = ironcalc::base::Model::from_workbook(workbook, LANG).map_err(|e| anyhow!(e))?;
        if let Some(only) = only {
            warnings.extend(keep_sheets(&mut imported, only)?);
        }
        let mut imported = UserModel::from_model(imported);
        imported.set_evaluation_limits(crate::limits::SHEET_EVALUATION_CELLS, self.cancel.clone());
        imported.evaluate();
        if let Some(reason) = imported.evaluation_stopped() {
            bail!(crate::limits::TooLarge(format!("this .xlsx could not be calculated: {reason}")));
        }
        warnings.extend(unsupported_function_warning(&imported));
        if self.model.is_none() {
            self.changes += 1;
            self.model = Some(imported);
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
            let mut inputs = Vec::new();
            for (row, col, _) in ws.sheet_data.cells() {
                if let Ok(content) = imported.get_cell_content(i as u32, row, col) {
                    if !content.is_empty() {
                        inputs.push(SheetInput { row: row as u32 - 1, column: col as u32 - 1, value: content, base: None });
                    }
                }
            }
            self.set_inputs(target, &inputs, &[])?;
            created.push(self.info(target)?);
        }
        // The whole import is one undo step.
        let total: u32 = self.undo_groups.drain(groups_before..).sum();
        self.record(total);
        warnings.push("Cell values and formulas were copied into new sheets; formatting is kept only when importing into a workbook without sheets.".into());
        Ok((created, warnings))
    }

    /// The names in the file of the sheets an import brings in, in the order it returns them.
    pub(crate) fn names_in_xlsx(path: &std::path::Path, only: Option<&[String]>) -> Result<Vec<String>> {
        let names = crate::xlsxparts::sheet_names(path)?;
        Ok(names.into_iter().filter(|n| only.is_none_or(|o| o.contains(n)) || n == crate::xlsx::RECORD_SHEET).collect())
    }

    /// The sheets an .xlsx file would add, and its compatibility notes, without importing.
    pub fn preview_xlsx(path: &std::path::Path) -> Result<(Vec<SheetInfo>, Vec<String>)> {
        let mut scratch = Sheets::from_bytes(None)?;
        scratch.import_xlsx(path)
    }

    /// Without the internal link sheet. Table cells (F.09), which other spreadsheets cannot
    /// compute, are written as their current values; each one is listed in the returned
    /// notes, so the replacement is never silent.
    pub fn export_xlsx(&self, path: &std::path::Path) -> Result<Vec<String>> {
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

    /// Cells whose formula calls `name` outside quoted text: (sheet name, address,
    /// formula), the first `limit` of them, and how many there are.
    pub fn cells_using(&self, name: &str, limit: usize) -> (Vec<(String, String, String)>, usize) {
        let Ok(m) = self.model() else { return (vec![], 0) };
        let props = m.get_worksheets_properties();
        let all: Vec<_> = self.cells_calling(&[name.to_uppercase()]).into_iter().filter(|(_, _, _, f)| crate::functions::formula_calls(f, name)).collect();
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
        let mut notes = Vec::new();
        for (i, row, column, formula) in self.cells_calling(functions) {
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
                for placed in self.slot_cells() {
                    let Some((index, _)) = self.visible_sheet(&placed.cell.sheet) else { continue };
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
                    let formula = self.shown_input(index, content.clone());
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

    /// What an XLSX export of the sheets cannot keep (F.13), one note per finding, without
    /// writing a file the user sees: table cells exported as values, dynamic arrays that need
    /// Excel 365/2021 to spill, and functions Excel does not have.
    pub fn xlsx_compatibility(&self) -> Result<Vec<String>> {
        let path = std::env::temp_dir().join(format!("alephgrid-compat-{}-{}.xlsx", std::process::id(), crate::storage::now_ms()));
        let notes = self.export_xlsx(&path);
        let _ = std::fs::remove_file(&path);
        let mut notes = notes?;
        let m = self.model()?;
        for info in self.list() {
            let Ok(ws) = m.get_model().workbook.worksheet(info.index) else { continue };
            for (row, column, cell) in ws.sheet_data.cells() {
                let array = matches!(*cell, ironcalc::base::types::Cell::ArrayFormula { .. });
                if !array && !matches!(*cell, ironcalc::base::types::Cell::CellFormula { .. }) {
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
        if info.rows as u64 * info.columns as u64 > MAX_CONVERT_CELLS {
            bail!("the used range is too large to convert ({} rows × {} columns)", info.rows, info.columns);
        }
        let m = self.model()?;
        let model = m.get_model();
        let ws = model.workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let width = info.columns as usize;
        let data_rows = info.rows as usize - 1;
        #[derive(Clone)]
        enum Cell {
            Empty,
            Number(f64, bool),
            Bool(bool),
            Text(String),
        }
        let mut cells: Vec<Vec<Cell>> = vec![vec![Cell::Empty; data_rows]; width];
        let mut header: Vec<String> = vec![String::new(); width];
        for r in 1..=info.rows as i32 {
            for (c, _) in ws.sheet_data.cells_in_row(r) {
                let ci = (c - 1) as usize;
                if ci >= width {
                    continue;
                }
                let display = m.get_formatted_cell_value(index, r, c).unwrap_or_default();
                if r == 1 {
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
                cells[ci][r as usize - 2] = cell;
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
    ("xl/charts/", "Charts are not shown and are left out when you export."),
    ("xl/pivotTables/", "Pivot tables were imported as their last calculated values; they no longer refresh."),
    ("xl/drawings/", "Shapes and drawings are not shown and are left out when you export. PNG, JPEG, GIF and WebP pictures are kept."),
    ("xl/vbaProject.bin", "Macros (VBA) were ignored; Alephgrid never runs them."),
    ("xl/externalLinks/", "Links to other workbooks were not followed; their cells keep the last saved values."),
    ("xl/connections.xml", "Data connections and queries were ignored."),
    ("xl/threadedComments/", "Threaded comments were not imported."),
    ("xl/slicers/", "Slicers were not imported."),
];

/// Refuse an .xlsx before it is parsed when its parts would expand beyond what a sheet
/// import may hold (SEC.08): the archive must state its sizes, and they must stay within
/// [`crate::limits::XLSX_MAX_EXPANDED_BYTES`] and a ratio of the file's own size.
pub(crate) fn check_xlsx_size(bytes: &[u8]) -> Result<()> {
    let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| anyhow!("could not read xlsx: {e}"))?;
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
    Ok(())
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
        format!("{count} cell{} show #NAME? because they use functions or names Alephgrid does not support yet{list}.", if count == 1 { "" } else { "s" })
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
    let secs = ((n - days) * 86_400.0).round() as u32;
    let time = date
        .and_hms_opt((secs / 3600).min(23), (secs % 3600) / 60, secs % 60)
        .ok_or_else(|| anyhow!("invalid time in serial {n}"))?;
    Ok(time.to_string())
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

fn used_size(m: &UserModel<'static>, index: u32) -> (u32, u32) {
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
    "ADD", "AI", "ARRAYFORMULA", "ARRAY_CONSTRAIN", "AVERAGE.WEIGHTED", "COUNTUNIQUE", "COUNTUNIQUEIFS", "DETECTLANGUAGE", "DIVIDE",
    "EPOCHTODATE", "EQ", "FLATTEN", "GOOGLEFINANCE", "GOOGLETRANSLATE", "GT", "GTE", "IMCOTH", "IMLOG", "IMPORTDATA", "IMPORTFEED",
    "IMPORTHTML", "IMPORTRANGE", "IMPORTXML", "IMTANH", "ISBETWEEN", "ISDATE", "ISEMAIL", "ISURL", "JOIN", "LT", "LTE", "MARGINOFERROR",
    "MINUS", "MULTIPLY", "NE", "POW", "QUERY", "REGEXMATCH", "SORTN", "SPARKLINE", "SPLIT", "TO_DATE", "TO_DOLLARS", "TO_PERCENT",
    "TO_PURE_NUMBER", "TO_TEXT", "UMINUS", "UNARY_PERCENT", "UPLUS",
];

/// `A`, `Z`, `AA`, … for a 0-based column index.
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
