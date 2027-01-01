//! Alephgrid patch: undo steps kept outside the model.
//!
//! The host stores a user's step (the diffs of one change) in its own log, beside what the
//! change did elsewhere, and hands it back to undo or redo it, also after a restart. Sheets
//! may have been added, removed or moved in between, so a step is replayed by the sheets'
//! stable ids, not by the positions they had.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

use bitcode::{Decode, Encode};

use crate::expressions::token::Error;
use crate::formatter::{format::format_number_for_mark, lexer::is_likely_date_number_format};
use crate::types::{ArrayKind, Cell, FormulaValue, SheetState, Worksheet};
use crate::UserModel;

use super::history::{Diff, DiffList};

/// The diffs of one user step, in the order they were made.
#[derive(Clone, Default, Encode, Decode)]
pub struct StepDiffs {
    lists: Vec<DiffList>,
    /// The sheets' ids by index before the step, after it, and the ids it created, in order.
    before: Vec<u32>,
    after: Vec<u32>,
    created: Vec<u32>,
}

/// What a step touches, by stable sheet id: enough to tell whether another step made since
/// stands in the way of reversing it.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct StepFootprint {
    /// Sheets with cells, lines or settings it changed.
    pub touched: BTreeSet<u32>,
    /// Sheets it inserted, deleted or moved rows or columns in.
    pub lines: BTreeSet<u32>,
    /// Sheets it added or removed.
    pub tabs: BTreeSet<u32>,
    /// Sheets whose settings (sizes, names, colours, formats of whole lines) it changed.
    pub settings: BTreeSet<u32>,
    /// It moved a sheet's tab.
    pub reordered: bool,
    /// It wrote or replaced formulas.
    pub formulas: bool,
    /// It changed defined names.
    pub names: bool,
}

/// What became of whole rows or columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    /// New empty ones at the place.
    Inserted,
    /// They are gone.
    Deleted,
    /// They stand this many further on.
    Moved(i32),
}

/// Whole rows or columns of a sheet that a step inserted, deleted or moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepLines {
    /// The sheet's stable id.
    pub sheet: u32,
    /// Rows, not columns.
    pub rows: bool,
    /// The first one (one-based).
    pub at: i32,
    /// How many.
    pub count: i32,
    /// What became of them.
    pub change: LineChange,
}

/// A cell a step wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct StepCell {
    /// The sheet's stable id.
    pub sheet: u32,
    /// Row, from 1.
    pub row: i32,
    /// Column, from 1.
    pub column: i32,
}

/// What a step did to the sheets of the workbook and their names, one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepSheet {
    /// A sheet that was not there. Of a copy only the id is kept.
    Added {
        /// The sheet's stable id.
        sheet: u32,
        /// What it was called.
        name: Option<String>,
    },
    /// A sheet that is gone.
    Removed {
        /// The sheet's stable id.
        sheet: u32,
        /// What it was called.
        name: String,
    },
    /// A sheet that got another name.
    Renamed {
        /// The sheet's stable id.
        sheet: u32,
        /// Its name before.
        from: String,
        /// Its name after.
        to: String,
    },
}

/// A formula that undoing or redoing a step writes: of a cell, or of a defined name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepFormula {
    /// The stable id of the sheet with the cell, or that the name belongs to. `None`: a name of
    /// the workbook.
    pub sheet: Option<u32>,
    /// The defined name.
    pub name: Option<String>,
    /// Its text, with addresses as they were typed or as in `R[1]C2`. One that is kept with the
    /// formulas of its sheet says the new name of a sheet that was renamed since.
    pub text: String,
    /// It is in a sheet, row or column that the step deleted.
    pub taken: bool,
}

