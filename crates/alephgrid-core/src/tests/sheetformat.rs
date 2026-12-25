//! S.01 / S.02 / S.T01: cell styles and number formats on sheets: display against strings
//! worked out by hand, one undo step per change, clearing, and an XLSX round trip.

use super::*;
use crate::sheets::{CellArea, CellStyle, Sheets, StylePatch};

fn sheet() -> Sheets {
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    s.set(0, &[sheet_input(0, 0, "3.14159"), sheet_input(0, 1, "1234567.891"), sheet_input(1, 0, "0.25"), sheet_input(1, 1, "hello")]).unwrap();
    s
}

fn shown(s: &Sheets, r: u32, c: u32) -> String {
    s.fetch(0, r, 1, c + 1).unwrap().rows[0].get(c as usize).cloned().flatten().map(|x| x.0).unwrap_or_default()
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

#[test]
fn styles_apply_over_an_area_and_undo_as_one_step() {
    let mut s = sheet();
    let patch = StylePatch { b: Some(true), i: Some(true), color: Some("#c00000".into()), fill: Some("#FFF2CC".into()), h: Some("center".into()), wrap: Some(true), ..Default::default() };
    s.set_style(0, area(0, 0, 2, 2), &patch).unwrap();
    let expect = CellStyle { b: true, i: true, color: Some("#C00000".into()), fill: Some("#FFF2CC".into()), h: Some("center".into()), wrap: true, ..Default::default() };
    for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        assert_eq!(s.cell_style(0, r, c).unwrap(), expect, "{r},{c}");
    }
    // Fetches carry the styles, empty styled cells included.
    s.set_style(0, area(5, 5, 1, 1), &StylePatch { fill: Some("#00FF00".into()), ..Default::default() }).unwrap();
    let block = s.fetch(0, 0, 10, 10).unwrap();
    assert!(block.styles.iter().any(|x| x.row == 5 && x.column == 5 && x.style.fill.as_deref() == Some("#00FF00")));
    assert_eq!(block.styles.iter().filter(|x| x.style.b).count(), 4);
    // Only named properties change: turning bold off keeps the fill.
    s.set_style(0, area(0, 0, 1, 1), &StylePatch { b: Some(false), ..Default::default() }).unwrap();
    let a1 = s.cell_style(0, 0, 0).unwrap();
    assert!(!a1.b && a1.fill.as_deref() == Some("#FFF2CC"));
    // Each change is one undo step.
    assert!(s.undo().unwrap());
    assert!(s.cell_style(0, 0, 0).unwrap().b);
    assert!(s.undo().unwrap());
    assert!(s.undo().unwrap());
    assert!(s.cell_style(0, 1, 1).unwrap().is_default());
    // Clearing formats keeps values.
    s.set_style(0, area(0, 0, 2, 2), &patch).unwrap();
    s.clear_format(0, area(0, 0, 2, 2)).unwrap();
    assert!(s.cell_style(0, 0, 1).unwrap().is_default());
    assert_eq!(shown(&s, 1, 1), "hello");
    // Bad input is refused before anything changes.
    assert!(s.set_style(0, area(0, 0, 1, 1), &StylePatch { color: Some("red".into()), ..Default::default() }).is_err());
    assert!(s.set_style(0, area(0, 0, 1, 1), &StylePatch::default()).is_err());
    assert!(s.set_style(0, area(0, 0, 2000, 2000), &StylePatch { b: Some(true), ..Default::default() }).is_err());
}

