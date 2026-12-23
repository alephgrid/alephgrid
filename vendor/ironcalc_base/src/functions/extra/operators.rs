//! Operators under a name, and the small functions other spreadsheets have.

use std::collections::HashSet;

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use regex::Regex;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use regex_lite::Regex;

use super::{fail, given, node_to_result, ExtraFunction, Table};
use crate::{
    calc_result::CalcResult,
    expressions::{
        parser::{ArrayNode, Node},
        token::{Error, OpCompare, OpProduct, OpSum, OpUnary},
        types::CellReferenceIndex,
    },
    formatter::format::{format_number, parse_date},
    functions::{
        date_and_time::parse_datevalue_text,
        spill_functions::{cell_key, row_key, sort_key_cmp},
        util::{build_criteria, compare_values},
        Function,
    },
    model::Model,
    number_format::parse_finite_number,
    units::Units,
};

/// Top-level domains accepted in an address without `http://`, besides those of countries
/// (two letters).
const DOMAINS: [&str; 22] = [
    "com", "org", "net", "edu", "gov", "mil", "int", "info", "biz", "name", "app", "dev", "xyz",
    "online", "site", "store", "shop", "tech", "cloud", "blog", "page", "news",
];

const MONTHS: [&str; 12] = [
    "january", "february", "march", "april", "may", "june", "july", "august", "september",
    "october", "november", "december",
];

/// Strict: 1, "1" and TRUE are three values. Text is compared without regard to case.
fn same_value(a: &ArrayNode, b: &ArrayNode) -> bool {
    match (a, b) {
        (ArrayNode::Number(x), ArrayNode::Number(y)) => x == y,
        (ArrayNode::Boolean(x), ArrayNode::Boolean(y)) => x == y,
        (ArrayNode::String(x), ArrayNode::String(y)) => x.to_lowercase() == y.to_lowercase(),
        (ArrayNode::Empty, ArrayNode::Empty) => true,
        _ => false,
    }
}

/// A date written with the English name of its month: `July 20 1969`, `20 Jul 1969`, `Jul 20`.
fn is_date_with_month_name(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == '-')
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_end_matches('.').to_lowercase())
        .collect();
    if words.len() != 2 && words.len() != 3 {
        return false;
    }
    let month = |w: &str| {
        MONTHS
            .iter()
            .position(|m| *m == w || (w.len() == 3 && m.starts_with(w)) || (w == "sept" && *m == "september"))
            .map(|i| i as u32 + 1)
    };
    let (month, day) = match (month(&words[0]), month(&words[1])) {
        (Some(m), None) => (m, &words[1]),
        (None, Some(m)) => (m, &words[0]),
        _ => return false,
    };
    let Ok(day) = day.parse::<u32>() else {
        return false;
    };
    let year = match words.get(2) {
        Some(y) if y.len() == 4 || y.len() == 2 => match y.parse::<i32>() {
            Ok(y) => y,
            Err(_) => return false,
        },
        Some(_) => return false,
        // Without a year, 29 February counts: some year has it
        None => 2000,
    };
    chrono::NaiveDate::from_ymd_opt(year, month, day).is_some()
}

impl<'a> Model<'a> {
    pub(super) fn fn_operator(
        &mut self,
        kind: ExtraFunction,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        use ExtraFunction::*;
        let unary = matches!(kind, Uminus | Uplus | UnaryPercent);
        if args.len() != if unary { 1 } else { 2 } {
            return CalcResult::new_args_number_error(cell);
        }
        let left = Box::new(args[0].clone());
        if unary {
            let node = match kind {
                Uminus => Node::UnaryKind { kind: OpUnary::Minus, right: left },
                UnaryPercent => Node::UnaryKind { kind: OpUnary::Percentage, right: left },
                _ => args[0].clone(),
            };
            return self.evaluate_node_in_context(&node, cell);
        }
        let right = Box::new(args[1].clone());
        let compare = |kind: OpCompare, left, right| Node::CompareKind { kind, left, right };
        let node = match kind {
            Add => Node::OpSumKind { kind: OpSum::Add, left, right },
            Minus => Node::OpSumKind { kind: OpSum::Minus, left, right },
            Multiply => Node::OpProductKind { kind: OpProduct::Times, left, right },
            Divide => Node::OpProductKind { kind: OpProduct::Divide, left, right },
            Pow => Node::OpPowerKind { left, right },
            Ne => compare(OpCompare::NonEqual, left, right),
            Gt => compare(OpCompare::GreaterThan, left, right),
            Gte => compare(OpCompare::GreaterOrEqualThan, left, right),
            Lt => compare(OpCompare::LessThan, left, right),
            Lte => compare(OpCompare::LessOrEqualThan, left, right),
            _ => compare(OpCompare::Equal, left, right),
        };
        self.evaluate_node_in_context(&node, cell)
    }

