//! What a locked sheet allows, hidden formulas, protected sheets, and going back to a version.

use serde_json::json;

use super::*;
use crate::{Mutation, SheetLocks, SheetPassword};

fn type_in(t: &mut TempWb, row: u32, column: u32, text: &str) -> anyhow::Result<()> {
    t.wb.with_sheets(|s| s.set(0, &[crate::SheetInput { row, column, value: text.into(), base: None }]))
}

fn locks(v: serde_json::Value) -> SheetLocks {
    serde_json::from_value(v).unwrap()
}

fn sheet() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S")).unwrap();
    type_in(&mut t, 0, 0, "2").unwrap();
    type_in(&mut t, 1, 0, "=A1*21").unwrap();
    t
}

fn one(row: u32, column: u32) -> serde_json::Value {
    json!({ "row": row, "column": column, "rows": 1, "columns": 1 })
}

#[test]
fn a_locked_sheet_allows_what_was_chosen() {
    let mut t = sheet();
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "allow": { "insert_rows": true, "format_columns": false } }))).unwrap();
    assert!(type_in(&mut t, 4, 0, "x").is_err());
    t.wb.with_sheets(|s| s.insert_rows(0, 3, 1)).unwrap();
    assert!(t.wb.with_sheets(|s| s.delete_rows(0, 3, 1)).is_err());
    assert!(t.wb.with_sheets(|s| s.insert_columns(0, 1, 1)).is_err());
}

#[test]
fn a_range_opens_to_named_people_and_not_to_their_agents() {
    let mut t = sheet();
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "editable": [{ "area": one(5, 0), "people": ["ada"] }, { "area": one(6, 0), "roles": ["editor"] }] }))).unwrap();
    assert!(t.wb.acting_as("user:bo", |wb| wb.with_sheets(|s| s.set(0, &[crate::SheetInput { row: 5, column: 0, value: "1".into(), base: None }]))).is_err());
    t.wb.acting_as("user:ada", |wb| wb.with_sheets(|s| s.set(0, &[crate::SheetInput { row: 5, column: 0, value: "1".into(), base: None }]))).unwrap();
    assert!(t.wb.acting_as("user:ada", |wb| wb.by_agent("a", None, |wb| wb.with_sheets(|s| s.set(0, &[crate::SheetInput { row: 5, column: 0, value: "2".into(), base: None }])))).is_err());
    assert!(type_in(&mut t, 6, 0, "1").is_err());
    t.wb.with_role("editor", |wb| wb.with_sheets(|s| s.set(0, &[crate::SheetInput { row: 6, column: 0, value: "1".into(), base: None }]))).unwrap();
}

