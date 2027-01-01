//! Things kept beside the cells of a sheet (rules, locks, groups, notes, pictures) and how they
//! follow the cells: when rows or columns are inserted, deleted or moved, what is said about
//! them goes along, in the same undo step. Each is one stored setting per sheet, under the
//! sheet's stable id.

use anyhow::{Context, Result};
use ironcalc::base::{LineChange, StepLines};
use serde::{de::DeserializeOwned, Serialize};

use crate::sheets::CellArea;
use crate::workbook::Workbook;
use crate::{storage, Reader};

/// Something stored for a sheet.
pub(crate) trait SheetThing: Serialize + DeserializeOwned + Default {
    /// The first part of its key in the workbook.
    const KEY: &'static str;
    /// What it is called in the undo log.
    const NAME: &'static str;
    /// Follow whole rows or columns; true when anything about it changed.
    fn follow(&mut self, line: &StepLines) -> bool;
}

/// Where line `at` (from 0) is after `line`; `None` when it was deleted.
pub(crate) fn line_after(at: u32, line: &StepLines) -> Option<u32> {
    let (first, n, at) = (line.at as i64 - 1, line.count as i64, at as i64);
    let to = match line.change {
        LineChange::Inserted => if at >= first { at + n } else { at },
        LineChange::Deleted => match at {
            a if a < first => a,
            a if a < first + n => return None,
            a => a - n,
        },
        LineChange::Moved(by) => {
            let by = by as i64;
            if at >= first && at < first + n { at + by }
            // The lines they pass make room.
            else if by > 0 && at >= first + n && at < first + n + by { at - n }
            else if by < 0 && at >= first + by && at < first { at + n }
            else { at }
        }
    };
    u32::try_from(to).ok()
}

/// A run of `count` lines from `start` after `line`: it grows with lines inserted inside it,
/// and is `None` once all of it was deleted.
pub(crate) fn span_after(start: u32, count: u32, line: &StepLines) -> Option<(u32, u32)> {
    let end = start.saturating_add(count.max(1)) - 1;
    match line.change {
        LineChange::Inserted => {
            let (at, n) = (line.at as u32 - 1, line.count as u32);
            Some(if at <= start { (start + n, count) } else if at <= end { (start, count.saturating_add(n)) } else { (start, count) })
        }
        LineChange::Deleted => {
            let (at, n) = (line.at as u32 - 1, line.count as u32);
            let gone = (end + 1).min(at + n).saturating_sub(start.max(at));
            (gone < count).then(|| (if start > at { start - (start - at).min(n) } else { start }, count - gone))
        }
        LineChange::Moved(_) => {
            // Whole runs move; one that is cut apart stays where it was.
            let (a, b) = (line_after(start, line)?, line_after(end, line)?);
            Some(if b >= a && b - a == end - start { (a, count) } else { (start, count) })
        }
    }
}

/// An area after `line`; `None` when all its cells were deleted.
pub(crate) fn area_after(a: &CellArea, line: &StepLines) -> Option<CellArea> {
    Some(if line.rows {
        // Whole columns stay whole.
        if a.row == 0 && a.rows >= crate::sheets::MAX_ROWS { return Some(*a); }
        let (row, rows) = span_after(a.row, a.rows, line)?;
        CellArea { row, rows: rows.min(crate::sheets::MAX_ROWS - row.min(crate::sheets::MAX_ROWS)), ..*a }
    } else {
        if a.column == 0 && a.columns >= crate::sheets::MAX_COLUMNS { return Some(*a); }
        let (column, columns) = span_after(a.column, a.columns, line)?;
        CellArea { column, columns: columns.min(crate::sheets::MAX_COLUMNS - column.min(crate::sheets::MAX_COLUMNS)), ..*a }
    })
}

