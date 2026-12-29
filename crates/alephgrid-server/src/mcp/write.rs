//! The tools that change a workbook. Each one turns its arguments into the workbook's own
//! operations (`alephgrid_core::SheetOp`) and hands them to `governance::direct::submit`, which
//! decides whether they apply at once or wait. No tool has an argument about that.

use alephgrid_core::reports::Measure;
use alephgrid_core::{CellArea, CellWrite, ChartPatch, ChartSource, SheetChart, SheetOp, StylePatch};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::{arg, cell_ref, obj, range_of, tool_err, Agent, ToolError};
use crate::governance::direct::{self, Change};
use crate::state::Shared;

type Asked<T> = std::result::Result<T, ToolError>;

const NAMES: &[&str] = &[
    "write_cells", "format_range", "add_sheet", "add_column", "set_view", "create_chart", "update_chart", "create_summary", "delete_rows", "delete_columns", "delete_sheet", "undo_step",
];

pub fn is(name: &str) -> bool {
    NAMES.contains(&name)
}

fn change(name: &str, title: &str, description: &str, destructive: bool, mut props: Value, required: &[&str]) -> Value {
    props["workbook"] = json!({ "type": "string", "description": "Workbook id from list_workbooks" });
    props["operation_id"] = json!({ "type": "string", "maxLength": 64, "description": "A new id for each change you intend; the same one when you retry it" });
    let mut need = vec!["workbook", "operation_id"];
    if name != "undo_step" {
        props["label"] = json!({ "type": "string", "maxLength": 200, "description": "What this change does, in a few words people read: “Add a margin column”" });
        props["run"] = json!({ "type": "string", "maxLength": 64, "description": "A name for the task this change belongs to" });
        need.push("label");
    }
    need.extend(required);
    json!({ "name": name, "title": title, "description": description, "inputSchema": obj(props, &need),
            "annotations": { "readOnlyHint": false, "destructiveHint": destructive, "idempotentHint": true, "openWorldHint": false, "title": title } })
}

/// One value of a cell. Alternatives of one type each: some clients reject a list of types.
fn scalar(more: &[Value], description: &str) -> Value {
    let mut any = vec![json!({ "type": "string" }), json!({ "type": "number" }), json!({ "type": "boolean" }), json!({ "type": "null" })];
    any.extend_from_slice(more);
    json!({ "anyOf": any, "description": description })
}

fn filters() -> Value {
    let list = json!({ "type": "array", "items": scalar(&[], "A value") });
    json!({ "type": "array", "description": "Every filter must hold", "items": { "type": "object", "properties": { "column": { "type": "string" },
        "op": { "type": "string", "enum": ["eq", "neq", "gt", "gte", "lt", "lte", "contains", "not_contains", "starts_with", "is_empty", "not_empty", "in"] },
        "value": scalar(&[list], "Compared with the cell value (a list for in); not needed for is_empty and not_empty") }, "required": ["column", "op"] } })
}

fn values() -> Value {
    json!({ "type": "array", "minItems": 1, "items": { "type": "object", "properties": { "aggregate": { "type": "string", "enum": ["count", "sum", "average", "min", "max", "count_distinct"] },
        "column": { "type": "string", "description": "The column to aggregate; not needed for count" }, "name": { "type": "string", "description": "Its heading" } }, "required": ["aggregate"] } })
}

