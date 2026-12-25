//! Pivots kept by the host (Alephgrid patch set 6).
//!
//! The engine does not know pivots: the host works them out and writes their result in cells.
//! `GETPIVOTDATA` asks the host which cell of a pivot holds a value, and reads that cell.

use std::sync::Arc;

use crate::{
    calc_result::CalcResult,
    expressions::{parser::Node, token::Error, types::CellReferenceIndex},
    model::Model,
};

/// An item as a formula names it.
#[derive(Debug, Clone, PartialEq)]
pub enum PivotItem {
    Number(f64),
    Text(String),
    Boolean(bool),
    Empty,
}

pub trait PivotLookup: Send + Sync {
    /// The cell (row and column from 1) that holds `value` for these items of fields, in the
    /// pivot that covers cell (`row`, `column`) of the sheet with this stable id. `None` when
    /// there is no pivot there, or it does not show such a value.
    fn find(&self, sheet_id: u32, row: i32, column: i32, value: &str, items: &[(String, PivotItem)]) -> Option<(i32, i32)>;
}

pub type PivotHook = Arc<dyn PivotLookup>;

impl<'a> Model<'a> {
    /// Register (or remove) the host's pivots. The caller evaluates again.
    pub fn set_pivots(&mut self, hook: Option<PivotHook>) {
        self.pivots = hook;
    }

    /// `GETPIVOTDATA(data_field, pivot_table, [field1, item1], …)`
    pub(super) fn fn_getpivotdata(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() < 2 || args.len() % 2 != 0 {
            return CalcResult::new_args_number_error(cell);
        }
        let value = match self.get_string(&args[0], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let place = match self.get_reference(&args[1], cell) {
            Ok(r) => r.left,
            Err(e) => return e,
        };
        let mut items = Vec::with_capacity(args.len() / 2 - 1);
        for pair in args[2..].chunks_exact(2) {
            let field = match self.get_string(&pair[0], cell) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let item = match self.evaluate_node_in_context(&pair[1], cell) {
                CalcResult::Number(n) => PivotItem::Number(n),
                CalcResult::String(s) => PivotItem::Text(s),
                CalcResult::Boolean(b) => PivotItem::Boolean(b),
                CalcResult::EmptyCell | CalcResult::EmptyArg => PivotItem::Empty,
                error @ CalcResult::Error { .. } => return error,
                _ => return super::fail(Error::VALUE, cell, "An item is one value"),
            };
            items.push((field, item));
        }
        let id = self.workbook.worksheet(place.sheet).map(|w| w.sheet_id).unwrap_or(0);
        let found = self.pivots.clone().and_then(|p| p.find(id, place.row, place.column, &value, &items));
        match found {
            Some((row, column)) => match self.evaluate_cell(CellReferenceIndex { sheet: place.sheet, row, column }) {
                CalcResult::EmptyCell => CalcResult::Number(0.0),
                shown => shown,
            },
            None => super::fail(Error::REF, cell, "There is no pivot table at that cell, or it does not show this value"),
        }
    }
}
