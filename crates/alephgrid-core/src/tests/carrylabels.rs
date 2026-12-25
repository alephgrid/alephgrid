//! A tool that writes values it read from masked cells or columns masks what it wrote: an agent
//! finds the values nowhere else (docs/MCP.md).

use super::*;
use crate::sheets::CellArea;
use crate::{AdvancedFilter, CellPlace, CellSpot, Combine, ConsolidatePlan, DataTable, ForecastPlan, Label, Mask, Scenario, ScenarioCell, SheetRange, SubtotalPlan};

const SALT: &str = "0123456789abcdef0123456789abcdef";

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

/// Names in A, `secret 1`.. in B (masked), pay 7001.. in C (masked), days in D, all under a
/// heading; and an empty second sheet.
fn secrets() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S")).unwrap();
    t.wb.with_sheets(|s| s.create("Other")).unwrap();
    let mut cells: Vec<SheetInput> = ["name", "code", "pay", "day"].iter().enumerate().map(|(c, v)| sheet_input(0, c as u32, v)).collect();
    for i in 1..=6 {
        for (c, v) in [format!("n{i}"), format!("secret {i}"), format!("{}", 7000 + i), format!("{i}")].iter().enumerate() {
            cells.push(sheet_input(i, c as u32, v));
        }
    }
    t.wb.set_sheet_cells(0, &cells).unwrap();
    t.wb.label_sheet_range("S", (1, 1, 6, 2), Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
    t
}

fn is_secret(s: &str) -> bool {
    s.contains("secret") || s.contains("700")
}

/// The secrets an agent would read in the sheets and Tables, as `read_sheet` and `run_query`
/// show them.
fn seen(t: &TempWb) -> Vec<String> {
    let r = t.wb.reader().unwrap();
    let max = Label::Internal;
    let hide = r.sheets_read_masked(max).unwrap() || r.sheet_ranges_masked(max).unwrap();
    let mut out = Vec::new();
    let sheets = r.sheets().list();
    for info in sheets {
        let block = r.sheets().fetch(info.index, 0, 40, 20).unwrap();
        let filled = r.filled_cells(info.index, 0, 0, 39, 19).unwrap();
        let mut rows: Vec<Vec<Value>> = block.rows.iter().enumerate().map(|(i, row)| row.iter().enumerate().map(|(c, x)| match x {
            Some(x) if !(hide && (x.2.as_ref().is_some_and(|f| f.starts_with('=')) || filled.contains(&(i as u32, c as u32)))) => Value::String(x.0.replace(',', "")),
            _ => Value::Null,
        }).collect()).collect();
        r.mask_sheet_block(max, &info.name, 0, 0, &mut rows).unwrap();
        out.extend(rows.iter().flatten().filter_map(|v| v.as_str()).filter(|s| is_secret(s)).map(|s| format!("{}: {s}", info.name)));
    }
    for table in r.list_tables().unwrap() {
        let found = r.run_query_as(max, &format!("SELECT * FROM \"{}\"", table.name), &[], 100).unwrap();
        out.extend(found.rows.iter().flatten().map(|v| v.as_str().map_or(v.to_string(), str::to_string)).filter(|s| is_secret(s)).map(|s| format!("{}: {s}", table.name)));
    }
    out
}

/// Nothing is shown now, after an undo and after a redo.
fn hidden(t: &mut TempWb, what: &str) {
    assert_eq!(seen(t), Vec::<String>::new(), "{what}");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(seen(t), Vec::<String>::new(), "undo: {what}");
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(seen(t), Vec::<String>::new(), "redo: {what}");
}

#[test]
fn a_range_made_into_a_table_stays_masked_and_so_do_its_cells_again() {
    let mut t = secrets();
    let made = t.wb.range_to_table(0, area(0, 0, 7, 4), "T", true).unwrap();
    hidden(&mut t, "range to table");
    let r = t.wb.reader().unwrap();
    let names = r.run_query_as(Label::Internal, "SELECT name FROM \"T\"", &[], 10).unwrap();
    assert_eq!(names.rows.len(), 6, "the other columns stay readable");
    drop(r);
    t.wb.table_to_range(&made.table.name).unwrap();
    hidden(&mut t, "table to range");
}

