//! `GROUPBY` and `PIVOTBY`.

use std::{collections::HashMap, rc::Rc};

use super::{fail, given, Table};
use crate::{
    calc_result::CalcResult,
    cast::calc_result_to_array_node,
    expressions::{
        parser::{ArrayNode, Node},
        token::Error,
        types::CellReferenceIndex,
    },
    functions::{
        spill_functions::{cell_key, sort_key_cmp, CellKey},
        Function,
    },
    language::get_default_language,
    model::Model,
};

/// What a group's values are reduced with.
#[derive(Clone)]
struct Reducer {
    name: String,
    how: How,
    /// It also gets the values that the group is compared with (`PERCENTOF`).
    takes_all: bool,
}

#[derive(Clone)]
enum How {
    Function(Function),
    Lambda(CalcResult),
}

/// One row (or, for `PIVOTBY`, column) of the result.
#[derive(Clone)]
struct Entry {
    labels: Vec<ArrayNode>,
    /// The rows of the data in it, and those of the group one level up.
    rows: Vec<usize>,
    parent: Rc<Vec<usize>>,
}

/// How the rows, or the columns, of the result are made.
struct Axis<'t> {
    /// The fields to group by, one vector for each row of the data.
    fields: &'t [Vec<ArrayNode>],
    /// 0 no totals, 1 a grand total, 2 and more subtotals; negative: before the groups.
    depth: i64,
    /// Fields from 1, then columns of values; negative: descending.
    sort: Vec<i64>,
    /// Every combination of fields is its own group, not part of a hierarchy.
    flat: bool,
}

/// The data after its header row was taken off and the filter was applied.
struct Data {
    values: Table,
    reducers: Vec<Reducer>,
}

