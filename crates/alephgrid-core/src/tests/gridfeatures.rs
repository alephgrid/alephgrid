//! Grid features: histograms, repeated paste, waiting that spreads, deleted records.

use super::*;
use crate::sheetcharts::{ChartOptions, ChartSource, SheetChart};
use crate::sheets::{CellArea, PasteMode, SheetInput};
use serde_json::json;

fn input(row: u32, column: u32, value: &str) -> SheetInput {
    SheetInput { row, column, value: value.into(), base: None }
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

fn text(t: &TempWb, sheet: u32, row: u32, column: u32) -> String {
    let b = t.wb.sheets().fetch(sheet, row, 1, column + 1).unwrap();
    b.rows.first().and_then(|r| r.get(column as usize)).and_then(|c| c.as_ref()).map(|c| c.0.clone()).unwrap_or_default()
}

#[test]
fn every_number_of_a_table_column_falls_in_one_bucket() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT CASE WHEN i % 10 = 0 THEN NULL ELSE i END AS n, i / 7.0 AS d, 'x' AS s FROM range(1000) r(i)").unwrap();
    let r = t.wb.reader().unwrap();
    for (column, bins, size) in [("n", None, None), ("n", Some(7), None), ("n", None, Some(50.0)), ("d", None, None), ("d", Some(100), None)] {
        let b = r.table_buckets("t", column, &[], bins, size).unwrap().unwrap();
        assert_eq!(b.counts.iter().sum::<u64>(), if column == "n" { 900 } else { 1000 }, "{column} {bins:?} {size:?}");
        assert!(b.from <= b.low && b.from + b.size * b.counts.len() as f64 >= b.high - 1e-6);
        assert_eq!(b.whole, column == "n");
    }
    let only = vec![Filter { column: "n".into(), op: FilterOp::Lt, value: json!(5) }];
    assert_eq!(r.table_buckets("t", "n", &only, None, Some(1.0)).unwrap().unwrap().counts, [1, 1, 1, 1]);
    assert!(r.table_buckets("t", "s", &[], None, None).unwrap_err().to_string().contains("counts numbers"));
    assert!(r.table_buckets("t", "n", &[], None, Some(0.001)).is_err());
    assert!(r.table_buckets("t", "gone", &[], None, None).is_err());
}

#[test]
fn a_histogram_and_a_second_axis_are_kept() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n, 'x' AS s FROM range(10) r(i)").unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    let of = |column: &str| Some(ChartSource { table: "t".into(), groups: vec![column.into()], measures: vec![], filters: vec![] });
    let chart = SheetChart {
        chart: "c".into(), kind: "histogram".into(), title: "".into(), data: area(0, 0, 2, 1), row: 0, column: 4, width: 400, height: 300,
        options: Some(ChartOptions { bins: Some(5), lines: Some(vec![]), right: Some(vec![1]), right_unit: Some("%".into()), right_max: Some(1.0), ..Default::default() }), source: None, data_sheet: None, fill: None,
    };
    let from_table = SheetChart { chart: "d".into(), source: of("n"), ..chart.clone() };
    t.wb.set_sheet_charts(sheet, vec![chart.clone(), from_table.clone()]).unwrap();
    t.reopen();
    assert_eq!(t.wb.sheet_charts(sheet).unwrap(), vec![chart.clone(), from_table]);
    for options in [ChartOptions { bins: Some(0), ..Default::default() }, ChartOptions { bin_size: Some(-1.0), ..Default::default() }, ChartOptions { right: Some(vec![900]), ..Default::default() }] {
        assert!(t.wb.set_sheet_charts(sheet, vec![SheetChart { options: Some(options), ..chart.clone() }]).is_err());
    }
    assert!(t.wb.set_sheet_charts(sheet, vec![SheetChart { chart: "e".into(), source: of("s"), ..chart.clone() }]).is_err(), "words are not counted");
    assert!(t.wb.set_sheet_charts(sheet, vec![SheetChart { kind: "line".into(), ..chart }]).is_err(), "other kinds need names beside the numbers");
}

#[test]
fn a_paste_repeats_over_a_larger_area_with_its_borders() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| {
        s.create("S")?;
        s.set(0, &[input(0, 0, "a"), input(0, 1, "=A1&1")])?;
        s.set_border(0, area(0, 0, 1, 2), "all", "thin")?;
        s.paste_over(0, area(0, 0, 1, 2), 0, (2, 0), PasteMode::All, false, Some((3, 5)))
    })
    .unwrap();
    assert_eq!([text(&t, 0, 2, 0), text(&t, 0, 4, 2), text(&t, 0, 4, 3), text(&t, 0, 4, 4)], ["a", "a", "a1", "a"]);
    let styles = t.wb.sheets().fetch(0, 2, 3, 6).unwrap().styles;
    assert_eq!(styles.iter().filter(|s| s.style.borders.is_some()).count(), 15);
}

#[test]
fn a_change_names_every_deleted_record_as_runs() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n FROM range(100) r(i)").unwrap();
    let op = crate::changeset::ChangeOp::SqlChange { sql: "DELETE FROM t WHERE n BETWEEN 10 AND 79 OR n = 90".into(), params: vec![] };
    let effect = t.wb.preview_change("agent:test", &op, 50).unwrap();
    let e = &effect.tables[0];
    assert_eq!(e.deleted, 71);
    assert_eq!(e.deleted_records.iter().map(|(a, b)| b - a + 1).sum::<i64>(), 71);
    assert_eq!(e.deleted_records.len(), 2);
    assert_eq!(e.sample_deleted[0]["n"], json!(10));
}

fn rule(v: serde_json::Value) -> crate::SheetValidation {
    serde_json::from_value(v).unwrap()
}