/// The sheet a diff is about, by index, for diffs about one sheet that exists before and
/// after them.
macro_rules! about_one_sheet {
    ($sheet:ident) => {
        Diff::SetCellValue { sheet: $sheet, .. }
            | Diff::SetArrayValue { sheet: $sheet, .. }
            | Diff::RangeClearContents { sheet: $sheet, .. }
            | Diff::RangeClearAll { sheet: $sheet, .. }
            | Diff::CellClearFormatting { sheet: $sheet, .. }
            | Diff::SetCellStyle { sheet: $sheet, .. }
            | Diff::ApplyNamedStyle { sheet: $sheet, .. }
            | Diff::SetColumnWidth { sheet: $sheet, .. }
            | Diff::SetColumnHidden { sheet: $sheet, .. }
            | Diff::SetRowHeight { sheet: $sheet, .. }
            | Diff::SetRowHidden { sheet: $sheet, .. }
            | Diff::SetColumnStyle { sheet: $sheet, .. }
            | Diff::SetRowStyle { sheet: $sheet, .. }
            | Diff::DeleteColumnStyle { sheet: $sheet, .. }
            | Diff::DeleteRowStyle { sheet: $sheet, .. }
            | Diff::InsertRows { sheet: $sheet, .. }
            | Diff::DeleteRows { sheet: $sheet, .. }
            | Diff::InsertColumns { sheet: $sheet, .. }
            | Diff::DeleteColumns { sheet: $sheet, .. }
            | Diff::SetFrozenRowsCount { sheet: $sheet, .. }
            | Diff::SetFrozenColumnsCount { sheet: $sheet, .. }
            | Diff::SetShowGridLines { sheet: $sheet, .. }
            | Diff::MoveColumns { sheet: $sheet, .. }
            | Diff::MoveRows { sheet: $sheet, .. }
            | Diff::AddConditionalFormatting { sheet: $sheet, .. }
            | Diff::DeleteConditionalFormatting { sheet: $sheet, .. }
            | Diff::UpdateConditionalFormatting { sheet: $sheet, .. }
            | Diff::SetCellLink { sheet: $sheet, .. }
            | Diff::SwapConditionalFormattingPriority { sheet: $sheet, .. }
            | Diff::SetMergedCells { sheet: $sheet, .. }
            | Diff::RenameSheet { index: $sheet, .. }
            | Diff::SetSheetColor { index: $sheet, .. }
            | Diff::SetSheetState { index: $sheet, .. }
    };
}

fn sheet_of(diff: &Diff) -> Option<u32> {
    match diff {
        about_one_sheet!(sheet) => Some(*sheet),
        _ => None,
    }
}

fn sheet_of_mut(diff: &mut Diff) -> Option<&mut u32> {
    match diff {
        about_one_sheet!(sheet) => Some(sheet),
        _ => None,
    }
}

fn is_formula(cell: &Cell) -> bool {
    matches!(cell, Cell::CellFormula { .. } | Cell::ArrayFormula { .. })
}

/// A formula that would fill cells and has no room.
fn is_blocked_spill(cell: &Cell) -> bool {
    matches!(cell, Cell::ArrayFormula { kind: ArrayKind::Dynamic, v: FormulaValue::Error { ei: Error::SPILL, .. }, .. })
}

/// The sheet lists while a step is replayed: `then` as the step had them, `now` as they are.
struct Sheets<'s> {
    then: Vec<u32>,
    now: Vec<u32>,
    created: std::slice::Iter<'s, u32>,
}

const GONE: &str = "a sheet it changed no longer exists";
const MOVED: &str = "sheets were added, removed or moved since";

