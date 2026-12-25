//! The built-in templates (File → New from template). Each is made as a real workbook, through
//! the same calls a person's changes use, so everything in it can be changed like any other.

use alephgrid_core::sheets::SheetInput;
use alephgrid_core::{Mutation, Workbook};
use anyhow::{anyhow, Result};
use serde::Serialize;
use serde_json::{json, Value};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
pub struct BuiltInTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
}

pub const BUILT_IN: &[BuiltInTemplate] = &[
    BuiltInTemplate { id: "budget", name: "Monthly budget", about: "Planned and actual amounts by category, with what is left" },
    BuiltInTemplate { id: "invoice", name: "Invoice", about: "Lines, tax and a total, with the date it is due" },
    BuiltInTemplate { id: "project", name: "Project tracker", about: "Tasks with owners, dates, a status and how far each is" },
    BuiltInTemplate { id: "sales", name: "Sales pipeline", about: "Deals by stage, weighted by how likely each is" },
    BuiltInTemplate { id: "timesheet", name: "Timesheet", about: "Hours by day, with breaks, overtime and pay" },
    BuiltInTemplate { id: "inventory", name: "Inventory", about: "Stock, its value, and what to order again" },
    BuiltInTemplate { id: "loan", name: "Loan schedule", about: "The payment of a loan and every month until it is paid" },
];

/// Text of one sheet: a line for a row, `|` between cells, nothing for an empty cell.
fn cells(text: &str) -> Vec<SheetInput> {
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        for (column, value) in line.split('|').enumerate().filter(|(_, v)| !v.is_empty()) {
            out.push(SheetInput { row: row as u32, column: column as u32, value: value.to_string(), base: None });
        }
    }
    out
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> Value {
    json!({ "row": row, "column": column, "rows": rows, "columns": columns })
}

const RED: &str = "#FFC7CE";
const GREEN: &str = "#C6EFCE";
const YELLOW: &str = "#FFEB9C";