/// Item 1: each kind of rule, what it refuses, and what it only marks.
#[test]
fn rules_say_what_cells_may_hold() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 8, "north"), input(1, 8, "south"), input(2, 8, "north")])).unwrap();
    let id = t.wb.sheets().sheet_id(0).unwrap();
    let at = |c: u32| serde_json::json!({ "row": 0, "column": c, "rows": 10, "columns": 1 });
    let rules = crate::SheetRules { colors: vec![], validations: vec![
        rule(serde_json::json!({ "area": at(0), "kind": "list", "from": { "sheet_id": id, "area": { "row": 0, "column": 8, "rows": 5, "columns": 1 } } })),
        rule(serde_json::json!({ "area": at(1), "kind": "whole", "min": 1, "max": 5 })),
        rule(serde_json::json!({ "area": at(2), "kind": "date", "min": 46023 })),
        rule(serde_json::json!({ "area": at(3), "kind": "text", "max": 3, "contains": "a", "message": "Short codes only" })),
        rule(serde_json::json!({ "area": at(4), "kind": "number", "warn": true })),
    ] };
    t.wb.set_sheet_rules(0, rules).unwrap();
    let no = |t: &TempWb, c: u32, v: &str| t.wb.check_sheet_inputs(0, &[input(0, c, v)]).err().map(|e| e.to_string());
    assert!(no(&t, 0, "west").unwrap().contains("one of north, south"));
    assert_eq!(no(&t, 0, "south"), None);
    assert!(no(&t, 1, "2.5").unwrap().contains("a whole number"));
    assert!(no(&t, 1, "6").unwrap().contains("from 1 to 5"));
    assert_eq!(no(&t, 1, "$4"), None, "read as the cell would read it");
    assert!(no(&t, 2, "2025-12-31").unwrap().contains("2026-01-01 or later"));
    assert!(no(&t, 2, "46100").unwrap().contains("a date"));
    assert_eq!(no(&t, 2, "2026-02-01"), None);
    assert_eq!(no(&t, 3, "bbb"), Some("D1: Short codes only".into()));
    assert_eq!(no(&t, 4, "words"), None, "a warning refuses nothing");
    assert_eq!(no(&t, 1, "=99"), None, "formulas are not refused");
    t.wb.with_sheets(|s| s.set(0, &[input(0, 4, "words"), input(1, 1, "=99")])).unwrap();
    let r = t.wb.reader().unwrap();
    let found: Vec<(u32, u32)> = r.sheet_rule_problems(0, area(0, 0, 10, 10)).unwrap().iter().map(|p| (p.row, p.column)).collect();
    assert_eq!(found, [(0, 4), (1, 1)]);
    assert_eq!(r.sheet_rule_list(0, 3, 0).unwrap().values, ["north", "south"]);
}

/// Rules follow rows and columns, with the change, and come back with its undo.
#[test]
fn rules_follow_the_cells() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| { s.create("S")?; s.create("Lists").map(|_| ()) }).unwrap();
    let id = t.wb.sheets().sheet_id(1).unwrap();
    let a = serde_json::json!({ "row": 2, "column": 1, "rows": 4, "columns": 1 });
    let v = rule(serde_json::json!({ "area": a, "kind": "list", "from": { "sheet_id": id, "area": { "row": 0, "column": 0, "rows": 3, "columns": 1 } } }));
    t.wb.set_sheet_rules(0, crate::SheetRules { colors: vec![], validations: vec![v] }).unwrap();
    t.wb.with_sheets(|s| s.insert_rows(0, 3, 2)).unwrap();
    assert_eq!(t.wb.sheet_rules(0).unwrap().validations[0].area, area(2, 1, 6, 1), "it grows");
    t.wb.with_sheets(|s| s.insert_columns(0, 0, 1)).unwrap();
    assert_eq!(t.wb.sheet_rules(0).unwrap().validations[0].area, area(2, 2, 6, 1));
    t.wb.with_sheets(|s| s.insert_rows(1, 0, 1)).unwrap();
    assert_eq!(t.wb.sheet_rules(0).unwrap().validations[0].from.as_ref().unwrap().area, area(1, 0, 3, 1), "a list on another sheet");
    t.wb.with_sheets(|s| s.delete_columns(0, 2, 1)).unwrap();
    assert!(t.wb.sheet_rules(0).unwrap().validations.is_empty());
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(t.wb.sheet_rules(0).unwrap().validations[0].area, area(2, 2, 6, 1));
}