#[test]
fn number_formats_change_the_display_not_the_value() {
    let mut s = sheet();
    let cases = [
        ("0.00", (0, 0), "3.14"),
        ("#,##0.00", (0, 1), "1,234,567.89"),
        ("0%", (1, 0), "25%"),
        ("0.000E+00", (0, 0), "3.142E+00"),
        ("$#,##0", (0, 1), "$1,234,568"),
    ];
    for (fmt, (r, c), want) in cases {
        s.set_style(0, area(r, c, 1, 1), &StylePatch { num_fmt: Some(fmt.into()), ..Default::default() }).unwrap();
        assert_eq!(shown(&s, r, c), want, "{fmt}");
        assert_eq!(s.cell_style(0, r, c).unwrap().num_fmt.as_deref(), Some(fmt));
    }
    // The value is exact: a formula reading it sees all digits.
    // (A formula takes the format of what it reads, as in other spreadsheets; give it its own.)
    s.set(0, &[sheet_input(3, 0, "=A1*100000")]).unwrap();
    s.set_style(0, area(3, 0, 1, 1), &StylePatch { num_fmt: Some("0".into()), ..Default::default() }).unwrap();
    assert_eq!(shown(&s, 3, 0), "314159");
    // Back to general.
    s.set_style(0, area(0, 0, 1, 1), &StylePatch { num_fmt: Some(String::new()), ..Default::default() }).unwrap();
    assert_eq!(shown(&s, 0, 0), "3.14159");
}

#[test]
fn styles_and_formats_survive_an_xlsx_round_trip() {
    let mut s = sheet();
    let patch = StylePatch { b: Some(true), u: Some(true), s: Some(true), color: Some("#1F4E79".into()), fill: Some("#DDEBF7".into()), size: Some(16), h: Some("right".into()), v: Some("top".into()), wrap: Some(true), num_fmt: Some("0.0".into()), ..Default::default() };
    s.set_style(0, area(0, 0, 1, 1), &patch).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("styles.xlsx");
    s.export_xlsx(&path).unwrap();
    let back = Sheets::preview_xlsx(&path).map(|_| ()).and_then(|_| {
        let mut t = Sheets::from_bytes(None)?;
        t.import_xlsx(&path)?;
        Ok(t)
    }).unwrap();
    let st = back.cell_style(0, 0, 0).unwrap();
    assert_eq!(st, CellStyle { b: true, u: true, s: true, color: Some("#1F4E79".into()), fill: Some("#DDEBF7".into()), size: Some(16), h: Some("right".into()), v: Some("top".into()), wrap: true, num_fmt: Some("0.0".into()), ..Default::default() });
    assert_eq!(shown(&back, 0, 0), "3.1");
}

/// S.04: find in values or formulas, case and whole-cell options, and replace as one step.
#[test]
fn sheet_find_and_replace() {
    use crate::sheets::SheetSearch;
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    s.set(0, &[sheet_input(0, 0, "North"), sheet_input(0, 2, "north pole"), sheet_input(2, 1, "=\"nor\"&\"th\""), sheet_input(3, 0, "south")]).unwrap();
    let q = |text: &str, match_case: bool, whole: bool, formulas: bool| SheetSearch { text: text.into(), match_case, whole, formulas, ..Default::default() };
    let r = s.find(0, &q("north", false, false, false), 0, false, true, None).unwrap();
    // Values: A1, C1 and B3's result.
    assert_eq!(r.matches, Some(3));
    assert_eq!(r.hits, vec![crate::FindHit { row: 0, columns: vec![0, 2] }, crate::FindHit { row: 2, columns: vec![1] }]);
    assert_eq!(s.find(0, &q("North", true, false, false), 0, false, true, None).unwrap().matches, Some(1));
    assert_eq!(s.find(0, &q("north", false, true, false), 0, false, true, None).unwrap().matches, Some(2));
    // In formulas the formula's text is searched instead.
    assert_eq!(s.find(0, &q("nor\"", false, false, true), 0, false, true, None).unwrap().matches, Some(1));
    assert_eq!(s.find(0, &q("north", false, false, false), 1, true, false, None).unwrap().hits[0].row, 0);
    // Kept to an area, and what a replacement there would do.
    let area = crate::CellArea { row: 0, column: 1, rows: 3, columns: 2 };
    let r = s.find(0, &q("north", false, false, false), 0, false, true, Some(area.clone())).unwrap();
    assert_eq!((r.matches, r.hits), (Some(2), vec![crate::FindHit { row: 0, columns: vec![2] }, crate::FindHit { row: 2, columns: vec![1] }]));
    let p = s.replace_preview(Some(0), &q("north", false, false, false), "east", Some(area)).unwrap();
    assert_eq!((p.matches, p.cells, p.formulas), (2, 1, 1));
    assert_eq!(p.sample, vec![crate::SheetReplaced { sheet: "S".into(), row: 0, column: 2, before: "north pole".into(), after: "east pole".into() }]);
    assert_eq!(s.replace_preview(None, &q("north", false, false, false), "east", None).unwrap().cells, 2);
    // Replace in values: formulas are left alone; one undo step takes it all back.
    let n = s.replace_all(0, &q("north", false, false, false), "east").unwrap();
    assert_eq!(n, 2);
    assert_eq!(shown(&s, 0, 0), "east");
    assert_eq!(shown(&s, 0, 2), "east pole");
    assert_eq!(shown(&s, 2, 1), "north");
    assert!(s.undo().unwrap());
    assert_eq!(shown(&s, 0, 0), "North");
    assert_eq!(shown(&s, 0, 2), "north pole");
}

