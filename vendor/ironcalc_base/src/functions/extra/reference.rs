//! What works on references rather than on their values: the cells two of them have in common,
//! and `SPARKLINE`, whose drawing the host makes.

use super::{fail, given, ExtraFunction};
use crate::{
    calc_result::{CalcResult, Range},
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    functions::Function,
    model::Model,
};

/// The most values one sparkline draws.
const MAX_POINTS: i64 = 500;

impl<'a> Model<'a> {
    /// `B2:D4 C1:C9`
    pub(super) fn cells_in_common(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        let mut common: Option<Range> = None;
        for arg in args {
            let next = match self.get_reference(arg, cell) {
                Ok(r) => r,
                Err(error) => return error,
            };
            let (top, bottom) = (next.left.row.min(next.right.row), next.left.row.max(next.right.row));
            let (first, last) =
                (next.left.column.min(next.right.column), next.left.column.max(next.right.column));
            let mut range = Range {
                left: CellReferenceIndex { sheet: next.left.sheet, row: top, column: first },
                right: CellReferenceIndex { sheet: next.left.sheet, row: bottom, column: last },
            };
            if let Some(c) = common {
                if c.left.sheet != range.left.sheet {
                    return fail(Error::NULL, cell, "The references are on different sheets");
                }
                range.left.row = range.left.row.max(c.left.row);
                range.left.column = range.left.column.max(c.left.column);
                range.right.row = range.right.row.min(c.right.row);
                range.right.column = range.right.column.min(c.right.column);
                if range.left.row > range.right.row || range.left.column > range.right.column {
                    return fail(
                        Error::NULL,
                        cell,
                        "The references have no cell in common. Write a comma between two arguments",
                    );
                }
            }
            common = Some(range);
        }
        match common {
            Some(r) => self.computed_range("Cells in common (a space)", r.left, r.right, cell),
            None => CalcResult::new_args_number_error(cell),
        }
    }

    /// `SPARKLINE(range, [options])` shows nothing itself: the host draws the numbers in the
    /// cell. Here only what it asks for is checked.
    pub(super) fn fn_sparkline(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(1..=2).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        if !self.is_whole_formula(ExtraFunction::Sparkline, cell) {
            return fail(Error::VALUE, cell, "SPARKLINE is drawn only when it is the whole formula of a cell");
        }
        let range = match self.get_reference(&args[0], cell) {
            Ok(r) => r,
            Err(error) => return error,
        };
        let rows = i64::from((range.right.row - range.left.row).abs()) + 1;
        let columns = i64::from((range.right.column - range.left.column).abs()) + 1;
        if rows != 1 && columns != 1 {
            return fail(Error::VALUE, cell, "SPARKLINE draws one row or one column of numbers");
        }
        if rows * columns > MAX_POINTS {
            return fail(Error::VALUE, cell, "SPARKLINE draws at most 500 values");
        }
        let options = match given(args, 1) {
            None => return CalcResult::String(String::new()),
            Some(Node::ArrayKind(rows)) => rows,
            Some(_) => {
                return fail(
                    Error::VALUE,
                    cell,
                    "Write the options in the formula, as in {\"charttype\",\"column\"}",
                )
            }
        };
        for option in options {
            let [ArrayNode::String(name), value] = option.as_slice() else {
                return fail(Error::VALUE, cell, "Each option is a name and a value");
            };
            // The colours are those of the sheet, so what a file says about them is left alone.
            // An option that would change the picture itself is refused, not dropped.
            if name.to_lowercase().ends_with("color") || name.eq_ignore_ascii_case("linewidth") {
                continue;
            }
            if !name.eq_ignore_ascii_case("charttype") {
                return fail(Error::VALUE, cell, "SPARKLINE takes the option \"charttype\" only; the scale fits the numbers");
            }
            let known = matches!(value, ArrayNode::String(s)
                if ["line", "column", "winloss"].iter().any(|k| s.eq_ignore_ascii_case(k)));
            if !known {
                return fail(Error::VALUE, cell, "The chart type is \"line\", \"column\" or \"winloss\"");
            }
        }
        CalcResult::String(String::new())
    }

    fn is_whole_formula(&self, function: ExtraFunction, cell: CellReferenceIndex) -> bool {
        let index = self
            .workbook
            .worksheet(cell.sheet)
            .ok()
            .and_then(|w| w.cell(cell.row, cell.column).and_then(|c| c.get_formula()));
        let formula = index.and_then(|f| self.parsed_formulas.get(cell.sheet as usize)?.get(f as usize));
        matches!(
            formula.map(|f| f.0.as_ref()),
            Some(Node::FunctionKind { kind: Function::Extra(kind), .. }) if *kind == function
        )
    }
}