/// Items 1 and 3: what a file keeps of the rules.
#[test]
fn rules_make_the_excel_round_trip() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| { s.create("S")?; s.create("Lists").map(|_| ()) }).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "3"), input(1, 0, "8")])).unwrap();
    let id = t.wb.sheets().sheet_id(1).unwrap();
    let a = serde_json::json!({ "row": 0, "column": 0, "rows": 5, "columns": 1 });
    let rules: crate::SheetRules = serde_json::from_value(serde_json::json!({
        "colors": [
            { "area": a, "condition": "greater", "value": "5", "color": "#FBDDD9" },
            { "area": a, "condition": "contains", "value": "a \"b\"", "color": "#D5EFE4" },
            { "area": a, "condition": "scale", "value": "", "color": "#5FB894", "scale": { "low": { "at": "lowest", "color": "#FFFFFF" }, "mid": { "at": "percentile", "value": 50.0, "color": "#EEEEEE" }, "high": { "at": "number", "value": 9.0, "color": "#5FB894" } } },
            { "area": a, "condition": "bar", "value": "", "color": "#9CCDB8", "bar": { "low": 0.0 } },
        ],
        "validations": [
            { "area": a, "kind": "list", "list": ["yes", "no"], "message": "Yes or no" },
            { "area": a, "kind": "list", "from": { "sheet_id": id, "area": { "row": 0, "column": 0, "rows": 3, "columns": 2 } } },
            { "area": a, "kind": "whole", "min": 1.0, "warn": true },
            { "area": a, "kind": "date", "min": 46023.0, "max": 46030.0 },
            { "area": a, "kind": "text", "max": 12.0 },
        ],
    })).unwrap();
    t.wb.set_sheet_rules(0, rules.clone()).unwrap();
    let path = t.dir.path().join("rules.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&path, None).unwrap();
    let mut got = back.wb.sheet_rules(0).unwrap();
    let new_id = back.wb.sheets().sheet_id(1).unwrap();
    assert_eq!(got.validations[1].from.as_ref().unwrap().sheet_id, new_id);
    got.validations[1].from.as_mut().unwrap().sheet_id = id;
    assert_eq!(got, rules);
    // Exported again, nothing is written twice.
    let again = t.dir.path().join("again.xlsx");
    back.wb.reader().unwrap().export_xlsx_round_trip(&again, &[], false).unwrap();
    let mut third = TempWb::new();
    third.wb.import_any(&again, None).unwrap();
    assert_eq!(third.wb.sheet_rules(0).unwrap().colors, rules.colors);
}

fn locks(v: serde_json::Value) -> crate::SheetLocks {
    serde_json::from_value(v).unwrap()
}

/// Item 2: no way of writing goes around a lock.
#[test]
fn locked_cells_refuse_every_change() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(4, 1, "1"), input(9, 1, "2")])).unwrap();
    let cells = json!({ "row": 4, "column": 1, "rows": 2, "columns": 2 });
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": false, "ranges": [{ "area": cells, "note": "closed" }] }))).unwrap();
    let no = |r: anyhow::Result<()>| r.unwrap_err().to_string();
    let e = no(t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "x"), input(5, 2, "y")])));
    assert!(e.contains("S!C6") && e.contains("B5:C6 is locked (closed)") && e.contains("nothing was changed"), "{e}");
    assert_eq!(text(&t, 0, 0, 0), "", "the whole change is taken back");
    assert!(no(t.wb.with_sheets(|s| s.delete_rows(0, 5, 1))).contains("locked"));
    assert!(no(t.wb.with_sheets(|s| s.insert_rows(0, 5, 1))).contains("locked"), "it would pull them apart");
    assert!(t.wb.with_sheets(|s| s.paste(0, area(9, 1, 1, 1), 0, (4, 1), PasteMode::All, false)).is_err());
    // Above them, they move along and stay locked.
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap();
    assert_eq!(t.wb.sheet_locks(0).unwrap().ranges[0].area, area(5, 1, 2, 2));
    assert!(t.wb.with_sheets(|s| s.set(0, &[input(5, 1, "9")])).is_err());
    t.wb.with_sheets(|s| s.set(0, &[input(4, 1, "9")])).unwrap();
    assert!(t.wb.delete_sheet(0).is_err());

    // A lock set after a change holds against the undo of that change.
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "open": [{ "row": 0, "column": 0, "rows": 1, "columns": 1 }] }))).unwrap();
    let steps = t.wb.steps(10).unwrap();
    let edit = steps.steps.iter().find(|s| s.label == "edit").unwrap().step;
    assert!(t.wb.undo_step(Some(edit), false).is_err());
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "open")])).unwrap();
    assert!(t.wb.with_sheets(|s| s.insert_rows(0, 20, 1)).is_err());
    assert!(t.wb.set_sheet_rules(0, Default::default()).is_err());
    t.wb.set_sheet_locks(0, Default::default()).unwrap();
    t.wb.undo_step(Some(edit), false).unwrap();
}

/// Undo and redo replay cells, rows and sheets: a lock set in between holds against each.
#[test]
fn locks_hold_against_undo_and_redo() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let range = |row: u32, rows: u32| locks(json!({ "sheet": false, "ranges": [{ "area": { "row": row, "column": 0, "rows": rows, "columns": 2 } }] }));
    let refused = |t: &mut TempWb, step: u64, redo: bool| {
        let e = format!("{:#}", t.wb.undo_step(Some(step), redo).unwrap_err());
        assert!(e.contains("lock"), "{e}");
    };
    let last = |t: &TempWb| t.wb.steps(1).unwrap().steps[0].step;

    t.wb.with_sheets(|s| s.set(0, &[input(3, 0, "1")])).unwrap();
    let write = last(&t);
    t.wb.set_sheet_locks(0, range(3, 1)).unwrap();
    refused(&mut t, write, false);
    assert_eq!(text(&t, 0, 3, 0), "1");
    t.wb.set_sheet_locks(0, range(8, 1)).unwrap();
    t.wb.undo_step(Some(write), false).unwrap();
    t.wb.set_sheet_locks(0, range(3, 1)).unwrap();
    refused(&mut t, write, true);
    assert_eq!(text(&t, 0, 3, 0), "");

    // Rows that now belong to locked cells are not taken away again.
    t.wb.set_sheet_locks(0, Default::default()).unwrap();
    t.wb.with_sheets(|s| s.insert_rows(0, 10, 2)).unwrap();
    let rows = last(&t);
    t.wb.set_sheet_locks(0, range(9, 3)).unwrap();
    refused(&mut t, rows, false);
    t.wb.set_sheet_locks(0, range(20, 3)).unwrap();
    t.wb.undo_step(Some(rows), false).unwrap();

    // Nor is a sheet that holds locked cells.
    t.wb.with_sheets(|s| s.create("Two").map(|_| ())).unwrap();
    let sheet = last(&t);
    t.wb.set_sheet_locks(1, range(0, 1)).unwrap();
    refused(&mut t, sheet, false);
    assert_eq!(t.wb.sheets().list().len(), 2);
}