/// S.05: frozen columns are kept with the sheet, undo, and survive XLSX.
#[test]
fn frozen_columns_persist_and_undo() {
    let mut s = sheet();
    s.freeze_columns(0, 2).unwrap();
    assert_eq!(s.info(0).unwrap().frozen_columns, 2);
    let back = Sheets::from_bytes(Some(s.to_bytes().unwrap())).unwrap();
    assert_eq!(back.info(0).unwrap().frozen_columns, 2);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.xlsx");
    s.export_xlsx(&path).unwrap();
    let mut t = Sheets::from_bytes(None).unwrap();
    t.import_xlsx(&path).unwrap();
    assert_eq!(t.info(0).unwrap().frozen_columns, 2);
    assert!(s.undo().unwrap());
    assert_eq!(s.info(0).unwrap().frozen_columns, 0);
    assert!(s.freeze_columns(0, 51).is_err());
}

/// S.07: duplicating a sheet copies its cells and formats; tab colours are kept and undo.
#[test]
fn sheets_duplicate_and_take_tab_colours() {
    let mut s = sheet();
    s.set_style(0, area(0, 0, 1, 1), &StylePatch { b: Some(true), ..Default::default() }).unwrap();
    let copy = s.duplicate(0).unwrap();
    assert_ne!(copy.name, "S");
    assert_eq!(shown(&s, 0, 0), "3.14159");
    let b = s.fetch(copy.index, 0, 1, 2).unwrap();
    assert_eq!(b.rows[0][0].clone().map(|c| c.0).as_deref(), Some("3.14159"));
    assert!(b.styles.iter().any(|x| x.row == 0 && x.column == 0 && x.style.b));
    s.set_tab_color(0, "#2e75b6").unwrap();
    assert_eq!(s.info(0).unwrap().color.as_deref(), Some("#2E75B6"));
    assert!(s.set_tab_color(0, "blue").is_err());
    assert!(s.undo().unwrap());
    assert_eq!(s.info(0).unwrap().color, None);
}

/// S.06: a range sorts by its columns as one undo step, with a header row kept; numbers
/// before text, empty cells last.
#[test]
fn ranges_sort_by_columns() {
    use crate::sheets::SortBy;
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    let rows = [("name", "n"), ("b", "10"), ("a", "9"), ("c", ""), ("a", "2")];
    let inputs: Vec<SheetInput> = rows.iter().enumerate().flat_map(|(i, (x, y))| [sheet_input(i as u32, 0, x), sheet_input(i as u32, 1, y)]).collect();
    s.set(0, &inputs).unwrap();
    s.sort_range(0, area(0, 0, 5, 2), &[SortBy { column: 0, desc: false, ..Default::default() }, SortBy { column: 1, desc: true, ..Default::default() }], true).unwrap();
    let col = |s: &Sheets, c: u32| (0..5).map(|r| shown(s, r, c)).collect::<Vec<_>>();
    assert_eq!(col(&s, 0), vec!["name", "a", "a", "b", "c"]);
    assert_eq!(col(&s, 1), vec!["n", "9", "2", "10", ""]);
    assert!(s.undo().unwrap());
    assert_eq!(col(&s, 0), vec!["name", "b", "a", "c", "a"]);
}

