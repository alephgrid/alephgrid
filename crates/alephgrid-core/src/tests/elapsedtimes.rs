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

// A formula written again over itself (review of #152).

/// A1 is a formula over B2:B8 in this format; B2 is 1.1 and B3 is 1. `again` writes the same
/// formula once more; then B2 becomes 2.1, and the total follows.
fn written_again(code: &str, formula: &str, again: impl Fn(&mut Workbook, &str)) -> Result<(), String> {
    let mut wb = sheet(code, "0.5");
    wb.set_sheet_cells(0, &[sheet_input(0, 0, formula), sheet_input(1, 1, "1.1"), sheet_input(2, 1, "1")]).unwrap();
    assert!(same(number(&wb, 0), 2.1), "{code} {formula}: {:?}", number(&wb, 0));
    again(&mut wb, formula);
    let text = opens(&wb);
    wb.set_sheet_cells(0, &[sheet_input(1, 1, "2.1")]).unwrap();
    if text == formula && same(number(&wb, 0), 3.1) { Ok(()) } else { Err(format!("{code} {formula}: the cell holds {text:?}, the total is {:?}", number(&wb, 0))) }
}

/// Each format with a formula that has a colon and one that has none.
fn all_written_again(again: impl Fn(&mut Workbook, &str)) {
    let mut wrong = Vec::new();
    for code in ["[h]:mm", "[h]:mm:ss", "[hh]:mm", "[m]:ss", "general"] {
        for formula in ["=SUM(B2:B8)", "=B2+B3"] {
            wrong.extend(written_again(code, formula, &again).err());
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_formula_typed_again_stays_a_formula() {
    all_written_again(type_in);
}

/// With its formula, as other spreadsheets put it on the clipboard. Plain text that begins with
/// `=` is sent by the web client as if it was typed.
#[test]
fn a_formula_pasted_again_stays_a_formula() {
    use crate::sheets::{PasteMode, PastedCell};
    for mode in [PasteMode::All, PasteMode::Formulas] {
        all_written_again(|wb, formula| {
            let code = wb.sheets().number_format(0, 0, 0).unwrap();
            let style = Some(StylePatch { num_fmt: Some(code), ..Default::default() });
            let relative = if formula == "=B2+B3" { "=R[1]C[1]+R[2]C[1]" } else { "=SUM(R[1]C[1]:R[7]C[1])" };
            let cell = PastedCell { value: shows(wb), text: false, style, formula: Some(relative.into()) };
            wb.check_pasted_cells(0, (0, 0), &[vec![cell.clone()]], mode).unwrap();
            wb.paste_cells(0, (0, 0), &[vec![cell]], mode, &Default::default()).unwrap();
        });
    }
}

#[test]
fn a_formula_an_agent_writes_again_stays_a_formula() {
    all_written_again(|wb, formula| {
        let op = ChangeOp::Batch { ops: vec![SheetOp::WriteCells { sheet: "S".into(), cells: vec![CellWrite { row: 0, column: 0, value: formula.into() }] }] };
        let effect = wb.preview_change("agent:a", &op, 5).unwrap();
        let n = NewChangeset { op: &op, title: "again", rationale: "", proposer: "agent:a", run: None, taint: &[], supersedes: None, operation_id: None };
        let id = wb.create_changeset(n, &effect).unwrap().id;
        wb.apply_changeset(&id, "a person").unwrap().unwrap();
    });
}

/// A time over 24 hours typed over a formula is that time.
#[test]
fn a_time_typed_over_a_formula_replaces_it() {
    let mut wb = sheet("[h]:mm", "0.5");
    type_in(&mut wb, "=SUM(B2:B8)");
    type_in(&mut wb, "26:24");
    assert!(same(number(&wb, 0), 1.1) && !opens(&wb).starts_with('='), "{:?}", opens(&wb));
}

/// Rules ask nothing of a formula, also when it is written again over a total they do not allow.
#[test]
fn a_rule_takes_a_formula_written_again() {
    for rule in [serde_json::json!({ "kind": "number", "max": 1.0 }), serde_json::json!({ "kind": "custom", "formula": "=A1<1" })] {
        let mut wb = sheet("[h]:mm", "0.5");
        wb.set_sheet_cells(0, &[sheet_input(0, 0, "=SUM(B2:B8)"), sheet_input(1, 1, "1.1")]).unwrap();
        let mut all = serde_json::json!({ "area": CellArea { row: 0, column: 0, rows: 1, columns: 1 } });
        all.as_object_mut().unwrap().extend(rule.as_object().unwrap().clone());
        wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![serde_json::from_value(all).unwrap()] }).unwrap();
        wb.check_sheet_inputs(0, &[sheet_input(0, 0, "=SUM(B2:B8)")]).unwrap();
        assert!(wb.check_sheet_inputs(0, &[sheet_input(0, 0, "26:24")]).is_err(), "{rule}");
    }
}

/// `14:30` over 14:30:15, which the cell shows as `14:30`: it is what the editor shows, so the
/// seconds stay, typed and pasted alike. Another time has the seconds that were written.
#[test]
fn a_time_pasted_over_the_same_shown_time_keeps_the_seconds_that_are_not_shown() {
    use crate::sheets::{PasteMode, PastedCell};
    for (text, wanted) in [("14:30", 52_215.0), ("14:31", 52_260.0), ("14:30:00", 52_200.0)] {
        let mut wb = sheet("[h]:mm", &(52_215.0 / 86_400.0).to_string());
        let cell = PastedCell { value: text.into(), text: false, style: None, formula: None };
        wb.paste_cells(0, (0, 0), &[vec![cell]], PasteMode::Values, &Default::default()).unwrap();
        assert!(same(number(&wb, 0), wanted / 86_400.0), "pasted {text}: {:?}", number(&wb, 0));
        let mut wb = sheet("[h]:mm", &(52_215.0 / 86_400.0).to_string());
        type_in(&mut wb, text);
        assert!(same(number(&wb, 0), wanted / 86_400.0), "typed {text}: {:?}", number(&wb, 0));
    }
}

// A paste that brings a number format (the format after the paste reads the text).

/// A1 of this format holds `was`; `text` is pasted into it with the number format `brought`. The cell
/// holds `Ok` of a number or `Err` of a text.
fn pasted_with(code: &str, was: &str, text: &str, brought: &str) -> Result<f64, String> {
    use crate::sheets::{PasteMode, PastedCell};
    let mut wb = sheet(code, "0.5");
    type_in(&mut wb, was);
    let before = (number(&wb, 0), shows(&wb));
    let style = Some(StylePatch { num_fmt: Some(brought.into()), ..Default::default() });
    let cell = PastedCell { value: text.into(), text: false, style, formula: None };
    wb.paste_cells(0, (0, 0), &[vec![cell]], PasteMode::All, &Default::default()).unwrap();
    assert!(wb.sheets().number_format(0, 0, 0).unwrap().eq_ignore_ascii_case(brought), "{text} with {brought} into {code}");
    let now = number(&wb, 0).ok_or_else(|| shows(&wb));
    assert!(wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!((number(&wb, 0), shows(&wb), wb.sheets().number_format(0, 0, 0).unwrap()), (before.0, before.1, code.to_string()), "one step back");
    assert!(wb.undo_sheet_step(true).unwrap().changed);
    assert_eq!(number(&wb, 0).ok_or_else(|| shows(&wb)), now, "{text} with {brought} into {code}: done again");
    assert!(wb.sheets().number_format(0, 0, 0).unwrap().eq_ignore_ascii_case(brought), "{text} with {brought} into {code}: done again");
    now
}

#[test]
fn a_paste_reads_its_text_by_the_format_it_brings() {
    let (time, half_past_two) = (Ok(1.1), Ok(14.5 / 24.0));
    let text = |t: &str| Err(t.to_string());
    let mut wrong = Vec::new();
    for (code, pasted, brought, wanted) in [
        ("[h]:mm", "26:24", "mm:ss", text("26:24")),
        ("[h]:mm", "26:24", "general", text("26:24")),
        ("[h]:mm", "26:24", "0.00", text("26:24")),
        ("[h]:mm", "26:24", "m/d/yyyy", text("26:24")),
        ("[h]:mm", "26:24", "hh:mm", text("26:24")),
        ("[h]:mm", "26:24", "@", text("26:24")),
        ("[h]:mm", "26:24", "[h]:mm:ss", time.clone()),
        ("general", "26:24", "[h]:mm", time.clone()),
        ("0.00", "26:24", "[h]:mm", time.clone()),
        ("@", "26:24", "[h]:mm", time),
        ("general", "26:99", "[h]:mm", text("26:99")),
        ("[h]:mm", "14:30", "0.00", half_past_two.clone()),
        ("general", "14:30", "[h]:mm", half_past_two.clone()),
        ("@", "14:30", "general", half_past_two),
        // The day is first in the cell before the paste, or in the one after it.
        ("d/m/yy", "4/1/27", "general", Ok(46478.0)),
        ("d/m/yy", "4/1/27", "m/d/yy", Ok(46478.0)),
        ("m/d/yy", "4/1/27", "d/m/yy", Ok(46391.0)),
        ("d/m/yy", "15%", "0.00", Ok(0.15)),
        ("[h]:mm", "word", "0.00", text("word")),
        ("@", "007", "0", Ok(7.0)),
    ] {
        let now = pasted_with(code, "0.25", pasted, brought);
        let right = match (&now, &wanted) { (Ok(a), Ok(b)) => same(Some(*a), *b), (a, b) => a == b };
        if !right {
            wrong.push(format!("{pasted} with {brought} into {code}: {now:?}, wanted {wanted:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The cell held a time with ten seconds that `[h]:mm` does not show. They were not copied.
#[test]
fn a_paste_with_its_format_takes_nothing_of_the_number_before() {
    let with_seconds = (95_050.0f64 / 86_400.0).to_string();
    for code in ["general", "[h]:mm"] {
        assert!(same(pasted_with(code, &with_seconds, "26:24", "[h]:mm").ok(), 1.1), "{code}");
    }
}

/// Without a number format of its own a paste reads by the format of the cell, as before.
#[test]
fn a_paste_without_a_number_format_reads_by_the_cell() {
    use crate::sheets::{PasteMode, PastedCell};
    for style in [None, Some(StylePatch { b: Some(true), ..Default::default() })] {
        let mut wb = sheet("[h]:mm", "0.5");
        let cell = PastedCell { value: "26:24".into(), text: false, style, formula: None };
        wb.paste_cells(0, (0, 0), &[vec![cell]], PasteMode::All, &Default::default()).unwrap();
        assert!(same(number(&wb, 0), 1.1));
        assert_eq!(shows(&wb), "26:24");
    }
}

/// One time over 24 hours goes on by days, as one of 14:30 does.
#[test]
fn a_dragged_time_over_24_hours_goes_on_by_days() {
    let mut wb = sheet("[h]:mm", "1.1");
    let area = |rows: u32| CellArea { row: 0, column: 0, rows, columns: 1 };
    wb.with_sheets(|s| s.drag_fill(0, area(1), area(3))).unwrap();
    let shown = |row: i32| wb.sheets().model().unwrap().get_formatted_cell_value(0, row, 1).unwrap();
    assert_eq!([1, 2, 3].map(shown), ["26:24", "50:24", "74:24"]);
}

// A time that is edited in a cell which does not show all that it holds (#300).
//
// Two fixes are right: the editor opens with all that the cell holds (as it does today for
// `d/m/yy` with a time), or it opens with what the cell shows and the rest is kept. So these tests
// change the time inside the text that the editor opens with, whatever stands around it.

/// 4 January 2027.
const FOURTH: f64 = 46_391.0;

fn clock(h: u32, m: u32, s: u32) -> f64 {
    f64::from(h * 3600 + m * 60 + s) / 86_400.0
}

/// A1 holds `value` in this format. Its editor is opened, the first of `changes` whose old time
/// stands there is made, and the text is entered over what was read, as the web client does.
fn edited(code: &str, value: f64, changes: &[(&str, &str)]) -> Workbook {
    let mut wb = sheet(code, &value.to_string());
    let text = opens(&wb);
    let (from, to) = changes.iter().find(|(from, _)| text.contains(from)).unwrap_or_else(|| panic!("{code}: the editor shows {text:?}, without the time"));
    let input = SheetInput { base: Some(text.clone()), ..sheet_input(0, 0, &text.replacen(from, to, 1)) };
    wb.set_sheet_cells(0, &[input]).unwrap();
    assert_eq!(wb.sheets().number_format(0, 0, 0).unwrap(), code, "the format stays");
    wb
}

/// What is wrong with the number in A1, or with the sum over it.
fn unlike(wb: &Workbook, code: &str, wanted: f64) -> Option<String> {
    let (held, sum) = (number(wb, 0), number(wb, 1));
    (!same(held, wanted) || !same(sum, wanted + 1.0)).then(|| format!("{code}: holds {held:?} and the sum is {sum:?}, wanted {wanted}"))
}

#[test]
fn issue_300_an_edited_time_keeps_the_date_and_the_seconds_that_are_not_shown() {
    let wrong: Vec<String> = ["hh:mm", "h:mm", "h:mm AM/PM", "hh:mm:ss"]
        .into_iter()
        .filter_map(|code| unlike(&edited(code, FOURTH + clock(9, 15, 42), &[("09:15", "10:15"), ("9:15", "10:15")]), code, FOURTH + clock(10, 15, 42)))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn issue_300_a_date_shown_as_a_time_is_the_same_after_enter() {
    for code in ["hh:mm", "h:mm AM/PM", "hh:mm:ss"] {
        opened_and_entered(code, FOURTH + clock(9, 15, 42));
    }
}

/// 26:24:15 shows as `02:24`. An editor that opens with the plain number hides nothing either.
#[test]
fn issue_300_an_edited_time_over_24_hours_keeps_its_day() {
    let held = 1.0 + clock(2, 24, 15);
    let text = opens(&sheet("hh:mm", &held.to_string()));
    if text.parse::<f64>().is_ok() {
        return opened_and_entered("hh:mm", held);
    }
    assert_eq!(unlike(&edited("hh:mm", held, &[("02:24", "02:25")]), "hh:mm", 1.0 + clock(2, 25, 15)), None);
}

#[test]
fn issue_300_an_edited_time_without_a_date_keeps_the_seconds_that_are_not_shown() {
    assert_eq!(unlike(&edited("hh:mm", clock(9, 15, 42), &[("09:15", "10:15")]), "hh:mm", clock(10, 15, 42)), None);
}

/// Seconds that a person writes are the ones that count. The date is still there.
#[test]
fn issue_300_seconds_written_in_the_editor_replace_the_ones_not_shown() {
    let wb = edited("hh:mm", FOURTH + clock(9, 15, 42), &[("09:15:42", "09:15:30"), ("09:15", "09:15:30")]);
    assert_eq!(unlike(&wb, "hh:mm", FOURTH + clock(9, 15, 30)), None);
}

/// A rule reads the number that the cell will hold, and not the time alone.
#[test]
fn issue_300_a_rule_sees_the_date_of_an_edited_time() {
    let mut wb = sheet("hh:mm", &(FOURTH + clock(9, 15, 42)).to_string());
    let area = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
    let rule = serde_json::from_value(serde_json::json!({ "area": area, "kind": "number", "min": 46_000.0 })).unwrap();
    wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let text = opens(&wb).replacen("09:15", "10:15", 1);
    let answer = wb.check_sheet_inputs(0, &[sheet_input(0, 0, &text)]).map_err(|e| e.to_string());
    assert_eq!(answer, Ok(()), "{text}");
}

/// The same place in the code as #300: the editor opens with what the cell shows, and nothing asks
/// whether the cell reads that back.
#[test]
fn issue_297_a_time_with_a_word_in_its_format_is_the_same_after_enter() {
    opened_and_entered("h\"h \"mm", clock(14, 25, 0));
}

// Right today, and has to stay.

#[test]
fn a_cell_that_holds_only_a_time_gets_no_date_when_it_is_edited() {
    for (code, text) in [("hh:mm", "09:15"), ("[h]:mm", "9:15")] {
        assert_eq!(opens(&sheet(code, &clock(9, 15, 0).to_string())), text, "{code}");
        assert_eq!(unlike(&edited(code, clock(9, 15, 0), &[("9:15", "8:45")]), code, clock(8, 45, 0)), None);
    }
}

#[test]
fn a_whole_date_and_time_typed_over_a_shown_time_replaces_all_of_it() {
    let mut wb = sheet("hh:mm", &(FOURTH + clock(9, 15, 42)).to_string());
    type_in(&mut wb, "2027-02-01 08:00");
    assert_eq!(unlike(&wb, "hh:mm", FOURTH + 28.0 + clock(8, 0, 0)), None);
    assert_eq!(shows(&wb), "08:00");
}

#[test]
fn an_edited_time_keeps_what_a_format_with_a_day_does_not_show() {
    for code in ["dd/mm/yyyy", "yyyy-mm-dd hh:mm"] {
        assert_eq!(unlike(&edited(code, FOURTH + clock(9, 15, 42), &[("09:15", "10:15")]), code, FOURTH + clock(10, 15, 42)), None);
    }
}

// Beside the report.

#[test]
fn the_editor_shows_all_of_a_time_that_its_cell_cannot_read_back() {
    let quarter = clock(9, 15, 42);
    let wrong: Vec<_> = [
        ("hh:mm", FOURTH + quarter, "2027-01-04 09:15:42"),
        ("hh:mm", FOURTH, "2027-01-04 00:00"),
        ("hh:mm", quarter, "09:15:42"),
        ("h:mm AM/PM", clock(21, 15, 0), "9:15 PM"),
        ("h:mm AM/PM", clock(21, 15, 42), "21:15:42"),
        // Without an hour before it, the engine takes `mm` for the month.
        ("mm:ss", FOURTH + quarter, "2027-01-04 09:15:42"),
        // The cell shows `9:5`, which is no time when it is typed.
        ("h:m", clock(9, 5, 0), "09:05"),
        ("d/m/yy h:m", FOURTH + clock(9, 5, 0), "2027-01-04 09:05"),
        ("\"at \"hh:mm", quarter, "09:15:42"),
        ("hh:mm", 1.0 + clock(2, 24, 15), "1899-12-31 02:24:15"),
        ("hh:mm", -0.0625, "-0.0625"),
        ("[h]\"h \"mm", 1.1, "26:24"),
        ("[h]\"h \"mm", 1.0 + clock(2, 24, 15), "26:24:15"),
        ("[h]\"h \"mm", clock(9, 15, 0), "09:15"),
        ("[h]:mm", -1.1, "-26:24"),
        // Ten seconds below zero: the seconds are not shown, and stay.
        ("[h]:mm", -clock(0, 0, 10), "0:00"),
        ("[h]:mm:ss", -clock(0, 0, 10), "-0:00:10"),
        // With words in the format a time below zero is given as its number.
        ("[h]\"h \"mm", -1.5, "-1.5"),
    ]
    .into_iter()
    .filter_map(|(code, held, wanted)| {
        let text = opens(&sheet(code, &held.to_string()));
        opened_and_entered(code, held);
        (text != wanted).then(|| format!("{code} {held}: {text:?}, wanted {wanted:?}"))
    })
    .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The time now has parts of a second, which no editor shows.
#[test]
fn parts_of_a_second_stay_when_the_text_of_the_editor_is_entered_unchanged() {
    for code in ["hh:mm", "hh:mm:ss", "yyyy-mm-dd hh:mm", "d/m/yy", "[h]:mm"] {
        for held in [FOURTH + 0.385_763_123_456, 0.385_763_123_456] {
            let mut wb = sheet(code, &held.to_string());
            let (before, text) = (number(&wb, 0), opens(&wb));
            type_in(&mut wb, &text);
            assert_eq!(number(&wb, 0), before, "{code}: {text}");
        }
    }
}

#[test]
fn replacing_in_the_editor_text_of_a_time_gives_a_time() {
    use crate::sheets::SheetSearch;
    for (held, search, with, wanted) in [
        (clock(9, 15, 42), "09:", "10:", clock(10, 15, 42)),
        (clock(9, 15, 42), "09:", "x:", clock(9, 15, 42)),
        (FOURTH + clock(9, 15, 42), "09:", "10:", FOURTH + clock(10, 15, 42)),
        // Without its date it would be another moment.
        (FOURTH + clock(9, 15, 42), "2027-01-04 ", "", FOURTH + clock(9, 15, 42)),
    ] {
        let mut wb = sheet("hh:mm", &held.to_string());
        let find = SheetSearch { text: search.into(), formulas: true, ..Default::default() };
        wb.with_sheets(|s| s.replace_within(0, &find, with, Some(CellArea { row: 0, column: 0, rows: 1, columns: 1 }))).unwrap();
        assert!(same(number(&wb, 0), wanted), "{held}: {search:?} to {with:?} gives {:?}", number(&wb, 0));
    }
}

/// What a number shows in a format.
fn shown(value: f64, code: &str) -> String {
    ironcalc::base::number_format::format_number(value, code, "en").text
}

/// A time below zero shows what the same time above zero shows, with a minus sign in front (#299).
/// What shows as zero has no sign.
#[test]
fn issue_299_a_time_below_zero_mirrors_the_one_above() {
    // To five minutes by the second, then on to 50 hours in steps of 607 seconds.
    for s in (0..300).chain((300..180_000).step_by(607)) {
        let (h, m) = (s / 3600, s / 60);
        for (code, want, zero) in [
            ("[h]:mm", format!("{h}:{:02}", m % 60), m == 0),
            ("[hh]:mm", format!("{h:02}:{:02}", m % 60), m == 0),
            ("[h]:mm:ss", format!("{h}:{:02}:{:02}", m % 60, s % 60), s == 0),
            ("[m]:ss", format!("{m}:{:02}", s % 60), s == 0),
            ("[mm]", format!("{m:02}"), m == 0),
            ("[s]", format!("{s}"), s == 0),
            ("[hh]", format!("{h:02}"), h == 0),
        ] {
            let value = f64::from(s) / 86_400.0;
            assert_eq!(shown(value, code), want, "{s} seconds in {code}");
            let below = if zero { want } else { format!("-{want}") };
            assert_eq!(shown(-value, code), below, "{s} seconds below zero in {code}");
        }
    }
}

#[test]
fn issue_299_times_below_zero_at_the_edges() {
    let seconds = |s: f64, code: &str| shown(s / 86_400.0, code);
    // A day, and many of them.
    assert_eq!(["[h]:mm", "[h]:mm:ss", "[m]:ss", "[s]", "[hh]"].map(|c| shown(-1.0, c)), ["-24:00", "-24:00:00", "-1440:00", "-86400", "-24"]);
    assert_eq!(shown(-1_000_000.0 / 24.0, "[h]:mm"), "-1000000:00");
    // Less than is shown.
    assert_eq!(["[h]:mm", "[h]:mm:ss", "[m]:ss", "[s]"].map(|c| seconds(-0.4, c)), ["0:00", "0:00:00", "0:00", "0"]);
    assert_eq!(["[h]:mm", "[h]:mm:ss", "[m]:ss", "[s]"].map(|c| seconds(-0.5, c)), ["0:00", "-0:00:01", "-0:01", "-1"]);
    assert_eq!(["[h]:mm", "[h]:mm:ss", "[hh]"].map(|c| seconds(-59.0, c)), ["0:00", "-0:00:59", "00"]);
    assert_eq!(["[h]:mm", "[h]:mm:ss"].map(|c| shown(-0.0, c)), ["0:00", "0:00:00"]);
    // The sign stands before the words of the format. A section for numbers below zero has its own.
    assert_eq!(shown(-2.5 / 24.0, "[h]:mm\" h\""), "-2:30 h");
    assert_eq!(shown(-2.5 / 24.0, "\"T \"[h]:mm"), "-T 2:30");
    assert_eq!(shown(-2.5 / 24.0, "[h]:mm;([h]:mm)"), "(2:30)");
    // No day comes before the first one, also beside counted hours.
    assert_eq!(shown(-1.5, "d [h]:mm"), "#VALUE!");
}

#[test]
fn issue_299_a_time_below_zero_is_the_same_after_enter() {
    for (seconds, minutes, full) in [(-9000.0, "-2:30", "-2:30:00"), (-600.0, "-0:10", "-0:10:00"), (-615.0, "-0:10", "-0:10:15"), (-10.0, "0:00", "-0:00:10")] {
        for (code, text) in [("[h]:mm", minutes), ("[h]:mm:ss", full)] {
            let value: f64 = seconds / 86_400.0;
            let wb = sheet(code, &value.to_string());
            assert_eq!((shows(&wb).as_str(), opens(&wb).as_str()), (text, text), "{seconds} seconds in {code}");
            opened_and_entered(code, value);
        }
    }
    let text = |formula: &str| shows(&sheet("general", formula));
    assert_eq!(text("=TEXT(-2.5/24,\"[h]:mm\")"), "-2:30");
    assert_eq!(text("=TEXT(-10/86400,\"[h]:mm\")"), "0:00");
}

/// A person gives A1 the format `[h]:mm`, types 5 in B1 and minus two and a half hours in A1. The
/// last step is the one that the code of 0.6.0 stored for it, which showed `-3:30`.
fn with_a_step_of_0_6_0() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let a1 = CellArea { row: 0, column: 0, rows: 1, columns: 1 };
    t.wb.with_sheets(|s| s.set_style(0, a1, &StylePatch { num_fmt: Some("[h]:mm".into()), ..Default::default() })).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 1, "5")]).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "-0.1041666667")]).unwrap();
    assert_eq!(last_step(&t.wb).0, STEP_0_6_0);
    t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET marks = unhex('{MARK_0_6_0}') WHERE step = (SELECT max(step) FROM _rf_steps)")).unwrap();
    t.reopen();
    t
}

const STEP_0_6_0: &str = "22000000000000000101000400040104010D2D302E313034313636363636370100040101040101040100";
const MARK_0_6_0: &str = "99ED3176348E5E52";

/// The diffs and the marks of the latest step, in hex.
fn last_step(wb: &Workbook) -> (String, String) {
    let row = wb.raw_query("SELECT hex(cells), hex(marks) FROM _rf_steps ORDER BY step DESC LIMIT 1").unwrap().remove(0);
    let text = |v: &duckdb::types::Value| match v {
        duckdb::types::Value::Text(t) => t.clone(),
        other => panic!("{other:?}"),
    };
    (text(&row[0]), text(&row[1]))
}

#[test]
fn issue_299_a_step_of_0_6_0_with_a_time_below_zero_is_undone_and_redone() {
    let mut t = with_a_step_of_0_6_0();
    assert_eq!(shows(&t.wb), "-2:30");
    for _ in 0..2 {
        t.wb.undo_step(None, false).unwrap();
        assert_eq!((number(&t.wb, 0), number(&t.wb, 1)), (None, Some(5.0)));
        // The step before is not out of reach.
        t.wb.undo_step(None, false).unwrap();
        assert_eq!((number(&t.wb, 0), number(&t.wb, 1)), (None, None));
        t.wb.undo_step(None, true).unwrap();
        t.wb.undo_step(None, true).unwrap();
        assert_eq!((shows(&t.wb).as_str(), number(&t.wb, 1)), ("-2:30", Some(5.0)));
        // As 0.6.0 would store it, so that version can undo it too.
        assert_eq!(last_step(&t.wb).1, MARK_0_6_0);
    }
}

/// The marks that this version writes are those of 0.6.0, for one cell and for a paste.
#[test]
fn issue_299_the_marks_of_steps_are_those_of_0_6_0() {
    use crate::sheets::{PasteMode, PastedCell};
    let mut wb = sheet("[h]:mm", "5");
    type_in(&mut wb, "-0.1041666667");
    assert_eq!((shows(&wb).as_str(), last_step(&wb).1.as_str()), ("-2:30", MARK_0_6_0));
    let cell = |v: &str| PastedCell { value: v.into(), text: false, style: None, formula: None };
    wb.paste_cells(0, (0, 0), &[vec![cell("-0.1041666667"), cell("6")]], PasteMode::Values, &Default::default()).unwrap();
    assert_eq!(last_step(&wb).1, format!("{MARK_0_6_0}D0F599A5F91EEA51"));
}

/// The editor of a time below zero opens with what the cell now shows. Entered unchanged it keeps
/// the seconds. Another number typed over it is undone and redone.
#[test]
fn an_edited_time_below_zero_is_undone_and_redone() {
    let held = -clock(2, 30, 15);
    let mut wb = sheet("[h]:mm", &held.to_string());
    assert_eq!((shows(&wb).as_str(), opens(&wb).as_str()), ("-2:30", "-2:30"));
    let over = |wb: &mut Workbook, text: &str| {
        let base = Some(opens(wb));
        wb.set_sheet_cells(0, &[SheetInput { base, ..sheet_input(0, 0, text) }]).unwrap();
    };
    over(&mut wb, "-2:30");
    assert!(same(number(&wb, 0), held), "{:?}", number(&wb, 0));
    over(&mut wb, "-0.11458333333333333");
    assert_eq!((shows(&wb).as_str(), opens(&wb).as_str()), ("-2:45", "-2:45"));
    let changed = -clock(2, 45, 0);
    assert!(same(number(&wb, 0), changed), "{:?}", number(&wb, 0));
    for _ in 0..2 {
        wb.undo_step(None, false).unwrap();
        assert!(same(number(&wb, 0), held), "{:?}", number(&wb, 0));
        assert_eq!(opens(&wb), "-2:30");
        wb.undo_step(None, true).unwrap();
        assert!(same(number(&wb, 0), changed), "{:?}", number(&wb, 0));
    }
}

/// A2 is filled by the formula in A1 and has the format `[h]:mm`. In 0.6.0 a person typed
/// `-0.1041666667` there: its mark has the old text, and its step says that there was no cell.
#[test]
fn a_step_of_0_6_0_with_a_time_below_zero_over_a_filled_cell_is_undone_and_redone() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "=SEQUENCE(3,1,-3)")]).unwrap();
    let a2 = CellArea { row: 1, column: 0, rows: 1, columns: 1 };
    t.wb.with_sheets(|s| s.set_style(0, a2, &StylePatch { num_fmt: Some("[h]:mm".into()), ..Default::default() })).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(1, 0, "-0.1041666667")]).unwrap();
    assert_eq!(last_step(&t.wb).1, MARK_0_6_0);
    let stored = "1F000000000000000101000400040204010D2D302E313034313636363636370001040101040100";
    t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET cells = unhex('{stored}') WHERE step = (SELECT max(step) FROM _rf_steps)")).unwrap();
    t.reopen();
    let seen = |wb: &Workbook| (cell_text(wb, 0, 1, 0).unwrap_or_default(), wb.sheets().number_format(0, 1, 0).unwrap());
    let is = |text: &str, code: &str| (text.to_string(), code.to_string());
    for _ in 0..2 {
        assert_eq!(seen(&t.wb), is("-2:30", "[h]:mm"));
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(seen(&t.wb), is("-48:00", "[h]:mm"));
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(seen(&t.wb), is("-2", "general"));
        t.wb.undo_step(None, true).unwrap();
        t.wb.undo_step(None, true).unwrap();
    }
}