/// The parts of a step were made one after the other: a write is checked where its cell is by
/// then, not where the locks are before the rows of the same step move back.
#[test]
fn a_lock_holds_against_a_step_that_wrote_and_moved_rows() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let one = |row: u32| locks(json!({ "sheet": false, "ranges": [{ "area": { "row": row, "column": 0, "rows": 1, "columns": 1 } }] }));
    t.wb.with_sheets(|s| s.set(0, &[input(8, 0, "nine"), input(9, 0, "old"), input(10, 0, "eleven")])).unwrap();
    // A10 is written, then row 2 goes: the value is in A9.
    t.wb.mutating("batch", None, |wb| {
        wb.with_sheets(|s| s.set(0, &[input(9, 0, "new")]))?;
        wb.with_sheets(|s| s.delete_rows(0, 1, 1))
    })
    .unwrap();
    let step = t.wb.steps(1).unwrap().steps[0].step;
    assert_eq!(text(&t, 0, 8, 0), "new");
    t.wb.set_sheet_locks(0, one(8)).unwrap();
    let e = format!("{:#}", t.wb.undo_step(Some(step), false).unwrap_err());
    assert!(e.contains("S!A9") && e.contains("A9 is locked"), "named as it is seen now: {e}");
    assert_eq!([7, 8, 9].map(|r| text(&t, 0, r, 0)), ["nine", "new", "eleven"], "nothing was changed");
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(8));

    // The cell under it is another one: the undo goes, and the lock stays on its cell.
    t.wb.set_sheet_locks(0, one(9)).unwrap();
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!([8, 9, 10].map(|r| text(&t, 0, r, 0)), ["nine", "old", "eleven"]);
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(10));
    t.wb.undo_step(Some(step), true).unwrap();
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(9));

    // Redo: a row goes first, then the cell that has moved up is written.
    t.wb.set_sheet_locks(0, Default::default()).unwrap();
    t.wb.mutating("batch", None, |wb| {
        wb.with_sheets(|s| s.delete_rows(0, 1, 1))?;
        wb.with_sheets(|s| s.set(0, &[input(7, 0, "newer")]))
    })
    .unwrap();
    let step = t.wb.steps(1).unwrap().steps[0].step;
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!(text(&t, 0, 8, 0), "new");
    t.wb.set_sheet_locks(0, one(8)).unwrap();
    let e = format!("{:#}", t.wb.undo_step(Some(step), true).unwrap_err());
    assert!(e.contains("A9 is locked"), "{e}");
    assert_eq!(text(&t, 0, 8, 0), "new");
}

/// A lock set after rows were inserted stays on its cells when the rows go again.
#[test]
fn a_lock_follows_its_cells_through_undo_and_redo() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let one = |row: u32| locks(json!({ "sheet": false, "ranges": [{ "area": { "row": row, "column": 0, "rows": 1, "columns": 1 } }] }));
    t.wb.with_sheets(|s| s.set(0, &[input(5, 0, "closed")])).unwrap();
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap();
    let step = t.wb.steps(1).unwrap().steps[0].step;
    t.wb.set_sheet_locks(0, one(7)).unwrap();
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!(text(&t, 0, 5, 0), "closed");
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(5));
    assert!(t.wb.with_sheets(|s| s.set(0, &[input(5, 0, "x")])).is_err());
    t.wb.undo_step(Some(step), true).unwrap();
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(7));

    // Rows inserted while the lock was there: the step itself puts the lock back.
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 3)).unwrap();
    let step = t.wb.steps(1).unwrap().steps[0].step;
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(10));
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(7));
    t.wb.undo_step(Some(step), true).unwrap();
    assert_eq!(t.wb.sheet_locks(0).unwrap(), one(10));
}

/// The order of a Table's columns and its name are held by a lock against undo and redo too.
#[test]
fn a_locked_sheet_holds_its_table_against_undo_and_redo() {
    let changes: [fn(&mut Workbook) -> anyhow::Result<()>; 2] = [
        |wb| wb.set_table_column_order("t", &["b".to_string(), "a".to_string()]).map(|_| ()),
        |wb| wb.rename_table("t", "u").map(|_| ()),
    ];
    for change in changes {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("t", "SELECT 1 AS a, 2 AS b").unwrap();
        change(&mut t.wb).unwrap();
        let step = t.wb.steps(1).unwrap().steps[0].step;
        let seen = |t: &TempWb| t.wb.sheet_tables(None).unwrap().into_iter().map(|t| (t.table, t.columns)).collect::<Vec<_>>();
        for redo in [false, true] {
            let before = seen(&t);
            t.wb.set_sheet_locks(0, locks(json!({ "sheet": true }))).unwrap();
            let e = format!("{:#}", t.wb.undo_step(Some(step), redo).unwrap_err());
            assert!(e.contains("lies on a locked sheet"), "{e}");
            assert_eq!(seen(&t), before);
            t.wb.set_sheet_locks(0, Default::default()).unwrap();
            t.wb.undo_step(Some(step), redo).unwrap();
            assert_ne!(seen(&t), before);
        }
    }
}

