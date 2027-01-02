//! Alephgrid patch: undo steps kept outside the model.
//!
//! The host stores a user's step (the diffs of one change) in its own log, beside what the
//! change did elsewhere, and hands it back to undo or redo it, also after a restart. Sheets
//! may have been added, removed or moved in between, so a step is replayed by the sheets'
//! stable ids, not by the positions they had.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

use bitcode::{Decode, Encode};

use crate::actions::CutFormula;
use crate::expressions::parser::stringify::DisplaceData;
use crate::expressions::token::Error;
use crate::formatter::{format::format_number_for_mark, lexer::is_likely_date_number_format};
use crate::spans::HOST_SHEETS;
use crate::types::{ArrayKind, Cell, FormulaValue, SheetState, Worksheet};
use crate::waiting::{Along, NameGiven};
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
    /// Sheets with formulas that it keeps, as they lost something with deleted rows or columns. These
    /// count neither as `touched` nor as `formulas`.
    pub kept: BTreeSet<u32>,
    /// Defined names followed its rows or columns. That does not count as `names`.
    pub followed: bool,
}

/// Rows or columns that a step put in, deleted or moved, with the cells whose formulas it keeps with them:
/// where they are as long as these rows or columns are there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepKept {
    /// The rows or columns.
    pub lines: StepLines,
    /// The cells.
    pub cells: Vec<StepCell>,
}