pub fn tools() -> Vec<Value> {
    let sheet = json!({ "type": "string", "description": "Sheet name" });
    let table = json!({ "type": "string", "description": "Table name" });
    let kinds = json!({ "type": "string", "enum": alephgrid_core::sheetcharts::CHART_KINDS });
    let place = json!({ "type": "string", "description": "Top-left cell, e.g. H2" });
    vec![
        change("write_cells", "Write cells", "Type values and formulas into cells of a sheet, as a person would: “=SUM(B2:B9)” is a formula. Send `values` (rows from the cell `start`) or `cells`, at most 100,000 cells. \
In a Table, row 1 is its column names, cells take values only, and rows after its last record add records. Formulas can read Tables: =SUM(orders[amount]). Values written into cells formatted as Text are kept as text.", false,
            json!({ "sheet": sheet, "start": { "type": "string", "description": "Top-left cell of `values`, e.g. B2" },
                "values": { "type": "array", "items": { "type": "array", "items": scalar(&[], "A value or a formula; null clears the cell") }, "description": "Rows of cells; null clears a cell" },
                "cells": { "type": "array", "items": { "type": "object", "properties": { "cell": { "type": "string" }, "value": scalar(&[], "A value or a formula; null clears the cell") }, "required": ["cell", "value"] } } }), &["sheet"]),
        change("format_range", "Format a range", "Set the format of ordinary cells (at most 100,000). Give only what should change.", false,
            json!({ "sheet": sheet, "range": { "type": "string", "description": "e.g. A1:D1" }, "bold": { "type": "boolean" }, "italic": { "type": "boolean" }, "underline": { "type": "boolean" }, "strike": { "type": "boolean" },
                "color": { "type": "string", "description": "Text color, #RRGGBB" }, "fill": { "type": "string", "description": "Cell color, #RRGGBB" }, "font_size": { "type": "integer", "minimum": 6, "maximum": 96 },
                "align": { "type": "string", "enum": ["general", "left", "center", "right"] }, "vertical_align": { "type": "string", "enum": ["top", "center", "bottom"] }, "wrap": { "type": "boolean" },
                "number_format": { "type": "string", "description": "e.g. #,##0.00 or yyyy-mm-dd" } }), &["sheet", "range"]),
        change("add_sheet", "Add a sheet", "Add an empty sheet at the end.", false, json!({ "name": { "type": "string" } }), &["name"]),
        change("add_column", "Add a column to a Table", "Add a column to a Table: calculated for every record from a spreadsheet formula ([@amount] is the column amount of the same record), or empty, of a type.", false,
            json!({ "table": table, "name": { "type": "string" }, "formula": { "type": "string", "description": "e.g. =[@price]*[@quantity]" }, "type": { "type": "string", "description": "VARCHAR (text), BIGINT, DOUBLE, DECIMAL(18,2), BOOLEAN, DATE or TIMESTAMP; not with a formula" } }), &["table", "name"]),
        change("set_view", "Sort and filter a Table", "Set the sort and the filters everyone sees a Table with. What you leave out is cleared; the data does not change.", false,
            json!({ "table": table, "sort": { "type": "array", "items": { "type": "object", "properties": { "column": { "type": "string" }, "desc": { "type": "boolean" } }, "required": ["column"] } }, "filters": filters() }), &["table"]),
        change("create_chart", "Create a chart", "Place a chart on a sheet. It draws a range (first column categories, first row series names) or a Table grouped by a column. A histogram counts the numbers of one column: a range of one column, or a table with that column as group_by and no values. Without values, box, scatter and bubble charts read single records of a Table: group_by names the columns (box: a group if any, then the numbers; scatter: across, up; bubble: across, up, size).", false,
            json!({ "sheet": sheet, "kind": kinds, "title": { "type": "string" }, "range": { "type": "string", "description": "The cells it draws, e.g. A1:C13" }, "table": table, "group_by": { "type": "array", "items": { "type": "string" } }, "values": values(), "filters": filters(),
                "at": place, "width": { "type": "integer", "minimum": 160, "maximum": 2000 }, "height": { "type": "integer", "minimum": 120, "maximum": 2000 } }), &["sheet", "kind", "at"]),
        change("update_chart", "Change a chart", "Change a chart that describe_workbook lists. Give only what should change.", false,
            json!({ "sheet": sheet, "chart": { "type": "string", "description": "Its id from describe_workbook" }, "kind": kinds, "title": { "type": "string" }, "range": { "type": "string" }, "at": place,
                "width": { "type": "integer", "minimum": 160, "maximum": 2000 }, "height": { "type": "integer", "minimum": 120, "maximum": 2000 } }), &["sheet", "chart"]),
        change("create_summary", "Create a summary", "Group a Table and write the result with totals: on a new sheet, or on `sheet` from the cell `at`. Its numbers are formulas over the Table when it is small enough.", false,
            json!({ "table": table, "title": { "type": "string", "maxLength": 100 }, "group_by": { "type": "array", "minItems": 1, "items": { "type": "string" } }, "values": values(), "filters": filters(), "sheet": sheet, "at": place }), &["table", "title", "group_by", "values"]),
        change("delete_rows", "Delete rows", "Delete rows of a sheet's ordinary cells (`sheet`), or records of a Table by the rows they are shown in (`table`). Always waits for a person.", true,
            json!({ "sheet": sheet, "table": table, "rows": { "type": "string", "description": "Row numbers, e.g. 5:9 or 7" } }), &["rows"]),
        change("delete_columns", "Delete columns", "Delete columns of a sheet's ordinary cells (`sheet` and `columns`), or one column of a Table (`table` and `column`). Always waits for a person.", true,
            json!({ "sheet": sheet, "columns": { "type": "string", "description": "Column letters, e.g. C:E or C" }, "table": table, "column": { "type": "string", "description": "Column name" } }), &[]),
        change("delete_sheet", "Delete a sheet", "Delete a sheet without a Table. Always waits for a person.", true, json!({ "sheet": sheet }), &["sheet"]),
        change("undo_step", "Undo a step", "Take back a step this connection made, unless later work is in the way.", false, json!({ "step": { "type": "integer", "description": "The step a change answered with" } }), &["step"]),
    ]
}