/// A locked sheet holds the records of its Table, against edits and SQL alike.
#[test]
fn a_locked_sheet_holds_its_table() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n FROM range(3) r(i)").unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    assert!(t.wb.set_sheet_locks(sheet, locks(json!({ "sheet": false, "ranges": [{ "area": { "row": 1, "column": 0, "rows": 1, "columns": 1 } }] }))).unwrap_err().to_string().contains("lock the whole sheet"));
    t.wb.set_sheet_locks(sheet, locks(json!({ "sheet": true }))).unwrap();
    assert!(t.wb.sql_change("UPDATE t SET n = 5", &[]).unwrap_err().to_string().contains("locked sheet"));
    assert!(t.wb.drop_table("t").is_err());
    assert_eq!(t.wb.reader().unwrap().sheet_locks().unwrap().len(), 1);
    t.wb.set_sheet_locks(sheet, Default::default()).unwrap();
    t.wb.sql_change("UPDATE t SET n = 5", &[]).unwrap();
}

fn hidden(t: &TempWb) -> Vec<u32> {
    t.wb.sheets().layout(0).unwrap().rows.iter().filter(|l| l.hidden).map(|l| l.index).collect()
}

/// Item 2: an undo takes no lock off, whoever asks for it.
#[test]
fn a_lock_is_not_undone() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true }))).unwrap();
    let step = t.wb.steps(10).unwrap().steps[0].clone();
    assert_eq!(step.label, "lock change");
    assert!(t.wb.undo_step(Some(step.step), false).is_err());
    assert!(t.wb.sheet_locks(0).unwrap().sheet);
}

/// Item 4: groups nest, fold as one step with their rows, and follow the cells.
#[test]
fn groups_fold_and_follow() {
    use crate::Axis::Rows;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(9, 0, "x")])).unwrap();
    t.wb.group_lines(0, Rows, 1, 6).unwrap();
    t.wb.group_lines(0, Rows, 2, 2).unwrap();
    assert!(t.wb.group_lines(0, Rows, 5, 4).is_err(), "it would cross a group");
    t.wb.fold_group(0, Rows, 2, 2, true).unwrap();
    assert_eq!(hidden(&t), [2, 3]);
    t.wb.fold_group(0, Rows, 1, 6, true).unwrap();
    assert_eq!(hidden(&t), [1, 2, 3, 4, 5, 6]);
    t.wb.fold_group(0, Rows, 1, 6, false).unwrap();
    assert_eq!(hidden(&t), [2, 3], "the inner one stays folded");
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(hidden(&t), [1, 2, 3, 4, 5, 6], "one step");
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap();
    let o = t.wb.reader().unwrap().sheet_outline(0).unwrap();
    assert_eq!(o.rows.iter().map(|g| (g.start, g.count)).collect::<Vec<_>>(), [(3, 6), (4, 2)]);
    t.wb.fold_to_level(0, Rows, 3).unwrap();
    assert!(hidden(&t).is_empty());
    let o = t.wb.ungroup_lines(0, Rows, 4, 1).unwrap();
    assert_eq!(o.rows.iter().map(|g| (g.start, g.count)).collect::<Vec<_>>(), [(3, 6), (5, 1)]);

    // And through an Excel file.
    t.wb.fold_group(0, Rows, 5, 1, true).unwrap();
    t.wb.group_lines(0, crate::Axis::Columns, 1, 2).unwrap();
    let file = t.dir.path().join("groups.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&file, &[], true).unwrap();
    let want = t.wb.reader().unwrap().sheet_outline(0).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    assert_eq!(back.wb.reader().unwrap().sheet_outline(0).unwrap(), want);
    assert_eq!(hidden(&back), [5]);
}

/// Item 5: repeated rows go in one step, from cells and from a Table.
#[test]
fn repeated_rows_are_removed_in_one_step() {
    use crate::Repeats;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let rows = [["Name", "City", ""], ["Ana", "Rome", "=A2&1"], ["Bo", "Oslo", "=A3&1"], ["Ana", "Rome", "=A4&1"], ["Cy", "Rome", "=A5&1"]];
    let inputs: Vec<_> = rows.iter().enumerate().flat_map(|(r, row)| row.iter().enumerate().map(move |(c, v)| input(r as u32, c as u32, v))).collect();
    t.wb.with_sheets(|s| s.set(0, &inputs)).unwrap();
    let place = Repeats::Cells { sheet: 0, area: area(0, 0, 5, 3), columns: vec![0, 1], header: true };
    let n = t.wb.remove_repeats(&place).unwrap();
    assert_eq!((n.rows, n.repeated), (4, 1));
    let pair = |removed, kept, values: &[&str]| crate::RepeatPair { removed, kept, values: values.iter().map(|v| v.to_string()).collect() };
    assert_eq!(n.pairs, [pair(Some(3), Some(1), &["Ana", "Rome"])], "sheet rows from 0");
    assert_eq!([text(&t, 0, 3, 0), text(&t, 0, 3, 2), text(&t, 0, 4, 0)], ["Cy", "Cy1", ""], "rows move up and their formulas with them");
    t.wb.undo_step(None, false).unwrap();
    assert_eq!([text(&t, 0, 3, 0), text(&t, 0, 4, 2)], ["Ana", "Cy1"]);

    t.wb.create_table_from_query("t", "SELECT i % 3 AS n, 'x' AS s FROM range(9) r(i)").unwrap();
    let place = Repeats::Table { table: "t".into(), columns: vec!["n".into(), "s".into()] };
    // Records are named by the sheet row they show in, under the Table's sort and filter.
    let seen = t.wb.reader().unwrap().count_repeats(&place).unwrap().pairs;
    assert_eq!((seen.len(), &seen[0], &seen[4]), (5, &pair(Some(4), Some(1), &["0", "x"]), &pair(Some(8), Some(2), &["1", "x"])));
    let sort = vec![crate::model::SortKey { column: "n".into(), desc: true }];
    let view = t.wb.sheet_table("t").unwrap().unwrap().view;
    t.wb.set_table_view("t", crate::model::ViewSpec { sort, filters: vec![crate::model::Filter { column: "n".into(), op: crate::model::FilterOp::Neq, value: serde_json::json!(1) }], ..view.clone() }).unwrap();
    let seen = t.wb.reader().unwrap().count_repeats(&place).unwrap().pairs;
    assert_eq!((&seen[0], &seen[1]), (&pair(Some(5), Some(4), &["0", "x"]), &pair(None, None, &["1", "x"])));
    t.wb.set_table_view("t", view).unwrap();
    assert_eq!(t.wb.remove_repeats(&place).unwrap().repeated, 6);
    assert_eq!(t.wb.reader().unwrap().count_repeats(&place).unwrap().rows, 3);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(t.wb.reader().unwrap().count_repeats(&place).unwrap().rows, 9);
}