/// S.06: formulas move with their rows; relative references are rewritten as a copy to the
/// new row would be (so a row keeps referring to itself), absolute ones stay; formula
/// columns sort by the values they show.
#[test]
fn ranges_with_formulas_sort() {
    use crate::sheets::SortBy;
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    let mut inputs = vec![sheet_input(0, 0, "n"), sheet_input(0, 1, "tens"), sheet_input(0, 2, "first")];
    for (r, v) in [(1, "3"), (2, "1"), (3, "2")] {
        inputs.push(sheet_input(r, 0, v));
        inputs.push(sheet_input(r, 1, &format!("=A{}*10", r + 1)));
        inputs.push(sheet_input(r, 2, "=$A$2"));
    }
    s.set(0, &inputs).unwrap();
    s.sort_range(0, area(0, 0, 4, 3), &[SortBy { column: 0, desc: false, ..Default::default() }], true).unwrap();
    let col = |s: &Sheets, c: u32| (0..4).map(|r| shown(s, r, c)).collect::<Vec<_>>();
    assert_eq!(col(&s, 0), vec!["n", "1", "2", "3"]);
    assert_eq!(col(&s, 1), vec!["tens", "10", "20", "30"]);
    assert_eq!(col(&s, 2), vec!["first", "1", "1", "1"]);
    let b = s.fetch(0, 1, 3, 3).unwrap();
    let typed: Vec<String> = b.rows.iter().map(|r| r[1].clone().and_then(|c| c.2).unwrap_or_default()).collect();
    assert_eq!(typed, vec!["=A2*10", "=A3*10", "=A4*10"]);
    s.sort_range(0, area(0, 0, 4, 3), &[SortBy { column: 1, desc: true, ..Default::default() }], true).unwrap();
    assert_eq!(col(&s, 0), vec!["n", "3", "2", "1"]);
    assert_eq!(col(&s, 1), vec!["tens", "30", "20", "10"]);
    assert!(s.undo().unwrap());
    assert_eq!(col(&s, 0), vec!["n", "1", "2", "3"]);
}

/// S.01: borders on an area, one undo step, kept through XLSX.
#[test]
fn borders_apply_and_round_trip() {
    let mut s = sheet();
    s.set_border(0, area(0, 0, 2, 2), "outer", "thin").unwrap();
    let st = |s: &Sheets| s.engine_style(0, 0, 0).unwrap();
    assert!(st(&s).border.top.is_some() && st(&s).border.left.is_some());
    assert!(s.set_border(0, area(0, 0, 1, 1), "diagonal", "thin").is_err());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.xlsx");
    s.export_xlsx(&path).unwrap();
    let mut t = Sheets::from_bytes(None).unwrap();
    t.import_xlsx(&path).unwrap();
    assert!(st(&t).border.top.is_some());
    assert!(s.undo().unwrap());
    assert!(st(&s).border.top.is_none());
}

/// S.07: hiding and showing sheets; the last visible sheet stays; the link sheet is never listed.
#[test]
fn sheets_hide_and_unhide() {
    let mut s = sheet();
    assert!(s.hide_sheet(0).is_err(), "the last visible sheet stays");
    s.create("T").unwrap();
    s.hide_sheet(0).unwrap();
    assert_eq!(s.list().iter().map(|x| x.name.clone()).collect::<Vec<_>>(), vec!["T"]);
    assert_eq!(s.hidden_sheets(), vec!["S".to_string()]);
    assert!(s.unhide_sheet(crate::sheets::LINK_SHEET).is_err());
    s.unhide_sheet("S").unwrap();
    assert_eq!(s.list().len(), 2);
    assert!(s.hidden_sheets().is_empty());
}

