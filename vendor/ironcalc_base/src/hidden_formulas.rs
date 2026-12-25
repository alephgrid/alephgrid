//! Alephgrid patch: cells whose formulas nobody reads through another formula.
//!
//! The engine has no protection of its own. The host names the cells, by the stable id of their
//! sheet, and `FORMULATEXT` answers `#N/A` for them. The places do not follow inserted rows or
//! columns: the host sets them again when its own have moved, and evaluates.

use crate::model::Model;

/// Cells of one sheet, both ends in them, from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenFormulas {
    pub sheet_id: u32,
    pub first: (i32, i32),
    pub last: (i32, i32),
}

impl<'a> Model<'a> {
    /// Sets the cells whose formulas are hidden, in place of those set before. The caller
    /// evaluates again.
    pub fn set_hidden_formulas(&mut self, cells: Vec<HiddenFormulas>) {
        self.hidden_formulas = cells;
    }

    pub(crate) fn is_formula_hidden(&self, sheet: u32, row: i32, column: i32) -> bool {
        if self.hidden_formulas.is_empty() {
            return false;
        }
        let Ok(worksheet) = self.workbook.worksheet(sheet) else {
            return true;
        };
        self.hidden_formulas.iter().any(|h| {
            h.sheet_id == worksheet.sheet_id
                && (h.first.0..=h.last.0).contains(&row)
                && (h.first.1..=h.last.1).contains(&column)
        })
    }
}