/// Item 5: a split never makes a formula of a text, and says what it would write over.
#[test]
fn a_column_splits_into_values() {
    use crate::{SplitBy, SplitPlace};
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "a;=1+1;3"), input(1, 0, "b"), input(0, 1, "here")])).unwrap();
    let place = SplitPlace::Cells { sheet: 0, area: area(0, 0, 2, 1), header: false };
    let by = SplitBy::Delimiter { text: ";".into(), merge: false };
    let p = t.wb.reader().unwrap().preview_split(&place, &by).unwrap();
    assert_eq!((p.parts, p.replaces), (3, 1));
    assert!(t.wb.split_column(&place, &by, false, None).is_err());
    t.wb.split_column(&place, &by, true, None).unwrap();
    assert_eq!([text(&t, 0, 0, 0), text(&t, 0, 0, 1), text(&t, 0, 0, 2), text(&t, 0, 1, 0)], ["a", "=1+1", "3", "b"]);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(text(&t, 0, 0, 1), "here");

    // The first row holds the name: it is not split, and the new columns get one too.
    t.wb.with_sheets(|s| s.set(0, &[input(5, 4, "Place"), input(6, 4, "Rome;IT"), input(7, 4, "Oslo;NO;x")])).unwrap();
    let headed = SplitPlace::Cells { sheet: 0, area: area(5, 4, 3, 1), header: true };
    let p = t.wb.reader().unwrap().preview_split(&headed, &by).unwrap();
    assert_eq!((p.parts, p.names.clone(), p.rows[0].clone()), (3, vec!["Place".to_string(), "Place 2".into(), "Place 3".into()], vec!["Rome".to_string(), "IT".into()]));
    assert!(t.wb.split_column(&headed, &by, false, Some(&["One".to_string()])).is_err());
    t.wb.split_column(&headed, &by, false, Some(&["City".to_string(), "Country".into(), "=More".into()])).unwrap();
    assert_eq!([text(&t, 0, 5, 4), text(&t, 0, 5, 5), text(&t, 0, 5, 6), text(&t, 0, 6, 5)], ["City", "Country", "=More", "IT"]);

    t.wb.create_table_from_query("t", "SELECT 'x-' || i AS s FROM range(3) r(i)").unwrap();
    let place = SplitPlace::Table { table: "t".into(), column: "s".into() };
    t.wb.split_column(&place, &SplitBy::Delimiter { text: "-".into(), merge: false }, false, None).unwrap();
    let names: Vec<_> = t.wb.columns("t").unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["s", "s 1", "s 2"]);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(t.wb.columns("t").unwrap().len(), 1);
}

/// Item 6: one step each way, over sheets, with a filled-down formula as one entry.
#[test]
fn a_trace_says_what_a_cell_reads_and_what_reads_it() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.create("Other").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "2"), input(0, 1, "=A1*2"), input(1, 1, "=$A$1*3"), input(4, 4, "=SUM(A1:A3)+Other!C3")])).unwrap();
    t.wb.with_sheets(|s| s.set(1, &[input(0, 0, "=S!A1")])).unwrap();
    let r = t.wb.reader().unwrap();
    let from = r.sheet_trace(0, 0, 0).unwrap();
    assert!(from.reads.is_empty());
    assert_eq!(from.read_by.iter().map(|p| (p.sheet, p.area)).collect::<Vec<_>>(), [(0, area(0, 1, 2, 1)), (0, area(4, 4, 1, 1)), (1, area(0, 0, 1, 1))]);
    let to = r.sheet_trace(0, 4, 4).unwrap();
    assert_eq!(to.reads.iter().map(|p| (p.sheet, p.area)).collect::<Vec<_>>(), [(0, area(0, 0, 3, 1)), (1, area(2, 2, 1, 1))]);
}

/// Item 7: links and notes stay with their cells, undo, and make the Excel round trip.
#[test]
fn links_and_notes_stay_with_their_cells() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    assert!(t.wb.with_sheets(|s| s.set_cell_link(0, 0, 0, "javascript:alert(1)", None)).is_err());
    t.wb.with_sheets(|s| s.set_cell_link(0, 1, 1, "https://example.com/a", Some("Site"))).unwrap();
    t.wb.with_sheets(|s| s.set_cell_link(0, 2, 1, "#S!A1", Some("=Top"))).unwrap();
    assert_eq!([text(&t, 0, 1, 1), text(&t, 0, 2, 1)], ["Site", "=Top"]);
    t.wb.set_cell_note(0, 1, 1, "Ask <Ana> & Bo").unwrap();
    t.wb.set_cell_note(0, 5, 0, "gone soon").unwrap();
    t.wb.set_cell_note(0, 5, 0, " ").unwrap();
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap();
    let see = |wb: &crate::Workbook| {
        let r = wb.reader().unwrap();
        let links = r.sheets().cell_links(0).unwrap();
        (links.into_iter().map(|l| (l.row, l.column, l.target)).collect::<Vec<_>>(), r.cell_notes(0).unwrap().into_iter().map(|n| (n.row, n.column, n.text)).collect::<Vec<_>>())
    };
    let want = (vec![(3, 1, "https://example.com/a".to_string()), (4, 1, "#S!A1".to_string())], vec![(3, 1, "Ask <Ana> & Bo".to_string())]);
    assert_eq!(see(&t.wb), want);
    let file = t.dir.path().join("extras.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&file, &[], true).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    assert_eq!(see(&back.wb), want);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(see(&t.wb).1[0].0, 1);
}