impl Sheets<'_> {
    fn id(&self, index: u32) -> Result<u32, String> {
        self.then.get(index as usize).copied().ok_or_else(|| MOVED.to_string())
    }

    fn place(&self, id: u32) -> Result<u32, String> {
        self.now.iter().position(|i| *i == id).map(|i| i as u32).ok_or_else(|| GONE.to_string())
    }

    fn map(&self, index: u32) -> Result<u32, String> {
        self.place(self.id(index)?)
    }

    fn remove(&mut self, index: u32) -> Result<u32, String> {
        let id = self.id(index)?;
        let place = self.place(id)?;
        self.then.remove(index as usize);
        self.now.remove(place as usize);
        Ok(place)
    }

    /// Put sheet `id` at `index`: after the nearest of the sheets on its left that is still there.
    fn insert(&mut self, index: u32, id: u32) -> Result<u32, String> {
        if index as usize > self.then.len() || self.now.contains(&id) {
            return Err(MOVED.to_string());
        }
        let place = (0..index).rev().find_map(|i| self.map(i).ok()).map_or(0, |left| left + 1);
        self.then.insert(index as usize, id);
        self.now.insert(place as usize, id);
        Ok(place)
    }

    fn reorder(&mut self, from: u32, to: u32) -> Result<(), String> {
        if self.then != self.now || from as usize >= self.then.len() || to as usize >= self.then.len() {
            return Err(MOVED.to_string());
        }
        let id = self.then.remove(from as usize);
        self.then.insert(to as usize, id);
        self.now.clone_from(&self.then);
        Ok(())
    }

    /// `diff` with the positions sheets have now.
    fn translate(&mut self, diff: &Diff, undo: bool) -> Result<Diff, String> {
        let mut out = diff.clone();
        if let Some(sheet) = sheet_of_mut(&mut out) {
            *sheet = self.map(*sheet)?;
            return Ok(out);
        }
        match &mut out {
            Diff::NewSheet { index, .. } => {
                *index = if undo {
                    self.remove(*index)?
                } else {
                    let id = *self.created.next().ok_or(MOVED)?;
                    self.insert(*index, id)?
                };
            }
            Diff::DuplicateSheet { source_index, new_index } => {
                if undo {
                    let new = self.remove(*new_index)?;
                    *source_index = self.map(*source_index)?;
                    *new_index = new;
                } else {
                    let id = *self.created.next().ok_or(MOVED)?;
                    let source = self.map(*source_index)?;
                    *new_index = self.insert(*new_index, id)?;
                    *source_index = source;
                }
            }
            Diff::DeleteSheet { sheet, old_data } => {
                *sheet = if undo { self.insert(*sheet, old_data.sheet_id)? } else { self.remove(*sheet)? };
            }
            Diff::MoveSheet { sheet_index, new_index } => {
                if undo {
                    self.reorder(*new_index, *sheet_index)?;
                } else {
                    self.reorder(*sheet_index, *new_index)?;
                }
            }
            Diff::CreateDefinedName { scope, .. } | Diff::DeleteDefinedName { scope, .. } => {
                *scope = scope.map(|s| self.map(s)).transpose()?;
            }
            Diff::UpdateDefinedName { scope, new_scope, .. } => {
                *scope = scope.map(|s| self.map(s)).transpose()?;
                *new_scope = new_scope.map(|s| self.map(s)).transpose()?;
            }
            _ => {}
        }
        Ok(out)
    }
}

impl StepDiffs {
    /// Whether nothing was changed.
    pub fn is_empty(&self) -> bool {
        self.lists.iter().all(Vec::is_empty)
    }

    /// The step as bytes, for storing.
    pub fn to_bytes(&self) -> Vec<u8> {
        bitcode::encode(self)
    }

