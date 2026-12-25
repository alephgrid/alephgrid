//! Alephgrid patch: a formula as a rule for cells, for what cells may hold.
//!
//! The formula is written for one cell and read from each of the others as a copied formula
//! would be. Like a part of a formula (`formula_part`), it runs on a copy that only reads.

use crate::calc_result::CalcResult;
use crate::expressions::parser::stringify::{to_string_displaced, DisplaceData};
use crate::expressions::parser::{ArrayNode, Node, Parser};
use crate::expressions::types::{CellReferenceIndex, CellReferenceRC};
use crate::language::get_default_language;
use crate::locale::get_default_locale;
use crate::model::Model;
use crate::user_model::{LineChange, StepLines};

impl<'a> Model<'a> {
    /// Whether `body` (English, without `=`), written for the cell `from`, holds for each of
    /// `cells` (rows and columns from 1). An error or a text does not hold. Only on a copy made
    /// by `copy_to_read`.
    pub fn evaluate_rule(
        &mut self,
        body: &str,
        sheet: u32,
        from: (i32, i32),
        cells: &[(i32, i32)],
    ) -> Result<Vec<bool>, String> {
        if !self.evaluation.stored_only {
            return Err("rules are evaluated on a copy".to_string());
        }
        let context = CellReferenceRC {
            sheet: self.workbook.worksheet(sheet)?.get_name(),
            row: from.0,
            column: from.1,
        };
        let node = self.parse_internal_formula(body, &context);
        if let Node::ParseErrorKind { message, .. } = node {
            return Err(message);
        }
        let mut out = Vec::with_capacity(cells.len());
        for &(row, column) in cells {
            let cell = CellReferenceIndex { sheet, row, column };
            let mut value = self.evaluate_node_in_context(&node, cell);
            if let CalcResult::Range { left, right } = &value {
                if left == right {
                    value = self.evaluate_cell(*left);
                }
            }
            if let Some(reason) = self.evaluation.stopped.clone() {
                return Err(reason);
            }
            out.push(match value {
                CalcResult::Number(n) => n != 0.0,
                CalcResult::Boolean(b) => b,
                CalcResult::Array(rows) => match rows.first().and_then(|r| r.first()) {
                    Some(ArrayNode::Boolean(b)) => *b,
                    Some(ArrayNode::Number(n)) => *n != 0.0,
                    _ => false,
                },
                _ => false,
            });
        }
        Ok(out)
    }

    /// Why a rule's formula cannot be read, if it cannot.
    pub fn check_rule(&self, body: &str, sheet: u32) -> Result<(), String> {
        let sheet = self.workbook.worksheet(sheet)?.get_name();
        let at = CellReferenceRC { sheet, row: 1, column: 1 };
        match self.rule_parser().parse(body, &at) {
            Node::ParseErrorKind { message, .. } => Err(message),
            _ => Ok(()),
        }
    }

    fn rule_parser(&self) -> Parser<'static> {
        Parser::new(
            self.workbook.worksheets.iter().map(|s| s.get_name()).collect(),
            self.workbook.get_defined_names_with_scope(),
            self.workbook.tables.clone(),
            get_default_locale(),
            get_default_language(),
        )
    }

    /// A rule's formula after whole rows or columns of the sheet at `changed` were inserted,
    /// deleted or moved. It was written for the cell `from`; the text returned is for the cell
    /// that `kept`, one that is still there, has become. `None` when it cannot be read.
    pub fn rule_after(
        &self,
        body: &str,
        sheet: u32,
        from: (i32, i32),
        kept: (i32, i32),
        line: &StepLines,
        changed: u32,
    ) -> Option<String> {
        let name = self.workbook.worksheet(sheet).ok()?.get_name();
        let at = |(row, column): (i32, i32)| CellReferenceRC { sheet: name.clone(), row, column };
        let (locale, language) = (get_default_locale(), get_default_language());
        let mut parser = self.rule_parser();
        let mut text = body.to_string();
        let mut written_for = from;
        let mut one = |data: DisplaceData, kept: (i32, i32), now: (i32, i32)| -> Option<()> {
            let node = parser.parse(&text, &at(written_for));
            if let Node::ParseErrorKind { .. } = node {
                return None;
            }
            text = to_string_displaced(&node, &at(kept), &data, locale, language);
            written_for = now;
            Some(())
        };
        let on_sheet = sheet == changed;
        let place = |cell: (i32, i32)| if line.rows { cell.0 } else { cell.1 };
        let put = |cell: (i32, i32), at: i32| if line.rows { (at, cell.1) } else { (cell.0, at) };
        let by = |at: i32, delta: i32| {
            if line.rows {
                DisplaceData::Row { sheet: changed, row: at, delta }
            } else {
                DisplaceData::Column { sheet: changed, column: at, delta }
            }
        };
        match line.change {
            LineChange::Inserted => {
                let now = if on_sheet && place(kept) >= line.at { put(kept, place(kept) + line.count) } else { kept };
                one(by(line.at, line.count), kept, now)?;
            }
            LineChange::Deleted => {
                let now = if on_sheet && place(kept) >= line.at { put(kept, place(kept) - line.count) } else { kept };
                one(by(line.at, -line.count), kept, now)?;
            }
            LineChange::Moved(delta) => {
                // One line at a time, the one that goes first in front.
                let mut cell = kept;
                for i in 0..line.count {
                    let from = if delta > 0 { line.at + line.count - 1 - i } else { line.at + i };
                    let p = place(cell);
                    let to = if !on_sheet {
                        p
                    } else if p == from {
                        p + delta
                    } else if delta > 0 && p > from && p <= from + delta {
                        p - 1
                    } else if delta < 0 && p < from && p >= from + delta {
                        p + 1
                    } else {
                        p
                    };
                    let data = if line.rows {
                        DisplaceData::RowMove { sheet: changed, row: from, delta }
                    } else {
                        DisplaceData::ColumnMove { sheet: changed, column: from, delta }
                    };
                    let now = put(cell, to);
                    one(data, cell, now)?;
                    cell = now;
                }
            }
        }
        Some(text)
    }
}

/// The part of a day that a text such as `9:30` or `2:15 PM` names.
pub fn typed_time(text: &str) -> Option<f64> {
    crate::functions::date_and_time::parse_time_of_day(text)
}