/// Item 7: sparklines read numbers of cells, follow them, and make the Excel round trip.
#[test]
fn sparklines_draw_the_numbers_beside_them() {
    use crate::SparkKind::{Bars, WinLoss};
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("My sheet").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "1"), input(0, 1, "=A1*2"), input(0, 2, "x"), input(1, 0, "-1"), input(1, 1, "4"), input(1, 2, "5")])).unwrap();
    t.wb.set_sparklines(0, &area(0, 3, 2, 1), Some((&area(0, 0, 2, 3), Bars))).unwrap();
    t.wb.set_sparklines(0, &area(5, 0, 1, 1), Some((&area(0, 0, 2, 1), WinLoss))).unwrap();
    let see = |wb: &crate::Workbook| wb.reader().unwrap().sparklines(0).unwrap().into_iter().map(|s| (s.line.row, s.line.column, s.line.kind, s.values)).collect::<Vec<_>>();
    let want = vec![(0, 3, Bars, vec![Some(1.0), Some(2.0), None]), (1, 3, Bars, vec![Some(-1.0), Some(4.0), Some(5.0)]), (5, 0, WinLoss, vec![Some(1.0), Some(-1.0)])];
    assert_eq!(see(&t.wb), want);
    let file = t.dir.path().join("spark.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&file, &[], true).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    assert_eq!(see(&back.wb), want);
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap();
    assert_eq!(see(&t.wb)[0], (1, 3, Bars, vec![Some(1.0), Some(2.0), None]));
    t.wb.set_sparklines(0, &area(1, 3, 2, 1), None).unwrap();
    assert_eq!(see(&t.wb).len(), 1);
}

/// `=SPARKLINE(…)` draws in its own cell, from any sheet, and follows its numbers.
#[test]
fn a_formula_can_draw_a_sparkline() {
    use crate::SparkKind::{Bars, Line};
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Show").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.create("My data").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(1, &[input(0, 0, "1"), input(0, 1, "=A1*2"), input(1, 0, "7")])).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[
        input(0, 0, "=SPARKLINE('My data'!A1:B1)"),
        input(1, 0, "=SPARKLINE('My data'!A1:A2,{\"charttype\",\"column\"})"),
        input(2, 0, "=SPARKLINE('My data'!A1:B2)"),
        input(3, 0, "=SPARKLINE('My data'!A1:B1,{\"charttype\",\"bar\"})"),
        input(4, 0, "=\"x\"&SPARKLINE('My data'!A1:B1)"),
        input(5, 0, "=LEN(A1)"),
        input(6, 0, "=SPARKLINE('My data'!A1:B1,{\"max\",10})"),
    ])).unwrap();
    let see = |t: &TempWb| t.wb.reader().unwrap().sparklines(0).unwrap().into_iter().map(|s| (s.line.row, s.formula, s.line.kind, s.values)).collect::<Vec<_>>();
    let first = (0, true, Line, vec![Some(1.0), Some(2.0)]);
    assert_eq!(see(&t), [first.clone(), (1, true, Bars, vec![Some(1.0), Some(7.0)])]);
    // The cell itself is empty text; a formula that cannot draw says so with an error.
    assert_eq!([0, 2, 3, 4, 5, 6].map(|row| text(&t, 0, row, 0)), ["", "#VALUE!", "#VALUE!", "#VALUE!", "0", "#VALUE!"]);
    // Rows above the numbers move them, and the drawing follows.
    t.wb.with_sheets(|s| s.insert_rows(1, 0, 1)).unwrap();
    t.wb.with_sheets(|s| s.set(1, &[input(1, 0, "3")])).unwrap();
    assert_eq!(see(&t)[0], (0, true, Line, vec![Some(3.0), Some(6.0)]));
    t.reopen();
    assert_eq!(see(&t).len(), 2);
    // One put on the same cell by hand wins, and the formula draws again when it goes.
    t.wb.set_sparklines(0, &area(0, 0, 1, 1), Some((&area(5, 0, 1, 1), Bars))).unwrap();
    assert!(!see(&t)[0].1);
    t.wb.set_sparklines(0, &area(0, 0, 1, 1), None).unwrap();
    assert!(see(&t)[0].1);
}

/// Item 7: goal seek answers without changing anything.
#[test]
fn goal_seek_works_on_a_copy() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Loan").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "100"), input(1, 0, "0.2"), input(2, 0, "=A1*(1+A2)"), input(3, 0, "word")])).unwrap();
    let r = t.wb.reader().unwrap();
    let at = |row| crate::CellPlace { sheet: 0, row, column: 0 };
    let found = r.goal_seek(at(2), 150.0, at(1)).unwrap();
    assert_eq!((found.value, found.found, found.before), (0.5, true, Some(0.2)));
    assert_eq!(text(&t, 0, 2, 0), "120");
    for (cell, by) in [(0, 1), (2, 2), (2, 3)] {
        assert!(r.goal_seek(at(cell), 1.0, at(by)).is_err());
    }
    // An empty cell the formula does not read changes nothing.
    assert!(!r.goal_seek(at(2), 1.0, at(9)).unwrap().found);
    // One at a time in a workbook, so that many cannot take every reader.
    let running = t.wb.shared().seeking.lock().unwrap();
    assert!(r.goal_seek(at(2), 150.0, at(1)).unwrap_err().to_string().contains("another goal seek"));
    drop(running);
    r.goal_seek(at(2), 150.0, at(1)).unwrap();
}

