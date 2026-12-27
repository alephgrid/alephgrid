//! What goes from one cell to another is what the cell holds, and not what it shows: a date stays
//! its day in every format, and text that looks like a date or a number stays text (#117).

use super::*;
use crate::cleanup::{Repeats, SplitBy, SplitPlace};
use crate::sheets::{CellArea, FillDirection, MergeMode, PasteMode, PastedCell, SheetSearch, Sheets, SortBy, StylePatch};
use std::io::{Read, Write};

/// 4 January 2027.
const DAY: f64 = 46391.0;

fn one(row: u32, column: u32) -> CellArea {
    CellArea { row, column, rows: 1, columns: 1 }
}

fn style(s: &mut Sheets, sheet: u32, row: u32, column: u32, code: &str) {
    s.set_style(sheet, one(row, column), &StylePatch { num_fmt: Some(code.into()), ..Default::default() }).unwrap();
}

/// A sheet whose cells of column A have these formats and then get these inputs.
fn sheet(cells: &[(&str, &str)]) -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        s.create("S")?;
        for (row, (code, value)) in cells.iter().enumerate() {
            if !code.is_empty() {
                style(s, 0, row as u32, 0, code);
            }
            if !value.is_empty() {
                s.set(0, &[sheet_input(row as u32, 0, value)])?;
            }
        }
        Ok(())
    })
    .unwrap();
    wb
}

