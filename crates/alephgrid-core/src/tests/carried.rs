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
    let plain = dir.path().join("plain.xlsx");
    sheet(&[("dd/mm/yyyy", "46391")]).sheets().export_xlsx(&plain).unwrap();
    let open = |format: String| {
        let long = changed(&std::fs::read(&plain).unwrap(), "xl/styles.xml", |s| {
            assert!(s.contains("dd/mm/yyyy"), "{s}");
            s.replace("dd/mm/yyyy", &format)
        });
        std::fs::write(&path, long).unwrap();
        let mut wb = Workbook::open_in_memory().unwrap();
        let Imported::Sheets { warnings, .. } = wb.import_any(&path, None).unwrap() else { panic!() };
        assert_eq!(holds(&wb, 0, 0, 0), "#46391");
        (shows(&wb, 0, 0, 0), warnings.iter().any(|w| w.starts_with("1 number format longer than 1,000 characters")))
    };
    // Each language in front is passed over. Characters are counted, not bytes: 996 of them here.
    assert_eq!(open(format!("{}dd/mm/yyyy", "[$-1]".repeat(190))), ("04/01/2027".into(), false));
    let words = "é".repeat(984);
    assert_eq!(open(format!("dd/mm/yyyy&quot;{words}&quot;")), (format!("04/01/2027{words}"), false));
    assert_eq!(open(format!("{}dd/mm/yyyy", "[$-1]".repeat(200_000))), ("46391".into(), true));
    // A person cannot give a cell one that other programs may refuse.
    let give = |code: String| Workbook::open_in_memory().unwrap().with_sheets(|s| {
        s.create("S")?;
        s.set_style(0, one(0, 0), &StylePatch { num_fmt: Some(code), ..Default::default() })
    });
    assert!(give(format!("0\"{}\"", "é".repeat(252))).is_ok() && give(format!("0\"{}\"", "e".repeat(253))).is_err());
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
        (0..3).map(|c| (shows(&wb, 0, 0, c), holds(&wb, 0, 0, c))).collect::<Vec<_>>()
    };
    let of = |cells: &[(&str, &str)]| cells.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    assert_eq!(split("d mmm yyyy", "46391"), of(&[("4", "#4"), ("Jan", "Jan"), ("2027", "#2027")]));
    assert_eq!(split("dd/mm/yyyy hh:mm", "46391.5"), of(&[("04/01/2027 00:00", "#46391"), ("12:00", "#0.5"), ("", "")]));
    // The day is the same one in a cell without a format, and in its own century.
    assert_eq!(split("dddd d/m/yy", "49313"), of(&[("Thursday", "Thursday"), ("2035-01-04", "#49313"), ("", "")]));
    assert_eq!(split("hh:mm yyyy", "46391.5"), of(&[("12:00", "#0.5"), ("2027", "#2027"), ("", "")]));
}

/// What a replacement in a cell of this format and number shows in the preview, and what the cell
/// then shows and holds.
type Replaced = (Option<String>, String, String);
fn replace(code: &str, held: &str, search: SheetSearch, with: &str) -> Replaced {
    let mut wb = sheet(&[(code, held)]);
    let p = wb.sheets().replace_preview(Some(0), &search, with, None).unwrap();
    assert_eq!(p.matches, 1, "{code}: {} to {with}", search.text);
    let n = wb.with_sheets(|s| s.replace_all(0, &search, with)).unwrap();
    assert_eq!((n as u64, p.sample.len()), (p.cells, n), "{code}: {} to {with}: the preview counts the same", search.text);
    (p.sample.first().map(|s| s.after.clone()), shows(&wb, 0, 0, 0), holds(&wb, 0, 0, 0))
}

fn find(text: &str) -> SheetSearch {
    SheetSearch { text: text.into(), ..Default::default() }
}

