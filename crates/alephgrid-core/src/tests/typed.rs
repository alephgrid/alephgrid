//! What a person types is kept as they meant it: a date in a Table is that date or is refused,
//! and a cell whose format is Text keeps the text.

use super::*;
use crate::analysis::{DisplayFormat, DisplayKind, Presentation};
use crate::model::{Filter, FilterOp};
use crate::sheets::{CellArea, FillDirection, PasteMode, PastedCell, SortBy, StylePatch};
use serde_json::json;

/// `log`: three records with a day, a day with a time, and a word.
fn log() -> (TempWb, u64) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("log", "SELECT i AS id, DATE '2020-01-01' AS day, TIMESTAMP '2020-01-01 08:00:00' AS moment, 'x' AS note FROM range(3) r(i)").unwrap();
    let view = t.wb.open_view(spec("log")).unwrap().view_id;
    (t, view)
}

/// Show the dates of `log` as people of this language write them.
fn speak(t: &mut TempWb, locale: &str) {
    let f = |kind| DisplayFormat { kind, decimals: 0, locale: locale.into(), timezone: "UTC".into(), plain: false, symbol: None };
    let formats = std::collections::BTreeMap::from([("day".to_string(), f(DisplayKind::Date)), ("moment".to_string(), f(DisplayKind::Datetime))]);
    t.wb.save_presentation("log", Presentation { formats, ..Default::default() }).unwrap();
}

fn cell(t: &TempWb, view: u64, row: u64, column: usize) -> String {
    t.wb.fetch(view, row, 1).unwrap().rows[0][column].as_str().unwrap_or_default().to_string()
}

#[test]
fn a_date_typed_into_a_table_is_read_as_in_a_cell() {
    // `None`: refused.
    let cases: &[(&str, &str, Option<&str>)] = &[
        ("en-US", "4/1/27", Some("2027-04-01")),
        ("en-US", "4/1/2027", Some("2027-04-01")),
        ("en-US", " 4-1-27 ", Some("2027-04-01")),
        ("en-US", "4/1/35", Some("1935-04-01")),
        ("en-US", "2027-01-04", Some("2027-01-04")),
        ("en-US", "2027/1/4", Some("2027-01-04")),
        ("en-US", "4-Jan-27", None),
        ("en-US", "Jan-4-27", Some("2027-01-04")),
        ("en-US", "13/1/27", None),
        ("en-US", "4/1", None),
        ("en-US", "46391", None),
        ("en-US", "14:30", None),
        ("en-US", "4/1/27 14:30", None),
        ("en-US", "4/1/27 x", None),
        ("en-US", "abc", None),
        ("ja-JP", "4/1/27", Some("2027-04-01")),
        ("en-GB", "4/1/27", Some("2027-01-04")),
        ("en-GB", "13/1/27", Some("2027-01-13")),
        ("en-GB", "4-Jan-27", Some("2027-01-04")),
        ("en-GB", "1/13/27", None),
        ("en-GB", "2027-04-01", Some("2027-04-01")),
        ("de-DE", "04.01.2027", Some("2027-01-04")),
        ("fr-FR", "04/01/2027", Some("2027-01-04")),
        ("hi-IN", "4/1/2027", Some("2027-01-04")),
    ];
    let (mut t, v) = log();
    for (locale, text, want) in cases {
        speak(&mut t, locale);
        t.wb.edit(v, &[edit(0, "day", "2020-01-01")]).unwrap();
        let done = t.wb.edit(v, &[edit(0, "day", text), edit(0, "note", "y")]);
        assert_eq!(cell(&t, v, 0, 1), want.unwrap_or("2020-01-01"), "{text} in {locale}");
        match want {
            Some(_) => { done.unwrap(); }
            None => assert_eq!(done.unwrap_err().to_string(), format!("{text:?} is not a date, which \"day\" holds")),
        }
    }
}

#[test]
fn a_date_with_a_time_typed_into_a_table_is_read_as_in_a_cell() {
    let (mut t, v) = log();
    for (locale, text, want) in [
        ("en-US", "4/1/27 14:30", Some("2027-04-01 14:30:00")),
        ("en-US", "4/1/2027 2:30:15 pm", Some("2027-04-01 14:30:15")),
        ("en-US", "4/1/27", Some("2027-04-01 00:00:00")),
        ("en-US", "2027-01-04 14:30:15.25", Some("2027-01-04 14:30:15.25")),
        ("en-US", "2027-01-04T14:30", Some("2027-01-04 14:30:00")),
        ("en-US", "13/1/27 14:30", None),
        ("en-US", "14:30", None),
        ("en-GB", "4/1/27 14:30", Some("2027-01-04 14:30:00")),
        ("de-DE", "13.01.2027 00:13", Some("2027-01-13 00:13:00")),
    ] {
        speak(&mut t, locale);
        t.wb.edit(v, &[edit(0, "moment", "2020-01-01")]).unwrap();
        let done = t.wb.edit(v, &[edit(0, "moment", text)]);
        assert_eq!(cell(&t, v, 0, 2), want.unwrap_or("2020-01-01 00:00:00"), "{text} in {locale}");
        if want.is_none() {
            assert_eq!(done.unwrap_err().to_string(), format!("{text:?} is not a date and time, which \"moment\" holds"));
        }
    }
}