/// Move the areas of a list, dropping the ones whose cells are gone.
pub(crate) fn follow_areas<T>(list: &mut Vec<T>, line: &StepLines, area: impl Fn(&mut T) -> &mut CellArea) -> bool {
    let mut changed = false;
    list.retain_mut(|x| {
        let a = area(x);
        let Some(to) = area_after(a, line) else { changed = true; return false };
        changed |= to != *a;
        *a = to;
        true
    });
    changed
}

fn key<T: SheetThing>(sheet_id: u32) -> String {
    format!("{}:{sheet_id}", T::KEY)
}

pub(crate) fn stored<T: SheetThing>(conn: &duckdb::Connection, sheet_id: u32) -> Result<Option<T>> {
    storage::meta_get(conn, &key::<T>(sheet_id))?.map(|v| serde_json::from_str(&v).with_context(|| format!("the {} of a sheet cannot be read", T::NAME))).transpose()
}

impl Workbook {
    /// What is stored for the sheet at `index`.
    pub(crate) fn thing<T: SheetThing>(&self, index: u32) -> Result<T> {
        let id = { let s = self.sheets(); s.info(index)?; s.sheet_id(index)? };
        Ok(stored(&self.conn, id)?.unwrap_or_default())
    }

    /// Store it, as an undoable change.
    pub(crate) fn put_thing<T: SheetThing>(&mut self, index: u32, value: &T) -> Result<()> {
        let id = { let s = self.sheets(); s.info(index)?; s.sheet_id(index)? };
        self.put_thing_of(id, value)
    }

    pub(crate) fn put_thing_of<T: SheetThing>(&mut self, sheet_id: u32, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.mutating(T::KEY, None, |wb| wb.set_sheet_setting(sheet_id, T::NAME, &key::<T>(sheet_id), &json))
    }

    /// Let everything kept beside the cells follow the rows and columns a change moved.
    pub(crate) fn things_follow(&mut self, lines: &[StepLines]) -> Result<()> {
        if lines.is_empty() || self.is_flipping().is_some() {
            // An undo puts each setting back as it was; locks set since follow in `flip_step`.
            return Ok(());
        }
        self.rule_formulas_follow(lines)?;
        self.thing_follows::<crate::SheetRules>(lines)?;
        self.thing_follows::<crate::SheetLocks>(lines)?;
        self.thing_follows::<crate::SheetOutline>(lines)?;
        self.thing_follows::<crate::PageSetup>(lines)?;
        self.thing_follows::<crate::notes::SheetNotes>(lines)?;
        self.thing_follows::<crate::images::SheetImages>(lines)?;
        self.thing_follows::<crate::shapes::SheetShapes>(lines)?;
        self.thing_follows::<crate::sparklines::SheetSparklines>(lines)?;
        self.thing_follows::<crate::booklinks::SheetBookLinks>(lines)?;
        self.thing_follows::<crate::slicers::SheetSlicers>(lines)?;
        self.thing_follows::<crate::datatables::SheetDataTables>(lines)?;
        self.thing_follows::<crate::scenarios::SheetScenarios>(lines)?;
        self.thing_follows::<crate::sheetpivots::SheetPivots>(lines)?;
        self.pivots_follow(lines)?;
        // Lists of allowed values are read from cells of any sheet.
        let ids = self.sheets().sheet_ids();
        let mut tables = std::collections::HashMap::new();
        for line in lines.iter().filter(|l| l.rows) {
            let Some(index) = ids.iter().position(|id| *id == line.sheet) else { continue };
            tables.insert(line.sheet, self.table_spans(index as u32)?.into_iter().map(|(_, first, end)| (first, end)).collect::<Vec<_>>());
        }
        for id in ids {
            let Some(mut rules) = stored::<crate::SheetRules>(&self.conn, id)? else { continue };
            let beside = |l: &StepLines| tables.get(&l.sheet).map_or(&[][..], Vec::as_slice);
            if lines.iter().fold(false, |changed, l| changed | crate::sheetrules::lists_follow(&mut rules, l, beside(l))) {
                self.put_thing_of(id, &rules)?;
            }
        }
        Ok(())
    }