#[test]
fn a_sheet_copied_into_a_table_stays_masked() {
    let mut t = secrets();
    t.wb.sheet_to_table(0, "Copy").unwrap();
    assert_eq!(seen(&t), Vec::<String>::new());
}

#[test]
fn a_calculated_column_stays_masked_as_cells_and_as_values() {
    let build = || {
        let mut t = secrets();
        let made = t.wb.range_to_table(0, area(0, 0, 7, 4), "T", true).unwrap();
        let label = |c: &str| crate::ColumnLabel { table: "T".into(), column: c.into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
        t.wb.set_labels(&[label("code"), label("pay")], "user:test", SALT).unwrap();
        t.wb.add_formula_column(&made.table.name, "copied", "code || '!'").unwrap();
        assert_eq!(seen(&t), Vec::<String>::new());
        t
    };
    let mut t = build();
    t.wb.convert_to_values("T", "copied").unwrap();
    hidden(&mut t, "calculated column to values");
    let mut t = build();
    t.wb.table_to_range("T").unwrap();
    hidden(&mut t, "table with a calculated column to range");
}

#[test]
fn consolidated_values_stay_masked() {
    for linked in [false, true] {
        let mut t = secrets();
        let plan = ConsolidatePlan { sources: vec![SheetRange { sheet: 0, area: area(0, 1, 7, 2), gone: None }], combine: Combine::Sum, top: true, left: true, linked, to: CellPlace { sheet: 1, row: 0, column: 0 }, replace: false };
        t.wb.consolidate(&plan).unwrap();
        hidden(&mut t, "consolidate");
    }
}

#[test]
fn filtered_copies_stay_masked() {
    let mut t = secrets();
    let to = Some(CellPlace { sheet: 1, row: 0, column: 0 });
    t.wb.advanced_filter(0, &AdvancedFilter { area: area(0, 0, 7, 4), criteria: None, unique: false, to, replace: false }).unwrap();
    hidden(&mut t, "advanced filter");
    assert_eq!(t.wb.reader().unwrap().sheet_masks(Label::Internal, "Other").unwrap().len(), 2, "only the masked columns");
    // Which rows a test of a masked column lets through tells what it holds.
    let mut t = secrets();
    t.wb.set_sheet_cells(1, &[sheet_input(0, 8, "pay"), sheet_input(1, 8, ">7003")]).unwrap();
    let criteria = Some(SheetRange { sheet: 1, area: area(0, 8, 2, 1), gone: None });
    t.wb.advanced_filter(0, &AdvancedFilter { area: area(0, 0, 7, 1), criteria: None, unique: false, to, replace: false }).unwrap();
    assert!(t.wb.sheet_labels().unwrap().iter().all(|l| l.sheet == "S"), "no masked cell was read");
    t.wb.advanced_filter(0, &AdvancedFilter { area: area(0, 0, 7, 4), criteria, unique: false, to, replace: true }).unwrap();
    let mut rows = vec![vec![Value::String("n4".into())]];
    t.wb.reader().unwrap().mask_sheet_block(Label::Internal, "Other", 1, 0, &mut rows).unwrap();
    assert_eq!(rows[0][0], Value::Null);
}

#[test]
fn forecasts_and_subtotals_stay_masked() {
    let mut t = secrets();
    t.wb.label_sheet_range("S", (0, 2, 6, 2), Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 2, "secret heading")]).unwrap();
    let made = t.wb.forecast_sheet(0, &ForecastPlan { dates: area(0, 3, 7, 1), values: area(0, 2, 7, 1), header: true, steps: 2, confidence: None, season: Some(1) }).unwrap();
    assert!(t.wb.sheet_charts(made.index).unwrap().iter().all(|c| !is_secret(&c.title)));
    hidden(&mut t, "forecast");
    let mut t = secrets();
    t.wb.add_subtotals(0, &SubtotalPlan { area: area(0, 0, 7, 4), header: true, by: 1, columns: vec![3], combine: Combine::Sum, sort: false, replace: false }).unwrap();
    hidden(&mut t, "subtotals");
}

