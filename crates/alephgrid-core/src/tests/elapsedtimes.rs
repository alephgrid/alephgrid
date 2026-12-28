//! A cell that counts hours past 24, as `[h]:mm` does, is read back from its own editor text (#152).

use super::*;
use crate::sheets::{CellArea, StylePatch};

/// A sheet whose A1 holds this number in this format. B1 is the sum of A1 and A2, and A2 holds 1.
fn sheet(code: &str, value: &str) -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    wb.set_sheet_cells(0, &[sheet_input(0, 0, value), sheet_input(1, 0, "1"), sheet_input(0, 1, "=SUM(A1:A2)")]).unwrap();
    let a1 = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
    wb.with_sheets(|s| s.set_style(0, a1, &StylePatch { num_fmt: Some(code.into()), ..Default::default() })).unwrap();
    wb
}

/// The number in a cell of row 1; `None` when it holds something else.
fn number(wb: &Workbook, column: u32) -> Option<f64> {
    use ironcalc::base::cell::CellValue;
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(0, 1, column as i32 + 1).unwrap() {
        CellValue::Number(n) => Some(n),
        _ => None,
    }
}

fn shows(wb: &Workbook) -> String {
    wb.sheets().model().unwrap().get_formatted_cell_value(0, 1, 1).unwrap()
}

/// What the editor of A1 opens with.
fn opens(wb: &Workbook) -> String {
    wb.sheets().model().unwrap().get_cell_content(0, 1, 1).unwrap()
}

fn type_in(wb: &mut Workbook, value: &str) {
    wb.set_sheet_cells(0, &[sheet_input(0, 0, value)]).unwrap();
}

/// Whether two numbers are the same time. A second is about 0.00001.
fn same(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 1e-9)
}

/// A1 is opened and entered without a change: its number, what it shows, its format and the sum
/// over it are as before.
fn opened_and_entered(code: &str, value: f64) {
    let mut wb = sheet(code, &value.to_string());
    let (shown, text) = (shows(&wb), opens(&wb));
    assert!(same(number(&wb, 0), value) && same(number(&wb, 1), value + 1.0), "{code} {value}: before");
    type_in(&mut wb, &text);
    assert!(same(number(&wb, 0), value), "{code} {value}: {text:?} was read as {:?}", number(&wb, 0));
    assert!(same(number(&wb, 1), value + 1.0), "{code} {value}: the sum is {:?}", number(&wb, 1));
    assert_eq!((shows(&wb), wb.sheets().number_format(0, 0, 0).unwrap()), (shown, code.to_string()));
}

#[test]
fn issue_152_a_time_over_24_hours_is_the_same_after_enter() {
    assert_eq!(shows(&sheet("[h]:mm", "1.1")), "26:24");
    opened_and_entered("[h]:mm", 1.1);
    // 25:00, 100:00 and 36:30:15.
    opened_and_entered("[h]:mm", 25.0 / 24.0);
    opened_and_entered("[h]:mm", 100.0 / 24.0);
    opened_and_entered("[h]:mm:ss", 131_415.0 / 86_400.0);
}

#[test]
fn issue_152_a_time_over_24_hours_can_be_typed_where_hours_are_counted() {
    for (code, typed, seconds) in [("[h]:mm", "25:00", 90_000.0), ("[h]:mm", "100:00", 360_000.0), ("[h]:mm:ss", "36:30:15", 131_415.0)] {
        let mut wb = sheet(code, "1.1");
        type_in(&mut wb, typed);
        assert!(same(number(&wb, 0), seconds / 86_400.0), "{typed} was read as {:?}", number(&wb, 0));
        assert!(same(number(&wb, 1), seconds / 86_400.0 + 1.0), "{typed}: the sum is {:?}", number(&wb, 1));
        assert_eq!((shows(&wb), wb.sheets().number_format(0, 0, 0).unwrap()), (typed.to_string(), code.to_string()));
    }
}

