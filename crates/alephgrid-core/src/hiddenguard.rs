//! Hidden sheets are not calculated yet (#393). So a sheet is not hidden when that would stop a formula
//! over a Table or damage it, and one that an earlier version damaged is not shown: showing it would
//! write over what a repair needs. Nothing here changes anything: a refusal takes the change back.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Result};

use crate::datatables::SheetDataTables;
use crate::formula_route::{tracked, tracker, Places};
use crate::sheetfollow::stored;
use crate::sheetpivots::SheetPivots;
use crate::sheets::Sheets;
use crate::storage;
use crate::table_formula::{qualify_cells, references, CellRef, Reference};
use crate::workbook::Workbook;

/// Whether a formula reads cells of `sheet` by their address.
fn names(formula: &str, sheet: &str) -> bool {
    references(formula).is_ok_and(|refs| {
        refs.iter().any(|r| match r {
            Reference::Cell { cell, .. } => cell.sheet.to_lowercase() == sheet.to_lowercase(),
            Reference::Range { range, .. } => range.sheet.to_lowercase() == sheet.to_lowercase(),
            _ => false,
        })
    })
}

/// Whether a formula has lost a cell. The same letters in a text or in the name of a sheet are none.
fn lost_reference(formula: &str) -> bool {
    let mut quote = None;
    formula.char_indices().any(|(at, c)| {
        match quote {
            // A doubled quote closes and opens again.
            Some(q) if q == c => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            _ => {}
        }
        quote.is_none() && formula[at..].starts_with("#REF!")
    })
}

impl Workbook {
    /// Refuse a change that hid or showed a sheet that has to stay as it is. `before` are the sheets by
    /// id, with whether each was hidden. Goes by what is stored, before anything follows the change.
    pub(crate) fn check_hidden_sheets(&self, before: &[(u32, bool)]) -> Result<()> {
        let now = self.sheets().hidden_by_id();
        // The step being undone or redone, in words.
        let step = match self.is_flipping() {
            Some(step) => Some(if self.conn.query_row("SELECT done FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0))? {
                ("undone", "The steps before it cannot be undone either")
            } else {
                ("redone", "The steps after it cannot be redone either")
            }),
            None => None,
        };
        for (index, (id, hidden)) in now.iter().enumerate() {
            if !before.iter().any(|(was, state)| was == id && state != hidden) {
                continue;
            }
            let index = index as u32;
            let name = self.sheets().every_sheet().into_iter().nth(index as usize).map(|(_, name)| name).unwrap_or_default();
            if !hidden {
                if self.is_damaged(index)? {
let why = "formulas that an earlier version may have damaged when the sheet was hidden. The next version checks them and puts right what it can. Until then the sheet stays hidden and its numbers are not updated";
                    if let Some((done, beside)) = &step {
                        bail!("this step cannot be {done} in this version because it would show the sheet {name:?}, which holds {why}. {beside}");
                    }
                    bail!("the sheet {name:?} cannot be shown in this version: it holds {why}");
                }
            } else if let Some(why) = self.needs_to_be_shown(index, *id, &name)? {
                if let Some((done, beside)) = &step {
                    bail!("this step cannot be {done} in this version because it would hide a sheet that holds formulas over Tables, or cells that they read: on {name:?}, {why}. {beside}. The next version will be able to do this");
                }
                bail!("the sheet {name:?} cannot be hidden in this version: {why}. A formula over a Table does not follow the Table while a sheet it needs is hidden. The next version will be able to hide such a sheet");
            }
        }
        Ok(())
    }

    /// What on the sheet, or elsewhere, depends on a Table and would stop or be damaged.
    fn needs_to_be_shown(&self, index: u32, id: u32, name: &str) -> Result<Option<String>> {
        if let Some((cell, _)) = self.sheets().slots_on(index).first() {
            return Ok(Some(format!("its cell {} has a formula over a Table", cell.text((false, false)).rsplit('!').next().unwrap_or_default())));
        }
        if stored::<SheetPivots>(&self.conn, id)?.unwrap_or_default().over_table() {
            return Ok(Some("it has a pivot table over a Table".into()));
        }
        let formulas: BTreeMap<u32, String> = storage::table_cells(&self.conn)?.into_iter().map(|c| (c.slot, c.formula)).collect();
        let sheets = self.sheets().hidden_by_id().len() as u32;
        for other in (0..sheets).filter(|i| *i != index) {
            for (cell, slot) in self.sheets().slots_on(other) {
                if formulas.get(&slot).is_some_and(|f| names(f, name)) {
                    return Ok(Some(format!("the formula over a Table in {} reads its cells", cell.text((false, false)))));
                }
            }
        }
        for (table, column, formula) in self.all_sheet_formulas()? {
            if names(&formula, name) {
                return Ok(Some(format!("the column {column:?} of the Table {table:?} reads its cells")));
            }
        }
        let cells: Vec<CellRef> = stored::<SheetDataTables>(&self.conn, id)?.unwrap_or_default().formula_cells().into_iter().map(|(row, column)| CellRef { sheet: name.to_string(), row: row + 1, column: column + 1 }).collect();
        // One with too much behind it to tell counts as well.
        if !formulas.is_empty() && !cells.is_empty() && self.sheets().slots_feeding_any(&cells, &[]).map_or(true, |slots| !slots.is_empty()) {
            return Ok(Some("it has a data table that depends on a formula over a Table".into()));
        }
        Ok(None)
    }