    /// A step from [`StepDiffs::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<StepDiffs, String> {
        bitcode::decode(bytes).map_err(|e| format!("the step cannot be read: {e}"))
    }

    /// The step's diffs, each with the sheets as they were when it was made.
    fn walk(&self, mut f: impl FnMut(&Diff, &[u32])) {
        let mut ids = self.before.clone();
        let mut created = self.created.iter();
        for diff in self.lists.iter().flatten() {
            f(diff, &ids);
            match diff {
                Diff::NewSheet { index: at, .. } | Diff::DuplicateSheet { new_index: at, .. } => {
                    ids.insert((*at as usize).min(ids.len()), created.next().copied().unwrap_or(0));
                }
                Diff::DeleteSheet { sheet, .. } if (*sheet as usize) < ids.len() => {
                    ids.remove(*sheet as usize);
                }
                Diff::MoveSheet { sheet_index, new_index } if (*sheet_index as usize) < ids.len() => {
                    let id = ids.remove(*sheet_index as usize);
                    ids.insert((*new_index as usize).min(ids.len()), id);
                }
                _ => {}
            }
        }
    }

    /// See [`StepFootprint`].
    pub fn footprint(&self) -> StepFootprint {
        let mut out = StepFootprint::default();
        out.tabs.extend(&self.created);
        self.walk(|diff, ids| {
            let sheet = sheet_of(diff).and_then(|i| ids.get(i as usize).copied());
            out.touched.extend(sheet);
            match diff {
                Diff::SetCellValue { new_value, old_value, .. } => {
                    out.formulas |= new_value.starts_with(['=', '+', '-']) || old_value.as_ref().as_ref().is_some_and(is_formula);
                }
                Diff::SetArrayValue { .. } => out.formulas = true,
                Diff::RangeClearContents { old_value, .. } | Diff::RangeClearAll { old_value, .. } => {
                    out.formulas |= old_value.iter().flatten().flatten().any(is_formula);
                }
                Diff::CellClearFormatting { .. } | Diff::SetCellStyle { .. } | Diff::ApplyNamedStyle { .. } => {}
                Diff::InsertRows { .. }
                | Diff::DeleteRows { .. }
                | Diff::InsertColumns { .. }
                | Diff::DeleteColumns { .. }
                | Diff::MoveRows { .. }
                | Diff::MoveColumns { .. } => out.lines.extend(sheet),
                Diff::DeleteSheet { old_data, .. } => {
                    out.tabs.insert(old_data.sheet_id);
                }
                Diff::NewSheet { .. } | Diff::DuplicateSheet { .. } => {}
                Diff::MoveSheet { .. } => out.reordered = true,
                Diff::CreateDefinedName { .. } | Diff::DeleteDefinedName { .. } | Diff::UpdateDefinedName { .. } => out.names = true,
                _ => out.settings.extend(sheet),
            }
        });
        out
    }

    /// The whole rows and columns the step inserted, deleted and moved, in order.
    pub fn lines(&self) -> Vec<StepLines> {
        let mut out = Vec::new();
        self.walk(|diff, ids| {
            let (sheet, rows, at, count, change) = match diff {
                Diff::InsertRows { sheet, row, count } => (sheet, true, row, count, LineChange::Inserted),
                Diff::DeleteRows { sheet, row, count, .. } => (sheet, true, row, count, LineChange::Deleted),
                Diff::InsertColumns { sheet, column, count } => (sheet, false, column, count, LineChange::Inserted),
                Diff::DeleteColumns { sheet, column, count, .. } => (sheet, false, column, count, LineChange::Deleted),
                Diff::MoveRows { sheet, row, row_count, delta } => (sheet, true, row, row_count, LineChange::Moved(*delta)),
                Diff::MoveColumns { sheet, column, column_count, delta } => (sheet, false, column, column_count, LineChange::Moved(*delta)),
                _ => return,
            };
            if let Some(sheet) = ids.get(*sheet as usize) {
                out.push(StepLines { sheet: *sheet, rows, at: *at, count: *count, change });
            }
        });
        out
    }

    /// The sheets that the step added, removed and renamed, in order.
    pub fn sheet_changes(&self) -> Vec<StepSheet> {
        let mut out = Vec::new();
        let mut created = self.created.iter();
        self.walk(|diff, ids| match diff {
            Diff::NewSheet { name, .. } => out.extend(created.next().map(|sheet| StepSheet::Added { sheet: *sheet, name: Some(name.clone()) })),
            Diff::DuplicateSheet { .. } => out.extend(created.next().map(|sheet| StepSheet::Added { sheet: *sheet, name: None })),
            Diff::DeleteSheet { old_data, .. } => out.push(StepSheet::Removed { sheet: old_data.sheet_id, name: old_data.name.clone() }),
            Diff::RenameSheet { index, old_value, new_value } => {
                out.extend(ids.get(*index as usize).map(|sheet| StepSheet::Renamed { sheet: *sheet, from: old_value.clone(), to: new_value.clone() }))
            }
            _ => {}
        });
        out
    }

    /// The sheets whose columns or rows (`true`) got a new size, or were hidden or shown.
    pub fn sizes(&self) -> Vec<(u32, bool)> {
        let mut out = Vec::new();
        self.walk(|diff, ids| {
            let (sheet, rows) = match diff {
                Diff::SetRowHeight { sheet, .. } | Diff::SetRowHidden { sheet, .. } => (sheet, true),
                Diff::SetColumnWidth { sheet, .. } | Diff::SetColumnHidden { sheet, .. } => (sheet, false),
                _ => return,
            };
            if let Some(sheet) = ids.get(*sheet as usize) {
                if !out.contains(&(*sheet, rows)) {
                    out.push((*sheet, rows));
                }
            }
        });
        out
    }

    /// The cells the step wrote, with whether it set their content (or only their format).
    pub fn cells(&self) -> Vec<(StepCell, bool)> {
        let mut out: BTreeMap<StepCell, bool> = BTreeMap::new();
        self.walk(|diff, ids| {
            let mut add = |sheet: u32, row: i32, column: i32, content: bool| {
                if let Some(sheet) = ids.get(sheet as usize) {
                    *out.entry(StepCell { sheet: *sheet, row, column }).or_default() |= content;
                }
            };
            match diff {
                Diff::SetCellValue { sheet, row, column, .. } => add(*sheet, *row, *column, true),
                Diff::SetArrayValue { sheet, row, column, width, height, .. }
                | Diff::RangeClearContents { sheet, row, column, width, height, .. }
                | Diff::RangeClearAll { sheet, row, column, width, height, .. } => {
                    for r in *row..row.saturating_add(*height) {
                        for c in *column..column.saturating_add(*width) {
                            add(*sheet, r, c, true);
                        }
                    }
                }
                Diff::CellClearFormatting { sheet, row, column, .. }
                | Diff::SetCellStyle { sheet, row, column, .. }
                | Diff::ApplyNamedStyle { sheet, row, column, .. } => add(*sheet, *row, *column, false),
                _ => {}
            }
        });
        out.into_iter().collect()
    }
}

