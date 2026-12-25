//! Labels of values that a tool copies (docs/MCP.md): what is written carries the strictest
//! label of what was read.
//!
//! Moves and copies inside the sheet engine carry labels by themselves (`sheetlabels.rs`). The
//! tools that read cells or columns and write plain values somewhere else ask here for the
//! label of what they read and put it on what they wrote, in the same change.
//!
//! A cell that is worked out has the label of all worked-out cells: it may pass on any masked
//! value (see `labels.rs`). As long as it is a formula, an agent does not see its value; a
//! plain copy of the value needs the label.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use duckdb::params;

use crate::consolidate::SheetRange;
use crate::labels::{self, Label, Mask};
use crate::model::CellEdit;
use crate::sheetlabels;
use crate::sheets::{CellArea, RowHeights, SheetInput, Sheets};
use crate::workbook::Workbook;

/// How values are taken from cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// Copied as they are; formulas stay formulas.
    Cells,
    /// The values as they are, those of formulas too.
    Values,
    /// Something was worked out from them.
    Derived,
}

/// The strictest of some labels. Masks that differ become the one that shows nothing.
pub(crate) fn strictest(all: impl IntoIterator<Item = (Label, Mask)>) -> Option<(Label, Mask)> {
    all.into_iter().filter(|(l, _)| *l > Label::Internal).reduce(|(l, m), (l2, m2)| (l.max(l2), if m == m2 { m } else { Mask::Null }))
}

fn check_reads(reads: &[SheetRange]) -> Result<()> {
    if reads.len() > 1_000 {
        bail!("name at most 1,000 ranges that the values come from");
    }
    reads.iter().try_for_each(|r| r.area.check("source"))
}

/// The written cells as runs down each column.
fn blocks(inputs: &[SheetInput]) -> Vec<CellArea> {
    let mut cells: Vec<(u32, u32)> = inputs.iter().map(|i| (i.column, i.row)).collect();
    cells.sort_unstable();
    cells.dedup();
    let mut out: Vec<CellArea> = Vec::new();
    for (column, row) in cells {
        match out.last_mut() {
            Some(a) if a.column == column && a.row + a.rows == row => a.rows += 1,
            _ => out.push(CellArea { row, column, rows: 1, columns: 1 }),
        }
    }
    out
}