/// S.07: moving a tab keeps formulas pointing at the same sheets.
#[test]
fn tabs_move_and_references_follow() {
    let mut s = sheet();
    s.create("T").unwrap();
    s.set(1, &[sheet_input(0, 0, "=S!A1*2")]).unwrap();
    s.move_tab(1, 0).unwrap();
    let names: Vec<String> = s.list().into_iter().map(|x| x.name).collect();
    assert_eq!(names, vec!["T", "S"]);
    let t = s.list().into_iter().find(|x| x.name == "T").unwrap().index;
    let v = s.fetch(t, 0, 1, 1).unwrap().rows[0][0].clone().map(|c| c.0);
    assert_eq!(v.as_deref(), Some("6.28318"));
}

/// S.05: frozen rows, sizes and hidden lines are kept by the sheet, through bytes and
/// XLSX, each change one undo step; sizes are in grid pixels.
#[test]
fn layout_sizes_hiding_and_frozen_rows() {
    use crate::sheets::{Axis, LineSize};
    let mut s = sheet();
    s.freeze(0, 2, 1).unwrap();
    assert_eq!((s.info(0).unwrap().frozen_rows, s.info(0).unwrap().frozen_columns), (2, 1));
    s.freeze_columns(0, 3).unwrap();
    assert_eq!((s.info(0).unwrap().frozen_rows, s.info(0).unwrap().frozen_columns), (2, 3));
    s.resize(0, Axis::Columns, 1, 2, 150).unwrap();
    s.resize(0, Axis::Rows, 4, 1, 48).unwrap();
    s.set_hidden(0, Axis::Rows, 6, 2, true).unwrap();
    s.set_hidden(0, Axis::Columns, 5, 1, true).unwrap();
    let l = s.layout(0).unwrap();
    assert_eq!((l.frozen_rows, l.frozen_columns), (2, 3));
    assert_eq!(l.columns.iter().filter(|c| !c.hidden).cloned().collect::<Vec<_>>(), vec![LineSize { index: 1, size: 150, hidden: false }, LineSize { index: 2, size: 150, hidden: false }]);
    assert!(l.columns.iter().any(|c| c.index == 5 && c.hidden));
    assert!(l.rows.contains(&LineSize { index: 4, size: 48, hidden: false }));
    assert_eq!(l.rows.iter().filter(|r| r.hidden).map(|r| r.index).collect::<Vec<_>>(), vec![6, 7]);
    let back = Sheets::from_bytes(Some(s.to_bytes().unwrap())).unwrap();
    assert_eq!(back.layout(0).unwrap(), l);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("l.xlsx");
    s.export_xlsx(&path).unwrap();
    let mut t = Sheets::from_bytes(None).unwrap();
    t.import_xlsx(&path).unwrap();
    let x = t.layout(0).unwrap();
    assert_eq!((x.frozen_rows, x.frozen_columns), (2, 3));
    assert!(x.columns.iter().any(|c| c.index == 1 && c.size == 150));
    assert!(x.rows.iter().any(|r| r.index == 4 && r.size == 48));
    assert!(x.rows.iter().any(|r| r.index == 6 && r.hidden));
    // Each change is one undo step: the hidden column comes back first.
    assert!(s.undo().unwrap());
    assert!(!s.layout(0).unwrap().columns.iter().any(|c| c.hidden));
    assert!(s.undo().unwrap());
    assert!(!s.layout(0).unwrap().rows.iter().any(|r| r.hidden));
    // Values are untouched by hiding.
    assert_eq!(shown(&s, 0, 0), "3.14159");
    assert!(s.resize(0, Axis::Rows, 0, 1, 3).is_err());
    assert!(s.resize(0, Axis::Columns, 16_383, 2, 50).is_err());
    assert!(s.set_hidden(0, Axis::Rows, 0, 100_001, true).is_err());
    assert!(s.freeze(0, 101, 0).is_err());
}