    /// `ISBETWEEN(value, low, high, [low_inclusive], [high_inclusive])`
    pub(super) fn fn_isbetween(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(3..=5).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let low_in = match self.flag(args, 3, true, cell) {
            Ok(b) => b,
            Err(e) => return e,
        };
        let high_in = match self.flag(args, 4, true, cell) {
            Ok(b) => b,
            Err(e) => return e,
        };
        self.for_each_place(&args[..3], cell, &|_, v| {
            let of = |i: usize| node_to_result(v[i].clone(), cell);
            let low = compare_values(&of(0), &of(1));
            let high = compare_values(&of(0), &of(2));
            Ok(ArrayNode::Boolean(
                (low > 0 || (low_in && low == 0)) && (high < 0 || (high_in && high == 0)),
            ))
        })
    }

    pub(super) fn fn_isemail(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let Ok(re) = Regex::new(
            r"^[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@([A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?\.)+[A-Za-z]{2,}$",
        ) else {
            return fail(Error::ERROR, cell, "ISEMAIL");
        };
        self.for_each_place(args, cell, &|_, v| {
            Ok(ArrayNode::Boolean(matches!(&v[0], ArrayNode::String(s) if re.is_match(s))))
        })
    }

    pub(super) fn fn_isurl(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let Ok(re) = Regex::new(
            r"(?i)^((https?|ftp)://)?([^\s/@]+@)?((([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+([a-z]{2,}))|localhost|[0-9]{1,3}(\.[0-9]{1,3}){3})(:[0-9]{1,5})?([/?#]\S*)?$",
        ) else {
            return fail(Error::ERROR, cell, "ISURL");
        };
        self.for_each_place(args, cell, &|_, v| {
            let ArrayNode::String(s) = &v[0] else {
                return Ok(ArrayNode::Boolean(false));
            };
            let Some(found) = re.captures(s) else {
                return Ok(ArrayNode::Boolean(false));
            };
            if found.get(1).is_some() {
                return Ok(ArrayNode::Boolean(true));
            }
            // Without a protocol only a name that ends like one of the network is an address
            let known = found.get(8).is_some_and(|d| {
                let d = d.as_str().to_lowercase();
                d.len() == 2 || DOMAINS.contains(&d.as_str())
            });
            Ok(ArrayNode::Boolean(known))
        })
    }

    pub(super) fn fn_isdate(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        // A number is a date when it is shown as one
        let shown_as_date = matches!(self.compute_node_units(&args[0], &cell), Some(Units::Date(_)));
        self.for_each_place(args, cell, &|model, v| {
            Ok(ArrayNode::Boolean(match &v[0] {
                ArrayNode::Number(n) => shown_as_date && *n >= 0.0,
                ArrayNode::String(s) => {
                    let s = s.trim();
                    parse_date(s, model.locale).is_ok()
                        || parse_datevalue_text(s).is_ok()
                        || is_date_with_month_name(s)
                }
                _ => false,
            }))
        })
    }

