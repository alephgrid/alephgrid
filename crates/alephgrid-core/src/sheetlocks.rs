//! Locked cells and locked sheets. A lock holds for everyone, its owner included, until it is
//! taken off: it is checked where the sheet engine's changes and the changes to Tables are
//! stored, so no way of writing (typing, a paste, SQL, an agent, an approved change, an undo)
//! goes around it. Who may set and take off locks is the server's to say.

use anyhow::{bail, Result};
use ironcalc::base::{LineChange, StepLines};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sheetfollow::{follow_areas, SheetThing};
use crate::sheetrules::inside;
use crate::sheets::{column_name, CellArea, MAX_COLUMNS, MAX_ROWS};
use crate::workbook::Workbook;
use crate::{storage, Reader};

/// What is locked on a sheet.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct SheetLocks {
    /// The whole sheet: its cells, its rows and columns, and the records of its Tables.
    pub sheet: bool,
    /// Cells of a locked sheet that stay open.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<CellArea>>")]
    pub open: Vec<CellArea>,
    /// Locked cells of a sheet that is not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<LockedCells>>")]
    pub ranges: Vec<LockedCells>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct LockedCells {
    pub area: CellArea,
    /// Why, for whoever runs into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// The locks of one sheet, by its position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct LockedSheet {
    pub sheet: u32,
    pub locks: SheetLocks,
}

/// Most ranges of each kind on a sheet.
const MAX_RANGES: usize = 200;

impl SheetThing for SheetLocks {
    const KEY: &'static str = "sheet_locks";
    const NAME: &'static str = "locks";
    fn follow(&mut self, line: &StepLines) -> bool {
        follow_areas(&mut self.open, line, |a| a) | follow_areas(&mut self.ranges, line, |r| &mut r.area)
    }
}

impl SheetLocks {
    fn any(&self) -> bool {
        self.sheet || !self.ranges.is_empty()
    }

    /// Why this cell cannot be written, if so.
    fn refuses(&self, row: u32, column: u32) -> Option<String> {
        if self.sheet {
            return (!self.open.iter().any(|a| inside(a, row, column))).then(|| "the sheet is locked".to_string());
        }
        let r = self.ranges.iter().find(|r| inside(&r.area, row, column))?;
        Some(format!("{} is locked{}", crate::xlsxparts::area_ref(&r.area), r.note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()))
    }

    /// Why these rows or columns cannot be moved, if so.
    fn refuses_lines(&self, line: &StepLines) -> Option<String> {
        if self.sheet {
            return Some("the sheet is locked".to_string());
        }
        let (at, n) = (line.at as u32 - 1, line.count as u32);
        let hit = self.ranges.iter().find(|r| {
            let (start, count) = if line.rows { (r.area.row, r.area.rows) } else { (r.area.column, r.area.columns) };
            match line.change {
                // Beside the locked cells they only move along; between them they are pulled apart.
                LineChange::Inserted => at > start && at < start + count,
                LineChange::Deleted | LineChange::Moved(_) => at < start + count && start < at + n,
            }
        })?;
        Some(format!("{} is locked", crate::xlsxparts::area_ref(&hit.area)))
    }
}

const UNLOCK: &str = "An owner of the workbook can unlock it.";

fn stored(conn: &duckdb::Connection, sheet_id: u32) -> Result<Option<SheetLocks>> {
    Ok(storage::meta_get(conn, &format!("{}:{sheet_id}", SheetLocks::KEY))?.map(|v| serde_json::from_str(&v)).transpose()?)
}

impl Workbook {
    pub fn sheet_locks(&self, sheet: u32) -> Result<SheetLocks> {
        self.thing(sheet)
    }