/// An argument read as `T`; absent is its default.
fn read<T: DeserializeOwned + Default>(args: &Value, key: &str, hint: &'static str) -> Asked<T> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| tool_err(format!("{key}: {e}"), hint)),
    }
}

fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn cell(s: &str) -> Asked<(u32, u32)> {
    cell_ref(s).ok_or_else(|| tool_err(format!("{s:?} is not a cell"), "write a cell as B2"))
}

fn area(s: &str) -> Asked<CellArea> {
    let (r0, c0, r1, c1) = range_of(s).ok_or_else(|| tool_err(format!("{s:?} is not a range"), "write a range as A1:D20"))?;
    Ok(CellArea { row: r0, column: c0, rows: r1 - r0 + 1, columns: c1 - c0 + 1 })
}

/// What a person would type for a value.
fn typed(v: &Value) -> Asked<String> {
    Ok(match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string().to_uppercase(),
        Value::Number(n) => n.to_string(),
        _ => return Err(tool_err("a cell takes text, a number, true, false or null", "send one plain value per cell")),
    })
}

/// `5:9` as (first, count), zero-based.
fn numbers(s: &str) -> Asked<(u64, u64)> {
    let bad = || tool_err(format!("{s:?} does not name rows"), "write row numbers as 5:9, or 7");
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let (a, b): (u64, u64) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
    if a == 0 || b < a {
        return Err(bad());
    }
    Ok((a - 1, b - a + 1))
}

fn cells(args: &Value) -> Asked<Vec<CellWrite>> {
    let mut out = Vec::new();
    if let Some(rows) = args.get("values").filter(|v| !v.is_null()) {
        let rows = rows.as_array().ok_or_else(|| tool_err("values is a list of rows", "send [[\"a\", 1], [\"b\", 2]]"))?;
        let (r0, c0) = cell(arg(args, "start")?)?;
        for (i, row) in rows.iter().enumerate() {
            let row = row.as_array().ok_or_else(|| tool_err("each row of values is a list", "send [[\"a\", 1], [\"b\", 2]]"))?;
            for (j, v) in row.iter().enumerate() {
                out.push(CellWrite { row: r0 as u64 + i as u64, column: c0.saturating_add(j as u32), value: typed(v)? });
            }
        }
    }
    for c in args.get("cells").and_then(Value::as_array).into_iter().flatten() {
        let (row, column) = cell(c["cell"].as_str().unwrap_or(""))?;
        out.push(CellWrite { row: row as u64, column, value: typed(&c["value"])? });
    }
    if out.is_empty() {
        return Err(tool_err("there are no cells to write", "send start and values, or cells"));
    }
    Ok(out)
}

fn source(args: &Value) -> Asked<ChartSource> {
    #[derive(serde::Deserialize)]
    struct Of {
        aggregate: alephgrid_core::Aggregate,
        column: Option<String>,
        name: Option<String>,
    }
    let hint = "values is a list of {aggregate, column}, e.g. [{\"aggregate\": \"sum\", \"column\": \"amount\"}]";
    let of: Vec<Of> = read(args, "values", hint)?;
    if of.is_empty() && !args.get("kind").and_then(Value::as_str).is_some_and(|k| alephgrid_core::chartdata::RECORD_KINDS.contains(&k)) {
        return Err(tool_err("values is required with a table", hint));
    }
    let word = |a: &alephgrid_core::Aggregate| json!(a).as_str().unwrap_or("").replace('_', " ");
    let measures = of
        .into_iter()
        .map(|o| {
            let name = o.name.unwrap_or_else(|| o.column.as_ref().map_or_else(|| word(&o.aggregate), |c| format!("{} of {c}", word(&o.aggregate))));
            Measure { name, aggregate: o.aggregate, value: o.column }
        })
        .collect();
    Ok(ChartSource { table: arg(args, "table")?.to_string(), groups: read(args, "group_by", "a list of column names")?, measures, filters: read(args, "filters", "each filter is {column, op, value}")? })
}