#[test]
fn dates_pasted_into_a_table_are_read_the_same_and_all_or_none() {
    let (mut t, v) = log();
    t.wb.edit(v, &[edit(0, "day", "4/1/27"), edit(1, "day", "12/31/99"), edit(4, "day", "2027-01-04")]).unwrap();
    assert_eq!([0, 1, 4].map(|r| cell(&t, v, r, 1)), ["2027-04-01", "1999-12-31", "2027-01-04"]);
    assert!(t.wb.edit(v, &[edit(0, "day", "5/1/27"), edit(1, "day", "13/1/27")]).is_err());
    assert_eq!(cell(&t, v, 0, 1), "2027-04-01");
    // A year of four digits is the one that was typed, however long ago.
    t.wb.edit(v, &[edit(0, "day", "0027-01-04")]).unwrap();
    assert_eq!(cell(&t, v, 0, 1), "0027-01-04");
    // A rule for dates sees the date.
    let rule = crate::tools::Validation { column: "day".into(), rule: crate::tools::Rule::Date { min: Some("2027-01-01".into()), max: None }, warn: false };
    t.wb.set_validations("log", vec![rule]).unwrap();
    t.wb.edit(v, &[edit(0, "day", "4/1/27")]).unwrap();
    assert!(t.wb.edit(v, &[edit(0, "day", "4/1/26")]).unwrap_err().to_string().contains("2027-01-01 or later"));
}

#[test]
fn a_filter_reads_a_date_as_the_column_does() {
    let (mut t, v) = log();
    t.wb.edit(v, &[edit(0, "day", "2027-04-01"), edit(1, "day", "2027-01-04")]).unwrap();
    let mut shown = |locale: &str, op, value: &str| {
        speak(&mut t, locale);
        let f = Filter { column: "day".into(), op, value: json!(value) };
        let s = ViewSpec { filters: vec![f], ..spec("log") };
        let view = t.wb.open_view(s).unwrap().view_id;
        all_rows(&t.wb, view).iter().map(|r| r[0].as_i64().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(shown("en-US", FilterOp::Eq, "4/1/27"), [0]);
    assert_eq!(shown("en-GB", FilterOp::Eq, "4/1/2027"), [1]);
    assert_eq!(shown("en-US", FilterOp::Lt, "1/5/27"), [1, 2]);
    assert_eq!(shown("en-US", FilterOp::Gt, "2027-01-04"), [0]);
    // No date: no record is after it.
    assert_eq!(shown("en-US", FilterOp::Gt, "13/1/27"), [0i64; 0]);
}

const TEXTS: [&str; 14] = ["007", "15%", "4/1/27", "12345678901234567890", "TRUE", "false", "$5", "1e3", "14:30", "2027-01-04", "+91 98765 43210", "-5", "#N/A", " 7 "];

fn one(row: u32) -> CellArea {
    CellArea { row, column: 0, rows: 1, columns: 1 }
}

/// A sheet with these formats down column A.
fn sheet(codes: &[&str]) -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        s.create("S")?;
        codes.iter().enumerate().try_for_each(|(r, code)| s.set_style(0, one(r as u32), &StylePatch { num_fmt: Some(code.to_string()), ..Default::default() }))
    })
    .unwrap();
    wb
}