/// S.05: auto-fit reads the longest shown texts of a column.
#[test]
fn column_texts_longest_first() {
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("T").unwrap();
    let inputs: Vec<SheetInput> = ["a", "abcdef", "", "abc", "=REPT(\"x\",9)"].iter().enumerate()
        .map(|(i, v)| SheetInput { row: i as u32, column: 0, value: v.to_string(), base: None }).collect();
    s.set(0, &inputs).unwrap();
    assert_eq!(s.column_texts(0, 0).unwrap(), vec!["xxxxxxxxx", "abcdef", "abc", "a"]);
    assert!(s.column_texts(0, 1).unwrap().is_empty());
}

/// S.06: a range filter hides the data rows whose value is not kept, as one undo step,
/// without deleting them; clearing shows them again.
#[test]
fn range_filter_hides_rows() {
    use crate::sheets::CellArea;
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("F").unwrap();
    let rows = ["Fruit", "apple", "pear", "apple", "fig", "pear"];
    let inputs: Vec<SheetInput> = rows.iter().enumerate().map(|(i, v)| SheetInput { row: i as u32, column: 0, value: v.to_string(), base: None }).collect();
    s.set(0, &inputs).unwrap();
    let a = CellArea { row: 0, column: 0, rows: 6, columns: 1 };
    let values = s.range_values(0, &a, true, 0).unwrap();
    let pairs: Vec<(Option<String>, u64)> = values.iter().map(|v| (v.value.clone(), v.count)).collect();
    assert_eq!(pairs, vec![(Some("apple".into()), 2), (Some("pear".into()), 2), (Some("fig".into()), 1)]);
    let hidden = s.filter_range(0, &a, true, 0, Some(&["apple".to_string()])).unwrap();
    assert_eq!(hidden, 3);
    let h: Vec<u32> = s.layout(0).unwrap().rows.iter().filter(|r| r.hidden).map(|r| r.index).collect();
    assert_eq!(h, vec![2, 4, 5]);
    assert_eq!(s.fetch(0, 0, 6, 1).unwrap().rows.len(), 6, "filtered rows keep their cells");
    assert!(s.undo().unwrap());
    assert!(s.layout(0).unwrap().rows.iter().all(|r| !r.hidden));
    assert!(s.redo().unwrap());
    assert_eq!(s.filter_range(0, &a, true, 0, None).unwrap(), 0);
    assert!(s.layout(0).unwrap().rows.iter().all(|r| !r.hidden));
    assert!(s.filter_range(0, &a, true, 1, None).is_err(), "the column must be in the range");
}

/// S.05: merging keeps the one value at the top-left, refuses areas with two values, is
/// one undo step and is kept through XLSX.
#[test]
fn cells_merge_and_unmerge() {
    use crate::sheets::MergeMode;
    let mut s = sheet();
    s.set(0, &[SheetInput { row: 4, column: 1, value: "solo".into(), base: None }]).unwrap();
    let a = area(3, 0, 2, 3);
    s.merge(0, &a, MergeMode::Center).unwrap();
    assert_eq!(s.layout(0).unwrap().merged, vec![a]);
    assert_eq!(shown(&s, 3, 0), "solo", "the one value moves to the top-left cell");
    assert_eq!(shown(&s, 4, 1), "");
    assert!(s.set(0, &[SheetInput { row: 4, column: 1, value: "x".into(), base: None }]).is_err(), "covered cells cannot be edited");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.xlsx");
    s.export_xlsx(&path).unwrap();
    let mut t = Sheets::from_bytes(None).unwrap();
    t.import_xlsx(&path).unwrap();
    assert_eq!(t.layout(0).unwrap().merged, vec![a]);
    assert!(s.undo().unwrap());
    assert!(s.layout(0).unwrap().merged.is_empty());
    assert_eq!(shown(&s, 4, 1), "solo");
    assert!(s.merge(0, &area(0, 0, 1, 2), MergeMode::Merge).is_err(), "two values are never merged away");
    s.merge(0, &area(6, 0, 2, 2), MergeMode::Across).unwrap();
    assert_eq!(s.layout(0).unwrap().merged.len(), 2);
    s.merge(0, &area(6, 0, 2, 2), MergeMode::Unmerge).unwrap();
    assert!(s.layout(0).unwrap().merged.is_empty());
}