impl Sheets {
    /// Whether an area holds a formula.
    pub(crate) fn holds_formula(&self, index: u32, a: &CellArea) -> Result<bool> {
        let ws = self.model()?.get_model().workbook.worksheet(index).map_err(|e| anyhow!(e))?;
        let end = (a.row + a.rows).min(ws.dimension().max_row.max(0) as u32);
        for row in a.row..end {
            if ws.sheet_data.cells_in_row_between(row as i32 + 1, a.column as i32 + 1, (a.column + a.columns) as i32).any(|(_, cell)| cell.get_formula().is_some()) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Workbook {
    /// Whether anything in the workbook is labelled above `internal`: if not, there is nothing
    /// to carry.
    fn anything_labelled(&self) -> Result<bool> {
        Ok(sheetlabels::rows(&self.conn)?.iter().any(|l| l.label > Label::Internal) || labels::rows(&self.conn)?.iter().any(|l| l.label > Label::Internal))
    }

    /// Whether an area holds worked-out values: results a formula fills beside its own cell, of
    /// a pivot or a data table, and (`formulas`) formulas.
    fn holds_worked_out(&self, sheet: u32, a: &CellArea, formulas: bool) -> Result<bool> {
        let (r1, c1) = (a.row + a.rows.max(1) - 1, a.column + a.columns.max(1) - 1);
        let id = {
            let s = self.sheets();
            if formulas && s.holds_formula(sheet, a)? || !s.spilled(sheet, a.row, a.column, r1, c1)?.is_empty() {
                return Ok(true);
            }
            s.sheet_id(sheet)?
        };
        let meets = |b: &CellArea| b.row <= r1 && a.row < b.row + b.rows && b.column <= c1 && a.column < b.column + b.columns;
        Ok(crate::sheetpivots::written_areas(&self.conn, id)?.iter().any(meets) || self.data_tables(sheet)?.iter().any(|t| meets(&t.results())))
    }

    /// The label that values taken from an area need where they land, if any.
    pub fn label_of_values(&self, sheet: u32, area: &CellArea, how: Taken) -> Result<Option<(Label, Mask)>> {
        if !self.anything_labelled()? {
            return Ok(None);
        }
        let name = self.sheets().name_of(sheet)?;
        let (r1, c1) = (area.row + area.rows.max(1) - 1, area.column + area.columns.max(1) - 1);
        let mut all: Vec<(Label, Mask)> = sheetlabels::rows(&self.conn)?.into_iter().filter(|l| l.sheet.eq_ignore_ascii_case(&name) && l.meets(area.row, area.column, r1, c1)).map(|l| (l.label, l.mask)).collect();
        if self.holds_worked_out(sheet, area, how != Taken::Cells)? {
            all.push((labels::calculated_label(&self.db())?, Mask::Null));
        }
        // The records of Tables that stand there.
        for t in self.sheet_tables(Some(sheet))? {
            let end = t.column + t.columns.len() as u32;
            if t.column <= c1 && area.column < end {
                let own = labels::of_columns(&self.db(), &t.table)?;
                all.extend((area.column.max(t.column)..=c1.min(end - 1)).filter_map(|c| own.get(&t.columns[(c - t.column) as usize])));
            }
        }
        // Part of a worked-out value may show what a mask of the whole value hides.
        Ok(strictest(all).map(|(l, m)| (l, if how == Taken::Derived { Mask::Null } else { m })))
    }

    /// The label that copies of filled-in results need: a formula, a pivot or a data table gave
    /// the values of `source`, and `target` holds them plainly.
    pub(crate) fn label_of_filled(&self, sheet_id: u32, source: &CellArea, target: &CellArea) -> Result<Option<(Label, Mask)>> {
        if source == target || !self.anything_labelled()? {
            return Ok(None);
        }
        let Some(index) = self.sheets().index_of(sheet_id) else { return Ok(None) };
        if !self.holds_worked_out(index, source, false)? {
            return Ok(None);
        }
        Ok(strictest([(labels::calculated_label(&self.db())?, Mask::Null)]))
    }

    /// [`Self::label_of_values`], also for a sheet that was deleted after its values were copied:
    /// nothing says any more which cell had which label, so the strictest counts.
    fn label_of_range(&self, r: &SheetRange, how: Taken) -> Result<Option<(Label, Mask)>> {
        let Some(id) = r.gone else { return self.label_of_values(r.sheet, &r.area, how) };
        // The sheets are let go before the question, which asks for them again.
        let back = self.sheets().index_of(id);
        if let Some(sheet) = back {
            return self.label_of_values(sheet, &r.area, how);
        }
        let mut all = crate::labelpast::lost_with(&self.conn, id)?;
        all.push((labels::calculated_label(&self.db())?, Mask::Null));
        Ok(strictest(all))
    }

    /// The label of values copied from all of `reads`.
    pub fn label_of_copied(&self, reads: &[SheetRange]) -> Result<Option<(Label, Mask)>> {
        check_reads(reads)?;
        let mut all = Vec::new();
        for r in reads {
            all.extend(self.label_of_range(r, Taken::Values)?);
        }
        Ok(strictest(all))
    }

    /// Refuse to copy masked values into a column of a Table that agents may read: a record's
    /// cell has no label of its own. `copied`: where the new values of a column come from.
    pub fn expect_copies_fit(&self, view: u64, edits: &[CellEdit], copied: &HashMap<String, SheetRange>) -> Result<()> {
        if copied.is_empty() || !self.anything_labelled()? {
            return Ok(());
        }
        let entry = self.shared.view(view)?;
        let table = self.db().materialize(&entry)?.spec.table.clone();
        let own = labels::of_columns(&self.db(), &table)?;
        for (column, from) in copied.iter().filter(|(c, _)| edits.iter().any(|e| e.column == **c)) {
            let Some((label, _)) = self.label_of_copied(std::slice::from_ref(from))? else { continue };
            if own.get(column).is_none_or(|(l, _)| *l < label) {
                bail!("The copied cells are labelled {}, and agents may read the column {column:?} of {table:?}. Label that column first", label.as_str());
            }
        }
        Ok(())
    }

    /// The label of something worked out from all of `reads`.
    pub fn label_of_reads(&self, reads: &[SheetRange]) -> Result<Option<(Label, Mask)>> {
        let mut all = Vec::new();
        for r in reads {
            all.extend(self.label_of_range(r, Taken::Derived)?);
        }
        Ok(strictest(all))
    }

    /// Write values that a tool worked out from `reads`: they get the labels of those cells.
    pub fn set_sheet_cells_from(&mut self, sheet: u32, inputs: &[SheetInput], heights: &[RowHeights], reads: &[SheetRange]) -> Result<()> {
        check_reads(reads)?;
        let label = self.label_of_reads(reads)?;
        self.mutating("sheets", None, |wb| {
            wb.set_sheet_cells_with(sheet, inputs, heights)?;
            for area in blocks(inputs) {
                wb.carry_label(label, sheet, &area, "worked out from masked cells")?;
            }
            Ok(())
        })
    }

    /// [`Self::area_write`] of values copied from `reads`: ordinary cells get the labels of those.
    pub fn area_write_from(&mut self, sheet: u32, view: u64, edits: &[CellEdit], cells: &[SheetInput], reads: &[SheetRange]) -> Result<crate::areawrite::AreaWritten> {
        let label = self.label_of_copied(reads)?;
        if label.is_none() {
            return self.area_write(sheet, view, edits, cells);
        }
        self.mutating("area_write", None, |wb| {
            let out = wb.area_write(sheet, view, edits, cells)?;
            for area in blocks(cells) {
                wb.carry_label(label, sheet, &area, "copied from masked cells")?;
            }
            Ok(out)
        })
    }

    /// Label an area a tool wrote with what [`Self::label_of_values`] found. A stricter label
    /// that is there already stays.
    pub fn carry_label(&mut self, found: Option<(Label, Mask)>, sheet: u32, area: &CellArea, source: &str) -> Result<()> {
        let Some(found) = found else { return Ok(()) };
        let name = self.sheets().name_of(sheet)?;
        let (r1, c1) = (area.row + area.rows.max(1) - 1, area.column + area.columns.max(1) - 1);
        let there = sheetlabels::rows(&self.conn)?.into_iter().filter(|l| l.sheet.eq_ignore_ascii_case(&name) && l.r0 >= area.row && l.c0 >= area.column && l.r1 <= r1 && l.c1 <= c1);
        let Some((label, mask)) = strictest(there.map(|l| (l.label, l.mask)).chain([found])) else { return Ok(()) };
        let author = self.actor_name().unwrap_or_else(|| "someone".into());
        let source: String = source.chars().take(200).collect();
        self.label_sheet_range(&name, (area.row, area.column, r1, c1), label, mask, &source, &author, "")
    }

    /// Label columns of a Table that a tool made, inside its change (the first of `found` is the
    /// first column's).
    pub(crate) fn label_new_columns(&mut self, table: &str, found: &[Option<(Label, Mask)>]) -> Result<()> {
        if found.iter().all(Option::is_none) {
            return Ok(());
        }
        let names: Vec<String> = self.columns(table)?.into_iter().map(|c| c.name).collect();
        let author = self.actor_name().unwrap_or_else(|| "someone".into());
        for (column, (label, mask)) in names.iter().zip(found).filter_map(|(n, f)| Some((n, (*f)?))) {
            labels::put(&self.conn, table, column, Some((label, mask)), &author)?;
        }
        Ok(())
    }

    /// The label each column of a range needs in a Table made from it. A name in the first row
    /// counts: it is a value of the range.
    pub(crate) fn labels_of_columns(&self, sheet: u32, area: &CellArea) -> Result<Vec<Option<(Label, Mask)>>> {
        (0..area.columns).map(|c| self.label_of_values(sheet, &CellArea { column: area.column + c, columns: 1, ..*area }, Taken::Values)).collect()
    }

    /// [`Self::label_data_tables`], as part of the step of the change in progress.
    pub(crate) fn data_tables_labelled(&mut self) -> Result<()> {
        let old = self.labels_held()?;
        if self.label_data_tables()? {
            let new = self.labels_held()?;
            self.note_new_labels(&old, &new);
        }
        Ok(())
    }

    /// The results of data tables are plain values, and stay when the table goes: they carry
    /// the label of worked-out cells. Returns whether a label was added.
    pub(crate) fn label_data_tables(&self) -> Result<bool> {
        if !crate::datatables::any(&self.conn)? || !self.anything_labelled()? {
            return Ok(false);
        }
        let label = labels::calculated_label(&self.db())?;
        if label <= Label::Internal {
            return Ok(false);
        }
        self.conn.execute_batch(sheetlabels::DDL)?;
        let author = self.actor_name().unwrap_or_else(|| "someone".into());
        let mut any = false;
        let sheets = self.sheets().list();
        for info in sheets {
            for t in self.data_tables(info.index)? {
                let a = t.results();
                let (r1, c1) = (a.row + a.rows - 1, a.column + a.columns - 1);
                let covered = |l: &sheetlabels::SheetLabel| l.sheet.eq_ignore_ascii_case(&info.name) && l.label >= label && l.r0 <= a.row && l.c0 <= a.column && l.r1 >= r1 && l.c1 >= c1;
                if sheetlabels::rows(&self.conn)?.iter().any(covered) {
                    continue;
                }
                self.conn.execute(
                    "INSERT INTO _rf_sheet_labels (sheet, r0, c0, r1, c1, label, mask, source, author, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'results of a data table', ?, ?)",
                    params![info.name, a.row as i64, a.column as i64, r1 as i64, c1 as i64, label.as_str(), Mask::Null.as_str(), author, crate::storage::now_ms() as i64],
                )?;
                any = true;
            }
        }
        Ok(any)
    }
}