#[test]
fn a_hidden_formula_is_in_no_read() {
    let mut t = sheet();
    type_in(&mut t, 2, 0, "=A1*22").unwrap();
    // An array formula, one with a function other spreadsheets do not have, and a drawing.
    type_in(&mut t, 0, 3, "=SEQUENCE(2)*A1*23").unwrap();
    type_in(&mut t, 4, 3, "=DIVIDE(A1,2)").unwrap();
    type_in(&mut t, 5, 3, "=SPARKLINE(A1:A3)").unwrap();
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "hidden": [one(1, 0), { "row": 0, "column": 3, "rows": 6, "columns": 1 }] }))).unwrap();
    let r = t.wb.reader().unwrap();
    assert_eq!(r.sheets().cell_detail(0, 1, 0).unwrap().input, "=A1*21");
    let dir = tempfile::tempdir().unwrap();
    r.hiding(true, |r| {
        let d = r.sheets().cell_detail(0, 1, 0).unwrap();
        assert_eq!((d.input.as_str(), d.display.as_str()), ("42", "42"));
        assert_eq!(r.sheets().cell_detail(0, 2, 0).unwrap().input, "=A1*22");
        assert!(!serde_json::to_string(&r.sheets().fetch_from(0, 0, 10, 0, 5).unwrap()).unwrap().contains("*21"));
        assert!(r.sheet_formula_steps(0, 1, 0).is_err());
        assert!(r.sheet_trace(0, 1, 0).is_err());
        assert!(!serde_json::to_string(&r.sheet_trace(0, 0, 0).unwrap()).unwrap().contains("*21"));
        let search = serde_json::from_value(json!({ "text": "*21", "formulas": true })).unwrap();
        assert!(r.sheets().find(0, &search, 0, false, true, None).unwrap().hits.is_empty());
        let notes = export_said(r, false).join("\n");
        assert!(!notes.contains("*23") && !notes.contains("SEQUENCE") && !notes.contains("DIVIDE"), "{notes}");
        let drawn = r.sparklines(0).unwrap();
        assert_eq!((drawn[0].line.data.row, drawn[0].line.data.rows, drawn[0].values.len()), (5, 1, 3), "drawn, without its range");
        r.export_xlsx_round_trip(&dir.path().join("a.xlsx"), &[], false).unwrap();
    });
    let mut back = TempWb::new();
    back.wb.import_any(&dir.path().join("a.xlsx"), None).unwrap();
    assert_eq!(back.wb.sheets().cell_detail(0, 1, 0).unwrap().input, "42");
    assert_eq!(back.wb.sheets().cell_detail(0, 2, 0).unwrap().input.replace(' ', ""), "=A1*22");
    // The next reader, and a change, see the formula again.
    assert!(export_said(&r, false).join("\n").contains("*23"));
    assert_eq!(r.sparklines(0).unwrap()[0].line.data.rows, 3);
    assert_eq!(r.sheets().cell_detail(0, 1, 0).unwrap().input, "=A1*21");
}

/// What a cell shows is the same for everyone, so no formula tells one that is hidden.
#[test]
fn no_formula_tells_a_hidden_one() {
    let mut t = sheet();
    t.wb.with_sheets(|s| s.create("Open")).unwrap();
    let write = |t: &mut TempWb, row: u32, value: &str| t.wb.with_sheets(|s| s.set(1, &[crate::SheetInput { row, column: 0, value: value.into(), base: None }])).unwrap();
    let shows = |t: &TempWb, row: u32| t.wb.sheets().cell_detail(1, row, 0).unwrap().display;
    write(&mut t, 0, "=FORMULATEXT(S!A2)");
    assert_eq!(shows(&t, 0), "=A1*21");
    let hide = |t: &mut TempWb, row: u32, on: bool| t.wb.set_sheet_locks(0, locks(json!({ "sheet": on, "hidden": [one(row, 0)], "allow": { "insert_rows": true, "delete_rows": true } }))).unwrap();
    // One written before the lock, those written after it, and one that goes around.
    hide(&mut t, 1, true);
    write(&mut t, 1, "=FORMULATEXT(S!A2)");
    write(&mut t, 2, "=FORMULATEXT(INDIRECT(\"S!A\"&2))");
    write(&mut t, 3, "=IFERROR(LEN(FORMULATEXT(OFFSET(S!A1,1,0))),0)");
    write(&mut t, 4, "=CELL(\"contents\",S!A2)");
    let kept = |t: &TempWb| (0..5).map(|r| shows(t, r)).collect::<Vec<_>>();
    assert_eq!(kept(&t), ["#N/A", "#N/A", "#N/A", "0", "42"]);
    // Steps through a formula and checks of a typed one work on copies.
    let r = t.wb.reader().unwrap();
    assert!(!serde_json::to_string(&r.sheet_formula_steps(1, 3, 0).unwrap()).unwrap().contains("*21"));
    assert!(!serde_json::to_string(&r.check_sheet_formula(1, 9, 0, "=FORMULATEXT(S!A2)").unwrap()).unwrap().contains("*21"));
    // The lock follows its cells, and so does what is told.
    t.wb.with_sheets(|s| s.insert_rows(0, 1, 1)).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 2, 0).unwrap().input.replace(' ', ""), "=A1*21");
    assert_eq!((shows(&t, 0), shows(&t, 1)), ("#N/A".into(), "#N/A".into()));
    assert!(t.wb.undo_step(None, false).is_err(), "the lock stands in the way of an undo");
    // Opened again (without the reader, as after a restart), by hand, and without the lock.
    drop(r);
    t.reopen();
    assert_eq!(shows(&t, 0), "#N/A");
    hide(&mut t, 2, false);
    assert_eq!(shows(&t, 0), "=A1*21");
    t.wb.set_calculation(crate::calculation::CalculationOptions { manual: true, ..Default::default() }).unwrap();
    hide(&mut t, 2, true);
    assert_eq!(shows(&t, 0), "#N/A", "also when the workbook calculates by hand");
}