    fn thing_follows<T: SheetThing>(&mut self, lines: &[StepLines]) -> Result<()> {
        let sheets: std::collections::BTreeSet<u32> = lines.iter().map(|l| l.sheet).collect();
        for id in sheets {
            let Some(mut value) = stored::<T>(&self.conn, id)? else { continue };
            let mut changed = false;
            for l in lines.iter().filter(|l| l.sheet == id) {
                changed |= value.follow(l);
            }
            if changed {
                self.put_thing_of(id, &value)?;
            }
        }
        Ok(())
    }

    /// Give a copy of a sheet what is kept beside the cells of the original. Its locks stay
    /// behind: a copy is the copier's own.
    pub fn copy_sheet_things(&mut self, from: u32, to: u32) -> Result<()> {
        fn one<T: SheetThing>(wb: &mut Workbook, from: u32, to: u32) -> Result<()> {
            let id = { let s = wb.sheets(); s.sheet_id(from)? };
            match stored::<T>(&wb.conn, id)? {
                Some(v) => wb.put_thing(to, &v),
                None => Ok(()),
            }
        }
        one::<crate::SheetRules>(self, from, to)?;
        let (a, b) = { let s = self.sheets(); (s.sheet_id(from)?, s.sheet_id(to)?) };
        self.copy_pivots(a, b)?;
        one::<crate::SheetOutline>(self, from, to)?;
        one::<crate::PageSetup>(self, from, to)?;
        one::<crate::sheetshows::Headings>(self, from, to)?;
        one::<crate::notes::SheetNotes>(self, from, to)?;
        one::<crate::sparklines::SheetSparklines>(self, from, to)?;
        one::<crate::booklinks::SheetBookLinks>(self, from, to)?;
        one::<crate::slicers::SheetSlicers>(self, from, to)?;
        one::<crate::datatables::SheetDataTables>(self, from, to)?;
        one::<crate::scenarios::SheetScenarios>(self, from, to)?;
        one::<crate::shapes::SheetShapes>(self, from, to)?;
        one::<crate::images::SheetImages>(self, from, to)
    }
}

impl Reader {
    pub(crate) fn thing<T: SheetThing>(&self, index: u32) -> Result<T> {
        let id = { let s = self.sheets(); s.info(index)?; s.sheet_id(index)? };
        Ok(stored(&self.conn, id)?.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(change: LineChange, at: i32, count: i32) -> StepLines {
        StepLines { sheet: 1, rows: true, at, count, change }
    }

    #[test]
    fn spans_follow_inserted_deleted_and_moved_lines() {
        let ins = |at, n| line(LineChange::Inserted, at, n);
        let del = |at, n| line(LineChange::Deleted, at, n);
        // Rows 5 to 9 from 0 are rows 6 to 10 from 1.
        assert_eq!(span_after(5, 5, &ins(1, 2)), Some((7, 5)));
        assert_eq!(span_after(5, 5, &ins(8, 2)), Some((5, 7)), "inside: it grows");
        assert_eq!(span_after(5, 5, &ins(11, 2)), Some((5, 5)), "under it");
        assert_eq!(span_after(5, 5, &del(1, 2)), Some((3, 5)));
        assert_eq!(span_after(5, 5, &del(5, 3)), Some((4, 3)));
        assert_eq!(span_after(5, 5, &del(8, 2)), Some((5, 3)));
        assert_eq!(span_after(5, 5, &del(9, 20)), Some((5, 3)));
        assert_eq!(span_after(5, 5, &del(6, 5)), None);
        assert_eq!(span_after(5, 5, &del(3, 20)), None);
        let down = line(LineChange::Moved(3), 1, 2);
        assert_eq!([0, 1, 2, 4, 5].map(|r| line_after(r, &down)), [Some(3), Some(4), Some(0), Some(2), Some(5)]);
        assert_eq!(line_after(3, &del(4, 1)), None);
    }
}