/// On a slow machine time can be up before the search ends. The nearest number is then not passed off as the best
/// there is, and the same search with more time finds the answer.
#[test]
fn goal_seek_says_when_time_was_up() {
    use crate::goalseek::TIME_FOR_TRIES;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Loan").map(|_| ())).unwrap();
    // Flat up to 50, so that the search has to go far.
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "0"), input(1, 0, "=MAX(A1-50,0)"), input(2, 0, "=A1*0")])).unwrap();
    let r = t.wb.reader().unwrap();
    let at = |row| crate::CellPlace { sheet: 0, row, column: 0 };
    let seek = |row, tries| {
        TIME_FOR_TRIES.set(Some(tries));
        r.goal_seek(at(row), 5.0, at(0))
    };
    let short = seek(1, 8).unwrap();
    assert!(!short.found && short.late, "{short:?}");
    let all = seek(1, u32::MAX).unwrap();
    assert!(all.found && !all.late && (all.value - 55.0).abs() < 1e-6, "{all:?}");
    // No answer at all, and the whole search was made.
    let none = seek(2, u32::MAX).unwrap();
    assert!(!none.found && !none.late, "{none:?}");
    assert!(seek(1, 0).unwrap_err().to_string().contains("takes too long"));
    TIME_FOR_TRIES.set(None);
}

/// Item 7: pictures are kept in the workbook, follow the cells, and make the Excel round trip.
#[test]
fn pictures_stand_on_the_sheet() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), b"not a real one, but nobody opens it here"].concat();
    let place = |row, in_cell| crate::ImagePlace { row, column: 1, width: 120, height: 80, alt: "A \"dot\"".into(), in_cell };
    assert!(t.wb.add_image(0, b"<svg onload='x()'/>", place(1, false)).is_err());
    assert!(t.wb.add_image(0, &[png.clone(), vec![0; crate::MAX_IMAGE_BYTES]].concat(), place(1, false)).is_err());
    let one = t.wb.add_image(0, &png, place(1, false)).unwrap();
    let two = t.wb.add_image(0, &png, place(4, true)).unwrap();
    assert_eq!((one.file == two.file, one.image == two.image), (true, false));
    let r = t.wb.reader().unwrap();
    assert_eq!(r.image_data(&one.file).unwrap(), ("png".to_string(), png.clone()));
    assert!(r.image_data("other").is_err());
    let file = t.dir.path().join("pictures.xlsx");
    r.export_xlsx_round_trip(&file, &[], true).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    let got = back.wb.reader().unwrap().images(0).unwrap();
    assert_eq!(got.iter().map(|p| (p.row, p.column, p.width, p.height, p.alt.as_str(), p.file == one.file)).collect::<Vec<_>>(), [(1, 1, 120, 80, "A \"dot\"", true), (4, 1, 120, 80, "A \"dot\"", true)]);
    // Its row deleted, the floating one stays and the one in a cell goes.
    t.wb.with_sheets(|s| s.delete_rows(0, 1, 4)).unwrap();
    let rows = |wb: &crate::Workbook| wb.reader().unwrap().images(0).unwrap().iter().map(|p| p.row).collect::<Vec<_>>();
    assert_eq!(rows(&t.wb), [1]);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(rows(&t.wb), [1, 4]);
    t.wb.set_image(0, &one.image, None).unwrap();
    assert_eq!(rows(&t.wb), [4]);
}

/// Item 7: OpenDocument files, both ways.
#[test]
fn sheets_make_the_opendocument_round_trip() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("My sheet").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.create("Other").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[input(0, 0, "Name  <x>"), input(0, 1, "2026-12-23"), input(1, 0, "12.5"), input(1, 1, "=A2*2+Other!A1"), input(2, 0, "=TRUE"), input(4, 0, "'007")])).unwrap();
    t.wb.with_sheets(|s| s.set(1, &[input(0, 0, "1")])).unwrap();
    t.wb.with_sheets(|s| s.set_style(0, area(1, 0, 1, 1), &crate::StylePatch { b: Some(true), fill: Some("#FFEEDD".into()), h: Some("center".into()), num_fmt: Some("#,##0.00".into()), ..Default::default() })).unwrap();
    t.wb.with_sheets(|s| s.set_cell_link(0, 6, 0, "https://example.com", Some("Site"))).unwrap();
    t.wb.set_cell_note(0, 1, 0, "one\ntwo").unwrap();
    let file = t.dir.path().join("round.ods");
    t.wb.reader().unwrap().export_ods(&file, &[], false).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    let same = |r: u32, c: u32| assert_eq!(text(&back, 0, r, c), text(&t, 0, r, c), "{r},{c}");
    for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (4, 0), (6, 0)] { same(r, c); }
    assert_eq!(text(&back, 0, 1, 1), "26");
    let r = back.wb.reader().unwrap();
    assert_eq!(r.sheets().list().iter().map(|s| s.name.clone()).collect::<Vec<_>>(), ["My sheet", "Other"]);
    assert_eq!(r.cell_notes(0).unwrap()[0].text, "one\ntwo");
    assert_eq!(r.sheets().cell_links(0).unwrap()[0].target, "https://example.com");
}