#[test]
fn what_if_results_stay_masked() {
    let table = || {
        let mut t = secrets();
        t.wb.set_sheet_cells(0, &[sheet_input(10, 6, "=C2+E1"), sheet_input(11, 5, "0"), sheet_input(12, 5, "1")]).unwrap();
        t.wb.set_data_table(0, DataTable::new(area(10, 5, 3, 2), None, Some(CellSpot { row: 0, column: 4 }))).unwrap();
        assert_eq!(cell_text(&t.wb, 0, 11, 6).as_deref(), Some("7001"));
        t
    };
    let mut t = table();
    hidden(&mut t, "data table");
    t.wb.delete_data_table(0, area(10, 5, 3, 2), false).unwrap();
    hidden(&mut t, "data table left as values");
    let mut t = table();
    t.wb.with_sheets(|s| s.delete_rows(0, 10, 1)).unwrap();
    hidden(&mut t, "data table without its formula");
    // Labelled only once it was there.
    let mut t = table();
    let all: Vec<_> = t.wb.sheet_labels().unwrap();
    for l in &all {
        t.wb.label_sheet_range("S", (l.r0, l.c0, l.r1, l.c1), Label::Internal, Mask::Null, "test", "user:test", SALT).unwrap();
    }
    t.wb.label_sheet_range("S", (1, 1, 6, 2), Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
    t.wb.with_sheets(|s| s.delete_rows(0, 10, 1)).unwrap();
    hidden(&mut t, "data table labelled later");

    let mut t = secrets();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 6, "=C2+E1")]).unwrap();
    t.wb.set_scenario(0, None, Scenario { name: "One".into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 4, value: "1".into() }] }).unwrap();
    t.wb.report_scenarios(0, &[CellSpot { row: 0, column: 6 }]).unwrap();
    hidden(&mut t, "scenario report");
}

#[test]
fn a_split_of_worked_out_cells_stays_masked() {
    use crate::{SplitBy, SplitPlace};
    let mut t = secrets();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 8, "=B2&\",\"&C2")]).unwrap();
    let by: SplitBy = serde_json::from_value(serde_json::json!({ "by": "delimiter", "text": "," })).unwrap();
    t.wb.split_column(&SplitPlace::Cells { sheet: 0, area: area(0, 8, 1, 1), header: false }, &by, true, None).unwrap();
    hidden(&mut t, "split");
}

/// A total of a masked column reaches the cells by a formula only, and that hides it. Typed as
/// a value by a tool, it takes the label along.
#[test]
fn a_total_of_a_masked_column_stays_masked() {
    let mut t = secrets();
    t.wb.range_to_table(0, area(0, 0, 7, 4), "T", true).unwrap();
    t.wb.save_presentation("T", crate::Presentation { totals: [("pay".to_string(), crate::TotalKind::Max)].into(), ..Default::default() }).unwrap();
    t.wb.set_sheet_cells(1, &[sheet_input(0, 0, "=T[[#Totals],[pay]]")]).unwrap();
    assert!(cell_text(&t.wb, 1, 0, 0).unwrap().replace(',', "").contains("7006"));
    assert_eq!(seen(&t), Vec::<String>::new());
    t.wb.set_sheet_cells_from(1, &[sheet_input(0, 1, "7006")], &[], &[SheetRange { sheet: 1, area: area(0, 0, 1, 1), gone: None }]).unwrap();
    hidden(&mut t, "a value worked out from a total");
}

/// A saved version of the workbook, and a change that puts it back.
fn saved(t: &TempWb) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("v.duckdb");
    t.wb.backup_to(&file).unwrap();
    (dir, file)
}

fn back(t: &mut TempWb, file: &std::path::Path) -> anyhow::Result<crate::Committed> {
    t.wb.restore_version(file, crate::Mutation { id: None, op: "restore_version", actor: None, summary: "restore".into() })
}

/// The cells of [`secrets`] without a label.
fn open_secrets() -> TempWb {
    let mut t = secrets();
    t.wb.label_sheet_range("S", (1, 1, 6, 2), Label::Internal, Mask::Null, "", "user:test", SALT).unwrap();
    assert!(!seen(&t).is_empty());
    t
}