impl Data {
    /// How many columns of results there are.
    fn width(&self) -> usize {
        self.values.first().map_or(0, |r| r.len()) * self.reducers.len()
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Headers {
    None,
    Hidden,
    Made,
    Shown,
}

fn blank() -> ArrayNode {
    ArrayNode::String(String::new())
}

fn label(node: &ArrayNode) -> ArrayNode {
    match node {
        ArrayNode::Empty => blank(),
        other => other.clone(),
    }
}

/// The groups by one field of some rows, in the order they come.
fn split_by(fields: &[Vec<ArrayNode>], rows: &[usize], from: usize, to: usize) -> Vec<Vec<usize>> {
    let mut places: HashMap<Vec<CellKey>, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &row in rows {
        let key = fields[row][from..to].iter().map(cell_key).collect();
        let place = *places.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[place].push(row);
    }
    groups
}

impl<'a> Model<'a> {
    fn one_reducer(&mut self, node: &Node, cell: CellReferenceIndex) -> Result<Reducer, CalcResult> {
        if let Node::NamedVariableKind { name, id: None } = node {
            let plain = name.strip_prefix("_xleta.").unwrap_or(name);
            let found = self
                .language
                .functions
                .lookup(plain)
                .or_else(|| get_default_language().functions.lookup(plain));
            return match found {
                Some(function) => Ok(Reducer {
                    name: plain.to_uppercase(),
                    takes_all: function == Function::Percentof,
                    how: How::Function(function),
                }),
                None => Err(fail(Error::NAME, cell, "There is no such function")),
            };
        }
        match self.evaluate_node_in_context(node, cell) {
            CalcResult::Lambda(id) => {
                let takes_all = self.lambdas.get(&id).is_some_and(|(p, _)| p.len() == 2);
                Ok(Reducer {
                    name: "CUSTOM".to_string(),
                    how: How::Lambda(CalcResult::Lambda(id)),
                    takes_all,
                })
            }
            error @ CalcResult::Error { .. } => Err(error),
            _ => Err(fail(Error::VALUE, cell, "Expected a function, like SUM, or a LAMBDA")),
        }
    }

    fn reducers(&mut self, node: &Node, cell: CellReferenceIndex) -> Result<Vec<Reducer>, CalcResult> {
        if let Node::FunctionKind { kind: Function::Hstack, args } = node {
            return args.iter().map(|a| self.one_reducer(a, cell)).collect();
        }
        Ok(vec![self.one_reducer(node, cell)?])
    }

    /// The result of one reducer for a set of rows of one column.
    fn reduce(
        &mut self,
        data: &Data,
        column: usize,
        rows: &[usize],
        all: &[usize],
        cell: CellReferenceIndex,
    ) -> ArrayNode {
        let reducer = &data.reducers[column % data.reducers.len()];
        let column = column / data.reducers.len();
        let pick = |rows: &[usize]| -> Table {
            rows.iter().map(|r| vec![data.values[*r][column].clone()]).collect()
        };
        let mut tables = vec![pick(rows)];
        if reducer.takes_all {
            tables.push(pick(all));
        }
        let count: usize = tables.iter().map(|t| t.len()).sum();
        if !self.evaluation.spend(count as u64) {
            return ArrayNode::Error(Error::CALC);
        }
        let result = match &reducer.how {
            How::Function(function) => {
                let args: Vec<Node> = tables.into_iter().map(Node::ArrayKind).collect();
                self.evaluate_function(function, &args, cell)
            }
            How::Lambda(lambda) => {
                let args = tables.into_iter().map(CalcResult::Array).collect();
                self.call_lambda_with_values(lambda.clone(), args, cell)
            }
        };
        match result {
            CalcResult::Array(mut t) if t.len() == 1 && t[0].len() == 1 => t.remove(0).remove(0),
            CalcResult::Array(_) => ArrayNode::Error(Error::CALC),
            CalcResult::Range { left, right } if left == right => {
                calc_result_to_array_node(self.evaluate_cell(left))
            }
            CalcResult::Range { .. } | CalcResult::Lambda(_) => ArrayNode::Error(Error::CALC),
            other => calc_result_to_array_node(other),
        }
    }

    /// Orders the groups made at one level. `level` is none when the groups are of all fields.
    fn order_groups(
        &mut self,
        axis: &Axis,
        data: &Data,
        level: Option<usize>,
        groups: Vec<Vec<usize>>,
        cell: CellReferenceIndex,
    ) -> Vec<Vec<usize>> {
        let width = axis.fields.first().map_or(0, |f| f.len());
        let all: Vec<usize> = groups.iter().flatten().copied().collect();
        // The keys in order: of each, a value for every group and the direction
        let mut keys: Vec<(Vec<ArrayNode>, bool)> = Vec::new();
        let mut used = vec![false; width];
        for sort in &axis.sort {
            let index = sort.unsigned_abs() as usize - 1;
            if index < width {
                if level.is_none_or(|l| l == index) {
                    used[index] = true;
                    keys.push((groups.iter().map(|g| axis.fields[g[0]][index].clone()).collect(), *sort > 0));
                }
            } else {
                let column = index - width;
                let values = groups.iter().map(|g| self.reduce(data, column, g, &all, cell)).collect();
                keys.push((values, *sort > 0));
            }
        }
        for (index, used) in used.iter().enumerate() {
            if !used && level.is_none_or(|l| l == index) {
                keys.push((groups.iter().map(|g| axis.fields[g[0]][index].clone()).collect(), true));
            }
        }
        let mut order: Vec<usize> = (0..groups.len()).collect();
        order.sort_by(|a, b| {
            keys.iter()
                .map(|(values, ascending)| sort_key_cmp(&values[*a], &values[*b], *ascending, cell))
                .find(|o| o.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut groups: Vec<Option<Vec<usize>>> = groups.into_iter().map(Some).collect();
        order.into_iter().filter_map(|i| groups[i].take()).collect()
    }

    fn add_level(
        &mut self,
        axis: &Axis,
        data: &Data,
        level: usize,
        rows: &[usize],
        entries: &mut Vec<Entry>,
        cell: CellReferenceIndex,
    ) {
        let width = axis.fields.first().map_or(0, |f| f.len());
        let parent = Rc::new(rows.to_vec());
        let groups = split_by(axis.fields, rows, level, level + 1);
        let groups = self.order_groups(axis, data, Some(level), groups, cell);
        for group in groups {
            let mut labels: Vec<ArrayNode> = axis.fields[group[0]].iter().map(label).collect();
            if level + 1 == width {
                entries.push(Entry { labels, rows: group, parent: parent.clone() });
                continue;
            }
            labels[level + 1..].fill(blank());
            let shown = level as i64 + 2 <= axis.depth.abs();
            let total = shown.then(|| Entry {
                labels,
                rows: group.clone(),
                parent: parent.clone(),
            });
            let at = entries.len();
            self.add_level(axis, data, level + 1, &group, entries, cell);
            if let Some(total) = total {
                if axis.depth < 0 {
                    entries.insert(at, total);
                } else {
                    entries.push(total);
                }
            }
        }
    }

    fn axis_entries(
        &mut self,
        axis: &Axis,
        data: &Data,
        rows: &[usize],
        cell: CellReferenceIndex,
    ) -> Vec<Entry> {
        let width = axis.fields.first().map_or(0, |f| f.len());
        let parent = Rc::new(rows.to_vec());
        let mut entries = Vec::new();
        if axis.flat {
            let groups = split_by(axis.fields, rows, 0, width);
            for group in self.order_groups(axis, data, None, groups, cell) {
                entries.push(Entry {
                    labels: axis.fields[group[0]].iter().map(label).collect(),
                    rows: group,
                    parent: parent.clone(),
                });
            }
        } else {
            self.add_level(axis, data, 0, rows, &mut entries, cell);
        }
        if axis.depth != 0 {
            let name = if axis.depth.abs() > 1 { "Grand Total" } else { "Total" };
            let mut labels = vec![blank(); width];
            labels[0] = ArrayNode::String(name.to_string());
            let total = Entry {
                labels,
                rows: rows.to_vec(),
                parent: parent.clone(),
            };
            if axis.depth < 0 {
                entries.insert(0, total);
            } else {
                entries.push(total);
            }
        }
        entries
    }

    /// The argument for the depth of the totals. Left out: as deep as there are fields, but not
    /// deeper than subtotals.
    fn total_depth(
        &mut self,
        args: &[Node],
        index: usize,
        fields: usize,
        flat: bool,
        cell: CellReferenceIndex,
    ) -> Result<i64, CalcResult> {
        let most = if flat { 1 } else { fields as i64 };
        let depth = self.whole(args, index, most.min(2), cell)?;
        if depth.abs() > most {
            return Err(fail(Error::VALUE, cell, "The total depth is more than there are fields to group by"));
        }
        Ok(depth)
    }

    fn sort_order(
        &mut self,
        args: &[Node],
        index: usize,
        columns: usize,
        cell: CellReferenceIndex,
    ) -> Result<Vec<i64>, CalcResult> {
        let Some(arg) = given(args, index) else {
            return Ok(Vec::new());
        };
        let mut sort = Vec::new();
        for v in self.table_of(arg, cell)?.iter().flatten() {
            let n = self
                .node_number(v)
                .map_err(|e| CalcResult::new_error(e, cell, "The sort order is a number".to_string()))?
                .trunc();
            if n == 0.0 || !n.is_finite() || n.abs() > columns as f64 {
                return Err(fail(Error::VALUE, cell, "The sort order names a column that is not there"));
            }
            sort.push(n as i64);
        }
        Ok(sort)
    }

    /// Whether the data has a header row, and whether the result shows one.
    fn headers(
        &mut self,
        args: &[Node],
        index: usize,
        values: &Table,
        levels: usize,
        cell: CellReferenceIndex,
    ) -> Result<Headers, CalcResult> {
        if given(args, index).is_none() {
            let first = values.first().and_then(|r| r.first());
            let second = values.get(1).and_then(|r| r.first());
            let present = matches!(
                (first, second),
                (Some(ArrayNode::String(_)), Some(ArrayNode::Number(_)))
            );
            return Ok(match (present, levels > 1) {
                (false, _) => Headers::None,
                (true, false) => Headers::Hidden,
                (true, true) => Headers::Shown,
            });
        }
        Ok(match self.whole(args, index, 0, cell)? {
            0 => Headers::None,
            1 => Headers::Hidden,
            2 => Headers::Made,
            3 => Headers::Shown,
            _ => return Err(fail(Error::VALUE, cell, "The field headers are a number from 0 to 3")),
        })
    }

    /// The rows of the data that the filter keeps.
    fn filtered(
        &mut self,
        args: &[Node],
        index: usize,
        rows: usize,
        header: bool,
        cell: CellReferenceIndex,
    ) -> Result<Vec<usize>, CalcResult> {
        let mut keep: Vec<usize> = (0..rows).collect();
        if let Some(arg) = given(args, index) {
            let mut filter: Vec<ArrayNode> = self.table_of(arg, cell)?.into_iter().flatten().collect();
            if header && filter.len() == rows + 1 {
                filter.remove(0);
            }
            if filter.len() != rows {
                return Err(fail(Error::VALUE, cell, "The filter must have one value for each row"));
            }
            let mut kept = Vec::new();
            for (i, v) in filter.iter().enumerate() {
                match self.node_number(v) {
                    Ok(n) if n != 0.0 => kept.push(i),
                    Ok(_) => {}
                    Err(e) => return Err(CalcResult::new_error(e, cell, String::new())),
                }
            }
            keep = kept;
        }
        if keep.is_empty() {
            return Err(fail(Error::CALC, cell, "No rows are left"));
        }
        Ok(keep)
    }

    /// `GROUPBY(row_fields, values, function, [field_headers], [total_depth], [sort_order],
    /// [filter_array], [field_relationship])`
    pub(super) fn fn_groupby(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(3..=8).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        match self.groupby(args, cell) {
            Ok(table) => self.array_result(table, cell),
            Err(e) => e,
        }
    }

    fn groupby(&mut self, args: &[Node], cell: CellReferenceIndex) -> Result<Table, CalcResult> {
        let mut fields = self.table_of(&args[0], cell)?;
        let mut values = self.table_of(&args[1], cell)?;
        let reducers = self.reducers(&args[2], cell)?;
        if fields.len() != values.len() || fields.iter().any(|f| f.is_empty()) {
            return Err(fail(Error::VALUE, cell, "The fields and the values must have the same number of rows"));
        }
        let levels = fields[0].len();
        let headers = self.headers(args, 3, &values, levels, cell)?;
        let in_data = matches!(headers, Headers::Hidden | Headers::Shown);
        let names = in_data.then(|| (fields.remove(0), values.remove(0)));
        let flat = match self.whole(args, 7, 0, cell)? {
            0 => false,
            1 => true,
            _ => return Err(fail(Error::VALUE, cell, "The field relationship is 0 or 1")),
        };
        let rows = self.filtered(args, 6, values.len(), in_data, cell)?;
        let data = Data { values, reducers };
        let width = data.width();
        let axis = Axis {
            depth: self.total_depth(args, 4, levels, flat, cell)?,
            sort: self.sort_order(args, 5, levels + width, cell)?,
            fields: &fields,
            flat,
        };
        let entries = self.axis_entries(&axis, &data, &rows, cell);

        let mut result: Table = Vec::with_capacity(entries.len() + 2);
        let of_value = width / data.reducers.len();
        match (headers, names) {
            (Headers::Shown, Some((fields, values))) => {
                let mut row: Vec<ArrayNode> = fields.iter().map(label).collect();
                for v in &values {
                    row.extend(std::iter::repeat_n(label(v), data.reducers.len()));
                }
                result.push(row);
            }
            (Headers::Made, _) => {
                let mut row: Vec<ArrayNode> =
                    (1..=levels).map(|i| ArrayNode::String(format!("Row Field {i}"))).collect();
                for i in 1..=of_value {
                    let name = ArrayNode::String(format!("Value {i}"));
                    row.extend(std::iter::repeat_n(name, data.reducers.len()));
                }
                result.push(row);
            }
            _ => {}
        }
        if data.reducers.len() > 1 {
            let mut row = vec![blank(); levels];
            for _ in 0..of_value {
                row.extend(data.reducers.iter().map(|r| ArrayNode::String(r.name.clone())));
            }
            result.push(row);
        }
        for entry in entries {
            let mut row = entry.labels;
            for column in 0..width {
                row.push(self.reduce(&data, column, &entry.rows, &rows, cell));
            }
            result.push(row);
        }
        Ok(result)
    }

    /// `PIVOTBY(row_fields, col_fields, values, function, [field_headers], [row_total_depth],
    /// [row_sort_order], [col_total_depth], [col_sort_order], [filter_array], [relative_to])`
    pub(super) fn fn_pivotby(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if !(4..=11).contains(&args.len()) {
            return CalcResult::new_args_number_error(cell);
        }
        match self.pivotby(args, cell) {
            Ok(table) => self.array_result(table, cell),
            Err(e) => e,
        }
    }

    fn pivotby(&mut self, args: &[Node], cell: CellReferenceIndex) -> Result<Table, CalcResult> {
        let mut row_fields = self.table_of(&args[0], cell)?;
        let mut column_fields = self.table_of(&args[1], cell)?;
        let mut values = self.table_of(&args[2], cell)?;
        let reducers = self.reducers(&args[3], cell)?;
        if row_fields.len() != values.len()
            || column_fields.len() != values.len()
            || row_fields.iter().chain(&column_fields).any(|f| f.is_empty())
        {
            return Err(fail(Error::VALUE, cell, "The fields and the values must have the same number of rows"));
        }
        let (row_levels, column_levels) = (row_fields[0].len(), column_fields[0].len());
        let headers = self.headers(args, 4, &values, row_levels.max(column_levels), cell)?;
        let in_data = matches!(headers, Headers::Hidden | Headers::Shown);
        let names = in_data.then(|| (row_fields.remove(0), column_fields.remove(0), values.remove(0)));
        let relative_to = self.whole(args, 10, 0, cell)?;
        if !(0..=4).contains(&relative_to) {
            return Err(fail(Error::VALUE, cell, "PIVOTBY: relative_to is a number from 0 to 4"));
        }
        let rows = self.filtered(args, 9, values.len(), in_data, cell)?;
        let data = Data { values, reducers };
        let width = data.width();
        let row_axis = Axis {
            depth: self.total_depth(args, 5, row_levels, false, cell)?,
            sort: self.sort_order(args, 6, row_levels + width, cell)?,
            fields: &row_fields,
            flat: false,
        };
        let column_axis = Axis {
            depth: self.total_depth(args, 7, column_levels, false, cell)?,
            sort: self.sort_order(args, 8, column_levels + width, cell)?,
            fields: &column_fields,
            flat: false,
        };
        let down = self.axis_entries(&row_axis, &data, &rows, cell);
        let across = self.axis_entries(&column_axis, &data, &rows, cell);
        if let Some((error, message)) = crate::functions::math_and_trigonometry::array_size::check_array_size(
            down.len() + column_levels + 2,
            row_levels + across.len() * width,
        ) {
            return Err(CalcResult::new_error(error, cell, message));
        }

        let (row_names, column_names, value_names) = match (headers, names) {
            (Headers::Shown, Some((r, c, v))) => {
                let labels = |t: Vec<ArrayNode>| t.iter().map(label).collect::<Vec<_>>();
                (labels(r), labels(c), labels(v))
            }
            (Headers::Made, _) => {
                let numbered = |what: &str, n: usize| {
                    (1..=n).map(|i| ArrayNode::String(format!("{what} {i}"))).collect::<Vec<_>>()
                };
                (
                    numbered("Row Field", row_levels),
                    numbered("Column Field", column_levels),
                    numbered("Value", width / data.reducers.len()),
                )
            }
            _ => (Vec::new(), Vec::new(), Vec::new()),
        };

        let mut result: Table = Vec::with_capacity(down.len() + column_levels + 2);
        let corner = || vec![blank(); row_levels];
        if !column_names.is_empty() {
            let mut row = corner();
            row.extend(column_names);
            row.resize(row_levels + across.len() * width, blank());
            row.truncate(row_levels + across.len() * width);
            result.push(row);
        }
        for level in 0..column_levels {
            let mut row = corner();
            for entry in &across {
                row.extend(std::iter::repeat_n(entry.labels[level].clone(), width));
            }
            result.push(row);
        }
        if width > 1 {
            // Which value, or which function, a column is
            let mut row = corner();
            for _ in &across {
                for column in 0..width {
                    let reducer = &data.reducers[column % data.reducers.len()];
                    let value = value_names.get(column / data.reducers.len());
                    row.push(match value {
                        Some(v) if data.reducers.len() == 1 => v.clone(),
                        _ => ArrayNode::String(reducer.name.clone()),
                    });
                }
            }
            result.push(row);
        }
        if let Some(last) = result.last_mut() {
            for (place, name) in last.iter_mut().zip(row_names) {
                *place = name;
            }
        }

        // The columns that each row of the data is in
        let mut columns_of: Vec<Vec<usize>> = vec![Vec::new(); data.values.len()];
        for (i, entry) in across.iter().enumerate() {
            for row in &entry.rows {
                columns_of[*row].push(i);
            }
        }
        let common = |a: &[usize], b: &[usize]| -> Vec<usize> {
            let b: std::collections::HashSet<usize> = b.iter().copied().collect();
            a.iter().copied().filter(|r| b.contains(r)).collect()
        };
        let compared = data.reducers.iter().any(|r| r.takes_all);
        for entry in &down {
            let mut parts: Vec<Vec<usize>> = vec![Vec::new(); across.len()];
            for row in &entry.rows {
                for column in &columns_of[*row] {
                    parts[*column].push(*row);
                }
            }
            let mut row = entry.labels.clone();
            for (part, column) in parts.iter().zip(&across) {
                if part.is_empty() {
                    row.extend(std::iter::repeat_n(blank(), width));
                    continue;
                }
                let all = match relative_to {
                    _ if !compared => Vec::new(),
                    0 => column.rows.clone(),
                    1 => entry.rows.clone(),
                    2 => rows.clone(),
                    3 => common(&column.parent, &entry.rows),
                    _ => common(&entry.parent, &column.rows),
                };
                for i in 0..width {
                    row.push(self.reduce(&data, i, part, &all, cell));
                }
            }
            result.push(row);
        }
        Ok(result)
    }
}