    /// Whether showing the sheet could write over what a repair needs. It has no results while it is hidden,
    /// and nothing tells whether the single cells that its formulas over Tables read were followed: an
    /// anchor belongs to a cell, not to the formula, and another formula can have made it. So one that reads
    /// a cell is enough, also when it is whole. Ranges are followed for each formula by itself.
    fn is_damaged(&self, index: u32) -> Result<bool> {
        let slots: BTreeSet<u32> = self.sheets().slots_on(index).into_iter().map(|(_, slot)| slot).collect();
        if slots.is_empty() {
            return Ok(false);
        }
        let trackers = self.sheets().trackers(&slots.iter().copied().collect::<Vec<_>>());
        Ok(storage::table_cells(&self.conn)?.iter().filter(|c| slots.contains(&c.slot)).any(|c| {
            let ranges = tracker(&c.formula).is_some() && trackers.get(&c.slot).and_then(|t| tracked(&c.formula, t)).is_none();
            lost_reference(&c.formula) || ranges || references(&c.formula).map_or(true, |refs| refs.iter().any(|r| matches!(r, Reference::Cell { .. })))
        }))
    }

    /// Notes for sheets of an imported file that are hidden and have formulas over Tables. `known` are the
    /// hidden sheets there were before.
    pub(crate) fn hidden_totals(&self, known: &[String]) -> Result<Vec<String>> {
        let places = Places::load(&self.db())?;
        let tables: BTreeSet<String> = places.tables.iter().map(|t| t.table.to_lowercase()).collect();
        let homes: BTreeSet<String> = places.areas().into_iter().map(|(sheet, ..)| sheet.to_lowercase()).collect();
        let over_table = |f: &str, sheet: &str| {
            // A formula only the sheet engine can read is no formula over a Table.
            let Ok((f, _)) = qualify_cells(f, sheet) else { return false };
            references(&f).is_ok_and(|refs| {
                refs.iter().any(|r| match r {
                    Reference::Cell { cell, .. } => homes.contains(&cell.sheet.to_lowercase()) || tables.contains(&cell.sheet.to_lowercase()),
                    Reference::Range { range, .. } => homes.contains(&range.sheet.to_lowercase()) || tables.contains(&range.sheet.to_lowercase()),
                    Reference::Own { .. } => false,
                    _ => true,
                })
            })
        };
        let hidden: Vec<String> = self.sheets().hidden_sheets().into_iter().filter(|n| !known.contains(n)).collect();
        let sheets = self.sheets();
        Ok(hidden.into_iter().filter(|n| sheets.formulas_of(n).iter().any(|f| crate::sheets::slot_of(f).is_some() || over_table(f, n))).map(|n| {
            format!("the sheet {n:?} is hidden and has formulas over Tables: they keep the values of the file and do not follow the Tables while the sheet is hidden. Show the sheet to have them follow")
        }).collect())
    }
}

impl Sheets {
    /// Every sheet by index: its id, and whether it is hidden.
    pub(crate) fn hidden_by_id(&self) -> Vec<(u32, bool)> {
        self.model().ok().map(|m| m.get_model().workbook.worksheets.iter().map(|w| (w.sheet_id, w.state != ironcalc::base::types::SheetState::Visible)).collect()).unwrap_or_default()
    }

    /// The formulas on the sheet called `name`, hidden or not.
    fn formulas_of(&self, name: &str) -> Vec<String> {
        use ironcalc::base::types::Cell;
        let Some(m) = self.model().ok() else { return Vec::new() };
        let Some(index) = self.every_sheet().iter().position(|(_, n)| n == name) else { return Vec::new() };
        let Ok(ws) = m.get_model().workbook.worksheet(index as u32) else { return Vec::new() };
        ws.sheet_data.cells().filter(|(_, _, c)| matches!(**c, Cell::CellFormula { .. } | Cell::ArrayFormula { .. })).filter_map(|(row, column, _)| m.get_cell_content(index as u32, row, column).ok()).collect()
    }

