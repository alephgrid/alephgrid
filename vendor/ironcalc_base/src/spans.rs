//! Alephgrid patch: references to the same cells of several sheets, `SUM(Jan:Mar!B2)`.
//!
//! A span is a reference whose sheet name is `First:Last`. No sheet name can hold a colon, so
//! the parser finds no such sheet and keeps the reference as it was written, in the two nodes
//! that also keep references to sheets that are gone. Which sheets a span means is worked out
//! by their order when it is read: a sheet moved in between counts from then on, and one moved
//! out or deleted no longer does. When a sheet at one of its ends goes, the next one inside
//! takes its place, as an ordinary change of the formula that undo takes back.

use std::collections::HashMap;

use crate::calc_result::CalcResult;
use crate::expressions::parser::stringify::to_localized_string;
use crate::expressions::parser::{ArrayNode, Node};
use crate::expressions::token::Error;
use crate::expressions::types::{CellReferenceIndex, CellReferenceRC};
use crate::functions::Function;
use crate::model::Model;
use crate::types::{ArrayKind, Cell};

/// Worksheets the host keeps for itself start with this: no span counts them.
const HOST_SHEETS: &str = "_rf_";

/// What happens to the list of sheets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TabChange {
    Delete(usize),
    Move(usize, usize),
}

/// The two ends of a span, if this is the sheet part of one.
pub(crate) fn ends(sheet_name: &str) -> Option<(&str, &str)> {
    sheet_name.split_once(':')
}

/// The two ends of the span this node is, if it is one.
pub(crate) fn span_of(node: &Node) -> Option<(&str, &str)> {
    match node {
        Node::WrongReferenceKind { sheet_name: Some(name), .. }
        | Node::WrongRangeKind { sheet_name: Some(name), .. } => ends(name),
        _ => None,
    }
}

/// The names as the sheets have them; one name when both ends are the same sheet.
pub(crate) fn canonical(sheet_name: String, sheets: &[String]) -> String {
    let Some((first, last)) = ends(&sheet_name) else {
        return sheet_name;
    };
    let known = |name: &str| {
        let upper = name.to_uppercase();
        sheets.iter().find(|s| s.to_uppercase() == upper).cloned().unwrap_or_else(|| name.to_string())
    };
    let (first, last) = (known(first), known(last));
    if first == last {
        first
    } else {
        format!("{first}:{last}")
    }
}

/// Calls `f` with every span in a formula.
fn visit(node: &mut Node, f: &mut impl FnMut(&mut Node)) {
    if span_of(node).is_some() {
        f(node);
        return;
    }
    match node {
        Node::OpRangeKind { left, right }
        | Node::OpConcatenateKind { left, right }
        | Node::OpSumKind { left, right, .. }
        | Node::OpProductKind { left, right, .. }
        | Node::OpPowerKind { left, right }
        | Node::CompareKind { left, right, .. } => {
            visit(left, f);
            visit(right, f);
        }
        Node::FunctionKind { args, .. } | Node::NamedFunctionKind { args, .. } => {
            args.iter_mut().for_each(|a| visit(a, f));
        }
        Node::UnaryKind { right: child, .. }
        | Node::ImplicitIntersection { child, .. }
        | Node::SpillRangeOperator { child }
        | Node::LambdaDefKind { body: child, .. } => visit(child, f),
        Node::LambdaCallKind { lambda, args } => {
            visit(lambda, f);
            args.iter_mut().for_each(|a| visit(a, f));
        }
        _ => {}
    }
}

/// The sheet part of a span.
fn name_of(node: &mut Node) -> Option<&mut String> {
    match node {
        Node::WrongReferenceKind { sheet_name, .. } | Node::WrongRangeKind { sheet_name, .. } => sheet_name.as_mut(),
        _ => None,
    }
}

/// A sheet got another name: the spans that end at it follow.
pub(crate) fn rename_ends(node: &mut Node, old_name: &str, new_name: &str) {
    visit(node, &mut |span| {
        let now = |end: &str| if end == old_name { new_name } else { end }.to_string();
        let new = span_of(span).map(|(first, last)| format!("{}:{}", now(first), now(last)));
        if let (Some(new), Some(name)) = (new, name_of(span)) {
            *name = new;
        }
    });
}

