//! Inserting and deleting cells: the cells after them in the same columns move down or up, or
//! those in the same rows move right or left, and the rest of the sheet stays. Formulas, names,
//! merged cells, rules, locks, notes, comments, pictures in cells and sparklines go along, in one
//! undo step.
//!
//! The cells that move are a block: a band of columns (or rows) from one line on. An area
//! follows the block when it lies in the band with its whole width; one that reaches beside the
//! band stays where it is, since no rectangle would name the cells it had.

use anyhow::{bail, Result};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{area_after, line_after};
use crate::sheets::{CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::{SheetLocks, SheetRules};

/// Where the other cells go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum CellShift {
    /// Insert cells; those that are there move right.
    Right,
    /// Insert cells; those that are there move down.
    Down,
    /// Delete the cells; those at their right move left.
    Left,
    /// Delete the cells; those below move up.
    Up,
}

/// A block of cells that makes room, or closes a gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Block {
    /// The change along the axis the cells move on (`sheet` is not used here).
    line: StepLines,
    /// The band across it: columns when cells move up or down, else rows (first, end).
    band: (u32, u32),
}

impl CellShift {
    /// What takes it back, over the same cells.
    pub(crate) fn reversed(self) -> CellShift {
        match self {
            CellShift::Right => CellShift::Left,
            CellShift::Left => CellShift::Right,
            CellShift::Down => CellShift::Up,
            CellShift::Up => CellShift::Down,
        }
    }
}

impl Block {
    pub(crate) fn of(area: &CellArea, how: CellShift) -> Block {
        let rows = matches!(how, CellShift::Down | CellShift::Up);
        let (at, count, first, n) = if rows { (area.row, area.rows, area.column, area.columns) } else { (area.column, area.columns, area.row, area.rows) };
        let change = if matches!(how, CellShift::Down | CellShift::Right) { LineChange::Inserted } else { LineChange::Deleted };
        Block { line: StepLines { sheet: 0, rows, at: at as i32 + 1, count: count as i32, change }, band: (first, first + n) }
    }

    pub(crate) fn rows(&self) -> bool {
        self.line.rows
    }
    pub(crate) fn inserts(&self) -> bool {
        self.line.change == LineChange::Inserted
    }
    /// The first line that changes, and how many are inserted or deleted.
    pub(crate) fn at(&self) -> u32 {
        self.line.at as u32 - 1
    }
    pub(crate) fn count(&self) -> u32 {
        self.line.count as u32
    }
    pub(crate) fn band(&self) -> (u32, u32) {
        self.band
    }

    /// (along the move, across it).
    pub(crate) fn axes(&self, row: u32, column: u32) -> (u32, u32) {
        if self.rows() { (row, column) } else { (column, row) }
    }

    /// Where a cell is afterwards; `None` when it is deleted.
    pub(crate) fn cell_after(&self, row: u32, column: u32) -> Option<(u32, u32)> {
        let (along, across) = self.axes(row, column);
        if across < self.band.0 || across >= self.band.1 {
            return Some((row, column));
        }
        let to = line_after(along, &self.line)?;
        Some(if self.rows() { (to, column) } else { (row, to) })
    }

    fn holds_width_of(&self, a: &CellArea) -> bool {
        let (_, first) = self.axes(a.row, a.column);
        let (_, n) = self.axes(a.rows, a.columns);
        first >= self.band.0 && first.saturating_add(n) <= self.band.1
    }

    /// Where an area is afterwards; `None` when all its cells are deleted.
    pub(crate) fn area_after(&self, a: &CellArea) -> Option<CellArea> {
        if self.holds_width_of(a) { area_after(a, &self.line) } else { Some(*a) }
    }

    /// Whether cells of the area move or go.
    pub(crate) fn meets(&self, a: &CellArea) -> bool {
        let ((along, across), (n, width)) = (self.axes(a.row, a.column), self.axes(a.rows, a.columns));
        across < self.band.1 && across.saturating_add(width) > self.band.0 && along.saturating_add(n) > self.at()
    }

    /// Whether the area would be cut apart: some of its cells move or go while others stay.
    pub(crate) fn cuts(&self, a: &CellArea) -> bool {
        let ((along, _), (n, _)) = (self.axes(a.row, a.column), self.axes(a.rows, a.columns));
        let whole = self.holds_width_of(a) && if self.inserts() { along >= self.at() } else { along >= self.at() + self.count() || along >= self.at() && along + n <= self.at() + self.count() };
        self.meets(a) && !whole
    }

    /// Where a labelled area is afterwards. One that would be cut apart covers its cells where
    /// they were and where they are now: what it hides is never shown.
    pub(crate) fn label_after(&self, a: &CellArea) -> Option<CellArea> {
        if !self.cuts(a) {
            return self.area_after(a);
        }
        let ((along, across), (n, width)) = (self.axes(a.row, a.column), self.axes(a.rows, a.columns));
        let max = if self.rows() { MAX_ROWS } else { MAX_COLUMNS };
        let (mut start, mut end) = (along, along + n);
        if self.inserts() {
            end = end.saturating_add(self.count()).min(max);
        } else if start > self.at() {
            start = start.saturating_sub(self.count()).max(self.at());
        }
        let ((row, column), (rows, columns)) = (self.axes(start, across), self.axes(end - start, width));
        Some(CellArea { row, column, rows, columns })
    }

