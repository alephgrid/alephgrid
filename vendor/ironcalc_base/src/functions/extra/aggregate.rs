//! `AGGREGATE`: nineteen statistics that can leave out hidden rows, errors and other totals.

use std::collections::HashMap;

use super::{fail, given};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    model::Model,
};

struct Skip {
    totals: bool,
    hidden: bool,
    errors: bool,
}

/// The sum of the squared distances to the mean.
fn squares(values: &[f64]) -> f64 {
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    values.iter().map(|v| (v - mean).powi(2)).sum()
}

/// The value at a position from 0, between two values if it is not whole.
fn at(sorted: &[f64], position: f64) -> f64 {
    let low = position.floor() as usize;
    let part = position - low as f64;
    match sorted.get(low + 1) {
        Some(next) if part > 0.0 => sorted[low] + part * (next - sorted[low]),
        _ => sorted[low],
    }
}

fn percentile_inc(sorted: &[f64], k: f64) -> Result<f64, Error> {
    if sorted.is_empty() || !(0.0..=1.0).contains(&k) {
        return Err(Error::NUM);
    }
    Ok(at(sorted, k * (sorted.len() - 1) as f64))
}

fn percentile_exc(sorted: &[f64], k: f64) -> Result<f64, Error> {
    let n = sorted.len() as f64;
    let position = k * (n + 1.0) - 1.0;
    if sorted.is_empty() || !(position >= 0.0 && position <= n - 1.0) {
        return Err(Error::NUM);
    }
    Ok(at(sorted, position))
}

fn mode(values: &[f64]) -> Result<f64, Error> {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for v in values {
        *counts.entry(v.to_bits()).or_insert(0) += 1;
    }
    let most = counts.values().copied().max().unwrap_or(0);
    if most < 2 {
        return Err(Error::NA);
    }
    // Of several, the one that comes first
    values
        .iter()
        .copied()
        .find(|v| counts.get(&v.to_bits()) == Some(&most))
        .ok_or(Error::NA)
}

fn statistic(function: i64, values: &[ArrayNode], k: f64) -> Result<f64, Error> {
    let mut numbers: Vec<f64> = values
        .iter()
        .filter_map(|v| match v {
            ArrayNode::Number(n) => Some(*n),
            _ => None,
        })
        .collect();
    let n = numbers.len() as f64;
    let at_least = |count: f64, error: Error| if n < count { Err(error) } else { Ok(()) };
    if matches!(function, 12 | 14..=19) {
        numbers.sort_by(f64::total_cmp);
    }
    Ok(match function {
        1 => {
            at_least(1.0, Error::DIV)?;
            numbers.iter().sum::<f64>() / n
        }
        2 => n,
        3 => values.iter().filter(|v| !matches!(v, ArrayNode::Empty)).count() as f64,
        4 => numbers.iter().copied().reduce(f64::max).unwrap_or(0.0),
        5 => numbers.iter().copied().reduce(f64::min).unwrap_or(0.0),
        6 if numbers.is_empty() => 0.0,
        6 => numbers.iter().product(),
        7 => {
            at_least(2.0, Error::DIV)?;
            (squares(&numbers) / (n - 1.0)).sqrt()
        }
        8 => {
            at_least(1.0, Error::DIV)?;
            (squares(&numbers) / n).sqrt()
        }
        9 => numbers.iter().sum(),
        10 => {
            at_least(2.0, Error::DIV)?;
            squares(&numbers) / (n - 1.0)
        }
        11 => {
            at_least(1.0, Error::DIV)?;
            squares(&numbers) / n
        }
        12 => percentile_inc(&numbers, 0.5)?,
        13 => mode(&numbers)?,
        14 | 15 => {
            let k = k.ceil();
            if !(k >= 1.0 && k <= n) {
                return Err(Error::NUM);
            }
            numbers[if function == 14 { n - k } else { k - 1.0 } as usize]
        }
        16 => percentile_inc(&numbers, k)?,
        17 => percentile_inc(&numbers, k.trunc() / 4.0)?,
        18 => percentile_exc(&numbers, k)?,
        19 => percentile_exc(&numbers, k.trunc() / 4.0)?,
        _ => return Err(Error::VALUE),
    })
}