/// The sheets of a span by index, in order. None when one of its ends is not there.
fn sheets_of(names: &[String], first: &str, last: &str) -> Option<Vec<usize>> {
    let place = |name: &str| {
        let upper = name.to_uppercase();
        names.iter().position(|n| n.to_uppercase() == upper)
    };
    let (a, b) = (place(first)?, place(last)?);
    Some((a.min(b)..=a.max(b)).filter(|i| !names[*i].starts_with(HOST_SHEETS)).collect())
}

/// The sheet part of a span after `change`, when it has to be another one.
fn after(names: &[String], first: &str, last: &str, change: TabChange) -> Option<String> {
    let inside = sheets_of(names, first, last)?;
    let (&low, &high) = (inside.first()?, inside.last()?);
    if low == high {
        return None;
    }
    let (gone, at) = match change {
        TabChange::Delete(at) => (at == low || at == high, at),
        // Moved, an end stays an end unless it passes the other one.
        TabChange::Move(at, to) => ((at == low && to >= high) || (at == high && to <= low), at),
    };
    if !gone {
        return None;
    }
    let (low, high) = if at == low { (*inside.get(1)?, high) } else { (low, *inside.get(inside.len() - 2)?) };
    Some(if low == high { names[low].clone() } else { format!("{}:{}", names[low], names[high]) })
}

impl Function {
    /// Whether the function reads the cells of a span as one long list of arguments.
    fn lists_sheets(&self) -> bool {
        let name = self.english_name();
        (self.takes_a_list() && !matches!(name.as_str(), "SUBTOTAL" | "AGGREGATE" | "FLATTEN"))
            || matches!(name.as_str(), "AVEDEV" | "CONCAT" | "TEXTJOIN" | "VSTACK" | "HSTACK")
    }

    /// Whether the function takes the numbers of a span as one array.
    fn joins_sheets(&self) -> bool {
        let name = self.english_name();
        matches!(name.as_str(), "LARGE" | "SMALL" | "TRIMMEAN")
            || ["PERCENTILE", "PERCENTRANK", "QUARTILE"].iter().any(|n| name.starts_with(n))
    }
}

impl<'a> Model<'a> {
    fn sheet_names(&self) -> Vec<String> {
        self.workbook.worksheets.iter().map(|w| w.name.clone()).collect()
    }

    /// The span a node is, as one range for each of its sheets.
    fn ranges_of_span(&self, node: &Node) -> Option<Vec<Node>> {
        let (first, last) = span_of(node)?;
        let sheets = sheets_of(&self.sheet_names(), first, last)?;
        let range = |sheet: usize| match node {
            Node::WrongReferenceKind { row, column, absolute_row, absolute_column, .. } => Some(Node::RangeKind {
                sheet_name: None,
                sheet_index: sheet as u32,
                absolute_row1: *absolute_row,
                absolute_column1: *absolute_column,
                row1: *row,
                column1: *column,
                absolute_row2: *absolute_row,
                absolute_column2: *absolute_column,
                row2: *row,
                column2: *column,
            }),
            Node::WrongRangeKind {
                absolute_row1, absolute_column1, row1, column1, absolute_row2, absolute_column2, row2, column2, ..
            } => Some(Node::RangeKind {
                sheet_name: None,
                sheet_index: sheet as u32,
                absolute_row1: *absolute_row1,
                absolute_column1: *absolute_column1,
                row1: *row1,
                column1: *column1,
                absolute_row2: *absolute_row2,
                absolute_column2: *absolute_column2,
                row2: *row2,
                column2: *column2,
            }),
            _ => None,
        };
        sheets.into_iter().map(range).collect()
    }

    /// The cells every span in a formula reads, as one range for each sheet.
    pub fn spans_read(&self, node: &Node) -> Vec<Node> {
        let mut out = Vec::new();
        visit(&mut node.clone(), &mut |span| out.extend(self.ranges_of_span(span).unwrap_or_default()));
        out
    }