fn mask_cells(t: &mut TempWb, sheet: &str, area: (u32, u32, u32, u32)) {
    t.wb.label_sheet_range(sheet, area, Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
}

/// The restore is refused with a reason, and nothing is shown before or after it.
fn refused(t: &mut TempWb, file: &std::path::Path, what: &str) {
    assert_eq!(seen(t), Vec::<String>::new(), "before: {what}");
    let done = back(t, file).map(|_| ()).map_err(|e| format!("{e:#}"));
    assert_eq!(seen(t), Vec::<String>::new(), "{what}: {done:?}");
    let e = done.expect_err(what);
    assert!(e.contains("could come back unmasked") && e.contains("Open the version"), "{what}: {e}");
}

#[test]
fn a_column_or_table_renamed_and_labelled_since_does_not_come_back_unmasked() {
    let build = || {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("T", "SELECT i AS n, 'secret ' || i AS code, 'x' AS spare FROM range(5) r(i)").unwrap();
        let (dir, file) = saved(&t);
        (t, dir, file)
    };
    let label = |t: &mut TempWb, table: &str, column: &str| {
        let l = crate::ColumnLabel { table: table.into(), column: column.into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
        t.wb.set_labels(&[l], "user:test", SALT).unwrap();
    };
    let (mut t, _dir, file) = build();
    t.wb.rename_column("T", "code", "pin").unwrap();
    label(&mut t, "T", "pin");
    refused(&mut t, &file, "column renamed");

    let (mut t, _dir, file) = build();
    t.wb.rename_table("T", "People").unwrap();
    label(&mut t, "People", "code");
    refused(&mut t, &file, "table renamed");

    // Two names that changed places: the label's column is there, and is another one.
    let (mut t, _dir, file) = build();
    for (from, to) in [("code", "tmp"), ("spare", "code"), ("tmp", "spare")] {
        t.wb.rename_column("T", from, to).unwrap();
    }
    label(&mut t, "T", "spare");
    refused(&mut t, &file, "names changed places");

    // Labelled first and renamed later: the version is still older than the label.
    let (mut t, _dir, file) = build();
    label(&mut t, "T", "code");
    t.wb.rename_column("T", "code", "pin").unwrap();
    refused(&mut t, &file, "renamed after the label");

    // Nothing was renamed: the label of today goes on what comes back, there and again.
    let (mut t, _dir, file) = build();
    label(&mut t, "T", "code");
    t.wb.drop_column("T", "spare").unwrap();
    back(&mut t, &file).unwrap();
    assert_eq!(t.wb.columns("T").unwrap().len(), 3);
    hidden(&mut t, "a deleted column comes back");
    back(&mut t, &file).unwrap();
    hidden(&mut t, "the same version once more");

    // The version has the label, under the name of then.
    let (mut t, _dir, _) = build();
    label(&mut t, "T", "code");
    let (_dir2, file) = saved(&t);
    t.wb.rename_column("T", "code", "pin").unwrap();
    back(&mut t, &file).unwrap();
    hidden(&mut t, "labelled before the version");
}

#[test]
fn cells_moved_and_labelled_since_do_not_come_back_unmasked() {
    // Columns and rows inserted before them, cells cut and pasted, a sheet deleted.
    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    t.wb.with_sheets(|s| s.insert_columns(0, 0, 2)).unwrap();
    mask_cells(&mut t, "S", (1, 3, 6, 4));
    refused(&mut t, &file, "columns inserted");

    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    mask_cells(&mut t, "S", (1, 1, 6, 2));
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 3)).unwrap();
    refused(&mut t, &file, "rows inserted after the label");

    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    mask_cells(&mut t, "S", (1, 1, 6, 2));
    t.wb.with_sheets(|s| s.delete(0)).unwrap();
    refused(&mut t, &file, "the labelled sheet deleted");

    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    mask_cells(&mut t, "S", (1, 1, 6, 2));
    t.wb.with_sheets(|s| s.delete_columns(0, 1, 2)).unwrap();
    refused(&mut t, &file, "the labelled columns deleted");

    // Made into a Table, whose columns were labelled.
    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    t.wb.range_to_table(0, area(0, 0, 7, 4), "T", true).unwrap();
    let l = |c: &str| crate::ColumnLabel { table: "T".into(), column: c.into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
    t.wb.set_labels(&[l("code"), l("pay")], "user:test", SALT).unwrap();
    refused(&mut t, &file, "cells made into a table");
}

#[test]
fn a_label_goes_with_its_sheet_to_the_name_it_had() {
    // Another sheet took the name since.
    let mut t = open_secrets();
    let (_dir, file) = saved(&t);
    t.wb.with_sheets(|s| s.rename(0, "Pay")).unwrap();
    t.wb.with_sheets(|s| s.rename(1, "S")).unwrap();
    mask_cells(&mut t, "Pay", (1, 1, 6, 2));
    assert_eq!(seen(&t), Vec::<String>::new());
    back(&mut t, &file).unwrap();
    assert_eq!(t.wb.sheet_labels().unwrap().iter().map(|l| (l.sheet.as_str(), l.range.as_str())).collect::<Vec<_>>(), [("S", "B2:C7")]);
    hidden(&mut t, "sheets renamed");

    // The version has the label: it is back on the cells of then, though they moved since.
    let mut t = secrets();
    let (_dir, file) = saved(&t);
    t.wb.with_sheets(|s| s.insert_columns(0, 0, 2)).unwrap();
    back(&mut t, &file).unwrap();
    assert_eq!(t.wb.sheet_labels().unwrap().iter().map(|l| l.range.as_str()).collect::<Vec<_>>(), ["B2:C7"]);
    hidden(&mut t, "labelled before the version");
}

/// `T` with a masked `code` and `pay`, and open `n` and `team`.
fn secret_table() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("T", "SELECT i AS n, 'secret ' || i AS code, 7000 + i AS pay, 'x' AS team FROM range(1, 6) r(i)").unwrap();
    let l = |c: &str| crate::ColumnLabel { table: "T".into(), column: c.into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
    t.wb.set_labels(&[l("code"), l("pay")], "user:test", SALT).unwrap();
    assert_eq!(seen(&t), Vec::<String>::new());
    t
}

#[test]
fn results_of_queries_over_masked_columns_stay_masked() {
    let labelled = |t: &TempWb, table: &str| {
        let mut l: Vec<String> = t.wb.labels().unwrap().into_iter().filter(|l| l.table == table && l.label > Label::Internal && !l.column.starts_with("rf_")).map(|l| l.column).collect();
        l.sort();
        l
    };
    // What each column of the result says decides, as long as that is plain to see.
    for (sql, masked) in [
        ("SELECT * FROM T", vec!["code", "pay"]),
        ("SELECT * FROM T WHERE n > 1 ORDER BY n", vec!["code", "pay"]),
        ("SELECT n, code AS label, pay + 1 AS more, team AS z FROM T", vec!["label", "more"]),
        ("SELECT code AS c, c || '!' AS d, n FROM T", vec!["c", "d"]),
        ("SELECT n, t2.code AS a FROM T AS t2", vec!["a"]),
        ("SELECT team, count(*) AS k FROM T GROUP BY team", vec![]),
        ("SELECT n FROM T WHERE pay > 7002", vec!["n"]),
        ("SELECT x AS a, 1 AS b FROM (SELECT code AS x FROM T)", vec!["a", "b"]),
        ("WITH q AS (SELECT * FROM T) SELECT * FROM q", vec!["code", "n", "pay", "team"]),
        ("SELECT n, team, team AS u, 'y' AS w FROM T UNION ALL SELECT n, team, y, 'y' FROM T AS q(n, y, p, team)", vec!["n", "team", "u", "w"]),
        ("SELECT q AS a FROM T AS q", vec!["a"]),
        ("SELECT COLUMNS('c.de') AS a FROM T", vec!["a"]),
    ] {
        let mut t = secret_table();
        t.wb.create_table_from_query("R", sql).unwrap();
        assert_eq!(seen(&t), Vec::<String>::new(), "table: {sql}");
        assert_eq!(labelled(&t, "R"), masked, "{sql}");
        let mut t = secret_table();
        t.wb.create_sheet_from_query("Result", sql, 100).unwrap();
        assert_eq!(seen(&t), Vec::<String>::new(), "sheet: {sql}");
        assert_eq!(t.wb.sheet_labels().unwrap().len(), masked.len(), "sheet: {sql}");
    }
    let mut t = secret_table();
    let view = t.wb.open_view(serde_json::from_value(serde_json::json!({ "table": "T", "hidden": ["n"] })).unwrap()).unwrap().view_id;
    t.wb.table_from_view(view, "Copy").unwrap();
    t.wb.sheet_from_view(view, "Cells", 100).unwrap();
    assert_eq!(seen(&t), Vec::<String>::new(), "copies of a view");
    assert_eq!(labelled(&t, "Copy"), ["code", "pay"]);
}

#[test]
fn a_deleted_table_leaves_no_labels_and_comes_back_with_them() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("T", "SELECT i AS n, 'secret ' || i AS code FROM range(1, 6) r(i)").unwrap();
    let (_dir, file) = saved(&t);
    let l = |label| crate::ColumnLabel { table: "T".into(), column: "code".into(), label, mask: Mask::Null, author: String::new(), updated_at: 0 };
    t.wb.set_labels(&[l(Label::Restricted)], "user:test", SALT).unwrap();
    t.wb.drop_table("T").unwrap();
    assert!(t.wb.labels().unwrap().is_empty());
    // Another Table of that name starts without a label, and nothing opens it either.
    t.wb.create_table_from_query("T", "SELECT 'plain' AS code").unwrap();
    assert!(t.wb.labels().unwrap().is_empty());
    t.wb.set_labels(&[l(Label::Public)], "user:test", SALT).unwrap();
    t.wb.drop_table("T").unwrap();
    t.wb.create_table_from_query("T", "SELECT 'internal' AS code").unwrap();
    let r = t.wb.reader().unwrap();
    assert!(r.run_query_as(Label::Public, "SELECT code FROM T", &[], 10).unwrap().rows[0][0].is_null(), "not public by the name alone");
    drop(r);
    // The version is older than the label of the Table it brings back.
    back(&mut t, &file).unwrap();
    assert_eq!(seen(&t), Vec::<String>::new());
    assert_eq!(t.wb.run_query("SELECT code FROM T", &[], 10).unwrap().rows.len(), 5);
}