    /// The cells of a sheet, hidden or not, that show the result of a formula over a Table, with its slot.
    pub(crate) fn slots_on(&self, index: u32) -> Vec<(CellRef, u32)> {
        use ironcalc::base::types::Cell;
        let Some(m) = self.model().ok() else { return Vec::new() };
        let Ok(ws) = m.get_model().workbook.worksheet(index) else { return Vec::new() };
        if ws.name == crate::sheets::LINK_SHEET || ws.name.starts_with(crate::sheets::links::SPILL_PREFIX) {
            return Vec::new();
        }
        ws.sheet_data
            .cells()
            .filter(|(_, _, c)| matches!(**c, Cell::CellFormula { .. } | Cell::ArrayFormula { .. }))
            .filter_map(|(row, column, _)| {
                let slot = crate::sheets::slot_of(&m.get_cell_content(index, row, column).ok()?)?;
                Some((CellRef { sheet: ws.name.clone(), row: row as u32, column: column as u32 }, slot))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{cell_text, sheet_input, TempWb};
    use crate::{CellArea, CellSpot, DataTable};

    const REPORT: u32 = 1;
    const CALC: u32 = 2;

    /// `sales` is a Table with ten records; `Calc!A1` holds 2, and `Calc!B1` twice that.
    fn book() -> TempWb {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("sales", "SELECT i AS amount FROM range(1, 11) t(i)").unwrap();
        t.wb.with_sheets(|s| s.create("Report").and_then(|_| s.create("Calc"))).unwrap();
        t.wb.set_sheet_cells(CALC, &[sheet_input(0, 0, "2"), sheet_input(0, 1, "=A1*2")]).unwrap();
        t
    }

    #[test]
    fn a_sheet_that_a_column_of_a_table_reads_is_not_hidden() {
        let mut t = book();
        t.wb.add_formula_column_as("sales", "twice", "=[@amount]*Calc!A1", crate::FormulaLanguage::Sheet).unwrap();
        let why = format!("{:#}", t.wb.with_sheets(|s| s.hide_sheet(CALC)).unwrap_err());
        assert!(why.contains("the column \"twice\" of the Table \"sales\" reads its cells") && why.contains("next version"), "{why}");
        t.wb.with_sheets(|s| s.hide_sheet(REPORT)).unwrap();
    }

    #[test]
    fn a_sheet_with_a_range_that_a_formula_over_a_table_reads_is_not_hidden() {
        let mut t = book();
        t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=SUM(sales[amount])+SUM(Calc!A1:B1)")]).unwrap();
        let why = format!("{:#}", t.wb.with_sheets(|s| s.hide_sheet(CALC)).unwrap_err());
        assert!(why.contains("the formula over a Table in Report!A1 reads its cells"), "{why}");
        // Once the formula is gone, nothing is in the way.
        t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "")]).unwrap();
        t.wb.with_sheets(|s| s.hide_sheet(CALC)).unwrap();
    }

    #[test]
    fn a_sheet_with_a_data_table_of_its_own_cells_is_hidden() {
        let mut t = book();
        t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=SUM(sales[amount])")]).unwrap();
        t.wb.set_sheet_cells(CALC, &[sheet_input(2, 1, "=A1*3"), sheet_input(3, 0, "10")]).unwrap();
        let area = CellArea { row: 2, column: 0, rows: 2, columns: 2 };
        t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
        t.wb.with_sheets(|s| s.hide_sheet(CALC)).unwrap();
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        assert_eq!(cell_text(&t.wb, CALC, 3, 1).as_deref(), Some("30"));
    }

    /// Somebody else typed the formula, so the redo is still there.
    #[test]
    fn a_refused_redo_says_so() {
        let mut t = book();
        let set = |wb: &mut crate::Workbook, sheet, cell| wb.set_sheet_cells(sheet, &[cell]).unwrap();
        t.wb.acting_as("ann", |wb| wb.with_sheets(|s| s.hide_sheet(CALC))).unwrap();
        t.wb.acting_as("ann", |wb| wb.undo_sheet_step(false)).unwrap();
        t.wb.acting_as("bob", |wb| { set(wb, REPORT, sheet_input(0, 0, "=SUM(sales[amount])*Calc!A1")); Ok(()) }).unwrap();
        let why = format!("{:#}", t.wb.acting_as("ann", |wb| wb.undo_sheet_step(true)).unwrap_err());
        assert!(why.contains("cannot be redone in this version") && !why.contains("undone"), "{why}");
        assert!(t.wb.sheets().hidden_sheets().is_empty());
    }

    #[test]
    fn only_a_reference_that_is_lost_counts_as_one() {
        for (formula, lost) in [
            ("SUM(s[a])*#REF!", true),
            ("COUNTIFS(s[a],\"#REF!\")", false),
            ("COUNTIFS(s[a],\"a\"\"#REF!\")&\"\"", false),
            ("COUNTIFS(s[a],\"x\")*#REF!", true),
            ("SUM('it''s #REF!'!A1:A3)", false),
        ] {
            assert_eq!(super::lost_reference(formula), lost, "{formula}");
        }
    }
}