    /// The sheets by index that the sheet part of a reference means: several for a span.
    pub fn sheets_meant(&self, sheet_name: &str) -> Vec<u32> {
        let Some((first, last)) = ends(sheet_name) else {
            return Vec::new();
        };
        let sheets = sheets_of(&self.sheet_names(), first, last).unwrap_or_default();
        sheets.into_iter().map(|i| i as u32).collect()
    }

    /// A function with a span among its arguments.
    pub(crate) fn evaluate_over_sheets(
        &mut self,
        kind: &Function,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        let joins = kind.joins_sheets();
        if !joins && !kind.lists_sheets() {
            let why = format!("{} cannot read the same cells of several sheets", kind.english_name());
            return CalcResult::new_error(Error::VALUE, cell, why);
        }
        let mut flat = Vec::with_capacity(args.len());
        for arg in args {
            if span_of(arg).is_none() {
                flat.push(arg.clone());
                continue;
            }
            let Some(ranges) = self.ranges_of_span(arg) else {
                return CalcResult::new_error(Error::REF, cell, "A sheet at one end of the reference does not exist".to_string());
            };
            let mut numbers = Vec::new();
            for range in &ranges {
                let CalcResult::Range { left, right } = self.evaluate_node_in_context(range, cell) else {
                    return CalcResult::new_error(Error::REF, cell, "Wrong range".to_string());
                };
                if let error @ CalcResult::Error { .. } = self.computed_range("A reference to several sheets", left, right, cell) {
                    return error;
                }
                if joins {
                    let right = match self.clip_range(left, right) {
                        Ok(right) => right,
                        Err(why) => return CalcResult::new_error(Error::ERROR, cell, why),
                    };
                    let values = self.evaluate_range(left, right).into_iter().flatten();
                    numbers.extend(
                        values
                            .filter(|v| matches!(v, ArrayNode::Number(_) | ArrayNode::Error(_)))
                            .map(|v| vec![v]),
                    );
                }
            }
            if joins {
                flat.push(Node::ArrayKind(numbers));
            } else {
                flat.extend(ranges);
            }
        }
        self.evaluate_function(kind, &flat, cell)
    }

    /// The formulas whose spans end at a sheet that `change` takes away from there, as they
    /// have to be typed in before it.
    pub(crate) fn spans_after(&self, change: TabChange) -> Vec<(CellReferenceIndex, String)> {
        let names = self.sheet_names();
        let mut out = Vec::new();
        for (sheet, worksheet) in self.workbook.worksheets.iter().enumerate() {
            if change == TabChange::Delete(sheet) {
                continue;
            }
            let mut changed: HashMap<i32, Node> = HashMap::new();
            for (f, text) in worksheet.shared_formulas.iter().enumerate() {
                // Most formulas have none.
                if !(text.contains(':') && text.contains('!')) {
                    continue;
                }
                let Some((node, _)) = self.parsed_formulas.get(sheet).and_then(|p| p.get(f)) else { continue };
                let mut node = node.as_ref().clone();
                let mut other = false;
                visit(&mut node, &mut |span| {
                    let new = span_of(span).and_then(|(first, last)| after(&names, first, last, change));
                    if let (Some(new), Some(name)) = (new, name_of(span)) {
                        *name = new;
                        other = true;
                    }
                });
                if other {
                    changed.insert(f as i32, node);
                }
            }
            if changed.is_empty() {
                continue;
            }
            for (row, column, cell) in worksheet.sheet_data.cells() {
                let f = match &*cell {
                    Cell::CellFormula { f, .. } | Cell::ArrayFormula { f, kind: ArrayKind::Dynamic, .. } => f,
                    _ => continue,
                };
                let Some(node) = changed.get(f) else { continue };
                let place = CellReferenceRC { sheet: worksheet.get_name(), row, column };
                let text = format!("={}", to_localized_string(node, &place, self.locale, self.language));
                out.push((CellReferenceIndex { sheet: sheet as u32, row, column }, text));
            }
        }
        out
    }
}