    pub(crate) fn follow<T>(&self, list: &mut Vec<T>, area: impl Fn(&mut T) -> &mut CellArea) {
        list.retain_mut(|x| {
            let a = area(x);
            self.area_after(a).map(|to| *a = to).is_some()
        });
    }

    /// The ordinary cells the change may touch, for what must not lie there.
    fn reach(&self) -> CellArea {
        let (at, (first, end)) = (self.at(), self.band);
        if self.rows() {
            CellArea { row: at, column: first, rows: MAX_ROWS - at, columns: end - first }
        } else {
            CellArea { row: first, column: at, rows: end - first, columns: MAX_COLUMNS - at }
        }
    }
}

impl Workbook {
    /// Insert the cells of `area`, or delete them, and move the others as `how` says.
    pub fn shift_sheet_cells(&mut self, sheet: u32, area: CellArea, how: CellShift) -> Result<()> {
        self.sheets().info(sheet)?;
        if area.rows == 0 || area.columns == 0 || area.row as u64 + area.rows as u64 > MAX_ROWS as u64 || area.column as u64 + area.columns as u64 > MAX_COLUMNS as u64 {
            bail!("the cells to insert or delete are outside the sheet");
        }
        let block = Block::of(&area, how);
        let reach = block.reach();
        self.refuse_area_over_tables(sheet, reach.column, reach.columns, if block.inserts() { "inserting cells" } else { "deleting cells" })?;
        let id = self.sheets().sheet_id(sheet)?;
        self.check_locks_of_shift(id, &block)?;
        self.mutating("sheet_shift_cells", None, |wb| {
            let comments = wb.comments(sheet)?;
            wb.shift_step(true);
            let done = wb.with_sheets(|s| s.shift_cells(sheet, &block));
            wb.shift_step(false);
            done?;
            wb.things_follow_block(sheet, &block)?;
            wb.told_formulas_follow()?;
            if !comments.is_empty() {
                wb.shift_block_comments(sheet, &block)?;
                wb.note_comment_step(vec![(sheet, comments)])?;
            }
            wb.note_part(crate::steps::Part::Shift { sheet: id, area, how });
            let names = wb.sheets().every_sheet();
            wb.labels_follow(&names, vec![crate::sheetlabels::LabelMove::Shift { sheet: id, area, how }])?;
            Ok(())
        })
    }

    fn things_follow_block(&mut self, sheet: u32, block: &Block) -> Result<()> {
        let id = self.sheets().sheet_id(sheet)?;
        self.follow_block(sheet, |r: &mut SheetRules| {
            block.follow(&mut r.colors, |r| &mut r.area);
            block.follow(&mut r.validations, |v| &mut v.area);
        })?;
        self.follow_block(sheet, |l: &mut SheetLocks| {
            l.follow_block(block);
        })?;
        self.follow_block(sheet, |n: &mut crate::notes::SheetNotes| {
            n.notes.retain_mut(|n| block.cell_after(n.row, n.column).map(|(r, c)| (n.row, n.column) = (r, c)).is_some());
        })?;
        // A picture over the cells stays where it is; one in a cell goes with the cell.
        self.follow_block(sheet, |i: &mut crate::images::SheetImages| {
            i.images.retain_mut(|p| !p.in_cell || block.cell_after(p.row, p.column).map(|(r, c)| (p.row, p.column) = (r, c)).is_some());
        })?;
        self.follow_block(sheet, |s: &mut crate::sparklines::SheetSparklines| {
            s.lines.retain_mut(|s| {
                let (Some(at), Some(data)) = (block.cell_after(s.row, s.column), block.area_after(&s.data)) else { return false };
                (s.row, s.column) = at;
                s.data = data;
                true
            });
        })?;
        self.follow_block(sheet, |p: &mut crate::PageSetup| {
            p.area = p.area.as_ref().and_then(|a| block.area_after(a));
        })?;
        // Lists of allowed values are read from cells of any sheet.
        let ids = self.sheets().sheet_ids();
        for other in ids {
            let Some(mut rules) = crate::sheetfollow::stored::<SheetRules>(&self.conn, other)? else { continue };
            let mut changed = false;
            for from in rules.validations.iter_mut().filter_map(|v| v.from.as_mut()).filter(|f| f.sheet_id == id) {
                if let Some(to) = block.area_after(&from.area) {
                    changed |= to != from.area;
                    from.area = to;
                }
            }
            if changed {
                self.put_thing_of(other, &rules)?;
            }
        }
        Ok(())
    }

    fn follow_block<T: crate::sheetfollow::SheetThing>(&mut self, sheet: u32, change: impl FnOnce(&mut T)) -> Result<()> {
        let mut value: T = self.thing(sheet)?;
        let before = serde_json::to_string(&value)?;
        change(&mut value);
        if serde_json::to_string(&value)? != before {
            self.put_thing(sheet, &value)?;
        }
        Ok(())
    }
}