/// `[h]:mm` does not show the 15 seconds. The number is the same one all the same.
#[test]
fn issue_152_seconds_that_are_not_shown_are_not_lost() {
    opened_and_entered("[h]:mm", 131_415.0 / 86_400.0);
}

#[test]
fn issue_152_a_negative_time_is_the_same_after_enter() {
    opened_and_entered("[h]:mm", -1.1);
}

#[test]
fn issue_152_a_number_rule_takes_the_editor_text() {
    let mut wb = sheet("[h]:mm", "1.1");
    let area = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
    let rule = serde_json::from_value(serde_json::json!({ "area": area, "kind": "number", "min": 0.0, "max": 10.0 })).unwrap();
    wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let text = opens(&wb);
    let answer = wb.check_sheet_inputs(0, &[sheet_input(0, 0, &text)]).map_err(|e| e.to_string());
    assert_eq!(answer, Ok(()), "{text}");
}

// What is right today and has to stay.

/// The cell shows `1584:00`, which is minutes and seconds, and not hours and minutes.
#[test]
fn counted_minutes_are_the_same_after_enter() {
    assert_eq!(shows(&sheet("[mm]:ss", "1.1")), "1584:00");
    opened_and_entered("[mm]:ss", 1.1);
}

#[test]
fn times_within_a_day_are_read_as_before() {
    for (code, format) in [("general", "hh:mm"), ("hh:mm", "hh:mm"), ("[h]:mm", "[h]:mm")] {
        let mut wb = sheet(code, "0.25");
        type_in(&mut wb, "14:30");
        assert!(same(number(&wb, 0), 14.5 / 24.0), "{code}: {:?}", number(&wb, 0));
        assert_eq!((shows(&wb), wb.sheets().number_format(0, 0, 0).unwrap()), ("14:30".to_string(), format.to_string()), "{code}");
    }
    opened_and_entered("[h]:mm", 14.5 / 24.0);
}

#[test]
fn text_that_is_no_time_stays_text_where_hours_are_counted() {
    for (code, typed, wanted) in [("[h]:mm", "26:99", "26:99"), ("[h]:mm", "26:24 hours", "26:24 hours"), ("[h]:mm", "'26:24", "26:24"), ("@", "26:24", "26:24")] {
        let mut wb = sheet(code, "1.1");
        type_in(&mut wb, typed);
        assert_eq!((number(&wb, 0), shows(&wb)), (None, wanted.to_string()), "{typed} in {code}");
    }
}

// Beside the report.

#[test]
fn a_time_over_24_hours_can_be_pasted_where_hours_are_counted() {
    use crate::sheets::{PasteMode, PastedCell};
    for (code, wanted) in [("[h]:mm", Some(1.1)), ("general", None), ("hh:mm", None)] {
        let mut wb = sheet(code, "0.5");
        let cell = PastedCell { value: "26:24".into(), text: false, style: None, formula: None };
        wb.with_sheets(|s| s.paste_cells(0, (0, 0), &[vec![cell]], PasteMode::Values).map(|_| ())).unwrap();
        assert!(match wanted { Some(n) => same(number(&wb, 0), n), None => number(&wb, 0).is_none() }, "{code}: {:?}", number(&wb, 0));
    }
}

#[test]
fn a_rule_by_formula_reads_a_time_over_24_hours_as_its_number() {
    for (formula, taken) in [("=A1<2", true), ("=A1<1", false)] {
        let mut wb = sheet("[h]:mm", "0.5");
        let area = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
        let rule = serde_json::from_value(serde_json::json!({ "area": area, "kind": "custom", "formula": formula })).unwrap();
        wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
        assert_eq!(wb.check_sheet_inputs(0, &[sheet_input(0, 0, "26:24")]).is_ok(), taken, "{formula}");
    }
}

#[test]
fn seconds_that_are_not_shown_stay_within_a_day_too() {
    opened_and_entered("[h]:mm", 52_215.0 / 86_400.0);
}
