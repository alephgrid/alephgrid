use super::{stringify::to_localized_string, Node};
use crate::{
    expressions::types::{Area, CellReferenceRC},
    language::Language,
    locale::Locale,
};

pub(crate) fn ref_is_in_area(sheet: u32, row: i32, column: i32, area: &Area) -> bool {
    if area.sheet != sheet {
        return false;
    }
    if row < area.row || row > area.row + area.height - 1 {
        return false;
    }
    if column < area.column || column > area.column + area.width - 1 {
        return false;
    }
    true
}

pub(crate) struct MoveContext<'a> {
    pub source_sheet_name: &'a str,
    pub row: i32,
    pub column: i32,
    pub area: &'a Area,
    pub target_sheet_name: &'a str,
    pub row_delta: i32,
    pub column_delta: i32,
    /// Alephgrid patch: when the cut area lands on another sheet, its name. References into
    /// the area then follow it there (qualified unless the formula lives on that sheet).
    pub moved_to: Option<&'a str>,
}

/// Alephgrid patch: the sheet name a reference into an area cut to another sheet gets
/// (`None`: unqualified, the formula lives there); `None` for a same-sheet move.
fn moved_sheet_name(move_context: &MoveContext) -> Option<Option<String>> {
    move_context
        .moved_to
        .map(|to| (to != move_context.target_sheet_name).then(|| to.to_string()))
}

/// This implements Excel's cut && paste
/// We are moving a formula in (row, column) to (row+row_delta, column + column_delta).
/// All references that do not point to a cell in area will be left untouched.
/// All references that point to a cell in area will be displaced
///
/// Alephgrid patch: `None` when no reference changes, and the formula must be left as it is. The
/// references are changed in the tree and the text comes from the one printer, in `stringify`.
pub(crate) fn move_formula(
    node: &Node,
    move_context: &MoveContext,
    locale: &Locale,
    language: &Language,
) -> Option<String> {
    let mut moved = node.clone();
    if !move_references(&mut moved, move_context) {
        return None;
    }
    let context = CellReferenceRC {
        sheet: move_context.source_sheet_name.to_string(),
        column: move_context.column,
        row: move_context.row,
    };
    Some(to_localized_string(&moved, &context, locale, language))
}

/// The sheet name a reference gets, if it gets another one.
fn new_sheet_name(
    sheet_name: &Option<String>,
    is_moved: bool,
    move_context: &MoveContext,
) -> Option<Option<String>> {
    let new = if is_moved {
        moved_sheet_name(move_context)?
    } else if sheet_name.is_none()
        && move_context.target_sheet_name != move_context.source_sheet_name
    {
        Some(move_context.source_sheet_name.to_string())
    } else {
        return None;
    };
    (new != *sheet_name).then_some(new)
}

/// Changes the references of a formula for a cut, and says whether any changed.
fn move_references(node: &mut Node, move_context: &MoveContext) -> bool {
    let (row_delta, column_delta) = (move_context.row_delta, move_context.column_delta);
    let in_area = |sheet: u32, absolute_row: bool, absolute_column: bool, row: i32, column: i32| {
        let row = if absolute_row {
            row
        } else {
            row + move_context.row
        };
        let column = if absolute_column {
            column
        } else {
            column + move_context.column
        };
        ref_is_in_area(sheet, row, column, move_context.area)
    };
    match node {
        Node::ReferenceKind {
            sheet_name,
            sheet_index,
            absolute_row,
            absolute_column,
            row,
            column,
        } => {
            let is_moved = in_area(*sheet_index, *absolute_row, *absolute_column, *row, *column);
            let new_name = new_sheet_name(sheet_name, is_moved, move_context);
            let changed = new_name.is_some() || is_moved && (row_delta != 0 || column_delta != 0);
            if let Some(name) = new_name {
                *sheet_name = name;
            }
            if is_moved {
                *row += row_delta;
                *column += column_delta;
            }
            changed
        }
        Node::RangeKind {
            sheet_name,
            sheet_index,
            absolute_row1,
            absolute_column1,
            row1,
            column1,
            absolute_row2,
            absolute_column2,
            row2,
            column2,
        } => {
            // Only a range that is wholly inside the area moves
            let is_moved = in_area(
                *sheet_index,
                *absolute_row1,
                *absolute_column1,
                *row1,
                *column1,
            ) && in_area(
                *sheet_index,
                *absolute_row2,
                *absolute_column2,
                *row2,
                *column2,
            );
            let new_name = new_sheet_name(sheet_name, is_moved, move_context);
            let changed = new_name.is_some() || is_moved && (row_delta != 0 || column_delta != 0);
            if let Some(name) = new_name {
                *sheet_name = name;
            }
            if is_moved {
                *row1 += row_delta;
                *column1 += column_delta;
                *row2 += row_delta;
                *column2 += column_delta;
            }
            changed
        }
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            // Both sides, whatever the first one says
            move_references(left, move_context) | move_references(right, move_context)
        }
        Node::FunctionKind { args, .. } | Node::NamedFunctionKind { args, .. } => {
            move_all(args, move_context)
        }
        Node::LambdaCallKind { lambda, args } => {
            move_references(lambda, move_context) | move_all(args, move_context)
        }
        Node::LambdaDefKind { body: child, .. }
        | Node::UnaryKind { right: child, .. }
        | Node::ImplicitIntersection { child, .. }
        | Node::SpillRangeOperator { child } => move_references(child, move_context),
        // NB: Excel does not displace wrong references but Google Docs does. We follow Excel
        Node::WrongReferenceKind { .. }
        | Node::WrongRangeKind { .. }
        | Node::BooleanKind(_)
        | Node::NumberKind(_)
        | Node::StringKind(_)
        | Node::ArrayKind(_)
        | Node::DefinedNameKind(_)
        | Node::TableNameKind(_)
        | Node::NamedVariableKind { .. }
        | Node::ErrorKind(_)
        | Node::ParseErrorKind { .. }
        | Node::EmptyArgKind => false,
    }
}

fn move_all(nodes: &mut [Node], move_context: &MoveContext) -> bool {
    nodes.iter_mut().fold(false, |changed, n| {
        move_references(n, move_context) | changed
    })
}