/// Each case: format, number, what to replace and with what, what the cell then shows and holds.
/// All that are wrong are named, and not only the first.
fn replacements(cases: &[(&str, &str, &str, &str, &str, &str)]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(code, held, text, with, shown, holds)| {
            let got = replace(code, held, find(text), with);
            (got != (Some(shown.to_string()), shown.to_string(), holds.to_string())).then(|| format!("{code} {held}: {text} to {with} gives {got:?}, not {shown} {holds}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn replacing_in_a_date_gives_the_date_of_the_preview() {
    replacements(&[
        ("d mmm yyyy", "46388", "1", "2", "2 Jan 2027", "#46389"),
        ("d mmm yyyy", "46388", "Jan", "Feb", "1 Feb 2027", "#46419"),
        ("mmmm d, yyyy", "46391.5", "January", "February", "February 4, 2027", "#46422.5"),
        ("d/m/yy", "46391", "4/1", "5/1", "5/1/27", "#46392"),
        ("d/m/yy", "46391.5", "4/1", "5/1", "5/1/27", "#46392.5"),
        ("m/d/yy", "46391", "/27", "/28", "1/4/28", "#46756"),
        ("dd/mm/yyyy", "46391", "2027", "2136", "04/01/2136", "#86202"),
    ]);
}

/// Of the years that end in the two digits, the nearest to the old one.
#[test]
fn replacing_a_year_of_two_digits_gives_the_nearest_year() {
    replacements(&[
        ("d/m/yy", "36164", "99", "05", "4/1/05", "#38356"),
        ("d/m/yy", "36164", "99", "00", "4/1/00", "#36529"),
        ("d/m/yy", "36529", "00", "99", "4/1/99", "#36164"),
        ("d/m/yy", "49313", "35", "36", "4/1/36", "#49678"),
        ("d/m/yy", "49313", "35", "28", "4/1/28", "#46756"),
        ("d/m/yy", "9866", "27", "35", "4/1/35", "#12788"),
        ("d/m/yy", "72689", "99", "00", "4/1/00", "#73054"),
        ("mmm-yy", "36164", "99", "01", "Jan-01", "#36895"),
        // As far to 1950 as to 2050: the later.
        ("d/m/yy", "36529", "00", "50", "4/1/50", "#54792"),
        ("d/m/yy", "49313", "4/", "5/", "5/1/35", "#49314"),
        ("d/m/yy", "9866", "4/", "5/", "5/1/27", "#9867"),
    ]);
}

#[test]
fn a_whole_date_is_replaced_as_if_it_was_typed() {
    let all = ["", "n/a", "=1+1", "5/2/28", "4/1/2036", "2027-02-01", "14:30", "7", "TRUE", "'007", "5%"];
    for (formulas, code, held) in [
        (false, "d/m/yy", "46391"), (false, "d/m/yy", "36164"), (false, "d mmm yyyy", "46391"), (false, "dd/mm/yyyy", "1"),
        (false, "hh:mm", "0"), (false, "yyyy-mm-dd hh:mm", "46391.5"), (true, "d mmm yyyy", "46391"),
    ] {
        // A row for each: typed in one workbook, and replaced in the other.
        let start = || sheet(&all.map(|_| (code, held)));
        let (mut typed, mut wb) = (start(), start());
        let text = if formulas { opens(&wb, 0, 0) } else { shows(&wb, 0, 0, 0) };
        let search = SheetSearch { whole: true, formulas, ..find(&text) };
        for (row, with) in (0..).zip(all) {
            typed.with_sheets(|s| s.set(0, &[sheet_input(row, 0, with)])).unwrap();
            let shown = shows(&typed, 0, row, 0);
            let p = wb.sheets().replace_preview(Some(0), &search, with, Some(one(row, 0))).unwrap();
            assert_eq!(p.sample[0].after, if with.starts_with('=') { with } else { &shown }, "{code} {held}: {text} to {with}");
            wb.with_sheets(|s| s.replace_within(0, &search, with, Some(one(row, 0)))).unwrap();
            assert_eq!((shows(&wb, 0, row, 0), holds(&wb, 0, row, 0)), (shown, holds(&typed, 0, row, 0)), "{code} {held}: {text} to {with}");
        }
    }
    let whole = |text: &str| SheetSearch { whole: true, ..find(text) };
    assert_eq!(replace("d mmm yyyy", "46391", whole("4 Jan 2027"), "5/1/27").2, "#46392", "day first, as the cell");
    assert_eq!(replace("d/m/yy", "36164", whole("4/1/99"), "4/1/27").2, "#46391");
}

#[test]
fn replacing_in_a_date_takes_the_case_of_the_search() {
    replacements(&[
        ("d mmm yyyy", "46391", "jan", "feb", "4 Feb 2027", "#46422"),
        ("d mmm yyyy", "46391", "Jan", "FEB", "4 Feb 2027", "#46422"),
        ("h:mm AM/PM", "46391.5", "pm", "am", "12:00 AM", "#46391"),
        ("\"Due\" d/m/yy", "46391", "due 4", "due 5", "Due 5/1/27", "#46392"),
    ]);
    let exact = |text: &str| SheetSearch { match_case: true, ..find(text) };
    assert_eq!(replace("d mmm yyyy", "46391", exact("Jan"), "FEB"), (None, "4 Jan 2027".into(), "#46391".into()));
    assert_eq!(replace("d mmm yyyy", "46391", exact("Jan"), "Feb").2, "#46422");
}

#[test]
fn replacing_in_a_date_keeps_what_the_format_hides() {
    replacements(&[
        ("yyyy", "46391.5", "2027", "2028", "2028", "#46756.5"),
        ("d", "46391", "4", "5", "5", "#46392"),
        ("mmm-yy", "46391", "27", "28", "Jan-28", "#46756"),
        ("mmm-yy", "46391", "Jan", "Feb", "Feb-27", "#46422"),
        ("d mmm", "46391", "4", "5", "5 Jan", "#46392"),
        ("dddd, d mmmm yyyy", "46391", "Monday, 4", "Tuesday, 5", "Tuesday, 5 January 2027", "#46392"),
        ("hh:mm", "46391.5", "12:", "18:", "18:00", "#46391.75"),
        ("h:mm AM/PM", "46391.5", "PM", "AM", "12:00 AM", "#46391"),
        ("[h]:mm", "1.125", "27", "30", "30:00", "#1.25"),
    ]);
}

/// It is not what the cell would show, or no date: never text, and never a bare number.
#[test]
fn a_replacement_that_a_date_cannot_show_changes_nothing() {
    let wrong: Vec<String> = [
        // 1899 is the nearest year that ends in 99, and no date.
        ("d/m/yy", "370", "01", "99"),
        ("d/m/yy", "49313", "4/1/35", "4/1/2036"),
        ("d/m/yy", "49313", "4/1/35", "2027-02-01"),
        ("m/d/yy", "49313", "35", "2036"),
        ("d mmm yyyy", "46391", "4", "31 Feb"),
        ("d mmm yyyy", "46391", "Jan", "soon"),
        ("dddd, d mmmm yyyy", "46391", "4", "5"),
        ("mmm-yy", "46417", "Jan", "Feb"),
        ("yyyy", "46391", "2027", "0001"),
        ("hh:mm", "46391.5", "12:", "25:"),
    ]
    .into_iter()
    .filter_map(|(code, held, text, with)| {
        let before = shows(&sheet(&[(code, held)]), 0, 0, 0);
        let got = replace(code, held, find(text), with);
        (got != (None, before, format!("#{held}"))).then(|| format!("{code} {held}: {text} to {with} gives {got:?}"))
    })
    .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn replacing_in_a_plain_number_is_typing() {
    for (code, with) in [("", "14:30"), ("", "4/1/27"), ("0.00", "14:30"), ("0.00", "4/1/27")] {
        let mut typed = sheet(&[(code, "5")]);
        typed.with_sheets(|s| s.set(0, &[sheet_input(0, 0, with)])).unwrap();
        assert_eq!(replace(code, "5", find("5"), with), (Some(with.into()), shows(&typed, 0, 0, 0), holds(&typed, 0, 0, 0)), "{code}: {with}");
    }
}

#[test]
fn replacing_in_the_editor_text_of_a_date() {
    let find = |text: &str| SheetSearch { formulas: true, ..find(text) };
    let same = |a: &str| (None, a.to_string(), "#46391".to_string());
    assert_eq!(replace("d mmm yyyy", "46391", find("01-04"), "02-05"), (Some("2027-02-05".into()), "5 Feb 2027".into(), "#46423".into()));
    assert_eq!(replace("d mmm yyyy", "46391", find("01-04"), "x"), same("4 Jan 2027"));
    assert_eq!(replace("d mmm yyyy", "46391", find("2027-01-04"), "4/1/36"), same("4 Jan 2027"));
    // Where that is what the cell shows, it is the nearest year too.
    assert_eq!(replace("d/m/yy", "36164", find("99"), "05"), (Some("4/1/05".into()), "4/1/05".into(), "#38356".into()));
}

#[test]
fn negative_elapsed_times_keep_their_value_and_show_one_sign() {
    let wb = sheet(&[("[h]:mm", "=-10/1440"), ("[h]:mm", "=-2.5/24"), ("[h]:mm", "=-26.4/24"), ("", "=A2*24")]);
    assert_eq!(shows(&wb, 0, 0, 0), "-0:10");
    assert_eq!(shows(&wb, 0, 1, 0), "-2:30");
    assert_eq!(shows(&wb, 0, 2, 0), "-26:24");
    assert_eq!(holds(&wb, 0, 3, 0), "#-2.5");
}

#[test]
fn numbers_go_into_cells_of_text_and_of_other_formats_as_they_are() {
    // The last two: a time with seconds that are not shown, and more hours than a day has.
    for (code, value) in [("d/m/yy", 46391.6), ("dd/mm/yyyy hh:mm", 46391.6), ("hh:mm", 0.604_340_277_777_777_8), ("[h]:mm", 1.1), ("d/m/yy", 46_391.999_999)] {
        for to in ["@", "", "m/d/yy"] {
            let start = || sheet(&[(code, &value.to_string()), (to, "")]);
            let held = format!("#{value}");
            for mode in [PasteMode::All, PasteMode::Formulas, PasteMode::Values] {
                let mut wb = start();
                let before = shows(&wb, 0, 0, 0);
                wb.with_sheets(|s| s.paste(0, one(0, 0), 0, (1, 0), mode, false).map(|_| ())).unwrap();
                assert_eq!(holds(&wb, 0, 1, 0), held, "{code} to {to:?}, {mode:?}");
                if mode == PasteMode::All || mode == PasteMode::Formulas && to.is_empty() {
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
        // A cell for text takes the text.
        ("04/01/2027", "dd/mm/yyyy", "@", PasteMode::Values, "04/01/2027", "04/01/2027"),
        // A number format that a person set stays.
        ("04/01/2027", "dd/mm/yyyy", "0.00", PasteMode::Values, "#46391", "46391.00"),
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

#[test]
fn a_number_format_stays_when_a_date_is_pasted_as_a_formula() {
    for (to, shown) in [("0.00", "46391.00"), ("@", "46391"), ("m/d/yy", "1/4/27"), ("", "4/1/27")] {
        let mut wb = sheet(&[("d/m/yy", "46391"), (to, "")]);
        wb.with_sheets(|s| s.paste(0, one(0, 0), 0, (1, 0), PasteMode::Formulas, false).map(|_| ())).unwrap();
        assert_eq!((holds(&wb, 0, 1, 0).as_str(), shows(&wb, 0, 1, 0).as_str()), ("#46391", shown), "{to:?}");
    }
}

#[test]
fn text_that_a_formula_spills_stays_text_when_it_is_sorted() {
    let mut wb = sheet(&[]);
    wb.with_sheets(|s| {
        for row in 0..3 {
            style(s, 0, row, 0, "m/d/yy");
        }
        s.set(0, &[sheet_input(0, 0, "={\"9/9/27\";\"1/4/27\";\"00123\"}")])
    })
    .unwrap();
    assert_eq!(holds(&wb, 0, 1, 0), "1/4/27");
    let carried = [1, 2].map(|r| wb.sheets().model().unwrap().get_cell_content_to_carry(0, r + 1, 1).unwrap());
    assert_eq!(carried, [("1/4/27".to_string(), true), ("00123".to_string(), true)]);
    wb.with_sheets(|s| s.sort_range(0, CellArea { row: 1, rows: 2, ..one(0, 0) }, &[SortBy { column: 0, desc: true, ..Default::default() }], false)).unwrap();
    let mut now = [1, 2].map(|r| holds(&wb, 0, r, 0));
    now.sort();
    assert_eq!(now, ["00123", "1/4/27"]);
}

/// The web client pastes the dates, times and decimals of a Table in this form (#226).
#[test]
fn the_values_of_a_table_are_read_as_what_they_were() {
    let mut wrong = Vec::new();
    for (value, code, held) in [
        ("2027-01-04", Some("yyyy-mm-dd"), "46391"),
        ("1899-12-31", Some("yyyy-mm-dd"), "1"),
        ("9999-12-31", Some("yyyy-mm-dd"), "2958465"),
        ("2027-01-04 12:00:00", Some("yyyy-mm-dd hh:mm:ss"), "46391.5"),
        ("2027-01-04 00:00:00", Some("yyyy-mm-dd hh:mm:ss"), "46391"),
        ("18:00:00", Some("hh:mm:ss"), "0.75"),
        ("1.10", None, "1.1"),
        ("-1234.50", None, "-1234.5"),
    ] {
        for mode in [PasteMode::All, PasteMode::Values] {
            for to in ["", "d/m/yy", "@"] {
                let mut wb = sheet(&[(to, "")]);
                let style = code.map(|c| StylePatch { num_fmt: Some(c.into()), ..Default::default() });
                let cell = PastedCell { value: value.into(), text: false, style, formula: None };
                wb.with_sheets(|s| s.paste_cells(0, (0, 0), &[vec![cell]], mode).map(|_| ())).unwrap();
                let as_text = to == "@" && mode == PasteMode::Values;
                let wanted = if as_text { value.to_string() } else { format!("#{held}") };
                let shown = shows(&wb, 0, 0, 0);
                if holds(&wb, 0, 0, 0) != wanted || code.is_some() && to.is_empty() && shown != value {
                    wrong.push(format!("{value} into {to:?}, {mode:?}: {} shown as {shown}", holds(&wb, 0, 0, 0)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
