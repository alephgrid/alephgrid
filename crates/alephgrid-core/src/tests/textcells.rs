//! A cell with the format Text keeps what is typed or pasted (#145). Only a leading `=` starts a
//! formula. Numbers that are in such cells already stay numbers.

use super::*;
use crate::sheets::{CellArea, FillDirection, PasteMode, PastedCell, SheetSearch, SortBy, StylePatch};

/// The report's texts first, then others that read as something else.
const TEXTS: [&str; 14] = [
    "007", "15%", "4/1/27", "00123456789012345678", "TRUE", "false", "$5", "1e3", "14:30", "2027-01-04", "+91 98765 43210", "-5", "#N/A", " 7 ",
];

fn one(row: u32) -> CellArea {
    CellArea { row, column: 0, rows: 1, columns: 1 }
}

fn format(wb: &mut Workbook, area: CellArea, code: &str) {
    wb.with_sheets(|s| s.set_style(0, area, &StylePatch { num_fmt: Some(code.into()), ..Default::default() })).unwrap();
}

/// A sheet whose cells down column A have these formats.
fn sheet(codes: &[&str]) -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    for (row, code) in codes.iter().enumerate() {
        format(&mut wb, one(row as u32), code);
    }
    wb
}

/// What a cell holds: `#7` for a number, `text:7` for text.
fn held(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    use ironcalc::base::cell::CellValue;
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(sheet, row as i32 + 1, column as i32 + 1).unwrap() {
        CellValue::Number(n) => format!("#{n}"),
        CellValue::String(t) => format!("text:{t}"),
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

fn holds(wb: &Workbook, row: u32) -> String {
    held(wb, 0, row, 0)
}

fn type_in(wb: &mut Workbook, row: u32, column: u32, value: &str) {
    wb.set_sheet_cells(0, &[sheet_input(row, column, value)]).unwrap();
}

/// Text cells A1 and A2 that hold the numbers 5 and 3, entered before the format, and their sum in B1.
fn numbers_in_text_cells() -> Workbook {
    let mut wb = sheet(&["general", "general"]);
    wb.set_sheet_cells(0, &[sheet_input(0, 0, "5"), sheet_input(1, 0, "3"), sheet_input(0, 1, "=SUM(A1:A2)")]).unwrap();
    format(&mut wb, CellArea { rows: 2, ..one(0) }, "@");
    wb
}

#[test]
fn issue_145_a_text_cell_keeps_what_is_typed() {
    let mut wrong = Vec::new();
    for text in TEXTS {
        let mut wb = sheet(&["@"]);
        type_in(&mut wb, 0, 0, text);
        let now = (holds(&wb, 0), wb.sheets().number_format(0, 0, 0).unwrap());
        if now != (format!("text:{text}"), "@".to_string()) {
            wrong.push(format!("{text:?} gives {now:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn issue_145_a_text_cell_keeps_what_is_pasted() {
    let mut wrong = Vec::new();
    for text in TEXTS {
        // Plain text into a cell for text, and a cell that brings that format along.
        for (code, style, mode) in [("@", None, PasteMode::Values), ("general", Some("@"), PasteMode::All)] {
            let mut wb = sheet(&[code]);
            let style = style.map(|c: &str| StylePatch { num_fmt: Some(c.into()), ..Default::default() });
            let cell = PastedCell { value: text.into(), text: false, style, formula: None };
            wb.with_sheets(|s| s.paste_cells(0, (0, 0), &[vec![cell]], mode).map(|_| ())).unwrap();
            let now = (holds(&wb, 0), wb.sheets().number_format(0, 0, 0).unwrap());
            if now != (format!("text:{text}"), "@".to_string()) {
                wrong.push(format!("{text:?} into {code}, {mode:?}, gives {now:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn issue_145_typed_text_stays_text_when_it_is_opened_undone_filled_and_sorted() {
    let mut wb = sheet(&["@", "@", "@"]);
    type_in(&mut wb, 0, 0, "007");
    assert_eq!(holds(&wb, 0), "text:007");
    // Opened, and Enter.
    let same = wb.sheets().model().unwrap().get_cell_content(0, 1, 1).unwrap();
    type_in(&mut wb, 0, 0, &same);
    assert_eq!(holds(&wb, 0), "text:007", "opened and entered");
    type_in(&mut wb, 0, 0, "15%");
    wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(holds(&wb, 0), "text:007", "undone");
    wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(holds(&wb, 0), "text:15%", "done again");
    wb.with_sheets(|s| s.fill(0, CellArea { rows: 2, ..one(0) }, FillDirection::Down)).unwrap();
    assert_eq!(holds(&wb, 1), "text:15%", "filled down");
    type_in(&mut wb, 0, 0, "007");
    wb.with_sheets(|s| s.drag_fill(0, one(0), CellArea { rows: 3, ..one(0) })).unwrap();
    assert_eq!(holds(&wb, 2), "text:007", "filled by dragging");
    wb.set_sheet_cells(0, &[sheet_input(1, 0, "003"), sheet_input(2, 0, "005")]).unwrap();
    wb.with_sheets(|s| s.sort_range(0, CellArea { rows: 3, ..one(0) }, &[SortBy { column: 0, ..Default::default() }], false)).unwrap();
    assert_eq!([0, 1, 2].map(|r| holds(&wb, r)), ["text:003", "text:005", "text:007"], "sorted");
}

#[test]
fn issue_145_typed_text_is_the_same_after_a_file_is_written_and_read() {
    let texts = ["007", "15%", "4/1/27", "00123456789012345678", "TRUE"];
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    format(&mut t.wb, CellArea { rows: texts.len() as u32, ..one(0) }, "@");
    for (row, text) in texts.iter().enumerate() {
        type_in(&mut t.wb, row as u32, 0, text);
    }
    let wanted = texts.map(|text| format!("text:{text}"));
    t.reopen();
    assert_eq!([0, 1, 2, 3, 4].map(|r| holds(&t.wb, r)), wanted, "opened again");
    let path = t.dir.path().join("text.xlsx");
    t.wb.sheets().export_xlsx(&path).unwrap();
    let mut other = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { sheets, .. } = other.import_any(&path, None).unwrap() else { panic!("sheets expected") };
    assert_eq!([0, 1, 2, 3, 4].map(|r| held(&other, sheets[0].index, r, 0)), wanted, "read from the file");
}

// What is right today and has to stay.

#[test]
fn a_formula_typed_into_a_text_cell_is_a_formula() {
    let mut wb = sheet(&["@"]);
    for (typed, wanted) in [("=1+1", "#2"), ("'007", "text:007"), ("'=1+1", "text:=1+1"), ("word", "text:word"), ("", "")] {
        type_in(&mut wb, 0, 0, typed);
        assert_eq!(holds(&wb, 0), wanted, "{typed}");
    }
}

#[test]
fn other_formats_go_on_reading_numbers() {
    // The third has a part for text, and is a format of numbers all the same.
    for code in ["general", "0", "0;-0;0;@"] {
        let mut wb = sheet(&[code]);
        type_in(&mut wb, 0, 0, "007");
        assert_eq!(holds(&wb, 0), "#7", "{code}");
    }
}

#[test]
fn numbers_stay_numbers_when_their_cells_become_text_cells() {
    let mut wb = numbers_in_text_cells();
    assert_eq!((holds(&wb, 0), holds(&wb, 1), held(&wb, 0, 0, 1)), ("#5".into(), "#3".into(), "#8".into()));
    // Sorting and filling move them, and are not typing.
    wb.with_sheets(|s| s.sort_range(0, CellArea { rows: 2, ..one(0) }, &[SortBy { column: 0, ..Default::default() }], false)).unwrap();
    assert_eq!((holds(&wb, 0), holds(&wb, 1), held(&wb, 0, 0, 1)), ("#3".into(), "#5".into(), "#8".into()));
    wb.with_sheets(|s| s.fill(0, CellArea { rows: 2, ..one(0) }, FillDirection::Down)).unwrap();
    assert_eq!((holds(&wb, 1), held(&wb, 0, 0, 1)), ("#3".into(), "#6".into()));
}

#[test]
fn a_scenario_leaves_numbers_in_text_cells_numbers() {
    let mut wb = numbers_in_text_cells();
    let scenario = Scenario { name: "High".into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 0, value: "12".into() }] };
    wb.set_scenario(0, None, scenario).unwrap();
    wb.show_scenario(0, "High").unwrap();
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("#12".into(), "#15".into()));
}

#[test]
fn replacing_leaves_numbers_in_text_cells_numbers_and_text_text() {
    let mut wb = numbers_in_text_cells();
    let find = |text: &str| SheetSearch { text: text.into(), ..Default::default() };
    wb.with_sheets(|s| s.replace_all(0, &find("5"), "17").map(|_| ())).unwrap();
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("#17".into(), "#20".into()));
    let mut wb = sheet(&["@"]);
    type_in(&mut wb, 0, 0, "'007");
    wb.with_sheets(|s| s.replace_all(0, &find("7"), "8").map(|_| ())).unwrap();
    assert_eq!(holds(&wb, 0), "text:008");
}

#[test]
fn a_checkbox_in_a_text_cell_is_true_or_false() {
    let mut wb = sheet(&["@"]);
    type_in(&mut wb, 0, 1, "=IF(A1,1,2)");
    wb.set_checkboxes(0, one(0), true).unwrap();
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("false".into(), "#2".into()));
    // What a click on it sends.
    type_in(&mut wb, 0, 0, "TRUE");
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("true".into(), "#1".into()));
    assert!(wb.reader().unwrap().sheet_rule_problems(0, one(0)).unwrap().is_empty());
}

/// The rule may refuse the value or take it. It may not take it and then mark it as wrong.
#[test]
fn a_rule_on_a_text_cell_does_not_mark_what_it_took() {
    for (kind, least, typed) in [("number", 1.0, "7"), ("whole", 1.0, "7"), ("date", 40000.0, "2027-01-04"), ("time", 0.0, "14:30")] {
        let mut wb = sheet(&["@"]);
        let rule = serde_json::from_value(serde_json::json!({ "area": one(0), "kind": kind, "min": least })).unwrap();
        wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
        let input = sheet_input(0, 0, typed);
        if wb.check_sheet_inputs(0, std::slice::from_ref(&input)).is_ok() {
            wb.set_sheet_cells(0, &[input]).unwrap();
            let marked = wb.reader().unwrap().sheet_rule_problems(0, one(0)).unwrap();
            assert!(marked.is_empty(), "{kind}: {typed} was taken and then marked");
        }
    }
}

// Beside the report: the ways in that go through the workbook.

#[test]
fn a_checkbox_in_a_text_cell_takes_a_pasted_true() {
    let mut wb = sheet(&["@", "@"]);
    type_in(&mut wb, 0, 1, "=IF(A1,1,2)");
    wb.set_checkboxes(0, one(0), true).unwrap();
    let cells: Vec<Vec<PastedCell>> = (0..2).map(|_| vec![PastedCell { value: "TRUE".into(), text: false, style: None, formula: None }]).collect();
    wb.check_pasted_cells(0, (0, 0), &cells, PasteMode::Values).unwrap();
    wb.paste_cells(0, (0, 0), &cells, PasteMode::Values, &Default::default()).unwrap();
    assert_eq!((holds(&wb, 0), holds(&wb, 1), held(&wb, 0, 0, 1)), ("true".into(), "text:TRUE".into(), "#1".into()));
}

/// A rule does not take a pasted number that the paste makes a text, and takes one that it does not.
#[test]
fn a_rule_reads_a_pasted_value_as_the_paste_writes_it() {
    for (code, style, mode, taken) in [("@", None, PasteMode::Values, false), ("general", Some("@"), PasteMode::All, false), ("@", None, PasteMode::All, true), ("general", None, PasteMode::Values, true)] {
        let mut wb = sheet(&[code]);
        let rule = serde_json::from_value(serde_json::json!({ "area": one(0), "kind": "number", "min": 1.0 })).unwrap();
        wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
        let style = style.map(|c: &str| StylePatch { num_fmt: Some(c.into()), ..Default::default() });
        let cells = vec![vec![PastedCell { value: "7".into(), text: false, style, formula: None }]];
        assert_eq!(wb.check_pasted_cells(0, (0, 0), &cells, mode).is_ok(), taken, "{code}, {mode:?}");
        wb.paste_cells(0, (0, 0), &cells, mode, &Default::default()).unwrap();
        assert_eq!(wb.reader().unwrap().sheet_rule_problems(0, one(0)).unwrap().is_empty(), taken, "{code}, {mode:?}");
    }
}

/// What a tool worked out is a number in a cell for text too, and its rule reads it so.
#[test]
fn what_a_tool_worked_out_stays_a_number_in_a_text_cell() {
    let mut wb = numbers_in_text_cells();
    let rule = serde_json::from_value(serde_json::json!({ "area": one(0), "kind": "number", "min": 1.0 })).unwrap();
    wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let input = [sheet_input(0, 0, "12")];
    wb.check_sheet_results(0, &input).unwrap();
    wb.set_sheet_cells_from(0, &input, &[], &[]).unwrap();
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("#12".into(), "#15".into()));
    // The question before typing, and typing, take it as the text it would be.
    assert!(wb.reader().unwrap().sheet_rule_check(0, 0, 0, "12").unwrap().is_some());
    assert!(wb.check_sheet_inputs(0, &input).is_err());
}

// Replace, and changes that wait (review of #145).

/// Replaces `find` with `with` in A1, after the preview; what the cell shows is what it showed.
fn replaced(wb: &mut Workbook, find: &str, with: &str) -> String {
    let search = SheetSearch { text: find.into(), ..Default::default() };
    let preview = wb.sheets().replace_preview(Some(0), &search, with, Some(one(0))).unwrap();
    assert_eq!(preview.cells, 1, "{find:?}");
    let n = wb.with_sheets(|s| s.replace_within(0, &search, with, Some(one(0)))).unwrap();
    assert_eq!(n, 1, "{find:?}");
    preview.sample[0].after.clone()
}

#[test]
fn replacing_in_a_text_cell_leaves_text_as_the_preview_shows_it() {
    let mut wrong = Vec::new();
    for left in ["007", "12345678901234567890", "15%", "4/1/27", "1e5", "TRUE", "14:30", "+91 98", "-5"] {
        let typed = format!("ID-{left}");
        let mut wb = sheet(&["@"]);
        type_in(&mut wb, 0, 0, &typed);
        let preview = replaced(&mut wb, "ID-", "");
        let shown = wb.sheets().shown_text(0, 0, 0).unwrap();
        if (holds(&wb, 0), &shown, preview.as_str()) != (format!("text:{left}"), &preview, left) {
            wrong.push(format!("{typed}: the preview shows {preview:?}, the cell holds {}", holds(&wb, 0)));
        }
        // One step takes it back.
        assert!(wb.undo_sheet_step(false).unwrap().changed);
        assert_eq!(holds(&wb, 0), format!("text:{typed}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn replacing_in_every_sheet_leaves_text_in_text_cells_too() {
    let mut wb = sheet(&["@", "general"]);
    type_in(&mut wb, 0, 0, "ID-007");
    type_in(&mut wb, 1, 0, "ID-007");
    let search = SheetSearch { text: "ID-".into(), ..Default::default() };
    assert_eq!(wb.with_sheets(|s| s.replace_all_sheets(&search, "")).unwrap(), 2);
    assert_eq!((holds(&wb, 0), holds(&wb, 1)), ("text:007".into(), "#7".into()));
}

/// What Replace did before and does still: numbers and formulas in Text cells, and other formats.
#[test]
fn replacing_leaves_numbers_formulas_and_other_formats_as_they_were() {
    let mut wb = numbers_in_text_cells();
    replaced(&mut wb, "5", "0012");
    assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), ("#12".into(), "#15".into()));
    for (left, wanted) in [("007", "#7"), ("15%", "#0.15"), ("TRUE", "true"), ("abc", "text:abc")] {
        let mut wb = sheet(&["general"]);
        type_in(&mut wb, 0, 0, &format!("ID-{left}"));
        replaced(&mut wb, "ID-", "");
        assert_eq!(holds(&wb, 0), wanted, "{left}");
    }
}

fn agent_writes(value: &str) -> ChangeOp {
    ChangeOp::Batch { ops: vec![SheetOp::WriteCells { sheet: "S".into(), cells: vec![CellWrite { row: 0, column: 0, value: value.into() }] }] }
}

/// A waiting change writes exactly what was measured, or nothing. What an earlier version measured
/// for `007` in a Text cell is what is measured in a General cell: 7.
#[test]
fn a_waiting_change_writes_what_was_measured_or_nothing() {
    for (value, before, now, wanted) in [("007", "@", "@", Some("text:007")), ("7", "@", "@", Some("text:7")), ("007", "general", "@", None), ("007", "@", "general", None), ("007", "general", "general", Some("#7"))] {
        let mut wb = sheet(&[before]);
        let op = agent_writes(value);
        let effect = wb.preview_change("agent:a", &op, 5).unwrap();
        let n = NewChangeset { op: &op, title: "codes", rationale: "", proposer: "agent:a", run: None, taint: &[], supersedes: None, operation_id: None };
        let id = wb.create_changeset(n, &effect).unwrap().id;
        if now != before {
            format(&mut wb, one(0), now);
        }
        let ran = wb.apply_changeset(&id, "a person").unwrap();
        let state = wb.changeset(&id).unwrap().unwrap().state;
        match wanted {
            Some(w) => assert_eq!((ran.is_ok(), state.as_str(), holds(&wb, 0).as_str()), (true, "applied", w), "{value}: {before}, then {now}"),
            None => assert_eq!((ran.is_ok(), state.as_str(), holds(&wb, 0).as_str()), (false, "stale", ""), "{value}: {before}, then {now}"),
        }
    }
}

/// A write across a Table's edge: the cells beside the Table, C2 a Text cell and D2 a General one.
#[test]
fn a_write_across_a_tables_edge_keeps_text_in_a_text_cell() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT * FROM (VALUES (1, 'a'), (2, 'b')) v(n, s)").unwrap();
    let index = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    t.wb.with_sheets(|s| s.set_style(index, CellArea { row: 1, column: 2, rows: 1, columns: 1 }, &StylePatch { num_fmt: Some("@".into()), ..Default::default() })).unwrap();
    let view = t.wb.shared.table_view("t").id;
    let id = t.wb.reader().unwrap().view_records(view, 0, 2).unwrap().ids[0];
    for value in ["007", "7"] {
        let edits = [CellEdit { record: Some(id), ..edit(0, "n", "5") }];
        t.wb.area_write(index, view, &edits, &[sheet_input(1, 2, value), sheet_input(1, 3, value)]).unwrap();
        assert_eq!((held(&t.wb, index, 1, 2), held(&t.wb, index, 1, 3)), (format!("text:{value}"), "#7".into()));
    }
}

/// The value of a waiting change is what counts: one that both formats read alike is applied.
#[test]
fn a_waiting_change_is_applied_when_a_new_format_reads_its_value_alike() {
    for (before, now) in [("general", "@"), ("@", "general")] {
        let mut wb = sheet(&[before]);
        let op = agent_writes("abc");
        let effect = wb.preview_change("agent:a", &op, 5).unwrap();
        let n = NewChangeset { op: &op, title: "names", rationale: "", proposer: "agent:a", run: None, taint: &[], supersedes: None, operation_id: None };
        let id = wb.create_changeset(n, &effect).unwrap().id;
        format(&mut wb, one(0), now);
        assert!(wb.apply_changeset(&id, "a person").unwrap().is_ok(), "{before}, then {now}");
        assert_eq!(holds(&wb, 0), "text:abc");
    }
}

// Replace works on the text that a cell holds, not on the text of its editor.

/// How Replace looks for a text: `r` a regular expression, `w` the whole cell, `f` in formulas,
/// `*` with wildcards.
fn search(text: &str, how: &str) -> SheetSearch {
    SheetSearch { text: text.into(), regex: how.contains('r'), whole: how.contains('w'), formulas: how.contains('f'), wildcards: how.contains('*'), ..Default::default() }
}

/// One Replace in A1 of a cell of this format: `typed` in it, what is looked for and how, what it is
/// replaced with.
type Replaces<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);

/// A1 after a Replace that is taken back and done again: what it holds, what its formulas say of it
/// (is it blank, how many cells are filled), and what the preview showed for it.
fn after_replace((code, typed, find, how, with): Replaces) -> (String, String, Option<String>) {
    let mut wb = sheet(&[code]);
    type_in(&mut wb, 0, 1, "=IF(ISBLANK(A1),\"blank\",\"filled\")&COUNTA(A1)");
    type_in(&mut wb, 0, 0, typed);
    let (before, search) = (holds(&wb, 0), search(find, how));
    let preview = wb.sheets().replace_preview(Some(0), &search, with, Some(one(0))).unwrap();
    let n = wb.with_sheets(|s| s.replace_within(0, &search, with, Some(one(0)))).unwrap();
    assert_eq!(n as u64, preview.cells, "{typed:?} in {code}, {find:?}");
    let after = (holds(&wb, 0), held(&wb, 0, 0, 1));
    if n > 0 {
        assert!(wb.undo_sheet_step(false).unwrap().changed);
        assert_eq!(holds(&wb, 0), before, "{typed:?} in {code}, {find:?}: taken back");
        assert!(wb.undo_sheet_step(true).unwrap().changed);
        assert_eq!((holds(&wb, 0), held(&wb, 0, 0, 1)), after, "{typed:?} in {code}, {find:?}: done again");
    }
    (after.0, after.1, preview.sample.first().map(|s| s.after.clone()))
}

/// Cells that hold a text before and after: the cell and the preview show `left`, and an empty
/// `left` is an empty cell.
fn leaves_text(cases: &[(Replaces, &str)]) {
    let mut wrong = Vec::new();
    for (case, left) in cases {
        let now = after_replace(*case);
        let wanted = if left.is_empty() { (String::new(), "text:blank0".to_string()) } else { (format!("text:{left}"), "text:filled1".to_string()) };
        if now != (wanted.0, wanted.1, Some(left.to_string())) {
            wrong.push(format!("{case:?}: {now:?}, wanted {left:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_replacement_in_a_text_cell_works_on_the_text_it_holds() {
    leaves_text(&[
        (("@", "007", "(.+)", "r", "ID-$1"), "ID-007"),
        (("@", "007", "^00", "r", ""), "7"),
        (("@", "007", r"00(\d)", "rw", "$1"), "7"),
        (("@", "007", "007", "", ""), ""),
        (("@", "007", "007", "w", ""), ""),
        (("@", "007", "*", "*", "008"), "008"),
        (("@", "007", "(.+)", "rf", "ID-$1"), "ID-007"),
        (("@", "007", "007", "wf", "008"), "008"),
        (("@", "007", "007", "f", ""), ""),
        (("@", "'=1+2", "2", "", "3"), "=1+3"),
    ]);
}

/// The same text in a cell of another format, where a person typed the mark for text.
#[test]
fn a_replacement_in_a_cell_marked_as_text_works_on_the_text_it_holds() {
    leaves_text(&[
        (("general", "'007", "(.+)", "r", "ID-$1"), "ID-007"),
        (("general", "'007", "^00", "r", ""), "7"),
        (("general", "'007", r"00(\d)", "rw", "$1"), "7"),
        (("general", "'007", "007", "", ""), ""),
        (("general", "'007", "(.+)", "rf", "ID-$1"), "ID-007"),
        (("general", "'007", "007", "f", ""), ""),
    ]);
}

/// Nobody typed `=` at the start of the cell, and the preview shows text.
#[test]
fn a_replacement_in_a_text_cell_makes_no_formula() {
    leaves_text(&[
        (("@", "x=1+1", "x", "", ""), "=1+1"),
        (("@", "x=1+1", "x", "f", ""), "=1+1"),
        (("@", "007", "007", "", "=1+1"), "=1+1"),
        (("@", "abc", "abc", "w", "=1+1"), "=1+1"),
        (("@", "x'90s", "x", "", ""), "'90s"),
    ]);
}

/// What Replace did before and does still in cells of other formats, and in Text cells that hold no text.
#[test]
fn a_replacement_elsewhere_gives_what_it_gave() {
    for (case, wanted) in [
        // A formula may be made on purpose.
        (("general", "x=1+1", "x", "", ""), "#2"),
        (("general", "abc", "abc", "w", "=1+1"), "#2"),
        (("general", "ID-007", "(ID)-(.+)", "r", "$2"), "#7"),
        (("general", "a b", "b", "", "c"), "text:a c"),
        // Marked as text: the mark stays with a part, and goes with the whole cell.
        (("general", "'007", "7", "", "8"), "text:008"),
        (("general", "'x=1+1", "x", "", ""), "text:=1+1"),
        (("general", "'007", "007", "w", "8"), "#8"),
        (("general", "'007", "007", "w", "007"), "#7"),
        (("general", "'007", "007", "w", ""), ""),
        (("general", "'007", ".+", "r", "5"), "#5"),
        (("general", "'007", "*", "*", "5"), "#5"),
        // The mark itself is found where formulas are searched.
        (("general", "'007", "'", "f", ""), "#7"),
        // Numbers, truth values and formulas.
        (("general", "125", "2", "", "3"), "#135"),
        (("general", "TRUE", "TRUE", "", "FALSE"), "false"),
        (("general", "=1+2", "3", "", "4"), "#3"),
        (("general", "=1+2", "2", "f", "5"), "#6"),
        (("@", "=1+2", "3", "", "4"), "#3"),
        (("@", "=1+2", "2", "f", "5"), "#6"),
        (("@", "=\"a\"&\"b\"", "ab", "", "c"), "text:ab"),
    ] {
        assert_eq!(after_replace(case).0, wanted, "{case:?}");
    }
}

#[test]
fn replacing_in_every_sheet_is_one_step_for_all_of_them() {
    let mut wb = sheet(&["@"]);
    wb.with_sheets(|s| s.create("Second").map(|_| ())).unwrap();
    wb.with_sheets(|s| s.set_style(1, one(0), &StylePatch { num_fmt: Some("@".into()), ..Default::default() })).unwrap();
    for index in [0, 1] {
        wb.set_sheet_cells(index, &[sheet_input(0, 0, "ID-007")]).unwrap();
    }
    let both = |wb: &Workbook| [held(wb, 0, 0, 0), held(wb, 1, 0, 0)];
    assert_eq!(wb.with_sheets(|s| s.replace_all_sheets(&search("ID-", ""), "")).unwrap(), 2);
    assert_eq!(both(&wb), ["text:007", "text:007"]);
    assert!(wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(both(&wb), ["text:ID-007", "text:ID-007"]);
    assert!(wb.undo_sheet_step(true).unwrap().changed);
    assert_eq!(both(&wb), ["text:007", "text:007"]);
}

// A waiting change, and a format that reads its value otherwise.

/// What becomes of `value`, proposed for A1 with the format `before` and approved when it has the
/// format `now`: the state of the change, and what the cell holds.
fn waited(value: &str, before: &str, now: &str) -> (String, String) {
    let mut wb = sheet(&[before]);
    let op = agent_writes(value);
    let effect = wb.preview_change("agent:a", &op, 5).unwrap();
    let n = NewChangeset { op: &op, title: "values", rationale: "", proposer: "agent:a", run: None, taint: &[], supersedes: None, operation_id: None };
    let id = wb.create_changeset(n, &effect).unwrap().id;
    if now != before {
        format(&mut wb, one(0), now);
    }
    let ran = wb.apply_changeset(&id, "a person").unwrap();
    let state = wb.changeset(&id).unwrap().unwrap().state;
    assert_eq!(ran.is_ok(), state == "applied", "{value}: {before}, then {now}");
    (state, holds(&wb, 0))
}

/// What an earlier version measured for `26:24` in a cell of `[h]:mm` is what is measured for the
/// text in a General cell.
#[test]
fn a_waiting_change_is_never_applied_with_another_value() {
    let mut wrong = Vec::new();
    for (value, before, now) in [
        ("26:24", "[h]:mm", "general"), ("26:24", "[h]:mm", "0.00"), ("26:24", "[h]:mm", "hh:mm"), ("26:24", "[h]:mm", "@"),
        ("26:24", "general", "[h]:mm"), ("26:24", "0.00", "[h]:mm"), ("26:24", "@", "[h]:mm"), ("100:00:00", "general", "[h]:mm:ss"),
        ("4/1/27", "d/m/yy", "m/d/yy"), ("4/1/27", "m/d/yy", "d/m/yy"), ("4/1/27", "general", "d/m/yy"), ("4/1/27", "d/m/yy", "general"),
        ("4/1/27", "d/m/yy", "@"), ("4/1/27", "@", "d/m/yy"),
    ] {
        let end = waited(value, before, now);
        if end != ("stale".to_string(), String::new()) {
            wrong.push(format!("{value}: {before}, then {now}: {end:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_waiting_change_is_applied_when_its_value_is_read_alike() {
    let mut wrong = Vec::new();
    for (value, before, now, holds) in [
        ("26:24", "[h]:mm", "[h]:mm", "#1.1"), ("26:24", "[h]:mm", "[hh]:mm", "#1.1"), ("26:24", "general", "0.00", "text:26:24"), ("26:24", "general", "@", "text:26:24"),
        ("4/1/27", "d/m/yy", "d/m/yy", "#46391"), ("4/1/27", "general", "m/d/yy", "#46478"), ("7", "general", "0.00", "#7"), ("007", "0", "general", "#7"),
        ("14:30", "general", "hh:mm", "#0.6041666666666666"), ("=1+1", "general", "[h]:mm", "#2"), ("TRUE", "general", "0.00", "true"),
    ] {
        let end = waited(value, before, now);
        if end != ("applied".to_string(), holds.to_string()) {
            wrong.push(format!("{value}: {before}, then {now}: {end:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// Dragging the corner of Text cells.

/// `typed` down from row `from`, all of this format, dragged over six cells: what the others hold.
fn dragged_from(code: &str, typed: &[&str], from: u32) -> Vec<String> {
    let mut wb = sheet(&[code; 6]);
    let n = typed.len() as u32;
    for (k, value) in typed.iter().enumerate() {
        type_in(&mut wb, from + k as u32, 0, value);
    }
    wb.with_sheets(|s| s.drag_fill(0, CellArea { rows: n, ..one(from) }, CellArea { rows: 6, ..one(0) })).unwrap();
    assert!((0..6).all(|r| wb.sheets().number_format(0, r, 0).unwrap() == code), "{typed:?}: the format");
    let out = (0..6).filter(|r| !(from..from + n).contains(r)).map(|r| holds(&wb, r)).collect();
    assert!(wb.undo_sheet_step(false).unwrap().changed);
    assert!((0..6).filter(|r| !(from..from + n).contains(r)).all(|r| holds(&wb, r).is_empty()), "{typed:?}: one step back");
    out
}

fn dragged(code: &str, typed: &[&str]) -> Vec<String> {
    dragged_from(code, typed, 0)
}

#[test]
fn one_text_cell_that_reads_as_a_value_repeats_when_it_is_dragged() {
    let mut wrong = Vec::new();
    for text in ["007", "7", "-5", "3.14", "0.10", "$5", "1,234", "15%", "1e3", "4/1/27", "2027-01-04", "14:30", "2:30 pm", "2027-01-04 14:30", "TRUE", "+4712345678", "+5", "00123456789012345678", "31/12/27", "31-12-2027", "31.12.2027", "31/12/27 14:30", "26:24", "100:00:00"] {
        let out = dragged("@", &[text]);
        if out != vec![format!("text:{text}"); 5] {
            wrong.push(format!("{text}: {out:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn one_text_cell_that_is_no_value_counts_on_as_before() {
    for (text, next) in [("ID-007", ["ID-008", "ID-009"]), ("OSL-2026-014", ["OSL-2026-015", "OSL-2026-016"]), ("+91 98", ["+91 99", "+91 100"]), ("Mon", ["Tue", "Wed"]), ("word", ["word", "word"])] {
        assert_eq!(dragged("@", &[text])[..2], next.map(|t| format!("text:{t}")), "{text}");
    }
}

#[test]
fn text_cells_with_numbers_of_one_step_continue_as_text() {
    let mut wrong = Vec::new();
    for (typed, next) in [
        (vec!["007", "008"], ["009", "010"]),
        (vec!["098", "099"], ["100", "101"]),
        (vec!["010", "020", "030"], ["040", "050"]),
        (vec!["1", "2"], ["3", "4"]),
        (vec!["9", "10"], ["11", "12"]),
        (vec!["007", "8"], ["9", "10"]),
        (vec!["10", "7"], ["4", "1"]),
        (vec!["2", "1"], ["0", "-1"]),
        (vec!["-5", "-6"], ["-7", "-8"]),
        (vec!["1.5", "2.5"], ["3.5", "4.5"]),
        (vec!["0.1", "0.2"], ["0.3", "0.4"]),
        (vec!["0.5", "1"], ["1.5", "2"]),
        // Digits that a number would lose.
        (vec!["00123456789012345678", "00123456789012345679"], ["00123456789012345680", "00123456789012345681"]),
    ] {
        let out = dragged("@", &typed);
        if out[..2] != next.map(|t| format!("text:{t}")) {
            wrong.push(format!("{typed:?}: {out:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // Upwards too.
    assert_eq!(dragged_from("@", &["007", "008"], 4), ["text:003", "text:004", "text:005", "text:006"]);
}

#[test]
fn text_cells_without_one_step_repeat() {
    for typed in [["4/1/27", "4/2/27"], ["14:30", "15:30"], ["7", "7"], ["TRUE", "FALSE"], ["7", "word"], ["ID-007", "ID-008"]] {
        assert_eq!(dragged("@", &typed), [0, 1, 0, 1].map(|k| format!("text:{}", typed[k])), "{typed:?}");
    }
    assert_eq!(dragged("@", &["1", "2", "4"]), ["text:1", "text:2", "text:4"]);
}

#[test]
fn text_cells_are_dragged_to_the_left_too() {
    for (typed, wanted) in [(vec!["007", "008"], ["003", "004", "005", "006"]), (vec!["15%"], ["15%"; 4]), (vec!["ID-007"], ["ID-003", "ID-004", "ID-005", "ID-006"])] {
        let mut wb = sheet(&["@"]);
        let n = typed.len() as u32;
        let row = |column: u32, columns: u32| CellArea { row: 0, column, rows: 1, columns };
        format(&mut wb, row(0, 6), "@");
        for (k, value) in typed.iter().enumerate() {
            type_in(&mut wb, 0, 4 + k as u32, value);
        }
        wb.with_sheets(|s| s.drag_fill(0, row(4, n), row(0, 4 + n))).unwrap();
        assert_eq!([0, 1, 2, 3].map(|c| held(&wb, 0, 0, c)), wanted.map(|t| format!("text:{t}")), "{typed:?}");
    }
}

/// Cells of other formats are dragged as they were, also ones that hold text.
#[test]
fn dragging_cells_of_other_formats_gives_what_it_gave() {
    for (code, typed, next) in [
        ("general", vec!["7"], "#7"), ("general", vec!["1", "2"], "#3"), ("general", vec!["1", "2", "4"], "#5.333333333333"), ("0.00", vec!["1.5", "2.5"], "#3.5"),
        ("general", vec!["'007"], "text:008"), ("general", vec!["'3.14"], "text:3.15"), ("general", vec!["'007", "'008"], "text:007"), ("general", vec!["ID-007"], "text:ID-008"),
        ("d/m/yy", vec!["4/1/27"], "#46392"),
    ] {
        assert_eq!(dragged(code, &typed)[0], next, "{typed:?} in {code}");
    }
}

/// Numbers that were there before their cells got the format Text go on as numbers.
#[test]
fn numbers_in_text_cells_are_dragged_as_numbers() {
    let mut wb = numbers_in_text_cells();
    format(&mut wb, CellArea { rows: 4, ..one(0) }, "@");
    wb.with_sheets(|s| s.drag_fill(0, CellArea { rows: 2, ..one(0) }, CellArea { rows: 4, ..one(0) })).unwrap();
    assert_eq!((holds(&wb, 2), holds(&wb, 3)), ("#1".into(), "#-1".into()));
}

// The check of a paste, and the paste.

/// Pastes a cell into A1 of this format under a rule by formula: whether the check takes it, whether
/// the rule takes the cell afterwards, and what the cell holds.
fn pasted_under(wb: &mut Workbook, code: &str, formula: &str, cell: PastedCell, mode: PasteMode) -> (bool, bool, String) {
    wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![] }).unwrap();
    type_in(wb, 0, 0, "");
    format(wb, one(0), code);
    let rule = serde_json::from_value(serde_json::json!({ "area": one(0), "kind": "custom", "formula": formula })).unwrap();
    wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let cells = vec![vec![cell]];
    let taken = wb.check_pasted_cells(0, (0, 0), &cells, mode).is_ok();
    wb.paste_cells(0, (0, 0), &cells, mode, &Default::default()).unwrap();
    let kept = wb.reader().unwrap().sheet_rule_problems(0, one(0)).unwrap().is_empty();
    (taken, kept, holds(wb, 0))
}

#[test]
fn the_check_of_a_paste_reads_it_as_the_paste_writes_it() {
    const NUMBER: &str = "=ISNUMBER(A1)";
    const THREE: &str = "=LEN(A1)=3";
    const DAY: &str = "=A1=46391";
    let (all, values) = (PasteMode::All, PasteMode::Values);
    let mut wrong = Vec::new();
    for (code, value, brought, text, mode, formula) in [
        // Text in a cell for text, with an apostrophe of its own and without.
        ("@", "'007", None, false, values, THREE), ("@", "007", None, false, values, THREE), ("general", "'007", Some("@"), false, all, THREE), ("@", "7", None, false, values, NUMBER),
        // A pasted text that stays one in any cell.
        ("general", "'007", None, true, values, THREE), ("general", "007", None, true, values, THREE), ("general", "7", None, true, all, NUMBER), ("general", "14:30", None, true, all, NUMBER),
        ("[h]:mm", "26:24", None, true, all, NUMBER),
        // Values in other cells.
        ("general", "'007", None, false, values, THREE), ("general", "007", None, false, values, NUMBER), ("general", "15%", None, false, values, NUMBER), ("general", "14:30", None, false, values, NUMBER),
        ("[h]:mm", "26:24", None, false, values, NUMBER), ("general", "26:24", None, false, values, NUMBER), ("general", "=1+1", None, false, values, NUMBER), ("general", "+B1", None, false, values, NUMBER),
        // The format after the paste reads them.
        ("general", "26:24", Some("[h]:mm"), false, all, NUMBER), ("[h]:mm", "26:24", Some("0.00"), false, all, NUMBER), ("[h]:mm", "26:24", Some("mm:ss"), false, all, NUMBER), ("@", "14:30", Some("general"), false, all, NUMBER),
        ("@", "7", Some("0"), false, all, NUMBER), ("d/m/yy", "4/1/27", None, false, values, DAY), ("general", "4/1/27", Some("d/m/yy"), false, all, DAY), ("general", "4/1/27", Some("d/m/yy"), false, values, DAY),
        ("d/m/yy", "4/1/27", Some("general"), false, all, DAY), ("d/m/yy", "4/1/27", Some("m/d/yy"), false, all, DAY),
        // Without a number format a cell for text has none after the paste.
        ("@", "14:30", None, false, all, NUMBER), ("@", "2:30 pm", None, false, all, NUMBER), ("@", "2027-01-04 14:30", None, false, all, NUMBER), ("@", "26:24", None, false, all, NUMBER),
        ("@", "007", None, false, all, NUMBER), ("@", "007", None, false, all, THREE), ("@", "+B1", None, false, all, NUMBER), ("@", "14:30", None, true, all, NUMBER), ("@", "14:30", None, false, values, NUMBER),
    ] {
        let style = brought.map(|c: &str| StylePatch { num_fmt: Some(c.into()), ..Default::default() });
        let mut wb = sheet(&[code]);
        let (taken, kept, now) = pasted_under(&mut wb, code, formula, PastedCell { value: value.into(), text, style, formula: None }, mode);
        if taken != kept {
            wrong.push(format!("{value} (text: {text}) with {brought:?} into {code}, {mode:?}, {formula}: the check says {taken}, the cell holds {now}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The apostrophe of a pasted `'007` is a character in a Text cell, so the text has four of them.
#[test]
fn a_pasted_apostrophe_in_a_text_cell_counts_for_the_rule() {
    let mut wb = sheet(&["@"]);
    let cell = |value: &str| PastedCell { value: value.into(), text: false, style: None, formula: None };
    assert_eq!(pasted_under(&mut wb, "@", "=LEN(A1)=3", cell("'007"), PasteMode::Values), (false, false, "text:'007".into()));
    assert_eq!(pasted_under(&mut wb, "@", "=LEN(A1)=4", cell("'007"), PasteMode::Values), (true, true, "text:'007".into()));
    assert_eq!(pasted_under(&mut wb, "@", "=LEN(A1)=3", cell("007"), PasteMode::Values), (true, true, "text:007".into()));
}

/// An empty cell with the format Text, as the client sends it with a pasted table, breaks no rule
/// and clears its cell.
#[test]
fn an_empty_text_cell_in_a_paste_breaks_no_rule() {
    for rule in [serde_json::json!({ "kind": "number", "min": 1.0 }), serde_json::json!({ "kind": "custom", "formula": "=ISNUMBER(A1)" })] {
        for mode in [PasteMode::All, PasteMode::Values] {
            let mut wb = sheet(&["general", "general"]);
            wb.set_sheet_cells(0, &[sheet_input(1, 0, "old"), sheet_input(0, 1, "=ISBLANK(A2)")]).unwrap();
            let mut all = serde_json::json!({ "area": CellArea { rows: 2, ..one(0) } });
            all.as_object_mut().unwrap().extend(rule.as_object().unwrap().clone());
            wb.set_sheet_rules(0, SheetRules { colors: vec![], validations: vec![serde_json::from_value(all).unwrap()] }).unwrap();
            let style = Some(StylePatch { num_fmt: Some("@".into()), ..Default::default() });
            let cells = vec![
                vec![PastedCell { value: "7".into(), text: false, style: None, formula: None }],
                vec![PastedCell { value: String::new(), text: true, style, formula: None }],
            ];
            wb.check_pasted_cells(0, (0, 0), &cells, mode).unwrap_or_else(|e| panic!("{rule}, {mode:?}: {e}"));
            wb.paste_cells(0, (0, 0), &cells, mode, &Default::default()).unwrap();
            assert_eq!((holds(&wb, 0), holds(&wb, 1), held(&wb, 0, 0, 1)), ("#7".into(), String::new(), "true".into()), "{rule}, {mode:?}");
        }
    }
}

/// A change that makes numbers of texts counts them, though the editor shows the same for both.
#[test]
fn a_change_of_values_that_look_alike_is_counted() {
    let mut wb = sheet(&["general"; 5]);
    for row in 0..5 {
        type_in(&mut wb, row, 0, "26:24");
    }
    format(&mut wb, CellArea { rows: 5, ..one(0) }, "[h]:mm");
    let cells = (0..5).map(|row| CellWrite { row, column: 0, value: "26:24".into() }).collect();
    let op = ChangeOp::Batch { ops: vec![SheetOp::WriteCells { sheet: "S".into(), cells }] };
    let effect = |wb: &mut Workbook| wb.preview_change("agent:a", &op, 5).unwrap().sheet_effect.unwrap();
    let counted = effect(&mut wb);
    assert_eq!((counted.cells, counted.overwritten), (5, 5));
    assert_eq!(counted.samples.iter().map(|s| s.cell.as_str()).collect::<Vec<_>>(), ["A1", "A2", "A3", "A4", "A5"]);
    assert_eq!(holds(&wb, 0), "text:26:24", "a preview changes nothing");
    // The same numbers written again change nothing.
    for row in 0..5 {
        type_in(&mut wb, row, 0, "26:24");
    }
    assert_eq!(holds(&wb, 4), "#1.1");
    assert_eq!(effect(&mut wb).cells, 0);
}

/// Typed or pasted, a time is what its cell will hold: a number, and text in a cell for text.
#[test]
fn a_rule_by_formula_reads_a_typed_time_as_a_pasted_one() {
    for (code, number) in [("general", true), ("hh:mm", true), ("@", false)] {
        for value in ["14:30", "2:30 pm", "2027-01-04 14:30"] {
            for (formula, taken) in [("=ISNUMBER(A1)", number), ("=ISTEXT(A1)", !number)] {
                let mut wb = sheet(&[code]);
                let cell = PastedCell { value: value.into(), text: false, style: None, formula: None };
                let pasted = pasted_under(&mut wb, code, formula, cell, PasteMode::Values);
                assert_eq!((pasted.0, pasted.1), (taken, taken), "{value} pasted into {code}, {formula}");
                type_in(&mut wb, 0, 0, "");
                format(&mut wb, one(0), code);
                assert_eq!(wb.check_sheet_inputs(0, &[sheet_input(0, 0, value)]).is_ok(), taken, "{value} typed into {code}, {formula}");
                assert_eq!(wb.reader().unwrap().sheet_rule_check(0, 0, 0, value).unwrap().is_none(), taken, "{value} asked for {code}, {formula}");
                type_in(&mut wb, 0, 0, value);
                assert_eq!(wb.reader().unwrap().sheet_rule_problems(0, one(0)).unwrap().is_empty(), taken, "{value} in {code}, {formula}");
                assert_eq!(holds(&wb, 0), pasted.2, "{value} in {code}");
            }
        }
    }
}

/// A paste with formats that names no number format takes the format Text away, so the values are
/// what they are in a General cell. Values alone leave it, and stay text.
#[test]
fn a_paste_with_formats_but_no_number_format_reads_as_in_a_general_cell() {
    let paste = |code: &str, value: &str, bold: bool, mode: PasteMode| {
        let mut wb = sheet(&[code]);
        let style = bold.then(|| StylePatch { b: Some(true), ..Default::default() });
        wb.paste_cells(0, (0, 0), &[vec![PastedCell { value: value.into(), text: false, style, formula: None }]], mode, &Default::default()).unwrap();
        let shown = wb.sheets().shown_text(0, 0, 0).unwrap();
        let now = (holds(&wb, 0), shown, wb.sheets().number_format(0, 0, 0).unwrap());
        assert!(wb.undo_sheet_step(false).unwrap().changed);
        assert_eq!((holds(&wb, 0), wb.sheets().number_format(0, 0, 0).unwrap()), (String::new(), code.to_string()), "{value}: one step back");
        now
    };
    let mut wrong = Vec::new();
    for value in ["14:30", "2:30 pm", "14:30:15", "2027-01-04 14:30", "26:24", "007", "15%", "4/1/27", "2027-01-04", "TRUE", "-5", "+B1", "'007", "word"] {
        for bold in [false, true] {
            let (text, general) = (paste("@", value, bold, PasteMode::All), paste("general", value, bold, PasteMode::All));
            if text != general {
                wrong.push(format!("{value}: {text:?}, in a General cell {general:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(paste("@", "14:30", false, PasteMode::All), ("#0.6041666666666666".into(), "14:30".into(), "hh:mm".into()));
    assert_eq!(paste("@", "007", false, PasteMode::All).0, "#7");
    assert_eq!(paste("@", "007", false, PasteMode::Values), ("text:007".into(), "007".into(), "@".into()));
    assert_eq!(paste("@", "14:30", false, PasteMode::Values), ("text:14:30".into(), "14:30".into(), "@".into()));
}