/// S.04: find counts matches in every visible sheet; replace in all sheets is one undo step.
#[test]
fn find_and_replace_in_all_sheets() {
    use crate::sheets::{SheetMatches, SheetSearch};
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("One").unwrap();
    s.create("Two").unwrap();
    s.create("Three").unwrap();
    s.set(0, &[sheet_input(0, 0, "red apple"), sheet_input(3, 2, "Red")]).unwrap();
    s.set(2, &[sheet_input(5, 0, "apple red")]).unwrap();
    s.set(1, &[sheet_input(0, 0, "blue")]).unwrap();
    let search = SheetSearch { text: "red".into(), ..Default::default() };
    assert_eq!(s.find_all_sheets(&search).unwrap(), vec![
        SheetMatches { sheet: 0, name: "One".into(), matches: 2 },
        SheetMatches { sheet: 2, name: "Three".into(), matches: 1 },
    ]);
    assert_eq!(s.replace_all_sheets(&search, "green").unwrap(), 3);
    assert_eq!(shown(&s, 0, 0), "green apple");
    assert_eq!(s.fetch(2, 5, 1, 1).unwrap().rows[0][0].clone().unwrap().0, "apple green");
    assert!(s.find_all_sheets(&search).unwrap().is_empty());
    assert!(s.undo().unwrap());
    assert_eq!(shown(&s, 0, 0), "red apple");
    assert_eq!(s.fetch(2, 5, 1, 1).unwrap().rows[0][0].clone().unwrap().0, "apple red", "one undo step covers every sheet");
}

/// The text of one part of an XLSX file.
fn xlsx_part(path: &std::path::Path, name: &str) -> String {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut out = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut out).unwrap();
    out
}

/// S.T01: what the XLSX file says, read from its XML rather than through the sheet engine:
/// every supported style, the number format, merged cells, sizes, hidden lines and frozen
/// panes are written as Excel expects them (ECMA-376 element and attribute names).
#[test]
fn xlsx_file_carries_styles_and_layout() {
    use crate::sheets::{Axis, MergeMode};
    let mut s = sheet();
    let patch = StylePatch { b: Some(true), i: Some(true), u: Some(true), s: Some(true), color: Some("#1F4E79".into()), fill: Some("#DDEBF7".into()), size: Some(16), h: Some("right".into()), v: Some("top".into()), wrap: Some(true), num_fmt: Some("0.0".into()), ..Default::default() };
    s.set_style(0, area(0, 0, 1, 1), &patch).unwrap();
    s.set_border(0, area(1, 1, 1, 1), "all", "thin").unwrap();
    s.merge(0, &area(5, 0, 1, 3), MergeMode::Merge).unwrap();
    s.resize(0, Axis::Columns, 1, 1, 208).unwrap();
    s.resize(0, Axis::Rows, 2, 1, 48).unwrap();
    s.set_hidden(0, Axis::Rows, 3, 1, true).unwrap();
    s.freeze(0, 1, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.xlsx");
    s.export_xlsx(&path).unwrap();
    let styles = xlsx_part(&path, "xl/styles.xml");
    for want in ["<b/>", "<i/>", "<u/>", "<strike/>", "rgb=\"FF1F4E79\"", "rgb=\"FFDDEBF7\"", "<sz val=\"16\"/>", "formatCode=\"0.0\"", "horizontal=\"right\"", "vertical=\"top\"", "wrapText=\"1\"", "style=\"thin\""] {
        assert!(styles.contains(want), "styles.xml lacks {want}");
    }
    let sheet = xlsx_part(&path, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<mergeCell ref=\"A6:C6\"/>"), "merged cells");
    // Column B is 208 grid pixels = 180 engine pixels = 20 Excel character widths.
    assert!(sheet.contains("min=\"2\" max=\"2\" width=\"20\""), "column width: {}", &sheet[..sheet.len().min(800)]);
    // Row 3 is 48 grid pixels = 50 engine pixels = 32 points.
    assert!(sheet.contains("r=\"3\"") && sheet.contains("ht=\"32\""), "row height");
    assert!(sheet.contains("hidden=\"1\""), "hidden row");
    assert!(sheet.contains("xSplit=\"1\"") && sheet.contains("ySplit=\"1\""), "frozen panes");
}

