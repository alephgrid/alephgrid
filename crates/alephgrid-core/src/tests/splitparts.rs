//! Split text to columns writes what its preview shows (#190).

use super::*;
use crate::sheets::{CellArea, StylePatch};

const CODES: [&str; 3] = ["OSL-2026-014", "BGO-2026-015", "OSL-2027-001"];

fn at(text: &str) -> SplitBy {
    SplitBy::Delimiter { text: text.into(), merge: false }
}

/// `Code` in A1 and these texts below it, with this format in column C.
fn sheet(texts: &[&str], code: &str) -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let cells: Vec<SheetInput> = std::iter::once(&"Code").chain(texts).enumerate().map(|(row, text)| sheet_input(row as u32, 0, text)).collect();
    wb.set_sheet_cells(0, &cells).unwrap();
    let c = CellArea { row: 0, column: 2, rows: 10, columns: 1 };
    wb.with_sheets(|s| s.set_style(0, c, &StylePatch { num_fmt: Some(code.into()), ..Default::default() })).unwrap();
    wb
}

fn shows(wb: &Workbook, row: u32, column: u32) -> String {
    wb.sheets().model().unwrap().get_formatted_cell_value(0, row as i32 + 1, column as i32 + 1).unwrap()
}

/// What a cell holds: `#14` for a number, `text:014` for text.
fn holds(wb: &Workbook, row: u32, column: u32) -> String {
    use ironcalc::base::cell::CellValue;
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(0, row as i32 + 1, column as i32 + 1).unwrap() {
        CellValue::Number(n) => format!("#{n}"),
        CellValue::String(t) => format!("text:{t}"),
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

/// Split the `rows` cells from A2 down. The parts that the preview showed, a row for each.
fn split(wb: &mut Workbook, rows: u32, by: &SplitBy) -> Vec<Vec<String>> {
    let place = SplitPlace::Cells { sheet: 0, area: CellArea { row: 1, column: 0, rows, columns: 1 }, header: false };
    let preview = wb.reader().unwrap().preview_split(&place, by).unwrap();
    wb.split_column(&place, by, false, None).unwrap();
    let width = preview.parts as usize;
    preview.rows.into_iter().map(|mut r| { r.resize(width, String::new()); r }).collect()
}

/// In a cell of any format.
#[test]
fn issue_190_zeros_at_the_start_of_a_part_are_kept() {
    for code in ["general", "@", "0", "0.00"] {
        let mut wb = sheet(&CODES, code);
        let preview = split(&mut wb, 3, &at("-"));
        assert_eq!([0, 1, 2].map(|r| preview[r][2].clone()), ["014", "015", "001"], "the preview, {code}");
        assert_eq!([1, 2, 3].map(|r| holds(&wb, r, 2)), ["text:014", "text:015", "text:001"], "the cells, {code}");
        assert_eq!([1, 2, 3].map(|r| shows(&wb, r, 2)), ["014", "015", "001"], "what they show, {code}");
    }
}

#[test]
fn issue_190_zeros_are_kept_after_a_number_of_characters_too() {
    let mut wb = sheet(&["0072014", "0080015"], "general");
    // The whole code is text: typed with an apostrophe, its zeros are there to be split.
    wb.set_sheet_cells(0, &[sheet_input(1, 0, "'0072014"), sheet_input(2, 0, "'0080015")]).unwrap();
    split(&mut wb, 2, &SplitBy::Widths { at: vec![4] });
    assert_eq!([1, 2].map(|r| (holds(&wb, r, 0), holds(&wb, r, 1))), [("text:0072".into(), "text:014".into()), ("text:0080".into(), "text:015".into())]);
}

/// Whatever a part is, the cell shows what the preview showed.
#[test]
fn issue_190_the_cells_show_what_the_preview_showed() {
    let mut wrong = Vec::new();
    for text in ["x;014", "x;007", "x;1e5", "x;2026-12-01", "x;2026", "x;;z", "x;y;", "x;\"014\"", "x;'014", "x;=1+1", "x;word"] {
        let mut wb = sheet(&[text], "general");
        let preview = split(&mut wb, 1, &at(";")).remove(0);
        let cells: Vec<String> = (0..preview.len() as u32).map(|c| shows(&wb, 1, c)).collect();
        if cells != preview {
            wrong.push(format!("{text}: the preview shows {preview:?}, the cells {cells:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// What is right today and has to stay.

#[test]
fn parts_that_are_ordinary_numbers_and_dates_stay_values() {
    for (part, wanted) in [("2026", "#2026"), ("0", "#0"), ("0.5", "#0.5"), ("1.50", "#1.5"), ("-5", "#-5"), ("2026-12-01", "#46357"), ("=1+1", "text:=1+1"), ("", "")] {
        let mut wb = sheet(&[&format!("x;{part};z")], "general");
        split(&mut wb, 1, &at(";"));
        assert_eq!((holds(&wb, 1, 0), holds(&wb, 1, 1), holds(&wb, 1, 2)), ("text:x".into(), wanted.to_string(), "text:z".into()), "{part}");
    }
}

#[test]
fn a_split_is_one_step_back() {
    let mut wb = sheet(&CODES, "general");
    split(&mut wb, 3, &at("-"));
    assert_eq!((holds(&wb, 0, 0), holds(&wb, 1, 0), holds(&wb, 1, 1)), ("text:Code".into(), "text:OSL".into(), "#2026".into()));
    wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!([1, 2, 3].map(|r| holds(&wb, r, 0)), CODES.map(|c| format!("text:{c}")));
    assert_eq!((holds(&wb, 1, 1), holds(&wb, 1, 2)), (String::new(), String::new()));
}

#[test]
fn a_split_column_of_a_table_keeps_its_zeros() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT 'OSL-2026-014' AS code").unwrap();
    t.wb.split_column(&SplitPlace::Table { table: "t".into(), column: "code".into() }, &at("-"), false, None).unwrap();
    let v = t.wb.open_view(spec("t")).unwrap().view_id;
    let row = all_rows(&t.wb, v)[0].clone();
    assert_eq!(row[row.len() - 1], serde_json::json!("014"));
}

// Beside the report.

/// Parts that a cell shows in another way than they were written: the preview shows them as the cell does.
#[test]
fn the_preview_shows_values_as_their_cells_do() {
    let mut wrong = Vec::new();
    for (text, code) in [("x;1.50", "general"), ("x;1.50", "0.00"), ("x;0.5", "0%"), ("x;4/1/27", "general"), ("x;true", "general"), ("x;+A1", "general"), ("x;-abc", "general"), ("x;y;12345678901234567890", "general"), ("x;y;15%", "@"), ("x;26:24", "general")] {
        let mut wb = sheet(&[text], code);
        // Part 2 goes to B, and part 3 to C, which has the format.
        wb.with_sheets(|s| s.set_style(0, CellArea { row: 0, column: 1, rows: 10, columns: 1 }, &StylePatch { num_fmt: Some(code.into()), ..Default::default() })).unwrap();
        let preview = split(&mut wb, 1, &at(";")).remove(0);
        let cells: Vec<String> = (0..preview.len() as u32).map(|c| shows(&wb, 1, c)).collect();
        if cells != preview {
            wrong.push(format!("{text} in {code}: the preview shows {preview:?}, the cells {cells:?}"));
        }
        assert!((0..3).all(|c| !wb.sheets().model().unwrap().get_cell_content(0, 2, c + 1).unwrap().starts_with('=')), "{text}: no part is a formula");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_preview_of_a_split_date_shows_what_is_written() {
    for (code, by) in [("dd mmm yyyy", " "), ("dd/mm/yyyy hh:mm", " "), ("yyyy-mm-dd", "-"), ("d/m/yy", ";")] {
        let mut wb = sheet(&["46391.5", "x y-z;1"], "general");
        wb.with_sheets(|s| s.set_style(0, CellArea { row: 1, column: 0, rows: 1, columns: 1 }, &StylePatch { num_fmt: Some(code.into()), ..Default::default() })).unwrap();
        let preview = split(&mut wb, 2, &at(by));
        for (r, line) in preview.iter().enumerate() {
            let cells: Vec<String> = (0..line.len() as u32).map(|c| shows(&wb, r as u32 + 1, c)).collect();
            assert_eq!(&cells, line, "{code} at {by:?}");
        }
    }
}