struct Page {
    name: &'static str,
    text: String,
    /// The row with the names of the columns.
    header: u32,
    columns: u32,
    widths: &'static [u32],
    /// Number formats, by area.
    formats: Vec<(Value, &'static str)>,
    bold: Vec<Value>,
    rules: Value,
    chart: Value,
}

fn page(id: &str) -> Result<Page> {
    const MONEY: &str = "#,##0.00";
    const DATE: &str = "yyyy-mm-dd";
    Ok(match id {
        "budget" => Page {
            name: "Budget",
            text: "Monthly budget\n\nCategory|Planned|Actual|Left|Kind\nRent|1400|1400|=B4-C4|Fixed\nUtilities|180|196|=B5-C5|Fixed\nInsurance|120|120|=B6-C6|Fixed\nGroceries|520|486|=B7-C7|Variable\nTransport|150|132|=B8-C8|Variable\nHealth|90|60|=B9-C9|Variable\nLeisure|200|245|=B10-C10|Variable\nSavings|600|600|=B11-C11|Fixed\nTotal|=SUM(B4:B11)|=SUM(C4:C11)|=SUM(D4:D11)\n\nIncome|3600\nLeft over|=B14-C12\nFixed costs|=SUMIFS(C4:C11,E4:E11,\"Fixed\")".into(),
            header: 2,
            columns: 5,
            widths: &[150, 100, 100, 100, 100],
            formats: vec![(area(3, 1, 13, 3), MONEY)],
            bold: vec![area(11, 0, 1, 5)],
            rules: json!({
                "colors": [{ "area": area(3, 3, 9, 1), "condition": "less", "value": "0", "color": RED }],
                "validations": [{ "area": area(3, 4, 8, 1), "list": ["Fixed", "Variable"] }, { "area": area(3, 1, 8, 2), "kind": "number", "min": 0 }]
            }),
            chart: json!({ "kind": "column", "title": "Planned and actual", "data": area(2, 0, 9, 3), "row": 2, "column": 6, "width": 560 }),
        },
        "invoice" => Page {
            name: "Invoice",
            text: "Invoice\nNumber|1001||Bill to|Customer name\nDate|2027-01-05||Address|Street, city\nDays to pay|30||Email|name@example.com\nDue|=B3+B4\n\nItem|Quantity|Price|Amount\nDesign work|12|85|=B8*C8\nDevelopment|30|95|=B9*C9\nHosting, one year|1|240|=B10*C10\n|||=B11*C11\n|||=B12*C12\n|||=B13*C13\n\n||Subtotal|=SUM(D8:D13)\nTax rate|0.2|Tax|=ROUND(D15*B16,2)\n||Total|=D15+D16".into(),
            header: 6,
            columns: 4,
            widths: &[180, 110, 110, 120, 200],
            formats: vec![(area(7, 2, 10, 2), MONEY), (area(2, 1, 1, 1), DATE), (area(4, 1, 1, 1), DATE), (area(15, 1, 1, 1), "0%")],
            bold: vec![area(16, 2, 1, 2)],
            rules: json!({
                "colors": [{ "area": area(7, 3, 6, 1), "condition": "bar", "color": "#8FD3B6", "bar": {} }],
                "validations": [{ "area": area(7, 1, 6, 1), "kind": "number", "min": 0 }, { "area": area(15, 1, 1, 1), "kind": "number", "min": 0, "max": 1 }]
            }),
            chart: json!({ "kind": "bar", "title": "Subtotal, tax and total", "data": area(13, 2, 4, 2), "row": 6, "column": 5 }),
        },
        "project" => Page {
            name: "Tasks",
            text: "Project tracker\n\nTask|Done|Status|Owner|Start|End|Days\nAgree the scope|1|Done|Ana|2027-01-04|2027-01-08|=NETWORKDAYS(E4,F4)\nFirst design|0.8|In progress|Ben|2027-01-11|2027-01-22|=NETWORKDAYS(E5,F5)\nBuild|0.35|In progress|Chidi|2027-01-18|2027-02-19|=NETWORKDAYS(E6,F6)\nTest|0|Not started|Dana|2027-02-15|2027-02-26|=NETWORKDAYS(E7,F7)\nWrite the guide|0|Blocked|Ana|2027-02-08|2027-02-19|=NETWORKDAYS(E8,F8)\nRelease|0|Not started|Ben|2027-03-01|2027-03-02|=NETWORKDAYS(E9,F9)\n\nWork done|=SUMPRODUCT(B4:B9,G4:G9)/SUM(G4:G9)\nTasks done|=COUNTIF(C4:C9,\"Done\")\nBlocked|=COUNTIF(C4:C9,\"Blocked\")".into(),
            header: 2,
            columns: 7,
            widths: &[170, 80, 120, 100, 110, 110, 70],
            formats: vec![(area(3, 1, 6, 1), "0%"), (area(10, 1, 1, 1), "0%"), (area(3, 4, 6, 2), DATE)],
            bold: vec![area(10, 0, 3, 1)],
            rules: json!({
                "colors": [
                    { "area": area(3, 2, 6, 1), "condition": "equal", "value": "Done", "color": GREEN },
                    { "area": area(3, 2, 6, 1), "condition": "equal", "value": "Blocked", "color": RED },
                    { "area": area(3, 2, 6, 1), "condition": "equal", "value": "In progress", "color": YELLOW }
                ],
                "validations": [{ "area": area(3, 2, 6, 1), "list": ["Not started", "In progress", "Blocked", "Done"] }, { "area": area(3, 1, 6, 1), "kind": "number", "min": 0, "max": 1 }]
            }),
            chart: json!({ "kind": "bar", "title": "How far each task is", "data": area(2, 0, 7, 2), "row": 14, "column": 0 }),
        },
        "sales" => Page {
            name: "Pipeline",
            text: "Sales pipeline\n\nDeal|Stage|Value|Chance|Weighted|Close by||Stage|Weighted\nNorthgate Florists|Lead|4000|=INDEX($J$4:$J$8,MATCH(B4,$H$4:$H$8,0))|=C4*D4|2027-03-31||Lead|=SUMIFS($E$4:$E$9,$B$4:$B$9,H4)|0.1\nFerreira Imports|Qualified|18000|=INDEX($J$4:$J$8,MATCH(B5,$H$4:$H$8,0))|=C5*D5|2027-02-26||Qualified|=SUMIFS($E$4:$E$9,$B$4:$B$9,H5)|0.3\nTanaka Woodworks|Proposal|9500|=INDEX($J$4:$J$8,MATCH(B6,$H$4:$H$8,0))|=C6*D6|2027-02-12||Proposal|=SUMIFS($E$4:$E$9,$B$4:$B$9,H6)|0.6\nAchebe Legal|Won|12000|=INDEX($J$4:$J$8,MATCH(B7,$H$4:$H$8,0))|=C7*D7|2027-01-15||Won|=SUMIFS($E$4:$E$9,$B$4:$B$9,H7)|1\nBlue Fern Yoga|Lost|2500|=INDEX($J$4:$J$8,MATCH(B8,$H$4:$H$8,0))|=C8*D8|2027-01-22||Lost|=SUMIFS($E$4:$E$9,$B$4:$B$9,H8)|0\nKestrel Analytics|Proposal|22000|=INDEX($J$4:$J$8,MATCH(B9,$H$4:$H$8,0))|=C9*D9|2027-03-12\nTotal||=SUM(C4:C9)||=SUM(E4:E9)".into(),
            header: 2,
            columns: 10,
            widths: &[170, 110, 100, 80, 100, 110, 30, 110, 100, 80],
            formats: vec![(area(3, 2, 7, 1), "#,##0"), (area(3, 4, 7, 1), "#,##0"), (area(3, 8, 5, 1), "#,##0"), (area(3, 3, 6, 1), "0%"), (area(3, 9, 5, 1), "0%"), (area(3, 5, 6, 1), DATE)],
            bold: vec![area(9, 0, 1, 6)],
            rules: json!({
                "colors": [
                    { "area": area(3, 1, 6, 1), "condition": "equal", "value": "Won", "color": GREEN },
                    { "area": area(3, 1, 6, 1), "condition": "equal", "value": "Lost", "color": RED }
                ],
                "validations": [{ "area": area(3, 1, 6, 1), "list": ["Lead", "Qualified", "Proposal", "Won", "Lost"] }, { "area": area(3, 2, 6, 1), "kind": "number", "min": 0 }]
            }),
            chart: json!({ "kind": "column", "title": "Weighted value by stage", "data": area(2, 7, 6, 2), "row": 11, "column": 0 }),
        },
        "timesheet" => Page {
            name: "Timesheet",
            text: "Timesheet\nHours a day before overtime|8\nPay for an hour|25\nOvertime counts|1.5\n\nDay|Hours|Overtime|Date|Start|End|Break (hours)|Pay\nMonday|=(F7-E7)*24-G7|=MAX(0,B7-$B$2)|2027-01-04|09:00|17:30|0.5|=(B7-C7+C7*$B$4)*$B$3\nTuesday|=(F8-E8)*24-G8|=MAX(0,B8-$B$2)|=D7+1|09:00|18:30|0.5|=(B8-C8+C8*$B$4)*$B$3\nWednesday|=(F9-E9)*24-G9|=MAX(0,B9-$B$2)|=D8+1|08:30|16:30|0.5|=(B9-C9+C9*$B$4)*$B$3\nThursday|=(F10-E10)*24-G10|=MAX(0,B10-$B$2)|=D9+1|09:00|19:00|1|=(B10-C10+C10*$B$4)*$B$3\nFriday|=(F11-E11)*24-G11|=MAX(0,B11-$B$2)|=D10+1|09:00|16:00|0.5|=(B11-C11+C11*$B$4)*$B$3\nTotal|=SUM(B7:B11)|=SUM(C7:C11)|||||=SUM(H7:H11)".into(),
            header: 5,
            columns: 8,
            widths: &[210, 80, 90, 110, 80, 80, 110, 100],
            formats: vec![(area(6, 1, 6, 2), "0.00"), (area(6, 7, 6, 1), MONEY), (area(6, 3, 5, 1), DATE), (area(6, 4, 5, 2), "hh:mm")],
            bold: vec![area(11, 0, 1, 8)],
            rules: json!({
                "colors": [{ "area": area(6, 2, 5, 1), "condition": "greater", "value": "0", "color": YELLOW }],
                "validations": [{ "area": area(6, 4, 5, 2), "kind": "time" }, { "area": area(6, 6, 5, 1), "kind": "number", "min": 0, "max": 12 }]
            }),
            chart: json!({ "kind": "column", "title": "Hours by day", "data": area(5, 0, 6, 2), "row": 13, "column": 0 }),
        },
        "inventory" => Page {
            name: "Stock",
            text: "Inventory\n\nItem|In stock|Order at|Code|Unit cost|Value|State\nDesk lamp|42|15|A-100|18.5|=B4*E4|=IF(B4<=C4,\"Order\",\"Enough\")\nNotebook|260|100|A-101|2.2|=B5*E5|=IF(B5<=C5,\"Order\",\"Enough\")\nOffice chair|6|8|A-102|129|=B6*E6|=IF(B6<=C6,\"Order\",\"Enough\")\nPen, box of 12|75|40|A-103|4.75|=B7*E7|=IF(B7<=C7,\"Order\",\"Enough\")\nMonitor arm|9|10|A-104|64|=B8*E8|=IF(B8<=C8,\"Order\",\"Enough\")\nCable tray|31|12|A-105|11.4|=B9*E9|=IF(B9<=C9,\"Order\",\"Enough\")\nTotal|=SUM(B4:B9)||||=SUM(F4:F9)|=COUNTIF(G4:G9,\"Order\")&\" to order\"".into(),
            header: 2,
            columns: 7,
            widths: &[160, 90, 90, 90, 100, 110, 110],
            formats: vec![(area(3, 4, 7, 2), MONEY)],
            bold: vec![area(9, 0, 1, 7)],
            rules: json!({
                "colors": [{ "area": area(3, 6, 6, 1), "condition": "equal", "value": "Order", "color": RED }],
                "validations": [{ "area": area(3, 1, 6, 2), "kind": "whole", "min": 0 }, { "area": area(3, 4, 6, 1), "kind": "number", "min": 0 }]
            }),
            chart: json!({ "kind": "column", "title": "In stock and when to order", "data": area(2, 0, 7, 3), "row": 11, "column": 0 }),
        },
        "loan" => Page {
            name: "Loan",
            text: {
                let mut t = String::from("Loan schedule\nAmount|250000\nInterest a year|0.045\nYears|30\nFirst payment|2027-02-01\nPayment a month|=PMT(B3/12,B4*12,-B2)\nInterest in all|=SUM(E10:E369)\n\nMonth|Balance|Date|Payment|Interest|Principal");
                for r in 10..370 {
                    let (month, before) = if r == 10 { ("=1".into(), "$B$2".into()) } else { (format!("=IF(N(A{0})=0,\"\",IF(A{0}>=$B$4*12,\"\",A{0}+1))", r - 1), format!("B{}", r - 1)) };
                    t.push_str(&format!("\n{month}|=IF(A{r}=\"\",\"\",MAX(0,{before}-F{r}))|=IF(A{r}=\"\",\"\",EDATE($B$5,A{r}-1))|=IF(A{r}=\"\",\"\",$B$6)|=IF(A{r}=\"\",\"\",{before}*$B$3/12)|=IF(A{r}=\"\",\"\",D{r}-E{r})"));
                }
                t
            },
            header: 8,
            columns: 6,
            widths: &[140, 120, 110, 110, 110, 110],
            formats: vec![(area(1, 1, 1, 1), "#,##0"), (area(2, 1, 1, 1), "0.00%"), (area(4, 1, 1, 1), DATE), (area(5, 1, 2, 1), MONEY), (area(9, 1, 360, 1), MONEY), (area(9, 2, 360, 1), DATE), (area(9, 3, 360, 3), MONEY)],
            bold: vec![area(5, 0, 1, 2)],
            rules: json!({
                "colors": [{ "area": area(9, 4, 360, 1), "condition": "bar", "color": "#8FD3B6", "bar": {} }],
                "validations": [{ "area": area(1, 1, 1, 1), "kind": "number", "min": 0 }, { "area": area(2, 1, 1, 1), "kind": "number", "min": 0, "max": 1 }, { "area": area(3, 1, 1, 1), "kind": "whole", "min": 1, "max": 30 }]
            }),
            chart: json!({ "kind": "line", "title": "What is still owed", "data": area(8, 0, 361, 2), "row": 0, "column": 7 }),
        },
        _ => return Err(crate::auth::not_found("template not found")),
    })
}

/// Put the sheet of a built-in template in a new workbook, as one step.
pub fn build(wb: &mut Workbook, id: &str, actor: &str) -> Result<()> {
    let p = page(id)?;
    let summary = format!("Made from the template {:?}", BUILT_IN.iter().find(|t| t.id == id).map(|t| t.name).unwrap_or(id));
    let made = |v: Value| serde_json::from_value(v).map_err(|e| anyhow!("template {id}: {e}"));
    wb.mutate(Mutation { id: None, op: "new_from_template", actor: Some(actor), summary }, None, |wb| {
        let sheet = wb.with_sheets(|s| {
            let sheet = s.create(p.name)?.index;
            s.set(sheet, &cells(&p.text))?;
            let mut style = |a: &Value, patch: Value| -> Result<()> { s.set_style(sheet, serde_json::from_value(a.clone())?, &serde_json::from_value(patch)?) };
            style(&area(0, 0, 1, 1), json!({ "b": true, "size": 16 }))?;
            style(&area(p.header, 0, 1, p.columns), json!({ "b": true, "wrap": true }))?;
            for a in &p.bold {
                style(a, json!({ "b": true }))?;
            }
            for (a, code) in &p.formats {
                style(a, json!({ "num_fmt": code }))?;
            }
            s.set_border(sheet, serde_json::from_value(area(p.header, 0, 1, p.columns))?, "bottom", "thin")?;
            for (i, w) in p.widths.iter().enumerate() {
                s.resize(sheet, alephgrid_core::Axis::Columns, i as u32, 1, *w)?;
            }
            Ok(sheet)
        })?;
        wb.set_sheet_rules(sheet, made(p.rules.clone())?)?;
        let mut chart = p.chart.clone();
        for (k, v) in [("chart", json!("chart-1")), ("width", json!(520)), ("height", json!(300))] {
            if chart.get(k).is_none() {
                chart[k] = v;
            }
        }
        wb.set_sheet_charts(sheet, vec![serde_json::from_value(chart).map_err(|e| anyhow!("template {id}: {e}"))?])?;
        Ok(Value::Null)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_is_made_and_works_out() {
        for t in BUILT_IN {
            let dir = tempfile::tempdir().unwrap();
            let mut wb = Workbook::open(&dir.path().join("t.duckdb")).unwrap();
            build(&mut wb, t.id, "local").unwrap_or_else(|e| panic!("{}: {e:#}", t.id));
            let sheets = wb.sheets().list();
            assert_eq!(sheets.len(), 1, "{}", t.id);
            let block = wb.sheets().fetch(0, 0, 400, 12).unwrap();
            let mut formulas = 0;
            for (r, row) in block.rows.iter().enumerate() {
                for cell in row.iter().flatten() {
                    assert!(!cell.0.starts_with('#'), "{} row {}: {}", t.id, r + 1, cell.0);
                    formulas += cell.2.as_ref().is_some_and(|f| f.starts_with('=')) as u32;
                }
            }
            assert!(formulas > 3, "{}", t.id);
            assert_eq!(wb.sheet_charts(0).unwrap().len(), 1);
            let rules = wb.sheet_rules(0).unwrap();
            assert!(!rules.colors.is_empty() && !rules.validations.is_empty(), "{}", t.id);
        }
    }
}