/// Two labels of one name, which a rename can leave: the strictest counts, in any order.
#[test]
fn of_two_labels_of_one_column_the_strictest_counts() {
    for first in [Label::Confidential, Label::Restricted] {
        let mut t = secret_table();
        let other = if first == Label::Restricted { Label::Confidential } else { Label::Restricted };
        t.wb.conn.execute_batch("DELETE FROM _rf_labels").unwrap();
        for label in [first, other] {
            crate::labels::add(&t.wb.conn, &crate::ColumnLabel { table: "T".into(), column: "code".into(), label, mask: Mask::Null, author: "a".into(), updated_at: 1 }).unwrap();
        }
        let r = t.wb.reader().unwrap();
        assert!(r.run_query_as(Label::Confidential, "SELECT code FROM T", &[], 10).unwrap().rows[0][0].is_null());
        t.wb.set_labels(&[], "user:test", SALT).unwrap_err();
    }
}

#[test]
fn values_copied_from_a_sheet_deleted_since_stay_masked() {
    let mut t = secrets();
    let id = t.wb.sheets().sheet_id(0).unwrap();
    t.wb.with_sheets(|s| s.delete(0)).unwrap();
    let from = |gone| [SheetRange { sheet: 0, area: area(1, 1, 1, 1), gone }];
    assert_eq!(t.wb.label_of_copied(&from(Some(id + 50))).unwrap(), None, "a sheet that had none");
    let (label, _) = t.wb.label_of_copied(&from(Some(id))).unwrap().expect("a label");
    assert_eq!(label, Label::Restricted);
    t.wb.set_sheet_cells_from(0, &[sheet_input(0, 0, "secret 1")], &[], &from(Some(id))).unwrap();
    hidden(&mut t, "pasted after the sheet was deleted");
    // One that is back says it itself.
    let mut t = secrets();
    t.wb.with_sheets(|s| s.delete(0)).unwrap();
    t.wb.undo_step(None, false).unwrap().unwrap();
    let open = [SheetRange { sheet: 9, area: area(1, 0, 1, 1), gone: Some(id) }];
    assert_eq!(t.wb.label_of_copied(&open).unwrap(), None);
}