/// FNV-1a: the marks are stored, so the hash must not change between versions.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    for p in parts {
        p.len().to_le_bytes().hash(&mut h);
        h.write(p);
    }
    h.finish()
}

impl<'a> UserModel<'a> {
    /// The stable id of every sheet, by index.
    pub fn sheet_ids(&self) -> Vec<u32> {
        self.model.workbook.worksheets.iter().map(|w| w.sheet_id).collect()
    }

    /// Take what the undo history holds out of it, as one step. `before` are the sheets' ids
    /// before its first change.
    pub fn take_step(&mut self, before: Vec<u32>) -> StepDiffs {
        let lists = self.take_history();
        let after = self.sheet_ids();
        let mut created: Vec<u32> = Vec::new();
        // Ids of the sheets it created: replay the list of sheets with placeholders, which the
        // sheets there now fill in. One added and removed again keeps no id.
        let mut slots: Vec<Option<usize>> = vec![None; before.len()];
        for diff in lists.iter().flatten() {
            match diff {
                Diff::NewSheet { index: at, .. } | Diff::DuplicateSheet { new_index: at, .. } => {
                    slots.insert((*at as usize).min(slots.len()), Some(created.len()));
                    created.push(0);
                }
                Diff::DeleteSheet { sheet, old_data } if (*sheet as usize) < slots.len() => {
                    if let Some(k) = slots.remove(*sheet as usize) {
                        created[k] = old_data.sheet_id;
                    }
                }
                Diff::MoveSheet { sheet_index, new_index } if (*sheet_index as usize) < slots.len() => {
                    let slot = slots.remove(*sheet_index as usize);
                    slots.insert((*new_index as usize).min(slots.len()), slot);
                }
                _ => {}
            }
        }
        for (slot, id) in slots.iter().zip(&after) {
            if let Some(k) = slot {
                created[*k] = *id;
            }
        }
        StepDiffs { lists, before, after, created }
    }

