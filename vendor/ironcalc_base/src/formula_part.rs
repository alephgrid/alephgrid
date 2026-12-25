//! Alephgrid patch: the value of a part of a formula, for stepping through one.
//!
//! The part is evaluated in the place of a cell, and reads what the cells hold now: no cell is
//! evaluated and none is written. A host does this on a copy (`Model::copy_to_read`), so that the
//! workbook itself is only read.

use crate::calc_result::CalcResult;
use crate::expressions::parser::{ArrayNode, Node};
use crate::expressions::types::{CellReferenceIndex, CellReferenceRC};
use crate::model::Model;

/// What a part of a formula gives.
#[derive(Debug, Clone, PartialEq)]
pub enum PartValue {
    Number(f64),
    Text(String),
    Boolean(bool),
    /// The error, as cells show it.
    Error(String),
    Empty,
    /// Cells, both ends in them, from 1.
    Range {
        sheet: u32,
        row1: i32,
        column1: i32,
        row2: i32,
        column2: i32,
    },
    /// Rows, columns, and the first values, row by row.
    Array(usize, usize, Vec<PartValue>),
    Function,
}

/// Values listed of an array.
const LISTED: usize = 12;

impl<'a> Model<'a> {
    /// A copy to evaluate parts of formulas on.
    pub fn copy_to_read(&self) -> Result<Model<'static>, String> {
        let mut copy = Model::from_workbook(self.workbook.clone(), "en")?;
        copy.external = self.external.clone();
        copy.guarded_columns = self.guarded_columns.clone();
        copy.hidden_formulas = self.hidden_formulas.clone();
        copy.evaluation.stored_only = true;
        Ok(copy)
    }

    /// The value of `body` (English, without `=`) as a part of the formula of a cell. Only on a
    /// copy made by `copy_to_read`.
    pub fn evaluate_part(
        &mut self,
        body: &str,
        sheet: u32,
        row: i32,
        column: i32,
    ) -> Result<PartValue, String> {
        if !self.evaluation.stored_only {
            return Err("parts of formulas are evaluated on a copy".to_string());
        }
        let context = CellReferenceRC {
            sheet: self.workbook.worksheet(sheet)?.get_name(),
            row,
            column,
        };
        let node = self.parse_internal_formula(body, &context);
        if let Node::ParseErrorKind { message, .. } = node {
            return Err(message);
        }
        let cell = CellReferenceIndex { sheet, row, column };
        let value = self.evaluate_node_in_context(&node, cell);
        if let Some(reason) = self.evaluation.stopped.clone() {
            return Err(reason);
        }
        Ok(match value {
            CalcResult::Number(n) => PartValue::Number(n),
            CalcResult::String(s) => PartValue::Text(s),
            CalcResult::Boolean(b) => PartValue::Boolean(b),
            CalcResult::Error { error, .. } => PartValue::Error(error.to_string()),
            CalcResult::EmptyCell | CalcResult::EmptyArg => PartValue::Empty,
            CalcResult::Range { left, right } => PartValue::Range {
                sheet: left.sheet,
                row1: left.row.min(right.row),
                column1: left.column.min(right.column),
                row2: left.row.max(right.row),
                column2: left.column.max(right.column),
            },
            CalcResult::Array(rows) => PartValue::Array(
                rows.len(),
                rows.first().map_or(0, Vec::len),
                rows.iter()
                    .flatten()
                    .take(LISTED)
                    .map(|v| match v {
                        ArrayNode::Boolean(b) => PartValue::Boolean(*b),
                        ArrayNode::Number(n) => PartValue::Number(*n),
                        ArrayNode::String(s) => PartValue::Text(s.clone()),
                        ArrayNode::Error(e) => PartValue::Error(e.to_string()),
                        ArrayNode::Empty => PartValue::Empty,
                    })
                    .collect(),
            ),
            CalcResult::Lambda(_) => PartValue::Function,
        })
    }
}
