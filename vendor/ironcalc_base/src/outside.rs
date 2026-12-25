//! Alephgrid patch: formulas that read other workbooks, `[1]Sheet1!A1`.
//!
//! The engine reads no other file, so it cannot work them out: it would put an error where the
//! file has the last value. A host that imports a workbook takes them out first.

use crate::types::{Cell, FormulaValue, SpillValue, Workbook};

/// A formula that was turned into the value its cell held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenFormula {
    /// The sheet, by index.
    pub sheet: u32,
    /// Row, from 1.
    pub row: i32,
    /// Column, from 1.
    pub column: i32,
    /// Without its `=`, as the workbook held it.
    pub formula: String,
    /// The first cell, row and column, that shares the formula: not this one when it was
    /// filled from there.
    pub first: (i32, i32),
}

impl Workbook {
    /// Turns every formula that `pick` chooses into the value its cell holds, with the cells
    /// an array fills. For a workbook no model was made of yet.
    pub fn formulas_to_values(&mut self, pick: impl Fn(&str) -> bool) -> Vec<TakenFormula> {
        let mut out = Vec::new();
        for (sheet, worksheet) in self.worksheets.iter_mut().enumerate() {
            let picked: Vec<bool> = worksheet.shared_formulas.iter().map(|f| pick(f)).collect();
            if !picked.contains(&true) {
                continue;
            }
            let chosen = |f: &i32| picked.get(*f as usize).copied().unwrap_or(false);
            let mut first = std::collections::HashMap::new();
            let mut anchors = std::collections::HashSet::new();
            for (row, column, cell) in worksheet.sheet_data.cells() {
                let f = match &*cell {
                    Cell::CellFormula { f, .. } => f,
                    Cell::ArrayFormula { f, .. } => f,
                    _ => continue,
                };
                if chosen(f) {
                    anchors.insert((row, column));
                    out.push(TakenFormula {
                        sheet: sheet as u32,
                        row,
                        column,
                        formula: worksheet.shared_formulas[*f as usize].clone(),
                        first: *first.entry(*f).or_insert((row, column)),
                    });
                }
            }
            let mut written = Vec::new();
            for (row, column, cell) in worksheet.sheet_data.cells() {
                let (s, value) = match &*cell {
                    Cell::CellFormula { s, v, .. } | Cell::ArrayFormula { s, v, .. }
                        if anchors.contains(&(row, column)) =>
                    {
                        let value = match v {
                            FormulaValue::Unevaluated => SpillValue::Number(0.0),
                            FormulaValue::Boolean(b) => SpillValue::Boolean(*b),
                            FormulaValue::Number(n) => SpillValue::Number(*n),
                            FormulaValue::Text(t) => SpillValue::Text(t.clone()),
                            FormulaValue::Error { ei, .. } => SpillValue::Error(ei.clone()),
                        };
                        (*s, value)
                    }
                    Cell::SpillCell { s, v, a } if anchors.contains(a) => (*s, v.clone()),
                    _ => continue,
                };
                let cell = match value {
                    SpillValue::Boolean(v) => Cell::BooleanCell { v, s },
                    SpillValue::Number(v) => Cell::NumberCell { v, s },
                    SpillValue::Error(ei) => Cell::ErrorCell { ei, s },
                    SpillValue::Text(text) => {
                        let si = match self.shared_strings.iter().position(|t| *t == text) {
                            Some(si) => si,
                            None => {
                                self.shared_strings.push(text);
                                self.shared_strings.len() - 1
                            }
                        };
                        Cell::SharedString { si: si as i32, s }
                    }
                };
                written.push((row, column, cell));
            }
            for (row, column, cell) in written {
                // The place exists: a cell was read from it.
                let _ = worksheet.update_cell(row, column, cell);
            }
        }
        out
    }
}