    /// The formulas that [`UserModel::replay_step`] would write. Those that it works out from the
    /// cells of now (moved lines, a copy of a sheet) are not among them.
    pub fn step_formulas(&self, step: &StepDiffs, undo: bool) -> Vec<StepFormula> {
        let removed: HashMap<u32, &Worksheet> = step
            .lists
            .iter()
            .flatten()
            .filter_map(|diff| match diff {
                Diff::DeleteSheet { old_data, .. } => Some((old_data.sheet_id, old_data.as_ref())),
                _ => None,
            })
            .collect();
        // A cell that was there is kept with the number of its formula in the list of its sheet.
        let held = |sheet: u32, cell: &Cell, taken: bool| {
            let number = usize::try_from(cell.get_formula()?).ok()?;
            let there = self.model.workbook.worksheets.iter().find(|w| w.sheet_id == sheet);
            let of = there.or_else(|| removed.get(&sheet).copied())?;
            let text = of.shared_formulas.get(number)?.clone();
            Some(StepFormula { sheet: Some(sheet), name: None, text, taken })
        };
        let typed = |sheet: u32, text: &str| {
            let is_formula = text.starts_with(['=', '+', '-']);
            is_formula.then(|| StepFormula { sheet: Some(sheet), name: None, text: text.to_string(), taken: false })
        };
        let named = |sheet: Option<u32>, name: &str, text: &str| StepFormula {
            sheet,
            name: Some(name.to_string()),
            text: text.to_string(),
            taken: false,
        };
        let mut out = Vec::new();
        step.walk(|diff, ids| {
            let id = |index: &u32| ids.get(*index as usize).copied();
            let scope = |index: &Option<u32>| index.as_ref().and_then(id);
            match diff {
                Diff::SetCellValue { sheet, new_value, old_value, .. } => out.extend(id(sheet).and_then(|sheet| match undo {
                    true => held(sheet, old_value.as_ref().as_ref()?, false),
                    false => typed(sheet, new_value),
                })),
                Diff::SetArrayValue { sheet, new_value, old_values, .. } => {
                    let Some(sheet) = id(sheet) else { return };
                    if undo {
                        out.extend(old_values.iter().flatten().flatten().filter_map(|cell| held(sheet, cell, false)));
                    } else {
                        out.extend(typed(sheet, new_value));
                    }
                }
                Diff::RangeClearContents { sheet, old_value, .. } | Diff::RangeClearAll { sheet, old_value, .. } if undo => {
                    let Some(sheet) = id(sheet) else { return };
                    out.extend(old_value.iter().flatten().flatten().filter_map(|cell| held(sheet, cell, false)));
                }
                Diff::DeleteRows { sheet, old_data, .. } if undo => {
                    let Some(sheet) = id(sheet) else { return };
                    out.extend(old_data.iter().flat_map(|row| row.data.values()).filter_map(|cell| held(sheet, cell, true)));
                }
                Diff::DeleteColumns { sheet, old_data, .. } if undo => {
                    let Some(sheet) = id(sheet) else { return };
                    out.extend(old_data.iter().flat_map(|column| column.data.values()).filter_map(|cell| held(sheet, cell, true)));
                }
                Diff::DeleteSheet { old_data, .. } if undo => {
                    // Only what a cell still uses: the list keeps formulas that were typed over.
                    let used: BTreeSet<i32> = old_data.sheet_data.cells().filter_map(|(_, _, cell)| cell.get_formula()).collect();
                    let texts = used.into_iter().filter_map(|f| old_data.shared_formulas.get(usize::try_from(f).ok()?));
                    out.extend(texts.map(|text| StepFormula { sheet: Some(old_data.sheet_id), name: None, text: text.clone(), taken: true }));
                }
                Diff::CreateDefinedName { name, scope: of, value } if !undo => out.push(named(scope(of), name, value)),
                Diff::DeleteDefinedName { name, scope: of, old_value } if undo => out.push(named(scope(of), name, old_value)),
                Diff::UpdateDefinedName { name, scope: of, old_formula, new_name, new_scope, new_formula } => out.push(match undo {
                    true => named(scope(of), name, old_formula),
                    false => named(scope(new_scope), new_name, new_formula),
                }),
                _ => {}
            }
        });
        out
    }