/// How a Table is sorted and filtered is one for everyone, so the lock decides about it too:
/// asked for directly, from a slicer or an agent, or by undo.
#[test]
fn a_table_on_a_locked_sheet_is_sorted_and_filtered_when_allowed() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n, i * 2 AS m FROM range(5) r(i)").unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    let view = |v: serde_json::Value| -> crate::ViewSpec { serde_json::from_value(v).unwrap() };
    let sorted = view(json!({ "table": "t", "sort": [{ "column": "n", "descending": true }] }));
    let filtered = view(json!({ "table": "t", "filters": [{ "column": "n", "op": "gt", "value": 2 }] }));
    let fewer = view(json!({ "table": "t", "hidden": ["m"] }));
    let plain = view(json!({ "table": "t" }));
    for (name, wanted) in [("sort", &sorted), ("filter", &filtered), ("format_columns", &fewer)] {
        let lock = |on: bool| {
            let mut allow = json!({ "sort": true, "filter": true, "format_columns": true });
            allow[name] = json!(on);
            locks(json!({ "sheet": true, "allow": allow }))
        };
        t.wb.set_sheet_locks(sheet, lock(false)).unwrap();
        let e = t.wb.set_table_view("t", wanted.clone()).unwrap_err().to_string();
        assert!(e.contains("locked sheet") && e.contains("not allowed"), "{name}: {e}");
        assert_eq!(t.wb.sheet_table("t").unwrap().unwrap().view, plain, "{name}");
        t.wb.set_sheet_locks(sheet, lock(true)).unwrap();
        t.wb.set_table_view("t", wanted.clone()).unwrap();
        let step = t.wb.steps(1).unwrap().steps[0].step;
        t.wb.set_sheet_locks(sheet, lock(false)).unwrap();
        assert!(format!("{:#}", t.wb.undo_step(Some(step), false).unwrap_err()).contains("not allowed"), "{name}");
        t.wb.set_sheet_locks(sheet, lock(true)).unwrap();
        t.wb.undo_step(Some(step), false).unwrap().unwrap();
        assert_eq!(t.wb.sheet_table("t").unwrap().unwrap().view, plain, "{name}");
    }
}

#[test]
fn a_password_goes_through_a_file() {
    let mut t = sheet();
    let password = SheetPassword::new("spring", b"0123456789abcdef", "keyed".into());
    t.wb.set_sheet_locks(0, SheetLocks { password: Some(password), ..locks(json!({ "sheet": true, "allow": { "sort": false, "objects": true } })) }).unwrap();
    assert!(t.wb.sheet_password_opens(0, "", "keyed").unwrap());
    let r = t.wb.reader().unwrap();
    let told = serde_json::to_string(&r.sheet_locks().unwrap()).unwrap();
    assert!(told.contains("\"has_password\":true") && !told.contains("salt") && !told.contains("keyed"), "{told}");
    let dir = tempfile::tempdir().unwrap();
    r.export_xlsx_round_trip(&dir.path().join("a.xlsx"), &[], false).unwrap();
    let mut back = TempWb::new();
    back.wb.import_any(&dir.path().join("a.xlsx"), None).unwrap();
    let got = back.wb.sheet_locks(0).unwrap();
    assert!(got.sheet && got.allow.objects && !got.allow.sort && got.allow.format_rows);
    assert!(back.wb.sheet_password_opens(0, "spring", "other").unwrap());
    assert!(!back.wb.sheet_password_opens(0, "winter", "other").unwrap());
}

