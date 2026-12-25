//! Ids of sheets that are never given twice (Alephgrid patch).
//!
//! A host keeps things by the id of a sheet: pivots, rules, comments, undo steps. Upstream gives a
//! new sheet the highest id there is plus one, so the sheet made after the last one was deleted got
//! the deleted one's id, and with it all that was kept there.

use std::collections::HashMap;

use crate::{Model, UserModel};

impl Model<'_> {
    /// The highest id a sheet has or had.
    pub fn sheet_ids_used(&self) -> u32 {
        let worksheets = self.workbook.worksheets.iter().map(|w| w.sheet_id);
        worksheets.max().unwrap_or(0).max(self.sheet_ids_used)
    }

    /// Take every id up to `used` as given: new sheets get higher ones.
    pub fn keep_sheet_ids(&mut self, used: u32) {
        self.sheet_ids_used = self.sheet_ids_used.max(used);
    }

    /// Give every sheet a new id, in order, from `used` + 1. For a workbook from elsewhere, whose
    /// own ids say nothing here.
    pub fn number_sheets_after(&mut self, used: u32) {
        let mut ids = HashMap::new();
        for (worksheet, id) in self.workbook.worksheets.iter_mut().zip(used.saturating_add(1)..) {
            ids.entry(worksheet.sheet_id).or_insert(id);
            worksheet.sheet_id = id;
        }
        // A name of a sheet that is not there stays one: no sheet has id 0.
        for name in &mut self.workbook.defined_names {
            name.sheet_id = name.sheet_id.map(|id| ids.get(&id).copied().unwrap_or(0));
        }
        // Parsed formulas and names go by the place of a sheet, which stays.
        self.sheet_ids_used = used;
    }
}

impl UserModel<'_> {
    /// See [`Model::sheet_ids_used`].
    pub fn sheet_ids_used(&self) -> u32 {
        self.model.sheet_ids_used()
    }

    /// See [`Model::keep_sheet_ids`].
    pub fn keep_sheet_ids(&mut self, used: u32) {
        self.model.keep_sheet_ids(used);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use crate::test::util::new_empty_model;

    #[test]
    fn the_id_of_a_deleted_sheet_is_not_given_again() {
        let mut model = new_empty_model();
        let id = |m: &crate::Model, i: usize| m.workbook.worksheets[i].sheet_id;
        model.new_sheet();
        assert_eq!((id(&model, 0), id(&model, 1)), (1, 2));
        model.delete_sheet(1).unwrap();
        model.new_sheet();
        assert_eq!(id(&model, 1), 3);
        model.keep_sheet_ids(9);
        model.new_sheet();
        assert_eq!((id(&model, 2), model.sheet_ids_used()), (10, 10));
    }

    #[test]
    fn numbering_takes_the_names_of_a_sheet_along() {
        let mut model = new_empty_model();
        model.new_sheet();
        model.new_defined_name("here", Some(1), "Sheet2!$A$1").unwrap();
        model.set_user_input(1, 1, 1, "7".to_string()).unwrap();
        model.set_user_input(1, 2, 1, "=here+1".to_string()).unwrap();
        model.number_sheets_after(40);
        model.evaluate();
        assert_eq!(model.workbook.get_worksheet_ids(), [41, 42]);
        assert_eq!(model.workbook.defined_names[0].sheet_id, Some(42));
        assert_eq!(model.get_formatted_cell_value(1, 2, 1).unwrap(), "8");
    }
}