    /// Replace the locks of a sheet.
    pub fn set_sheet_locks(&mut self, sheet: u32, locks: SheetLocks) -> Result<()> {
        if locks.open.len() > MAX_RANGES || locks.ranges.len() > MAX_RANGES {
            bail!("a sheet takes at most {MAX_RANGES} locked ranges");
        }
        let tables = self.sheet_tables(Some(sheet))?;
        for a in locks.open.iter().chain(locks.ranges.iter().map(|r| &r.area)) {
            if a.rows == 0 || a.columns == 0 || a.row.saturating_add(a.rows) > MAX_ROWS || a.column.saturating_add(a.columns) > MAX_COLUMNS {
                bail!("the cells to lock are outside the sheet");
            }
            if let Some(t) = tables.iter().find(|t| a.column < t.column + t.shown_columns().len() as u32 && t.column < a.column + a.columns) {
                bail!("{} holds columns of the table {}: lock the whole sheet to lock a table", crate::xlsxparts::area_ref(a), t.table);
            }
        }
        if locks.ranges.iter().filter_map(|r| r.note.as_ref()).any(|n| n.chars().count() > 200) {
            bail!("the reason for a lock takes at most 200 characters");
        }
        // Whoever may undo a step is not always who may unlock.
        self.mutating(SheetLocks::KEY, None, |wb| {
            wb.put_thing(sheet, &locks)?;
            wb.block_step("locks are set and taken off in Locked cells");
            Ok(())
        })
    }

    /// Refuse a change of what is kept beside the cells of a locked sheet.
    pub(crate) fn expect_unlocked(&self, sheet: u32) -> Result<()> {
        if self.sheet_locks(sheet)?.sheet {
            bail!("{}: the sheet is locked; nothing was changed. {UNLOCK}", self.sheets().info(sheet)?.name);
        }
        Ok(())
    }

    /// Deleting the last sheet leaves no sheets at all, and no diffs to go by (see
    /// [`Self::check_locks`]): refused while any sheet that was there holds a lock.
    pub(crate) fn check_locks_of_all(&self) -> Result<()> {
        if self.sheets().list().is_empty() && any_locks(&self.conn)? {
            bail!("the sheet holds locked cells and cannot be deleted. {UNLOCK}");
        }
        Ok(())
    }

    /// Refuse what the sheet engine just did when a lock stands against it. The positions are
    /// those from before rows or columns moved, so this runs before the locks follow them.
    pub(crate) fn check_locks(&self, diffs: &ironcalc::base::StepDiffs, lines: &[StepLines]) -> Result<()> {
        if !any_locks(&self.conn)? {
            return Ok(());
        }
        let gone: Vec<u32> = { let s = self.sheets(); diffs.footprint().tabs.into_iter().filter(|id| s.index_of(*id).is_none()).collect() };
        self.refuse_held(&diffs.cells(), lines, &gone)
    }

    /// [`Self::check_locks`] for a step about to be undone or redone: the sheet engine keeps no
    /// diffs of a replay. Runs before anything of the step is put back, so the locks are still
    /// where the cells are now.
    pub(crate) fn check_locks_of_step(&self, chunks: &[ironcalc::base::StepDiffs], undo: bool) -> Result<()> {
        let mut order: Vec<&ironcalc::base::StepDiffs> = chunks.iter().collect();
        if undo {
            order.reverse();
        }
        for diffs in order {
            let mut lines = diffs.lines();
            if undo {
                lines.reverse();
                for l in &mut lines {
                    match l.change {
                        LineChange::Inserted => l.change = LineChange::Deleted,
                        LineChange::Deleted => l.change = LineChange::Inserted,
                        LineChange::Moved(by) => {
                            l.at += by;
                            l.change = LineChange::Moved(-by);
                        }
                    }
                }
            }
            // A sheet the step added or removed that is there now goes.
            let gone: Vec<u32> = { let s = self.sheets(); diffs.footprint().tabs.into_iter().filter(|id| s.index_of(*id).is_some()).collect() };
            self.refuse_held(&diffs.cells(), &lines, &gone)?;
        }
        Ok(())
    }

    /// Whether any sheet holds a lock.
    pub(crate) fn has_locks(&self) -> Result<bool> {
        any_locks(&self.conn)
    }