    pub(super) fn fn_has(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let table = match self.table_of(&args[0], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        if table.iter().all(|r| r.is_empty()) {
            return fail(Error::CALC, cell, "The array is empty");
        }
        self.for_each_place(&args[1..], cell, &|_, v| {
            Ok(ArrayNode::Boolean(table.iter().flatten().any(|x| same_value(x, &v[0]))))
        })
    }

    /// `HASALL` and `HASANY`
    pub(super) fn fn_has_many(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
        all: bool,
    ) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let table = match self.table_of(&args[0], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        let wanted = match self.table_of(&args[1], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        if table.iter().all(|r| r.is_empty()) || wanted.iter().all(|r| r.is_empty()) {
            return fail(Error::CALC, cell, "The array is empty");
        }
        if let Some(ArrayNode::Error(e)) =
            wanted.iter().flatten().find(|v| matches!(v, ArrayNode::Error(_)))
        {
            return CalcResult::new_error(e.clone(), cell, String::new());
        }
        let mut found = wanted
            .iter()
            .flatten()
            .map(|w| table.iter().flatten().any(|x| same_value(x, w)));
        CalcResult::Boolean(if all { found.all(|f| f) } else { found.any(|f| f) })
    }

    /// The values of all the arguments under each other, row by row.
    pub(super) fn fn_flatten(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.is_empty() {
            return CalcResult::new_args_number_error(cell);
        }
        let mut result: Table = Vec::new();
        for arg in args {
            match self.table_of(arg, cell) {
                Ok(t) => result.extend(t.into_iter().flatten().map(|v| vec![v])),
                Err(e) => return e,
            }
        }
        self.array_result(result, cell)
    }

    /// `SPLIT(text, delimiter, [split_by_each], [remove_empty_text])`
    pub(super) fn fn_split(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(2..=4).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let text = match self.get_string(&args[0], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let delimiter = match self.get_string(&args[1], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let by_each = match self.flag(args, 2, true, cell) {
            Ok(b) => b,
            Err(e) => return e,
        };
        let drop_empty = match self.flag(args, 3, true, cell) {
            Ok(b) => b,
            Err(e) => return e,
        };
        if delimiter.is_empty() {
            return fail(Error::VALUE, cell, "SPLIT needs a delimiter");
        }
        let pieces: Vec<&str> = if by_each {
            text.split(|c| delimiter.contains(c)).collect()
        } else {
            text.split(delimiter.as_str()).collect()
        };
        let row: Vec<ArrayNode> = pieces
            .into_iter()
            .filter(|p| !(drop_empty && p.is_empty()))
            .map(|p| match parse_finite_number(p.trim()) {
                Some(n) => ArrayNode::Number(n),
                None => ArrayNode::String(p.to_string()),
            })
            .collect();
        if row.is_empty() {
            return CalcResult::String(String::new());
        }
        self.array_result(vec![row], cell)
    }

    /// `JOIN(delimiter, value_or_array1, …)`
    pub(super) fn fn_join(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() < 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let delimiter = match self.get_string(&args[0], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let mut pieces = Vec::new();
        for arg in &args[1..] {
            let table = match self.table_of(arg, cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            if table.len() > 1 && table[0].len() > 1 {
                return fail(Error::VALUE, cell, "JOIN takes single rows or columns");
            }
            for v in table.iter().flatten() {
                match crate::cast::array_node_to_string(v) {
                    Ok(s) => pieces.push(s),
                    Err(e) => return CalcResult::new_error(e, cell, String::new()),
                }
            }
        }
        CalcResult::String(pieces.join(&delimiter))
    }

    pub(super) fn fn_regexmatch(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let pattern = match self.get_string(&args[1], cell) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let Ok(re) = Regex::new(&pattern) else {
            return fail(Error::VALUE, cell, "Invalid regular expression");
        };
        self.for_each_place(&args[..1], cell, &|_, v| match &v[0] {
            ArrayNode::String(s) => Ok(ArrayNode::Boolean(re.is_match(s))),
            ArrayNode::Empty => Ok(ArrayNode::Boolean(re.is_match(""))),
            _ => Err(Error::VALUE),
        })
    }

    /// `ARRAY_CONSTRAIN(range, rows, columns)`
    pub(super) fn fn_array_constrain(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.len() != 3 {
            return CalcResult::new_args_number_error(cell);
        }
        let mut table = match self.table_of(&args[0], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        let rows = match self.whole(args, 1, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let columns = match self.whole(args, 2, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        if rows < 1 || columns < 1 {
            return fail(Error::VALUE, cell, "ARRAY_CONSTRAIN needs at least one row and one column");
        }
        table.truncate(rows as usize);
        for row in &mut table {
            row.truncate(columns as usize);
        }
        self.array_result(table, cell)
    }

    /// `SORTN(range, [n], [ties], [sort_column, is_ascending], …)`
    pub(super) fn fn_sortn(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.is_empty() {
            return CalcResult::new_args_number_error(cell);
        }
        let table = match self.table_of(&args[0], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        let n = match self.whole(args, 1, 1, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let ties = match self.whole(args, 2, 0, cell) {
            Ok(n) => n,
            Err(e) => return e,
        };
        if n < 1 || !(0..=3).contains(&ties) {
            return fail(Error::VALUE, cell, "SORTN: n must be 1 or more and ties from 0 to 3");
        }
        let width = table.first().map_or(0, |r| r.len());
        // The keys to sort by: a column of values and its direction
        let mut keys: Vec<(Vec<ArrayNode>, bool)> = Vec::new();
        let mut i = 3;
        while i < args.len() {
            let by = match self.table_of(&args[i], cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            let ascending = match self.flag(args, i + 1, true, cell) {
                Ok(b) => b,
                Err(e) => return e,
            };
            let column = if by.len() == 1 && by[0].len() == 1 {
                match self.node_number(&by[0][0]) {
                    Ok(c) if c >= 1.0 && c < width as f64 + 1.0 => {
                        table.iter().map(|r| r[c as usize - 1].clone()).collect()
                    }
                    Ok(_) => return fail(Error::VALUE, cell, "SORTN: there is no such column"),
                    Err(e) => return CalcResult::new_error(e, cell, String::new()),
                }
            } else if by.len() == table.len() && by[0].len() == 1 {
                by.into_iter().flatten().collect()
            } else {
                return fail(Error::VALUE, cell, "SORTN: a sort column must have one value for each row");
            };
            keys.push((column, ascending));
            i += 2;
        }
        if keys.is_empty() {
            keys = (0..width)
                .map(|c| (table.iter().map(|r| r[c].clone()).collect(), true))
                .collect();
        }
        let compare = |a: usize, b: usize| {
            keys.iter()
                .map(|(column, ascending)| sort_key_cmp(&column[a], &column[b], *ascending, cell))
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        };
        let mut order: Vec<usize> = (0..table.len()).collect();
        order.sort_by(|a, b| compare(*a, *b));
        let n = n as usize;
        let mut kept: Vec<usize> = Vec::new();
        let mut distinct = 0;
        for (position, &row) in order.iter().enumerate() {
            let tied = kept.last().is_some_and(|last| compare(*last, row).is_eq());
            if !tied {
                distinct += 1;
            }
            let keep = match ties {
                0 => position < n,
                1 => position < n || tied,
                2 => !tied && distinct <= n,
                _ => distinct <= n,
            };
            if keep {
                kept.push(row);
            } else if ties != 2 || distinct > n {
                break;
            }
        }
        self.array_result(kept.into_iter().map(|r| table[r].clone()).collect(), cell)
    }

    pub(super) fn fn_countunique(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.is_empty() {
            return CalcResult::new_args_number_error(cell);
        }
        let mut seen = HashSet::new();
        for arg in args {
            let table = match self.table_of(arg, cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            for v in table.iter().flatten() {
                match v {
                    ArrayNode::Empty => {}
                    ArrayNode::Error(e) => {
                        return CalcResult::new_error(e.clone(), cell, String::new())
                    }
                    v => {
                        seen.insert(cell_key(v));
                    }
                }
            }
        }
        CalcResult::Number(seen.len() as f64)
    }

    /// `COUNTUNIQUEIFS(unique_range, range1, criterion1, …)`
    pub(super) fn fn_countuniqueifs(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.len() < 3 || args.len().is_multiple_of(2) {
            return CalcResult::new_args_number_error(cell);
        }
        let table = match self.table_of(&args[0], cell) {
            Ok(t) => t,
            Err(e) => return e,
        };
        let mut kept: Vec<Vec<bool>> = table.iter().map(|r| vec![true; r.len()]).collect();
        for pair in args[1..].chunks(2) {
            let range = match self.table_of(&pair[0], cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            if range.len() != table.len()
                || range.first().map(|r| r.len()) != table.first().map(|r| r.len())
            {
                return fail(Error::VALUE, cell, "The ranges must have the same size");
            }
            let criterion = self.evaluate_node_in_context(&pair[1], cell);
            if criterion.is_error() {
                return criterion;
            }
            let matches = build_criteria(&criterion, self.locale);
            for (keep, row) in kept.iter_mut().zip(range) {
                for (keep, v) in keep.iter_mut().zip(row) {
                    *keep = *keep && matches(&node_to_result(v, cell));
                }
            }
        }
        let mut seen = HashSet::new();
        for (keep, row) in kept.iter().zip(&table) {
            for (keep, v) in keep.iter().zip(row) {
                if *keep && !matches!(v, ArrayNode::Empty) {
                    seen.insert(row_key(std::slice::from_ref(v)));
                }
            }
        }
        CalcResult::Number(seen.len() as f64)
    }

    /// `AVERAGE.WEIGHTED(values, weights, [values2, weights2], …)`
    pub(super) fn fn_average_weighted(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.is_empty() || !args.len().is_multiple_of(2) {
            return CalcResult::new_args_number_error(cell);
        }
        let (mut total, mut weight) = (0.0, 0.0);
        for pair in args.chunks(2) {
            let values = match self.table_of(&pair[0], cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            let weights = match self.table_of(&pair[1], cell) {
                Ok(t) => t,
                Err(e) => return e,
            };
            if values.len() != weights.len()
                || values.first().map(|r| r.len()) != weights.first().map(|r| r.len())
            {
                return fail(Error::VALUE, cell, "Values and weights must have the same size");
            }
            for (v, w) in values.iter().flatten().zip(weights.iter().flatten()) {
                if matches!((v, w), (ArrayNode::Empty, ArrayNode::Empty)) {
                    continue;
                }
                let (v, w) = match (self.node_number(v), self.node_number(w)) {
                    (Ok(v), Ok(w)) => (v, w),
                    (Err(e), _) | (_, Err(e)) => {
                        return CalcResult::new_error(e, cell, "Expecting a number".to_string())
                    }
                };
                if w < 0.0 {
                    return fail(Error::VALUE, cell, "A weight cannot be negative");
                }
                total += v * w;
                weight += w;
            }
        }
        if weight == 0.0 {
            return fail(Error::DIV, cell, "At least one weight must be above 0");
        }
        CalcResult::Number(total / weight)
    }

    /// `MARGINOFERROR(range, confidence)`: half the width of the confidence interval of the mean.
    pub(super) fn fn_marginoferror(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        if args.len() != 2 {
            return CalcResult::new_args_number_error(cell);
        }
        let confidence = match self.get_number(&args[1], cell) {
            Ok(c) => c,
            Err(e) => return e,
        };
        if confidence <= 0.0 || confidence >= 1.0 {
            return fail(Error::NUM, cell, "The confidence must be between 0 and 1");
        }
        let range = &args[..1];
        let spread = self.fn_stdev_s(range, cell);
        let count = self.evaluate_function(&Function::Count, range, cell);
        let (CalcResult::Number(spread), CalcResult::Number(count)) = (spread.clone(), count) else {
            return spread;
        };
        let args = [1.0 - confidence, spread, count].map(Node::NumberKind);
        self.evaluate_function(&Function::ConfidenceT, &args, cell)
    }

    /// `EPOCHTODATE(timestamp, [unit])`: 1 seconds, 2 milliseconds, 3 microseconds since 1970 UTC.
    pub(super) fn fn_epochtodate(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(1..=2).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        let unit = match self.whole(args, 1, 1, cell) {
            Ok(u) => u,
            Err(e) => return e,
        };
        let to_milliseconds = match unit {
            1 => 1000.0,
            2 => 1.0,
            3 => 0.001,
            _ => return fail(Error::NUM, cell, "The unit is 1, 2 or 3"),
        };
        self.for_each_place(&args[..1], cell, &|model, v| {
            let t = model.node_number(&v[0])?;
            let days = 25_569.0 + (t * to_milliseconds).trunc() / 86_400_000.0;
            if t < 0.0 || days > crate::constants::MAXIMUM_DATE_SERIAL_NUMBER as f64 + 1.0 {
                return Err(Error::NUM);
            }
            Ok(ArrayNode::Number(days))
        })
    }

    /// `TO_TEXT(value)`: a number as the cell shows it.
    pub(super) fn fn_to_text(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let format = self.compute_node_units(&args[0], &cell).map(|u| u.get_num_fmt());
        self.for_each_place(args, cell, &|model, v| match (&v[0], &format) {
            (ArrayNode::Number(n), Some(format)) => {
                let shown = format_number(*n, format, model.locale);
                Ok(ArrayNode::String(match shown.error {
                    None => shown.text,
                    Some(_) => format!("{n}"),
                }))
            }
            (ArrayNode::Number(n), None) => Ok(ArrayNode::String(format!("{n}"))),
            (other, _) => Ok(other.clone()),
        })
    }

    /// The format that a value of `FORMATNUMBER` asks for, when it is written in the formula.
    pub(crate) fn format_asked_for(args: &[Node]) -> Option<&str> {
        match given(args, 1) {
            Some(Node::StringKind(format)) => Some(format),
            _ => None,
        }
    }
}