/// The workbook's operation for a tool call.
fn op_of(name: &str, args: &Value) -> Asked<SheetOp> {
    let sheet = || arg(args, "sheet").map(str::to_string);
    let table = || arg(args, "table").map(str::to_string);
    let size = |key: &str| args.get(key).and_then(Value::as_u64).map(|n| n.min(u32::MAX as u64) as u32);
    Ok(match name {
        "write_cells" => SheetOp::WriteCells { sheet: sheet()?, cells: cells(args)? },
        "format_range" => {
            let flag = |key: &str| args.get(key).and_then(Value::as_bool);
            let style = StylePatch {
                b: flag("bold"),
                i: flag("italic"),
                u: flag("underline"),
                s: flag("strike"),
                color: text(args, "color"),
                fill: text(args, "fill"),
                size: args.get("font_size").and_then(Value::as_i64).map(|n| n.clamp(0, 1_000) as i32),
                h: text(args, "align"),
                v: text(args, "vertical_align"),
                wrap: flag("wrap"),
                num_fmt: text(args, "number_format"),
                ..Default::default()
            };
            SheetOp::Format { sheet: sheet()?, area: area(arg(args, "range")?)?, style }
        }
        "add_sheet" => SheetOp::AddSheet { name: arg(args, "name")?.trim().to_string() },
        "add_column" => SheetOp::AddColumn { table: table()?, name: arg(args, "name")?.trim().to_string(), sql_type: text(args, "type"), formula: text(args, "formula") },
        "set_view" => SheetOp::SetView { table: table()?, sort: read(args, "sort", "each sort key is {column, desc}")?, filters: read(args, "filters", "each filter is {column, op, value}")? },
        "create_chart" => {
            let (row, column) = cell(arg(args, "at")?)?;
            let source = if text(args, "table").is_some() { Some(source(args)?) } else { None };
            let data = match (text(args, "range"), &source) {
                (Some(r), None) => area(&r)?,
                // A chart of a Table keeps no range; the smallest one stands in.
                (None, Some(_)) => CellArea { row: 0, column: 0, rows: 2, columns: 2 },
                _ => return Err(tool_err("a chart draws a range or a table", "send range, or table with group_by and values")),
            };
            let chart = SheetChart {
                chart: crate::auth::random_id(),
                kind: arg(args, "kind")?.to_string(),
                title: text(args, "title").unwrap_or_default(),
                data,
                row,
                column,
                width: size("width").unwrap_or(560),
                height: size("height").unwrap_or(320),
                options: None,
                source,
                data_sheet: None,
                fill: None,
            };
            SheetOp::CreateChart { sheet: sheet()?, chart }
        }
        "update_chart" => {
            let at = text(args, "at").map(|a| cell(&a)).transpose()?;
            let set = ChartPatch {
                kind: text(args, "kind"),
                title: args.get("title").and_then(Value::as_str).map(str::to_string),
                data: text(args, "range").map(|r| area(&r)).transpose()?,
                row: at.map(|a| a.0),
                column: at.map(|a| a.1),
                width: size("width"),
                height: size("height"),
                options: None,
            };
            SheetOp::UpdateChart { sheet: sheet()?, chart: arg(args, "chart")?.to_string(), set }
        }
        "create_summary" => {
            let (row, column) = text(args, "at").map(|a| cell(&a)).transpose()?.unwrap_or((0, 0));
            SheetOp::CreateSummary { source: source(args)?, title: arg(args, "title")?.trim().to_string(), sheet: text(args, "sheet"), row, column }
        }
        "delete_rows" => {
            let (first, count) = numbers(arg(args, "rows")?)?;
            match (text(args, "sheet"), text(args, "table")) {
                (_, Some(table)) if first == 0 => return Err(tool_err(format!("row 1 holds the column names of {table:?}"), "records start in row 2")),
                (_, Some(table)) => SheetOp::DeleteRecords { table, row: first - 1, count },
                (Some(sheet), None) => {
                    let small = |n: u64| u32::try_from(n).map_err(|_| tool_err("these rows are outside the sheet", "name rows of the sheet"));
                    SheetOp::DeleteRows { sheet, row: small(first)?, count: small(count)? }
                }
                (None, None) => return Err(tool_err("say where: sheet or table", "sheet deletes ordinary rows, table deletes records")),
            }
        }
        "delete_columns" => match (text(args, "table"), text(args, "columns")) {
            (Some(table), _) => SheetOp::DeleteColumn { table, column: arg(args, "column")?.to_string() },
            (None, Some(letters)) => {
                let (a, b) = letters.split_once(':').unwrap_or((&letters, &letters));
                let ((_, a), (_, b)) = (cell(&format!("{}1", a.trim()))?, cell(&format!("{}1", b.trim()))?);
                SheetOp::DeleteColumns { sheet: sheet()?, column: a.min(b), count: a.abs_diff(b) + 1 }
            }
            (None, None) => return Err(tool_err("say which columns", "send sheet and columns, or table and column")),
        },
        "delete_sheet" => SheetOp::DeleteSheet { sheet: sheet()? },
        _ => return Err(tool_err(format!("unknown tool {name:?}"), "tools/list names the tools")),
    })
}