/// What a cell holds: `#46391` for a number, and its text otherwise.
fn holds(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    use ironcalc::base::cell::CellValue;
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(sheet, row as i32 + 1, column as i32 + 1).unwrap() {
        CellValue::Number(n) => format!("#{n}"),
        CellValue::String(t) => t,
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

fn shows(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    wb.sheets().model().unwrap().get_formatted_cell_value(sheet, row as i32 + 1, column as i32 + 1).unwrap()
}

fn opens(wb: &Workbook, row: u32, column: u32) -> String {
    wb.sheets().model().unwrap().get_cell_content(0, row as i32 + 1, column as i32 + 1).unwrap()
}

/// The file with one part changed.
fn changed(xlsx: &[u8], part: &str, change: impl Fn(String) -> String) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(xlsx)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        if name == part {
            data = change(String::from_utf8(data).unwrap()).into_bytes();
        }
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

const CODES: [&str; 13] = [
    "d/m/yy", "dd/mm/yyyy", "m/d/yy", "mmmm d, yyyy", "yyyy-mm-dd hh:mm", "[$-809]dd/mm/yyyy", "[$-409]d-mmm-yy;@", "[$-409]mmmm d, yyyy;@",
    "[$-F800]dddd, mmmm dd, yyyy", "[$-409]m/d/yy h:mm AM/PM;@", "[$-409]mmm-yy;@", "hh:mm", "[h]:mm",
];

#[test]
fn a_file_brings_its_dates_and_texts_into_a_workbook_with_sheets() {
    let dir = tempfile::tempdir().unwrap();
    let mut cells: Vec<(&str, &str)> = CODES.iter().map(|c| (*c, "46391.5")).collect();
    cells.extend([("", "'00123"), ("", "13/1/27"), ("d/m/yy", "1/13/27"), ("", "'TRUE"), ("0.00", "2.5"), ("", "=A1+1")]);
    let source = sheet(&cells);
    let (xlsx, ods) = (dir.path().join("in.xlsx"), dir.path().join("in.ods"));
    source.sheets().export_xlsx(&xlsx).unwrap();
    source.reader().unwrap().export_ods(&ods, &[], false).unwrap();
    for path in [&xlsx, &ods] {
        let mut wb = sheet(&[("", "here")]);
        wb.import_any(path, None).unwrap();
        let n = CODES.len() as u32;
        for (row, code) in CODES.iter().enumerate() {
            assert_eq!(holds(&wb, 1, row as u32, 0), "#46391.5", "{code} from {path:?}");
        }
        assert_eq!((n..n + 6).map(|r| holds(&wb, 1, r, 0)).collect::<Vec<_>>(), ["00123", "13/1/27", "1/13/27", "TRUE", "#2.5", "#46392.5"], "{path:?}");
        assert_eq!((shows(&wb, 1, 0, 0), shows(&wb, 1, 5, 0), shows(&wb, 1, 2, 0)), ("4/1/27".into(), "04/01/2027".into(), "1/4/27".into()), "{path:?}");
    }
}

#[test]
fn a_file_with_a_very_long_format_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.xlsx");
    sheet(&[("dd/mm/yyyy", "46391")]).sheets().export_xlsx(&path).unwrap();
    let long = changed(&std::fs::read(&path).unwrap(), "xl/styles.xml", |s| {
        assert!(s.contains("dd/mm/yyyy"), "{s}");
        s.replace("dd/mm/yyyy", &format!("{}dd/mm/yyyy", "[$-1]".repeat(200_000)))
    });
    std::fs::write(&path, long).unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.import_any(&path, None).unwrap();
    assert_eq!((holds(&wb, 0, 0, 0), shows(&wb, 0, 0, 0)), ("#46391".into(), "46391".into()), "a format over 255 characters is left out");
}

#[test]
fn text_that_looks_like_a_date_stays_text_when_it_moves() {
    // Text in A1 goes over A2, which has another format.
    for (from, text, to) in [("", "13/1/27", "d/m/yy"), ("d/m/yy", "1/13/27", ""), ("", "'00123", ""), ("", "'14:30", "hh:mm")] {
        let plain = text.trim_start_matches('\'');
        let start = || sheet(&[(from, text), (to, "")]);
        let check = |wb: &Workbook, row: u32, how: &str| assert_eq!((holds(wb, 0, row, 0), shows(wb, 0, row, 0)), (plain.to_string(), plain.to_string()), "{text} from {from:?} to {to:?}: {how}");
        let mut wb = start();
        wb.with_sheets(|s| s.move_cells(0, one(0, 0), 0, (1, 0)).map(|_| ())).unwrap();
        check(&wb, 1, "cut");
        for mode in [PasteMode::All, PasteMode::Formulas, PasteMode::Values] {
            let mut wb = start();
            wb.with_sheets(|s| s.paste(0, one(0, 0), 0, (1, 0), mode, false).map(|_| ())).unwrap();
            check(&wb, 1, "paste");
        }
        let mut wb = start();
        wb.with_sheets(|s| s.fill(0, CellArea { rows: 2, ..one(0, 0) }, FillDirection::Down)).unwrap();
        check(&wb, 1, "fill");
        let mut wb = start();
        wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap();
        check(&wb, 1, "insert a row");
        let mut wb = start();
        wb.with_sheets(|s| s.delete_rows(0, 0, 1)).unwrap();
        wb.undo_step(None, false).unwrap().unwrap();
        check(&wb, 0, "delete the row and undo");
    }
}

#[test]
fn a_merge_done_again_keeps_the_text() {
    let mut wb = sheet(&[("d/m/yy", "")]);
    wb.with_sheets(|s| {
        s.set(0, &[sheet_input(0, 1, "13/1/27")])?;
        s.merge(0, &CellArea { columns: 2, ..one(0, 0) }, MergeMode::Merge)
    })
    .unwrap();
    assert_eq!(holds(&wb, 0, 0, 0), "13/1/27");
    assert!(wb.undo_step(None, false).unwrap().is_some() && wb.undo_step(None, true).unwrap().is_some());
    assert_eq!((holds(&wb, 0, 0, 0), opens(&wb, 0, 0)), ("13/1/27".into(), "13/1/27".into()), "no quote mark is left either");
}

#[test]
fn removing_repeats_compares_and_moves_what_cells_hold() {
    let repeats = |wb: &mut Workbook, rows| wb.remove_repeats(&Repeats::Cells { sheet: 0, area: CellArea { rows, ..one(0, 0) }, columns: vec![0], header: false }).unwrap().repeated;
    // Row 2 repeats row 1; the text of row 3 moves into a cell of the other order.
    for (last, text, to) in [("", "13/1/27", "d/m/yy"), ("d/m/yy", "1/13/27", "")] {
        let mut wb = sheet(&[("", "x"), (to, "x"), (last, text)]);
        assert_eq!(repeats(&mut wb, 3), 1);
        assert_eq!(holds(&wb, 0, 1, 0), text);
    }
    // 4 January and 1 April both show 4/1/27.
    let mut wb = sheet(&[("d/m/yy", "46391"), ("m/d/yy", "46478"), ("yyyy-mm-dd", "46391")]);
    assert_eq!((shows(&wb, 0, 0, 0), shows(&wb, 0, 1, 0)), ("4/1/27".into(), "4/1/27".into()));
    assert_eq!(repeats(&mut wb, 3), 1, "only the day that is there twice");
    assert_eq!((holds(&wb, 0, 0, 0), holds(&wb, 0, 1, 0), holds(&wb, 0, 2, 0)), ("#46391".into(), "#46478".into(), "".into()));
    // A date that moves into a cell without a format is still shown as one.
    let mut wb = sheet(&[("", "x"), ("", "x"), ("d/m/yy", "46391")]);
    assert_eq!(repeats(&mut wb, 3), 1);
    assert_eq!((holds(&wb, 0, 1, 0), shows(&wb, 0, 1, 0)), ("#46391".into(), "4/1/27".into()));
    wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!((shows(&wb, 0, 1, 0), shows(&wb, 0, 2, 0)), ("x".into(), "4/1/27".into()), "one step");
}

#[test]
fn dates_are_split_by_what_they_show() {
    let split = |code: &str, value: &str| {
        let mut wb = sheet(&[(code, value)]);
        wb.split_column(&SplitPlace::Cells { sheet: 0, area: one(0, 0), header: false }, &SplitBy::Delimiter { text: " ".into(), merge: false }, false, None).unwrap();
        (0..3).map(|c| shows(&wb, 0, 0, c)).collect::<Vec<_>>()
    };
    assert_eq!(split("d mmm yyyy", "46391")[1..], ["Jan", "2027"]);
    assert_eq!(split("dd/mm/yyyy hh:mm", "46391.5")[..2], ["04/01/2027 00:00", "12:00"]);
}

#[test]
fn replacing_in_a_date_gives_the_date_of_the_preview() {
    let find = |text: &str, whole| SheetSearch { text: text.into(), whole, ..Default::default() };
    for (code, held, text, with, whole, shown, holds_now) in [
        ("d mmm yyyy", "46388", "1", "2", false, "2 Jan 2027", "2 Jan 2027"),
        ("d mmm yyyy", "46388", "Jan", "Feb", false, "1 Feb 2027", "1 Feb 2027"),
        ("d mmm yyyy", "46388", "1 Jan 2027", "2027-02-01", true, "1 Feb 2027", "#46419"),
        ("d/m/yy", "46391", "4/1", "5/1", false, "5/1/27", "#46392"),
        ("d/m/yy", "46391.5", "4/1", "5/1", false, "5/1/27", "#46392.5"),
        ("d/m/yy", "49313", "4/", "5/", false, "5/1/35", "#49314"),
        ("m/d/yy", "46391", "/27", "/28", false, "1/4/28", "#46756"),
        ("hh:mm", "46391.5", "12:", "18:", false, "18:00", "#46391.75"),
    ] {
        let mut wb = sheet(&[(code, held)]);
        let search = find(text, whole);
        let p = wb.sheets().replace_preview(Some(0), &search, with, None).unwrap();
        assert_eq!((p.matches, p.cells), (1, 1), "{code}: {text} to {with}");
        assert_eq!(p.sample[0].after, shown, "{code}: {text} to {with}");
        wb.with_sheets(|s| { assert_eq!(s.replace_all(0, &search, with)?, 1); Ok(()) }).unwrap();
        assert_eq!((shows(&wb, 0, 0, 0).as_str(), holds(&wb, 0, 0, 0).as_str()), (shown, holds_now), "{code}: {text} to {with}");
    }
}

#[test]
fn numbers_go_into_cells_of_text_and_of_other_formats_as_they_are() {
    // The last two: a time with seconds that are not shown, and more hours than a day has.
    for (code, value) in [("d/m/yy", 46391.6), ("dd/mm/yyyy hh:mm", 46391.6), ("hh:mm", 0.604_340_277_777_777_8), ("[h]:mm", 1.1), ("d/m/yy", 46_391.999_999)] {
        for to in ["@", "", "m/d/yy"] {
            let start = || sheet(&[(code, &value.to_string()), (to, "")]);
            let held = format!("#{value}");
            for mode in [PasteMode::All, PasteMode::Formulas] {
                let mut wb = start();
                let before = shows(&wb, 0, 0, 0);
                wb.with_sheets(|s| s.paste(0, one(0, 0), 0, (1, 0), mode, false).map(|_| ())).unwrap();
                assert_eq!(holds(&wb, 0, 1, 0), held, "{code} to {to:?}, {mode:?}");
                if to != "m/d/yy" {
                    assert_eq!(shows(&wb, 0, 1, 0), before, "{code} to {to:?}, {mode:?}");
                }
            }
            let mut wb = start();
            wb.with_sheets(|s| s.fill(0, CellArea { rows: 2, ..one(0, 0) }, FillDirection::Down)).unwrap();
            assert_eq!(holds(&wb, 0, 1, 0), held, "{code} filled to {to:?}");
            let mut wb = start();
            wb.with_sheets(|s| s.move_cells(0, one(0, 0), 0, (1, 0)).map(|_| ())).unwrap();
            assert_eq!(holds(&wb, 0, 1, 0), held, "{code} cut to {to:?}");
            let mut wb = start();
            wb.with_sheets(|s| { s.set(0, &[sheet_input(1, 0, "0.1")])?; s.sort_range(0, CellArea { rows: 2, ..one(0, 0) }, &[SortBy { column: 0, ..Default::default() }], false) }).unwrap();
            assert_eq!(holds(&wb, 0, 1, 0), held, "{code} sorted with {to:?}");
            let mut wb = start();
            wb.shift_sheet_cells(0, one(0, 0), crate::CellShift::Down).unwrap();
            assert_eq!(holds(&wb, 0, 1, 0), held, "{code} moved down to {to:?}");
        }
    }
}

#[test]
fn a_pasted_date_is_read_by_the_format_that_came_with_it() {
    for (value, code, to, mode, held, shown) in [
        ("1/4/27", "m/d/yy", "d/m/yy", PasteMode::All, "#46391", "1/4/27"),
        ("1/4/27", "m/d/yy", "d/m/yy", PasteMode::Values, "#46391", "4/1/27"),
        ("04/01/2027", "dd/mm/yyyy", "", PasteMode::All, "#46391", "04/01/2027"),
        ("04/01/2027", "dd/mm/yyyy", "", PasteMode::Values, "#46391", "04/01/2027"),
        ("04/01/2027 12:00", "dd/mm/yyyy hh:mm", "m/d/yy", PasteMode::All, "#46391.5", "04/01/2027 12:00"),
        ("2027-01-04 12:00:00", "m/d/yy", "d/m/yy", PasteMode::All, "#46391.5", "1/4/27"),
    ] {
        let mut wb = sheet(&[(to, "")]);
        let cell = PastedCell { value: value.into(), text: false, style: Some(StylePatch { num_fmt: Some(code.into()), ..Default::default() }), formula: None };
        wb.with_sheets(|s| s.paste_cells(0, (0, 0), &[vec![cell]], mode).map(|_| ())).unwrap();
        assert_eq!((holds(&wb, 0, 0, 0).as_str(), shows(&wb, 0, 0, 0).as_str()), (held, shown), "{value} {code} to {to:?}, {mode:?}");
    }
}

#[test]
fn the_editor_text_of_a_date_is_read_back() {
    for code in ["[$-409]mmmm d, yyyy", "[$-409]mmm-yy", "[$-409]m/d/yy", "m/d/yy h:mm AM/PM", "dd/mm/yyyy hh:mm", "yyyy-dd-mm", "yyyy/m/d", "yyyy"] {
        // 1927, 2027 and 14:30:15 on a day of 2027.
        for value in [9866.0, DAY, 46_391.604_340_277_78] {
            let mut wb = sheet(&[(code, &value.to_string())]);
            let text = opens(&wb, 0, 0);
            wb.with_sheets(|s| s.set(0, &[sheet_input(0, 0, &text)])).unwrap();
            let now = holds(&wb, 0, 0, 0);
            assert!(now.strip_prefix('#').is_some_and(|n| (n.parse::<f64>().unwrap() - value).abs() < 1e-8), "{code}: {text} makes {now} of {value}");
        }
    }
    assert_eq!(opens(&sheet(&[("dd/mm/yyyy hh:mm", "46391.5")]), 0, 0), "04/01/2027 12:00", "as shown when that is read back");
    // A year first: the order that is typed stays year, month, day.
    assert_eq!(holds(&sheet(&[("yyyy-dd-mm", "4/1/27")]), 0, 0, 0), "#46478");
}

#[test]
fn a_list_rule_reads_its_dates_as_the_cell_does() {
    let mut wb = sheet(&[("d/m/yy", "")]);
    let rule = serde_json::from_value(serde_json::json!({ "area": one(0, 0), "list": ["4/1/27"] })).unwrap();
    wb.set_sheet_rules(0, crate::sheetrules::SheetRules { colors: vec![], validations: vec![rule] }).unwrap();
    let ok = |text: &str| wb.check_sheet_inputs(0, &[sheet_input(0, 0, text)]).is_ok();
    assert!(ok("4/1/27") && ok("04/01/2027") && ok("2027-01-04") && !ok("1/4/27"));
}

#[test]
fn flash_fill_reads_dates_as_the_examples_do() {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        s.create("S")?;
        style(s, 0, 0, 1, "d/m/yy");
        s.set(0, &[sheet_input(0, 0, "due 4/1/27"), sheet_input(1, 0, "due 5/2/27"), sheet_input(2, 0, "due 6/3/27"), sheet_input(0, 1, "4/1/27")])
    })
    .unwrap();
    let cells = wb.reader().unwrap().flash_fill(0, 1, 1).unwrap().cells;
    wb.with_sheets(|s| s.set(0, &cells)).unwrap();
    // 5 February and 6 March, though those cells have no format.
    assert_eq!((holds(&wb, 0, 1, 1), holds(&wb, 0, 2, 1)), ("#46423".into(), "#46452".into()));
}