impl<'a> Model<'a> {
    /// `AGGREGATE(function, options, reference, …)`, or `AGGREGATE(function, options, array, k)`
    /// for the functions from 14 on.
    pub(super) fn fn_aggregate(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() < 3 {
            return CalcResult::new_args_number_error(cell);
        }
        let function = match self.whole(args, 0, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let options = match self.whole(args, 1, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        if !(1..=19).contains(&function) || !(0..=7).contains(&options) {
            return fail(Error::VALUE, cell, "AGGREGATE: the function is 1 to 19 and the option 0 to 7");
        }
        let skip = Skip {
            totals: options <= 3,
            hidden: matches!(options, 1 | 3 | 5 | 7),
            errors: matches!(options, 2 | 3 | 6 | 7),
        };
        let with_k = function >= 14;
        let mut k = 0.0;
        if with_k {
            if args.len() != 4 || given(args, 3).is_none() {
                return fail(Error::VALUE, cell, "AGGREGATE: this function needs k as the last argument");
            }
            k = match self.get_number(&args[3], cell) {
                Ok(k) => k,
                Err(e) => return e,
            };
        }
        let mut values = Vec::new();
        for arg in if with_k { &args[2..3] } else { &args[2..] } {
            if let Err(e) = self.aggregate_values(arg, &skip, with_k, &mut values, cell) {
                return e;
            }
        }
        match statistic(function, &values, k) {
            Ok(n) if n.is_finite() => CalcResult::Number(n),
            Ok(_) => fail(Error::NUM, cell, "AGGREGATE: the result is out of range"),
            Err(e) => fail(e, cell, "AGGREGATE: there are not enough values for this function"),
        }
    }

    fn aggregate_values(
        &mut self,
        arg: &Node,
        skip: &Skip,
        arrays: bool,
        values: &mut Vec<ArrayNode>,
        cell: CellReferenceIndex,
    ) -> Result<(), CalcResult> {
        let mut take = |v: ArrayNode| match v {
            ArrayNode::Error(_) if skip.errors => Ok(()),
            ArrayNode::Error(e) => Err(CalcResult::new_error(e, cell, String::new())),
            v => {
                values.push(v);
                Ok(())
            }
        };
        match self.evaluate_node_with_reference(arg, cell) {
            CalcResult::Range { left, right } => {
                if left.sheet != right.sheet {
                    return Err(fail(Error::VALUE, cell, "Ranges are in different sheets"));
                }
                let right = self
                    .clip_range(left, right)
                    .map_err(|message| CalcResult::new_error(Error::ERROR, cell, message))?;
                let hidden = if skip.hidden { self.hidden_rows(left.sheet) } else { Default::default() };
                for row in left.row..=right.row {
                    if hidden.contains(&row) {
                        continue;
                    }
                    for column in left.column..=right.column {
                        if skip.totals && self.cell_is_subtotal(left.sheet, row, column) {
                            continue;
                        }
                        let value = self.evaluate_cell(CellReferenceIndex {
                            sheet: left.sheet,
                            row,
                            column,
                        });
                        take(crate::cast::calc_result_to_array_node(value))?;
                    }
                }
                Ok(())
            }
            error @ CalcResult::Error { .. } if !skip.errors => Err(error),
            CalcResult::Error { .. } => Ok(()),
            CalcResult::Lambda(_) => Err(fail(Error::VALUE, cell, "Expected a reference")),
            other if arrays => {
                for v in self.result_to_array(other, cell)?.into_iter().flatten() {
                    take(v)?;
                }
                Ok(())
            }
            _ => Err(fail(Error::VALUE, cell, "AGGREGATE: this function takes references")),
        }
    }

    /// `PERCENTIF(range, criterion)`: the part of the cells of a range that meet a criterion.
    pub(super) fn fn_percentif(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let range = match self.get_reference(&args[0], cell) {
            Ok(r) => r,
            Err(error) => return error,
        };
        let cells = (f64::from(range.right.row - range.left.row) + 1.0)
            * (f64::from(range.right.column - range.left.column) + 1.0);
        match self.fn_countif(args, cell) {
            CalcResult::Number(n) => CalcResult::Number(n / cells),
            other => other,
        }
    }

    /// The rows of a sheet that are hidden, by hand or by a filter.
    fn hidden_rows(&self, sheet: u32) -> std::collections::HashSet<i32> {
        match self.workbook.worksheet(sheet) {
            Ok(worksheet) => worksheet.rows.iter().filter(|r| r.hidden).map(|r| r.r).collect(),
            Err(_) => Default::default(),
        }
    }
}