pub async fn call(state: &Shared, agent: &Agent, name: &str, args: &Value) -> Asked<Value> {
    let (wb, operation_id) = (arg(args, "workbook")?.to_string(), arg(args, "operation_id")?.to_string());
    let (s, a, w) = (state.clone(), agent.clone(), wb.clone());
    // Not visible is "not found", before anything else is said.
    let details = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        a.workbook(&s, &w)?;
        a.token.as_ref().map(|t| crate::integrations::authz::for_token(&s, t)).transpose().map(Option::flatten)
    })
    .await
    .map_err(|e| tool_err(e.to_string(), "try again"))??;
    if name == "undo_step" {
        if details.is_some() {
            return Err(tool_err("this agent's token only proposes", "ask a person to undo the step"));
        }
        let step = args.get("step").and_then(Value::as_u64).ok_or_else(|| tool_err("step is required", "send the step a change answered with"))?;
        return Ok(direct::undo(state, &agent.conn, &agent.principal, &wb, step, &operation_id).await?);
    }
    let op = op_of(name, args)?;
    if let Some(d) = &details {
        let batch = alephgrid_core::ChangeOp::Batch { ops: vec![op.clone()] };
        crate::integrations::authz::check_before(Some(d), &wb, &batch).map_err(|e| tool_err(e, "ask for a token whose authorization_details cover this change"))?;
        if crate::integrations::authz::needs_preview(d, &batch) {
            return Err(tool_err("this token is limited to certain tables or rows, which does not cover changes to sheets", "ask for a token without those limits"));
        }
    }
    let c = Change { ops: vec![op], label: arg(args, "label")?.to_string(), operation_id, run: text(args, "run"), proposes_only: details.is_some() };
    Ok(direct::submit(state, &agent.conn, &agent.principal, &wb, c).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_become_operations() {
        assert_eq!(numbers("5:9").ok(), Some((4, 5)));
        assert_eq!(numbers("7").ok(), Some((6, 1)));
        assert!(numbers("0").is_err() && numbers("9:5").is_err() && numbers("a").is_err());
        let c = cells(&json!({ "start": "B2", "values": [["a", 1.5], [null, true]] })).ok().unwrap();
        assert_eq!(c.iter().map(|c| (c.row, c.column, c.value.as_str())).collect::<Vec<_>>(), [(1, 1, "a"), (1, 2, "1.5"), (2, 1, ""), (2, 2, "TRUE")]);
        assert!(matches!(op_of("delete_rows", &json!({ "table": "t", "rows": "2" })), Ok(SheetOp::DeleteRecords { row: 0, count: 1, .. })));
        assert!(op_of("delete_rows", &json!({ "table": "t", "rows": "1:3" })).is_err());
        assert!(matches!(op_of("delete_columns", &json!({ "sheet": "s", "columns": "C:E" })), Ok(SheetOp::DeleteColumns { column: 2, count: 3, .. })));
    }
}