#[test]
fn range_numbers_ignore_number_formats() {
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    s.set(0, &[
        sheet_input(0, 0, "Region"), sheet_input(0, 1, "Sales"), sheet_input(0, 2, "Share"),
        sheet_input(1, 0, "West"), sheet_input(1, 1, "=1061840"), sheet_input(1, 2, "=B2/B4"),
        sheet_input(2, 0, "East"), sheet_input(2, 1, "3200000.5"), sheet_input(2, 2, "=B3/B4"),
        sheet_input(3, 0, "Total"), sheet_input(3, 1, "=B2+B3"), sheet_input(3, 2, "=1/0"),
    ]).unwrap();
    s.set_style(0, area(1, 1, 3, 1), &StylePatch { num_fmt: Some("$#,##0".into()), ..Default::default() }).unwrap();
    s.set_style(0, area(1, 2, 2, 1), &StylePatch { num_fmt: Some("0.0%".into()), ..Default::default() }).unwrap();
    // The cells show formatted text...
    assert_eq!(shown(&s, 1, 1), "$1,061,840");
    assert_eq!(shown(&s, 1, 2), "24.9%");
    // ...but the chart reads the numbers. Text, errors and empty cells are None.
    let n = s.range_numbers(0, &area(0, 0, 4, 4)).unwrap();
    let total = 1_061_840.0 + 3_200_000.5;
    assert_eq!(n, vec![
        vec![None, None, None, None],
        vec![None, Some(1_061_840.0), Some(1_061_840.0 / total), None],
        vec![None, Some(3_200_000.5), Some(3_200_000.5 / total), None],
        vec![None, Some(total), None, None],
    ]);
    assert!(s.range_numbers(0, &area(0, 0, 0, 1)).is_err(), "an empty area is refused");
}

#[test]
fn cached_value_export_notes_name_the_right_cell() {
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("S").unwrap();
    // C2 (row 1, column 2 zero-based) calls the function being exported as a value.
    s.set(0, &[sheet_input(1, 2, "=SUM(1,2)")]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let notes = s.export_xlsx_cached(&dir.path().join("out.xlsx"), &["SUM".to_string()]).unwrap();
    assert_eq!(notes, vec!["S!C2: =SUM(1,2) is exported as its value \"3\"".to_string()]);
}

/// A name that is refused says the rule it breaks.
#[test]
fn refused_sheet_names_say_the_rule() {
    let mut s = Sheets::from_bytes(None).unwrap();
    s.create("One").unwrap();
    s.create("Two").unwrap();
    let long = "Quarterly revenue by region and product line";
    for (name, why) in [
        (long, "sheet names can have up to 31 characters; this one has 44"),
        ("Summary Q1/Q2?", "sheet names cannot contain / or ?"),
        (" ", "a sheet needs a name"),
        ("two", "there is already a sheet named “two”"),
    ] {
        assert_eq!(s.rename(0, name).unwrap_err().to_string(), why);
    }
    assert!(s.create(long).is_err());
    assert_eq!(s.list().len(), 2, "a refused sheet is not made");
    s.rename(0, &long[..31]).unwrap();
    // The same name in other letters is the sheet's own.
    s.rename(1, "TWO").unwrap();
    assert_eq!(s.info(1).unwrap().name, "TWO");
}
