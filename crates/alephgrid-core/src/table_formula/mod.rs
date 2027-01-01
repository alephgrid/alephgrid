//! Spreadsheet-syntax formulas over DuckDB tables (phase F.05). See docs/TABLE_FORMULAS.md.

mod arrays;
mod compile;
mod parse;

pub use arrays::{array_plan, ArrayPlan};
pub(crate) use compile::{lost_reference, parsed, Remember};
pub use compile::{column_type, compile, compile_full, compile_with_errors, qualify_cells, referenced_columns, references, rename_column, rename_table, rename_table_column, rewrite_cells, rewrite_ranges, shift_cells, unqualify_cells, valid_table_name, CellValue, Compiled, Reference, Relation, Relations, Stage, Ty};
pub(crate) use compile::{compile_ast, escape_column, splice, constant_match, exact_match};
pub(crate) use parse::{BinaryOp, UnaryOp, THIS_ROW, TOTALS};
pub use parse::{column_letters, parse, parse_cell, RangeForm, RangeRef, MAX_TABLE_ROW, sheet_name_text, CellRef, ErrorCode, Expr, ExprKind, FormulaError, Span};

#[cfg(test)]
mod tests;