/// What came of undoing or redoing a step.
#[derive(Clone, Default)]
pub struct StepReplayed {
    /// What said the name before that a sheet got, for each time that one got another.
    pub given: Vec<NameGiven>,
    /// The step as it has to be kept from now on, when that is not what it was.
    pub step: Option<StepDiffs>,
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
    /// A sheet that was not there.
    Added {
        /// The sheet's stable id.
        sheet: u32,
        /// What it was called.
        name: String,
    },
    /// A copy of a sheet. What it was called follows from the names of that time (`copy_name`).
    Copied {
        /// The stable id of the copy.
        sheet: u32,
        /// The stable id of the sheet that it was made from.
        of: u32,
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
    /// Its text, with addresses as they were typed or as in `R[1]C2`.
    pub text: String,
    /// It is in a sheet, row or column that the step deleted.
    pub taken: bool,
    /// It is kept with the formulas of a sheet that is there, and says the new name of a sheet that was
    /// renamed since.
    pub follows: bool,
    /// It lost something with rows or columns, and comes back with them. Its text is from the last time that
    /// they went.
    pub kept: bool,
}

/// Where a list has the rows or columns that it puts in or deletes, and whether it puts them in. The list
/// says nothing else, but what goes with them: merged cells, links, and what formulas and names lost.
///
/// A formula that lost something is there as a cell value, on the side of the list on which the rows or
/// columns are there: in front of a deletion, and behind what was put in. Both its texts are the whole one. So
/// undoing or redoing the list one by one, as earlier versions do, is right as well.
fn lines_of(list: &[Diff]) -> Option<(usize, bool)> {
    list.iter().enumerate().find_map(|(place, diff)| match diff {
        Diff::InsertRows { .. } | Diff::InsertColumns { .. } => Some((place, true)),
        Diff::DeleteRows { .. } | Diff::DeleteColumns { .. } => Some((place, false)),
        _ => None,
    })
}

/// Whether a diff of such a list says what a formula or a name was with the rows or columns.
fn goes_with_lines(diff: &Diff) -> bool {
    matches!(diff, Diff::SetCellValue { .. } | Diff::UpdateDefinedName { .. })
}

/// What a step keeps of a formula that lost something.
pub(super) fn with_lines(cut: CutFormula) -> Diff {
    Diff::SetCellValue { sheet: cut.sheet, row: cut.row, column: cut.column, new_value: cut.text, old_value: Box::new(Some(cut.cell)) }
}

/// Where a cell is after rows or columns came, went or moved, or (`forward` false) before that.
fn cell_after(cell: StepCell, lines: &StepLines, forward: bool) -> Option<StepCell> {
    if cell.sheet != lines.sheet {
        return Some(cell);
    }
    let line = if lines.rows { cell.row } else { cell.column };
    let (at, count) = (lines.at, lines.count);
    let gone = |line: i32| match line {
        line if line < at => Some(line),
        line if line < at + count => None,
        line => Some(line - count),
    };
    let there = |line: i32| if line < at { line } else { line + count };
    let moved = |line: i32, at: i32, by: i32| match line {
        line if (at..at + count).contains(&line) => line + by,
        line if by > 0 && (at + count..at + count + by).contains(&line) => line - count,
        line if by < 0 && (at + by..at).contains(&line) => line + count,
        line => line,
    };
    let line = match (lines.change, forward) {
        (LineChange::Inserted, true) | (LineChange::Deleted, false) => there(line),
        (LineChange::Inserted, false) | (LineChange::Deleted, true) => gone(line)?,
        (LineChange::Moved(by), true) => moved(line, at, by),
        (LineChange::Moved(by), false) => moved(line, at + by, -by),
    };
    Some(if lines.rows { StepCell { row: line, ..cell } } else { StepCell { column: line, ..cell } })
}

/// The cells whose formulas come back the next time that a step is undone (`done`) or redone: where they are
/// now, if nothing but the step moved them. `None`: the step took the cell away later. `steps` are its diffs.
pub fn cells_kept(steps: &[StepDiffs], done: bool) -> Vec<Option<StepCell>> {
    let all: Vec<StepKept> = steps.iter().flat_map(StepDiffs::kept).collect();
    let comes = if done { LineChange::Deleted } else { LineChange::Inserted };
    let mut out = Vec::new();
    for (place, unit) in all.iter().enumerate().filter(|(_, unit)| unit.lines.change == comes) {
        for cell in &unit.cells {
            let mut at = cell_after(*cell, &unit.lines, done);
            if done {
                for next in &all[place + 1..] {
                    at = at.and_then(|at| cell_after(at, &next.lines, true));
                }
            } else {
                for before in all[..place].iter().rev() {
                    at = at.and_then(|at| cell_after(at, &before.lines, false));
                }
            }
            out.push(at);
        }
    }
    out
}

/// The defined names that get their earlier text the next time that a step is undone (`done`) or redone, with
/// what the step left them as.
pub fn names_kept(steps: &[StepDiffs], done: bool) -> Vec<StepFormula> {
    // By the sheet that a name belongs to, and the name.
    let mut now: BTreeMap<(Option<u32>, String), (bool, StepFormula)> = BTreeMap::new();
    let mut all = Vec::new();
    for step in steps {
        step.walk_all(|diff, ids, with| {
            let scope = |index: &Option<u32>| index.as_ref().and_then(|i| ids.get(*i as usize)).copied();
            match diff {
                Diff::UpdateDefinedName { name, scope: of, old_formula, new_name, new_scope, new_formula } => {
                    all.push((Some((scope(of), name.clone(), old_formula.clone())), Some((scope(new_scope), new_name.clone(), new_formula.clone())), with));
                }
                Diff::CreateDefinedName { name, scope: of, value } => all.push((None, Some((scope(of), name.clone(), value.clone())), None)),
                Diff::DeleteDefinedName { name, scope: of, old_value } => all.push((Some((scope(of), name.clone(), old_value.clone())), None, None)),
                _ => {}
            }
        });
    }
    if !done {
        all.reverse();
    }
    for (before, after, with) in all {
        let (from, to) = if done { (before, after) } else { (after, before) };
        let was = from.and_then(|(sheet, name, _)| now.remove(&(sheet, name.to_uppercase())));
        if let Some((sheet, name, text)) = to {
            // Deleted lines come back with undo, those that were put in with redo.
            let comes = was.is_some_and(|(comes, _)| comes) || with == Some(!done);
            let key = (sheet, name.to_uppercase());
            now.insert(key, (comes, StepFormula { sheet, name: Some(name), text, taken: false, follows: false, kept: true }));
        }
    }
    now.into_values().filter(|(comes, _)| *comes).map(|(_, name)| name).collect()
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

/// The cells that undoing a diff about one sheet puts back, and whether they went with their row or column.
fn cells_back(diff: &Diff) -> Vec<(&Cell, bool)> {
    match diff {
        Diff::SetCellValue { old_value, .. } => old_value.as_ref().iter().map(|cell| (cell, false)).collect(),
        Diff::SetArrayValue { old_values: cells, .. }
        | Diff::RangeClearContents { old_value: cells, .. }
        | Diff::RangeClearAll { old_value: cells, .. } => cells.iter().flatten().flatten().map(|cell| (cell, false)).collect(),
        Diff::DeleteRows { old_data, .. } => old_data.iter().flat_map(|row| row.data.values()).map(|cell| (cell, true)).collect(),
        Diff::DeleteColumns { old_data, .. } => old_data.iter().flat_map(|column| column.data.values()).map(|cell| (cell, true)).collect(),
        _ => Vec::new(),
    }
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
    /// Those of `now` that the host keeps for itself. It adds them when it needs them, and no step says so.
    hosts: BTreeSet<u32>,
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

    /// Move the sheet at `from` to `to`: the places for that among the sheets of now.
    fn reorder(&mut self, from: u32, to: u32) -> Result<(u32, u32), String> {
        let known = |ids: &[u32]| ids.iter().copied().filter(|id| !self.hosts.contains(id)).collect::<Vec<_>>();
        if known(&self.then) != known(&self.now) || to as usize >= self.then.len() {
            return Err(MOVED.to_string());
        }
        let id = self.id(from)?;
        Ok((self.remove(from)?, self.insert(to, id)?))
    }

    /// A diff with the positions of now gets those of the step. Sheets that the step does not know go to the end
    /// of its list, and into `new`.
    fn stored(&mut self, diff: &mut Diff, new: &mut Vec<u32>) -> Result<(), String> {
        let place = |index: &mut u32| -> Result<(), String> {
            let id = self.now.get(*index as usize).copied().ok_or(MOVED)?;
            let place = self.then.iter().position(|i| *i == id).unwrap_or_else(|| {
                self.then.push(id);
                new.push(id);
                self.then.len() - 1
            });
            *index = place as u32;
            Ok(())
        };
        match diff {
            Diff::UpdateDefinedName { scope, new_scope, .. } => scope.iter_mut().chain(new_scope).try_for_each(place),
            _ => sheet_of_mut(diff).map_or(Ok(()), place),
        }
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
                    (*new_index, *sheet_index) = self.reorder(*new_index, *sheet_index)?;
                } else {
                    (*sheet_index, *new_index) = self.reorder(*sheet_index, *new_index)?;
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

    /// The diffs of no step: a cell of a sheet that no workbook has. A version that undoes or redoes them refuses. The
    /// host puts them behind the diffs of a step that earlier versions would undo in a wrong way. What reads a step
    /// passes over them.
    pub fn not_for_earlier_versions() -> StepDiffs {
        let nowhere = Diff::SetCellValue { sheet: u32::MAX, row: 1, column: 1, new_value: String::new(), old_value: Box::new(None) };
        StepDiffs { lists: vec![vec![nowhere]], ..StepDiffs::default() }
    }

    /// Whether these are the ones of [`StepDiffs::not_for_earlier_versions`].
    pub fn is_not_for_earlier_versions(&self) -> bool {
        self.before.is_empty() && matches!(self.lists.as_slice(), [list] if matches!(list.as_slice(), [Diff::SetCellValue { sheet: u32::MAX, .. }]))
    }

    /// The step as bytes, for storing.
    pub fn to_bytes(&self) -> Vec<u8> {
        bitcode::encode(self)
    }

    /// A step from [`StepDiffs::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Result<StepDiffs, String> {
        bitcode::decode(bytes).map_err(|e| format!("the step cannot be read: {e}"))
    }

    /// The step's diffs, each with the sheets as they were when it was made, but without what it keeps of
    /// formulas and names that go with rows or columns.
    fn walk(&self, mut f: impl FnMut(&Diff, &[u32])) {
        self.walk_all(|diff, ids, with| {
            if with.is_none() {
                f(diff, ids);
            }
        });
    }

    /// All of the step's diffs. The last argument is for those that say what a formula or a name was with rows or
    /// columns: whether the step put these in (`false`: it deleted them).
    fn walk_all(&self, mut f: impl FnMut(&Diff, &[u32], Option<bool>)) {
        let mut ids = self.before.clone();
        let mut created = self.created.iter();
        for list in &self.lists {
            let lines = lines_of(list).map(|(_, inserted)| inserted);
            for diff in list {
                f(diff, &ids, lines.filter(|_| goes_with_lines(diff)));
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
    }

    /// The rows and columns that the step put in, deleted and moved, in order, with the cells whose formulas it
    /// keeps with them.
    pub fn kept(&self) -> Vec<StepKept> {
        let mut out: Vec<StepKept> = Vec::new();
        // In front of a deletion, its rows or columns are not known yet.
        let mut front = Vec::new();
        let mut lines = self.lines().into_iter();
        self.walk_all(|diff, ids, with| match diff {
            Diff::SetCellValue { sheet, row, column, .. } if with.is_some() => {
                let Some(sheet) = ids.get(*sheet as usize) else { return };
                let cell = StepCell { sheet: *sheet, row: *row, column: *column };
                match out.last_mut().filter(|_| with == Some(true)) {
                    Some(unit) => unit.cells.push(cell),
                    None => front.push(cell),
                }
            }
            Diff::InsertRows { .. }
            | Diff::DeleteRows { .. }
            | Diff::InsertColumns { .. }
            | Diff::DeleteColumns { .. }
            | Diff::MoveRows { .. }
            | Diff::MoveColumns { .. } => {
                out.extend(lines.next().map(|lines| StepKept { lines, cells: std::mem::take(&mut front) }));
            }
            _ => {}
        });
        out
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
        self.walk_all(|diff, ids, with| match diff {
            Diff::SetCellValue { sheet, .. } if with.is_some() => out.kept.extend(ids.get(*sheet as usize)),
            Diff::UpdateDefinedName { .. } if with.is_some() => out.followed = true,
            _ => {}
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
            Diff::NewSheet { name, .. } => out.extend(created.next().map(|sheet| StepSheet::Added { sheet: *sheet, name: name.clone() })),
            Diff::DuplicateSheet { source_index, .. } => {
                let of = ids.get(*source_index as usize).copied().unwrap_or(0);
                out.extend(created.next().map(|sheet| StepSheet::Copied { sheet: *sheet, of }));
            }
            Diff::DeleteSheet { old_data, .. } => out.push(StepSheet::Removed { sheet: old_data.sheet_id, name: old_data.name.clone() }),
            Diff::RenameSheet { index, old_value, new_value } => {
                out.extend(ids.get(*index as usize).map(|sheet| StepSheet::Renamed { sheet: *sheet, from: old_value.clone(), to: new_value.clone() }))
            }
            _ => {}
        });
        out
    }

    /// How many times it gave a sheet another name.
    pub fn renames(&self) -> usize {
        self.lists.iter().flatten().filter(|diff| matches!(diff, Diff::RenameSheet { .. })).count()
    }

    /// The formulas that undoing the step puts back into cells of a sheet that it left there: the sheet's
    /// stable id, and the number among the formulas of the sheet.
    pub fn puts_back(&self) -> BTreeSet<(u32, u32)> {
        let mut out = BTreeSet::new();
        self.walk_all(|diff, ids, with| {
            // What goes with rows that the step put in comes back with redo.
            if with == Some(true) {
                return;
            }
            let Some(sheet) = sheet_of(diff).and_then(|i| ids.get(i as usize)) else { return };
            let numbers = cells_back(diff).into_iter().filter_map(|(cell, _)| u32::try_from(cell.get_formula()?).ok());
            out.extend(numbers.map(|number| (*sheet, number)));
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
            Some(StepFormula { sheet: Some(sheet), name: None, text, taken, follows: there.is_some(), kept: false })
        };
        let typed = |sheet: u32, text: &str| {
            let is_formula = text.starts_with(['=', '+', '-']);
            is_formula.then(|| StepFormula { sheet: Some(sheet), name: None, text: text.to_string(), taken: false, follows: false, kept: false })
        };
        let named = |sheet: Option<u32>, name: &str, text: &str| StepFormula {
            sheet,
            name: Some(name.to_string()),
            text: text.to_string(),
            taken: false,
            follows: false,
            kept: false,
        };
        let mut out = Vec::new();
        step.walk_all(|diff, ids, with| {
            let id = |index: &u32| ids.get(*index as usize).copied();
            let scope = |index: &Option<u32>| index.as_ref().and_then(id);
            if let Some(inserted) = with {
                // Only when the rows or columns come back.
                let formula = match diff {
                    _ if inserted == undo => None,
                    Diff::SetCellValue { sheet, old_value, .. } => id(sheet).zip(old_value.as_ref().as_ref()).and_then(|(sheet, cell)| held(sheet, cell, false)),
                    Diff::UpdateDefinedName { name, scope: of, old_formula, .. } if undo => Some(named(scope(of), name, old_formula)),
                    Diff::UpdateDefinedName { new_name, new_scope, new_formula, .. } => Some(named(scope(new_scope), new_name, new_formula)),
                    _ => None,
                };
                out.extend(formula.map(|f| StepFormula { kept: true, ..f }));
                return;
            }
            if let Some(sheet) = sheet_of(diff).as_ref().and_then(id).filter(|_| undo) {
                out.extend(cells_back(diff).into_iter().filter_map(|(cell, taken)| held(sheet, cell, taken)));
            }
            match diff {
                Diff::SetCellValue { sheet, new_value, .. } | Diff::SetArrayValue { sheet, new_value, .. } if !undo => {
                    out.extend(id(sheet).and_then(|sheet| typed(sheet, new_value)));
                }
                Diff::DeleteSheet { old_data, .. } if undo => {
                    // Only what a cell still uses: the list keeps formulas that were typed over.
                    let used: BTreeSet<i32> = old_data.sheet_data.cells().filter_map(|(_, _, cell)| cell.get_formula()).collect();
                    let texts = used.into_iter().filter_map(|f| old_data.shared_formulas.get(usize::try_from(f).ok()?));
                    out.extend(texts.map(|text| StepFormula { sheet: Some(old_data.sheet_id), name: None, text: text.clone(), taken: true, follows: false, kept: false }));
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

    /// Gives sheets other names in what the defined names of a sheet say (`of`, its stable id): the name that
    /// is there, and the one to take its place, all at once. For a deleted sheet that is about to come back, as
    /// its names went along with nothing. Nothing enters the undo history.
    pub fn names_say(&mut self, of: u32, called: &[(String, String)]) {
        self.model.names_say(of, called);
    }

    /// Undo (or redo) a step taken earlier. Nothing enters the undo history. On an error the
    /// model may be half changed: the caller restores it from what it stored.
    ///
    /// For each time that it gave a sheet another name, in the order of the step: `along` says what goes
    /// along this time ([`Along::References`] where it says nothing), and the result what said the name
    /// before that the sheet gets now.
    pub fn replay_step(&mut self, step: &StepDiffs, undo: bool, along: &[Along]) -> Result<Vec<NameGiven>, String> {
        self.replay_lines(step, undo, along, true).map(|replayed| replayed.given)
    }

    /// Like [`UserModel::replay_step`]. What formulas and names lose with rows or columns that go this time is
    /// kept: the result has the step as it is to be stored from then on. `follow` is false to undo what a version
    /// did in which defined names, and addresses in the host's tables, did not follow rows as they do now.
    pub fn replay_lines(&mut self, step: &StepDiffs, undo: bool, along: &[Along], follow: bool) -> Result<StepReplayed, String> {
        let then = if undo { step.after.clone() } else { step.before.clone() };
        let worksheets = &self.model.workbook.worksheets;
        let hosts = worksheets.iter().filter(|w| w.name.starts_with(HOST_SHEETS)).map(|w| w.sheet_id).collect();
        let mut sheets = Sheets { then, now: self.sheet_ids(), created: step.created.iter(), hosts };
        let mut given = vec![NameGiven::default(); step.renames()];
        let along = |rename: usize| along.get(rename).copied().unwrap_or(Along::References);
        self.pause_evaluation();
        let mut emptied = Vec::new();
        // The lists that are others from now on, and sheets in them that the step did not know.
        let (mut lists, mut unknown) = (BTreeMap::new(), Vec::new());
        let result: Result<(), String> = (|| {
            if undo {
                let mut renames = given.iter_mut().enumerate().rev();
                for (place, list) in step.lists.iter().enumerate().rev() {
                    if let Some((_, inserted)) = lines_of(list) {
                        if let Some(mut new) = self.replay_list(list, &mut sheets, inserted, true, follow)? {
                            new.iter_mut().try_for_each(|diff| sheets.stored(diff, &mut unknown))?;
                            lists.insert(place, new);
                        }
                        continue;
                    }
                    for diff in list.iter().rev() {
                        let diff = sheets.translate(diff, true)?;
                        if let Diff::RenameSheet { index, old_value, .. } = &diff {
                            let (rename, given) = renames.next().ok_or(MOVED)?;
                            *given = self.model.rename_sheet_with(*index, old_value, along(rename))?;
                            continue;
                        }
                        emptied.extend(self.style_before_emptying(&diff));
                        self.apply_undo_diff_list(&vec![diff])?;
                    }
                }
            } else {
                let mut renames = given.iter_mut().enumerate();
                for (place, list) in step.lists.iter().enumerate() {
                    if let Some((_, inserted)) = lines_of(list) {
                        if let Some(mut new) = self.replay_list(list, &mut sheets, inserted, false, follow)? {
                            new.iter_mut().try_for_each(|diff| sheets.stored(diff, &mut unknown))?;
                            lists.insert(place, new);
                        }
                        continue;
                    }
                    for diff in list {
                        let diff = sheets.translate(diff, false)?;
                        if let Diff::RenameSheet { index, new_value, .. } = &diff {
                            let (rename, given) = renames.next().ok_or(MOVED)?;
                            *given = self.model.rename_sheet_with(*index, new_value, along(rename))?;
                            continue;
                        }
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
            }
            Ok(())
        })();
        self.resume_evaluation();
        emptied.retain(|c| self.held_cell(c.0).is_none());
        self.evaluate();
        self.give_filled_cells_their_style(emptied);
        result?;
        let step = (!lists.is_empty()).then(|| {
            let with = |ids: &[u32]| [ids, &unknown].concat();
            let kept = step.lists.iter().enumerate().map(|(place, list)| lists.remove(&place).unwrap_or_else(|| list.clone())).collect();
            StepDiffs { lists: kept, before: with(&step.before), after: with(&step.after), created: step.created.clone() }
        });
        Ok(StepReplayed { given, step })
    }

    /// Undo or redo a list that puts rows or columns in or deletes them (see [`lines_of`]). When they come, what
    /// formulas and names said with them is put back after that. When they go, the list is made anew, as others
    /// may read them by now.
    fn replay_list(&mut self, list: &[Diff], sheets: &mut Sheets, inserted: bool, undo: bool, follow: bool) -> Result<Option<DiffList>, String> {
        let comes = inserted != undo;
        // What is not put back can be about sheets that are gone.
        let needed = |diff: &&Diff| match diff {
            Diff::SetCellValue { .. } => comes,
            Diff::UpdateDefinedName { .. } => comes || !follow,
            _ => true,
        };
        let list = list.iter().filter(needed).map(|diff| sheets.translate(diff, undo)).collect::<Result<DiffList, String>>()?;
        let (place, _) = lines_of(&list).ok_or(MOVED)?;
        // Without the tables of the host all rows move alike. Nothing is evaluated before they are back.
        let tables = (!follow).then(|| std::mem::take(&mut self.model.guarded_columns));
        let new = self.replay_lines_at(&list, place, comes, undo, follow);
        if let Some(tables) = tables {
            self.model.guarded_columns = tables;
        }
        new
    }

    fn replay_lines_at(&mut self, list: &[Diff], place: usize, comes: bool, undo: bool, follow: bool) -> Result<Option<DiffList>, String> {
        let (front, line, behind) = (&list[..place], &list[place], &list[place + 1..]);
        let (sheet, rows, at, count) = match line {
            Diff::InsertRows { sheet, row, count } | Diff::DeleteRows { sheet, row, count, .. } => (*sheet, true, *row, *count),
            Diff::InsertColumns { sheet, column, count } | Diff::DeleteColumns { sheet, column, count, .. } => (*sheet, false, *column, *count),
            _ => return Err(MOVED.to_string()),
        };
        let delta = if comes { count } else { -count };
        let data = if rows { self.model.rows_displaced(sheet, at, delta) } else { DisplaceData::Column { sheet, column: at, delta } };
        if !comes && !undo {
            return if rows { self.delete_rows_diffs(sheet, at, count) } else { self.delete_columns_diffs(sheet, at, count) }.map(Some);
        }
        if !comes {
            let cut = if rows { self.model.delete_rows_telling(sheet, at, count) } else { self.model.delete_columns_telling(sheet, at, count) }?;
            let names: Vec<Diff> = if follow {
                let changed = self.model.displace_names(&data).into_iter();
                changed
                    .map(|(name, scope, old, new)| Diff::UpdateDefinedName { name: name.clone(), scope, old_formula: new, new_name: name, new_scope: scope, new_formula: old })
                    .collect()
            } else {
                for name in behind {
                    self.apply_undo_diff_list(&vec![name.clone()])?;
                }
                behind.to_vec()
            };
            for diff in front.iter().rev() {
                self.apply_undo_diff_list(&vec![diff.clone()])?;
            }
            let lines = front.iter().chain([line]).cloned();
            return Ok(Some(lines.chain(cut.into_iter().map(with_lines)).chain(names).collect()));
        }
        if undo {
            self.apply_undo_diff_list(&vec![line.clone()])?;
        } else {
            for diff in front.iter().chain([line]) {
                self.apply_diff_list(&vec![diff.clone()])?;
            }
        }
        if follow {
            self.model.displace_names(&data);
        }
        for name in behind.iter().filter(|diff| matches!(diff, Diff::UpdateDefinedName { .. }) && !self.says_already(diff, undo)).collect::<Vec<_>>() {
            if undo {
                self.apply_undo_diff_list(&vec![name.clone()])?;
            } else {
                self.apply_diff_list(&vec![name.clone()])?;
            }
        }
        let others = if undo { front } else { behind };
        for diff in others.iter().rev() {
            match diff {
                Diff::SetCellValue { .. } => self.put_back(diff.clone())?,
                _ if undo => self.apply_undo_diff_list(&vec![diff.clone()])?,
                _ => {}
            }
        }
        Ok(None)
    }

    /// Whether a defined name says already what undoing or redoing `diff` gives it.
    fn says_already(&self, diff: &Diff, undo: bool) -> bool {
        let Diff::UpdateDefinedName { scope, old_formula, new_name, new_scope, new_formula, .. } = diff else { return false };
        let (text, scope) = if undo { (old_formula, scope) } else { (new_formula, new_scope) };
        let sheet = scope.and_then(|index| self.model.workbook.worksheet(index).ok()).map(|w| w.sheet_id);
        scope.is_some() == sheet.is_some() && self.name_says(sheet, new_name).as_ref() == Some(text)
    }

    /// What a defined name says. `sheet`: the stable id of the sheet that it belongs to.
    pub fn name_says(&self, sheet: Option<u32>, name: &str) -> Option<String> {
        let upper = name.to_uppercase();
        let mut names = self.model.workbook.defined_names.iter();
        names.find(|n| n.sheet_id == sheet && n.name.to_uppercase() == upper).map(|n| n.formula.clone())
    }

    /// A cell gets the formula again that it had. Its format stays as it is now.
    fn put_back(&mut self, mut diff: Diff) -> Result<(), String> {
        if let Diff::SetCellValue { sheet, row, column, old_value, .. } = &mut diff {
            let style = self.model.workbook.worksheet(*sheet)?.cell(*row, *column).map(|cell| cell.get_style());
            if let (Some(cell), Some(style)) = (&mut **old_value, style) {
                cell.set_style(style);
            }
        }
        self.apply_undo_diff_list(&vec![diff])
    }

    /// One mark for what each cell says, whatever its format and its result. A cell that is not there has mark 0.
    pub fn text_marks(&self, cells: &[Option<StepCell>]) -> Vec<u64> {
        let index: HashMap<u32, u32> = self.sheet_ids().into_iter().enumerate().map(|(i, id)| (id, i as u32)).collect();
        let mark = |cell: &StepCell| {
            let sheet = *index.get(&cell.sheet)?;
            let worksheet = self.model.workbook.worksheet(sheet).ok()?;
            // A formula says the same as long as its cell has this text of it, which costs nothing to get.
            if let Some(number) = worksheet.cell(cell.row, cell.column).and_then(|held| held.get_formula()) {
                let text = worksheet.shared_formulas.get(usize::try_from(number).ok()?)?;
                return Some(fnv(&[b"=", text.as_bytes()]));
            }
            let text = self.model.cell_content(sheet, cell.row, cell.column, crate::model::DateText::Shown).ok()?;
            Some(fnv(&[text.as_bytes()]))
        };
        cells.iter().map(|cell| cell.as_ref().and_then(mark).unwrap_or(0)).collect()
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