#[test]
fn protected_sheets_stay_as_they_are() {
    let mut t = sheet();
    t.wb.with_sheets(|s| s.create("T")).unwrap();
    t.wb.set_structure_locked(true).unwrap();
    assert!(t.wb.with_sheets(|s| s.create("U")).is_err());
    assert!(t.wb.with_sheets(|s| s.rename(1, "V")).is_err());
    assert!(t.wb.with_sheets(|s| s.delete(1)).is_err());
    assert!(t.wb.create_demo_table(3).is_ok() || t.wb.sheets().list().len() == 2);
    assert_eq!(t.wb.sheets().list().len(), 2);
    type_in(&mut t, 8, 0, "fine").unwrap();
    t.wb.set_structure_locked(false).unwrap();
    t.wb.with_sheets(|s| s.rename(1, "V")).unwrap();
}

#[test]
fn a_version_comes_back_and_goes_again() {
    let mut t = sheet();
    t.wb.create_demo_table(20).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("v.duckdb");
    t.wb.backup_to(&file).unwrap();
    let tables = t.wb.list_tables().unwrap();
    let name = tables[0].name.clone();
    type_in(&mut t, 0, 0, "10").unwrap();
    t.wb.drop_table(&name).unwrap();
    let m = || Mutation { id: None, op: "restore_version", actor: None, summary: "restore".into() };
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true }))).unwrap();
    assert!(t.wb.restore_version(&file, m()).unwrap_err().to_string().contains("locked"));
    t.wb.set_sheet_locks(0, SheetLocks::default()).unwrap();
    t.wb.restore_version(&file, m()).unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 1, 0).unwrap().display, "42");
    assert_eq!(t.wb.list_tables().unwrap()[0].row_count, tables[0].row_count);
    // One step back, one step on, and back again.
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 1, 0).unwrap().display, "210");
    assert!(t.wb.list_tables().unwrap().is_empty());
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 1, 0).unwrap().display, "42");
    // It works on as before.
    type_in(&mut t, 0, 0, "3").unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 1, 0).unwrap().display, "63");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(t.wb.sheets().cell_detail(0, 1, 0).unwrap().display, "42");
}

/// The question takes the lock of the sheets more than once: it must let go in between.
#[test]
fn asking_for_hidden_formulas_does_not_wait_for_itself() {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut t = sheet();
        let before = t.wb.has_hidden_formulas().unwrap();
        t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "hidden": [one(1, 0)] }))).unwrap();
        done.send((before, t.wb.has_hidden_formulas().unwrap())).unwrap();
    });
    assert_eq!(wait.recv_timeout(std::time::Duration::from_secs(60)).expect("it hangs or failed"), (false, true));
}

/// It stays so when the locked sheet is hidden as well.
#[test]
fn a_hidden_sheet_still_hides_its_formulas() {
    let mut t = sheet();
    t.wb.with_sheets(|s| s.create("Other")).unwrap();
    let hides = |wb: &Workbook| (wb.has_hidden_formulas().unwrap(), wb.reader().unwrap().has_hidden_formulas());
    assert_eq!(hides(&t.wb), (false, false));
    t.wb.set_sheet_locks(0, locks(json!({ "sheet": true, "hidden": [one(1, 0)] }))).unwrap();
    assert_eq!(hides(&t.wb), (true, true));
    t.wb.with_sheets(|s| s.hide_sheet(0)).unwrap();
    assert_eq!(hides(&t.wb), (true, true), "the sheet is hidden");
    t.wb.with_sheets(|s| s.unhide_sheet("S")).unwrap();
    assert_eq!(hides(&t.wb), (true, true), "the sheet is shown again");
}