    /// Hide or show a sheet by its stable id. Nothing enters the undo history.
    pub fn set_hidden_by_id(&mut self, id: u32, hidden: bool) {
        for sheet in self.model.workbook.worksheets.iter_mut().filter(|w| w.sheet_id == id) {
            sheet.state = if hidden { SheetState::Hidden } else { SheetState::Visible };
        }
    }

    /// Undo (or redo) a step taken earlier. Nothing enters the undo history. On an error the
    /// model may be half changed: the caller restores it from what it stored.
    pub fn replay_step(&mut self, step: &StepDiffs, undo: bool) -> Result<(), String> {
        let then = if undo { step.after.clone() } else { step.before.clone() };
        let mut sheets = Sheets { then, now: self.sheet_ids(), created: step.created.iter() };
        self.pause_evaluation();
        let mut emptied = Vec::new();
        let result = (|| {
            if undo {
                for list in step.lists.iter().rev() {
                    for diff in list.iter().rev() {
                        // A sheet that the step added goes as it is called now. With its first name,
                        // formulas and names would follow it there, also those that read another
                        // sheet with this name, which was deleted before.
                        if matches!(diff, Diff::RenameSheet { index, .. } if step.created.contains(&sheets.id(*index)?)) {
                            continue;
                        }
                        let diff = sheets.translate(diff, true)?;
                        emptied.extend(self.style_before_emptying(&diff));
                        self.apply_undo_diff_list(&vec![diff])?;
                    }
                }
            } else {
                for diff in step.lists.iter().flatten() {
                    let diff = sheets.translate(diff, false)?;
                    let made = match &diff {
                        Diff::NewSheet { index, .. } | Diff::DuplicateSheet { new_index: index, .. } => Some(*index),
                        _ => None,
                    };
                    self.apply_diff_list(&vec![diff])?;
                    // The sheet comes back under the id it had: comments, charts and later
                    // steps know it by that.
                    if let Some(index) = made {
                        let id = sheets.now[index as usize];
                        let new = std::mem::replace(&mut self.model.workbook.worksheet_mut(index)?.sheet_id, id);
                        for name in self.model.workbook.defined_names.iter_mut().filter(|n| n.sheet_id == Some(new)) {
                            name.sheet_id = Some(id);
                        }
                    }
                }
            }
            Ok(())
        })();
        self.resume_evaluation();
        emptied.retain(|c| self.held_cell(c.0).is_none());
        self.evaluate();
        self.give_filled_cells_their_style(emptied);
        result
    }

    fn held_cell(&self, at: StepCell) -> Option<Cell> {
        let sheet = self.model.workbook.worksheets.iter().find(|w| w.sheet_id == at.sheet)?;
        sheet.cell(at.row, at.column).map(|c| c.into_owned())
    }

    /// The cell that undoing `diff` takes away because the step says that there was none, with
    /// the style it has now.
    fn style_before_emptying(&self, diff: &Diff) -> Option<(StepCell, i32)> {
        let Diff::SetCellValue { sheet, row, column, old_value, .. } = diff else { return None };
        if old_value.is_some() {
            return None;
        }
        let at = StepCell { sheet: self.model.workbook.worksheet(*sheet).ok()?.sheet_id, row: *row, column: *column };
        Some((at, self.held_cell(at)?.get_style()))
    }