/// What a cell holds: `#7` for a number, `text:7` for text.
fn holds(wb: &Workbook, row: u32) -> String {
    use ironcalc::base::cell::CellValue;
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(0, row as i32 + 1, 1).unwrap() {
        CellValue::Number(n) => format!("#{n}"),
        CellValue::String(t) => format!("text:{t}"),
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

fn opens(wb: &Workbook, row: u32) -> String {
    wb.sheets().model().unwrap().get_cell_content(0, row as i32 + 1, 1).unwrap()
}

#[test]
fn a_text_cell_keeps_what_is_typed() {
    for code in ["@", "[Red]@", "[Blue][>5]@"] {
        let mut wb = sheet(&[code]);
        for text in TEXTS {
            wb.set_sheet_cells(0, &[sheet_input(0, 0, text)]).unwrap();
            assert_eq!(holds(&wb, 0), format!("text:{text}"), "{text} in {code}");
            assert_eq!(wb.sheets().number_format(0, 0, 0).unwrap(), code, "{text}");
            // Opened, and Enter.
            let same = opens(&wb, 0);
            wb.set_sheet_cells(0, &[sheet_input(0, 0, &same)]).unwrap();
            assert_eq!(holds(&wb, 0), format!("text:{text}"), "{text} again");
            // Taken back and done again.
            assert!(wb.undo_step(None, false).unwrap().is_some() && wb.undo_step(None, true).unwrap().is_some());
            assert_eq!(holds(&wb, 0), format!("text:{text}"), "{text} undone and redone");
        }
        // As before: a formula is one, an apostrophe marks text, and words need no mark.
        for (typed, held, opened) in [("=1+1", "#2", "=1+1"), ("'007", "text:007", "'007"), ("word", "text:word", "word"), ("", "", "")] {
            wb.set_sheet_cells(0, &[sheet_input(0, 0, typed)]).unwrap();
            assert_eq!((holds(&wb, 0).as_str(), opens(&wb, 0).as_str()), (held, opened), "{typed}");
        }
    }
    // Any other format reads numbers.
    for code in ["general", "0", "0;-0;0;@", "\"@\"0"] {
        let mut wb = sheet(&[code]);
        wb.set_sheet_cells(0, &[sheet_input(0, 0, "007")]).unwrap();
        assert_eq!(holds(&wb, 0), "#7", "{code}");
    }
}

#[test]
fn a_text_cell_keeps_what_is_pasted_from_another_program() {
    let paste = |wb: &mut Workbook, value: &str, code: Option<&str>, mode| {
        let style = code.map(|c| StylePatch { num_fmt: Some(c.into()), ..Default::default() });
        let cell = PastedCell { value: value.into(), text: false, style, formula: None };
        wb.with_sheets(|s| s.paste_cells(0, (0, 0), &[vec![cell]], mode).map(|_| ())).unwrap();
        holds(wb, 0)
    };
    for text in TEXTS {
        assert_eq!(paste(&mut sheet(&["@"]), text, None, PasteMode::Values), format!("text:{text}"));
        assert_eq!(paste(&mut sheet(&[""]), text, Some("@"), PasteMode::All), format!("text:{text}"));
    }
    assert_eq!(paste(&mut sheet(&["@"]), "", None, PasteMode::Values), "");
    // The format comes along, and the cell is no longer one for text.
    assert_eq!(paste(&mut sheet(&["@"]), "7", Some("0"), PasteMode::All), "#7");
}

#[test]
fn a_number_that_is_there_already_stays_one() {
    let mut wb = sheet(&["general", "general"]);
    wb.set_sheet_cells(0, &[sheet_input(0, 0, "7"), sheet_input(1, 0, "3")]).unwrap();
    wb.with_sheets(|s| s.set_style(0, CellArea { rows: 2, ..one(0) }, &StylePatch { num_fmt: Some("@".into()), ..Default::default() })).unwrap();
    assert_eq!((holds(&wb, 0), holds(&wb, 1)), ("#7".into(), "#3".into()));
    // Moving it is not typing it.
    wb.with_sheets(|s| s.sort_range(0, CellArea { rows: 2, ..one(0) }, &[SortBy { column: 0, ..Default::default() }], false)).unwrap();
    assert_eq!((holds(&wb, 0), holds(&wb, 1)), ("#3".into(), "#7".into()));
    wb.set_sheet_cells(0, &[sheet_input(0, 0, "3")]).unwrap();
    assert_eq!(holds(&wb, 0), "text:3");
}

#[test]
fn text_typed_into_a_text_cell_stays_text_when_it_moves() {
    let start = |rest: &[&str]| {
        let mut wb = sheet(&vec!["@"; rest.len() + 1]);
        let cells: Vec<SheetInput> = std::iter::once(&"007").chain(rest).enumerate().map(|(r, t)| sheet_input(r as u32, 0, t)).collect();
        wb.set_sheet_cells(0, &cells).unwrap();
        wb
    };
    for mode in [PasteMode::All, PasteMode::Formulas, PasteMode::Values] {
        let mut wb = start(&[]);
        wb.with_sheets(|s| s.paste(0, one(0), 0, (3, 0), mode, false).map(|_| ())).unwrap();
        assert_eq!(holds(&wb, 3), "text:007", "{mode:?}");
    }
    let mut wb = start(&[]);
    wb.with_sheets(|s| s.fill(0, CellArea { rows: 2, ..one(0) }, FillDirection::Down)).unwrap();
    assert_eq!(holds(&wb, 1), "text:007", "fill");
    let mut wb = start(&["003", "x"]);
    wb.with_sheets(|s| s.sort_range(0, CellArea { rows: 3, ..one(0) }, &[SortBy { column: 0, ..Default::default() }], false)).unwrap();
    assert_eq!([0, 1, 2].map(|r| holds(&wb, r)), ["text:003", "text:007", "text:x"], "sort");
    let mut wb = start(&["007", "03"]);
    let area = CellArea { rows: 3, ..one(0) };
    assert_eq!(wb.remove_repeats(&crate::cleanup::Repeats::Cells { sheet: 0, area, columns: vec![0], header: false }).unwrap().repeated, 1);
    assert_eq!([0, 1, 2].map(|r| holds(&wb, r)), ["text:007", "text:03", ""], "remove repeats");
}