    /// Refuse a change of `cells` and `lines`, or the removal of the sheets `gone`, when a lock
    /// stands against it.
    fn refuse_held(&self, cells: &[(ironcalc::base::StepCell, bool)], lines: &[StepLines], gone: &[u32]) -> Result<()> {
        let name = |id: u32| {
            let s = self.sheets();
            s.index_of(id).and_then(|i| s.info(i).ok()).map(|i| i.name).unwrap_or_else(|| "the sheet".into())
        };
        let mut known: std::collections::HashMap<u32, Option<SheetLocks>> = Default::default();
        let mut of = |id: u32| -> Result<Option<SheetLocks>> {
            if let Some(l) = known.get(&id) { return Ok(l.clone()); }
            let l = stored(&self.conn, id)?.filter(SheetLocks::any);
            known.insert(id, l.clone());
            Ok(l)
        };
        for line in lines {
            if let Some(why) = of(line.sheet)?.and_then(|l| l.refuses_lines(line)) {
                bail!("{}: {why}; nothing was changed. {UNLOCK}", name(line.sheet));
            }
        }
        for id in gone {
            if of(*id)?.is_some() {
                bail!("the sheet holds locked cells and cannot be deleted. {UNLOCK}");
            }
        }
        // Moved lines carry cells along: only sheets whose lines stayed are checked by cell.
        let moved: std::collections::HashSet<u32> = lines.iter().map(|l| l.sheet).collect();
        let mut held: Option<(u32, SheetLocks)> = None;
        for (cell, _) in cells {
            if moved.contains(&cell.sheet) {
                continue;
            }
            if held.as_ref().map(|(id, _)| *id) != Some(cell.sheet) {
                held = Some((cell.sheet, of(cell.sheet)?.unwrap_or_default()));
            }
            let (row, column) = (cell.row as u32 - 1, cell.column as u32 - 1);
            if let Some(why) = held.as_ref().and_then(|(_, l)| l.refuses(row, column)) {
                bail!("{}!{}{}: {why}; nothing was changed. {UNLOCK}", name(cell.sheet), column_name(column), row + 1);
            }
        }
        Ok(())
    }

    /// Refuse a change to the records or columns of a Table that lies on a locked sheet.
    /// Fresh values from the Table's own source are let in.
    pub(crate) fn check_table_locks(&self, op: &str) -> Result<()> {
        if matches!(op, crate::recalc::OP | "refresh_source" | "refresh_materialized" | "refresh_functions") || !any_locks(&self.conn)? {
            return Ok(());
        }
        let mut tables = storage::changing_tables(&self.conn)?;
        tables.extend(self.step_tables());
        for t in tables {
            self.expect_table_unlocked(&t)?;
        }
        Ok(())
    }

    pub(crate) fn expect_table_unlocked(&self, table: &str) -> Result<()> {
        let Some(home) = self.sheet_table(table)? else { return Ok(()) };
        if self.sheet_locks(home.sheet)?.sheet {
            bail!("the table {table} lies on a locked sheet; nothing was changed. {UNLOCK}");
        }
        Ok(())
    }
}

fn any_locks(conn: &duckdb::Connection) -> Result<bool> {
    Ok(conn.query_row("SELECT count(*) FROM _rf_meta WHERE starts_with(key, 'sheet_locks:') AND (contains(value, '\"sheet\":true') OR contains(value, '\"ranges\"'))", [], |r| r.get::<_, i64>(0))? > 0)
}

impl Reader {
    /// The locks of every sheet that has some.
    pub fn sheet_locks(&self) -> Result<Vec<LockedSheet>> {
        if !any_locks(&self.conn)? {
            return Ok(vec![]);
        }
        let sheets = self.sheets().list();
        let mut out = Vec::new();
        for s in sheets {
            let locks: SheetLocks = self.thing(s.index)?;
            if locks.any() {
                out.push(LockedSheet { sheet: s.index, locks });
            }
        }
        Ok(out)
    }
}