    /// Up to 0.6.0 a step also said that there was no cell where a formula beside it filled one,
    /// and undo kept the style. Such a cell is filled again by now, and gets its style back: the
    /// steps before this one go by it. A formula that waits, as calculation is by hand, still
    /// shows `#SPILL!`; the cells it may fill keep their style too.
    fn give_filled_cells_their_style(&mut self, emptied: Vec<(StepCell, i32)>) {
        let waits = self.calculation_pending();
        let mut blocked: HashMap<u32, Vec<(i32, i32)>> = HashMap::new();
        for (at, style) in emptied {
            let Some(sheet) = self.model.workbook.worksheets.iter_mut().find(|w| w.sheet_id == at.sheet) else { continue };
            let cell = match sheet.cell(at.row, at.column).map(|c| c.into_owned()) {
                Some(Cell::SpillCell { a, v, .. }) => Cell::SpillCell { s: style, a, v },
                None if waits => {
                    let anchors = blocked.entry(at.sheet).or_insert_with(|| {
                        let cells = sheet.sheet_data.cells();
                        cells.filter(|(_, _, c)| is_blocked_spill(c)).map(|(row, column, _)| (row, column)).collect()
                    });
                    if !anchors.iter().any(|(row, column)| *row <= at.row && *column <= at.column) {
                        continue;
                    }
                    Cell::EmptyCell { s: style }
                }
                _ => continue,
            };
            // The place was read just now, so it is on the sheet.
            let _ = sheet.update_cell(at.row, at.column, cell);
        }
    }

    /// What a number below zero in a cell with a date format showed in 0.6.0. Marks are stored, so
    /// a better text in the cell must not change them: undo would take the cell for changed.
    fn date_mark(&self, value: f64, style: i32) -> Option<String> {
        let style = self.model.workbook.styles.get_style(style).ok()?;
        if style.quote_prefix || !is_likely_date_number_format(&style.num_fmt) {
            return None;
        }
        let text = format_number_for_mark(value, &style.num_fmt, self.model.locale);
        text.error.is_none().then_some(text.text)
    }

    /// One mark per cell: its content and format as they are now (`content` false: the format
    /// alone). A cell of a sheet that is not there has mark 0. `same` gives inputs that the
    /// host treats as equal one spelling.
    pub fn cell_marks(&self, cells: &[(StepCell, bool)], same: impl Fn(String) -> String) -> Vec<u64> {
        let index: HashMap<u32, u32> = self.sheet_ids().into_iter().enumerate().map(|(i, id)| (id, i as u32)).collect();
        let mut styles: HashMap<i32, u64> = HashMap::new();
        cells
            .iter()
            .map(|(cell, content)| {
                let Some(&sheet) = index.get(&cell.sheet) else { return 0 };
                let Ok(ws) = self.model.workbook.worksheet(sheet) else { return 0 };
                let held = ws.cell(cell.row, cell.column);
                let style = held.as_deref().map(|c| c.get_style()).unwrap_or(0);
                let style = *styles.entry(style).or_insert_with(|| {
                    self.model.workbook.styles.get_style(style).map(|s| fnv(&[&bitcode::encode(&s)])).unwrap_or(0)
                });
                if !content {
                    return fnv(&[&style.to_le_bytes()]);
                }
                let text = match held.as_deref() {
                    None | Some(Cell::EmptyCell { .. }) => String::new(),
                    // What a formula beside it put there is not the cell's own content.
                    Some(Cell::SpillCell { .. }) => String::new(),
                    Some(Cell::NumberCell { v, s }) if *v < 0.0 => same(self.date_mark(*v, *s).unwrap_or_else(|| {
                        self.model.cell_content(sheet, cell.row, cell.column, crate::model::DateText::Shown).unwrap_or_default()
                    })),
                    Some(_) => same(self.model.cell_content(sheet, cell.row, cell.column, crate::model::DateText::Shown).unwrap_or_default()),
                };
                fnv(&[&style.to_le_bytes(), text.as_bytes()])
            })
            .collect()
    }
}
