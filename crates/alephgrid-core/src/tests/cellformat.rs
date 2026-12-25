//! The Format cells dialog, cell styles and what a sheet shows: one step each, and all of it in
//! an XLSX file and back.

use super::*;
use crate::sheets::{CellArea, CellFormat, CellLine, CellStyle, SheetInput};
use serde_json::json;

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

fn format(v: serde_json::Value) -> CellFormat {
    serde_json::from_value(v).unwrap()
}

fn workbook() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    let cell = |row, column, value: &str| SheetInput { row, column, value: value.into(), base: None };
    t.wb.with_sheets(|s| s.set(0, &[cell(0, 0, "Turned"), cell(1, 1, "-1234.5"), cell(5, 0, "Title")])).unwrap();
    t
}

fn style(t: &TempWb, row: u32, column: u32) -> CellStyle {
    t.wb.sheets().cell_style(0, row, column).unwrap()
}

/// What the dialog sets, with every property that a file has a place for.
fn dressed() -> CellFormat {
    format(json!({
        "style": { "underline": "double", "script": "super", "font": "Georgia", "indent": 3, "rotation": -45, "shrink": true, "h": "centercontinuous" },
        "lines": { "top": { "style": "double", "color": "#C00000" }, "bottom": { "style": "dashed" }, "left": { "style": "dotted", "color": "#2E75B6" }, "right": { "style": "medium" }, "between_rows": { "style": "hair" } },
    }))
}

#[test]
fn a_format_is_one_step_and_undoes_whole() {
    let mut t = workbook();
    t.wb.with_sheets(|s| s.format_cells(0, area(0, 0, 2, 2), &dressed())).unwrap();
    let st = style(&t, 0, 0);
    assert_eq!((st.u, st.uu, st.script.as_deref(), st.font.as_deref(), st.indent, st.rotation, st.shrink), (true, true, Some("super"), Some("Georgia"), Some(3), Some(-45), true));
    let lines = st.lines.unwrap();
    assert_eq!(lines.t, Some(CellLine { style: "double".into(), color: Some("#C00000".into()) }));
    assert_eq!(lines.b, Some(CellLine { style: "hair".into(), color: None }), "between the rows");
    assert_eq!(lines.r, None, "nothing was asked between the columns");
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(style(&t, 0, 0), CellStyle::default());
    t.wb.undo_step(None, true).unwrap();
    assert!(style(&t, 1, 1).shrink);
    // One side comes off, also where the next cell drew it.
    t.wb.with_sheets(|s| s.format_cells(0, area(2, 0, 1, 2), &format(json!({ "lines": { "top": { "style": "none" } } })))).unwrap();
    assert_eq!(style(&t, 1, 0).lines.unwrap().b, None);
    // Each of them goes off again, one by one, and nothing is left behind.
    let off = json!({ "style": { "underline": "none", "script": "", "font": "", "indent": 0, "rotation": 0, "shrink": false, "h": "" } });
    t.wb.with_sheets(|s| s.format_cells(0, area(0, 0, 1, 1), &format(off))).unwrap();
    let left = style(&t, 0, 0);
    assert_eq!(CellStyle { borders: None, lines: None, ..left }, CellStyle::default());
    for bad in [json!({}), json!({ "style": { "rotation": 91 } }), json!({ "style": { "font": "a;b{" } }), json!({ "lines": { "top": { "style": "wavy" } } }), json!({ "style": { "indent": 16 } })] {
        assert!(t.wb.with_sheets(|s| s.format_cells(0, area(0, 0, 1, 1), &format(bad.clone()))).is_err(), "{bad}");
    }
}

#[test]
fn pasted_formats_carry_the_new_ones() {
    let mut t = workbook();
    t.wb.with_sheets(|s| s.format_cells(0, area(0, 0, 1, 1), &dressed())).unwrap();
    t.wb.with_sheets(|s| s.paste_over(0, area(0, 0, 1, 1), 0, (9, 3), crate::sheets::PasteMode::Formats, false, None)).unwrap();
    assert_eq!(style(&t, 9, 3), style(&t, 0, 0));
}

#[test]
fn whole_rows_take_lines_and_styles() {
    let mut t = workbook();
    let row = area(5, 0, 1, crate::sheets::MAX_COLUMNS);
    t.wb.with_sheets(|s| s.format_cells(0, row, &format(json!({ "lines": { "bottom": { "style": "thick" } } })))).unwrap();
    assert_eq!(style(&t, 5, 0).lines.unwrap().b.unwrap().style, "thick");
    assert_eq!(style(&t, 5, 700).borders.as_deref(), Some("b"));
    t.wb.with_sheets(|s| s.apply_cell_style(0, row, "Total")).unwrap();
    assert!(style(&t, 5, 0).b && style(&t, 5, 700).b);
}

#[test]
fn cell_styles_set_only_what_they_name() {
    let mut t = workbook();
    t.wb.with_sheets(|s| s.format_cells(0, area(1, 1, 1, 1), &format(json!({ "style": { "indent": 2, "rotation": 90, "num_fmt": "0.0" } })))).unwrap();
    t.wb.with_sheets(|s| s.apply_cell_style(0, area(1, 1, 1, 1), "Bad")).unwrap();
    let st = style(&t, 1, 1);
    assert!(st.b && st.u && st.fill.is_some(), "weight and mark beside the colour");
    assert_eq!((st.indent, st.rotation, st.num_fmt.as_deref()), (Some(2), Some(90), Some("0.0")), "kept");
    t.wb.undo_step(None, false).unwrap();
    assert!(!style(&t, 1, 1).b);
    t.wb.undo_step(None, true).unwrap();
    // A style of one's own.
    t.wb.with_sheets(|s| s.save_cell_style("Mine", 0, 1, 1)).unwrap();
    t.wb.with_sheets(|s| s.apply_cell_style(0, area(7, 7, 1, 1), "Mine")).unwrap();
    assert_eq!(style(&t, 7, 7), style(&t, 1, 1));
    for bad in ["mine", "Good", "", "Normal"] {
        assert!(t.wb.with_sheets(|s| s.save_cell_style(bad, 0, 1, 1)).is_err(), "{bad:?}");
    }
    assert!(t.wb.with_sheets(|s| s.delete_cell_style("Bad")).is_err(), "built in");
    t.wb.with_sheets(|s| s.delete_cell_style("Mine")).unwrap();
    assert_eq!(style(&t, 7, 7), style(&t, 1, 1), "cells keep their formats");
    assert!(t.wb.with_sheets(|s| s.apply_cell_style(0, area(0, 0, 1, 1), "Mine")).is_err());
    t.wb.with_sheets(|s| s.apply_cell_style(0, area(7, 7, 1, 1), "Normal")).unwrap();
    assert_eq!(style(&t, 7, 7), CellStyle::default());
}

#[test]
fn a_sheet_hides_its_gridlines_and_headings() {
    let mut t = workbook();
    let now = t.wb.set_sheet_shows(0, Some(false), Some(false)).unwrap();
    assert!(!now.gridlines && !now.headings);
    assert_eq!(t.wb.reader().unwrap().sheet_shows(0).unwrap(), now);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(t.wb.reader().unwrap().sheet_shows(0).unwrap(), crate::SheetShows::default(), "one step");
}

/// Everything goes into a file and comes back, with and without Tables (whose export reads the
/// file once more on the way).
#[test]
fn formats_make_the_xlsx_round_trip() {
    let mut t = workbook();
    t.wb.create_table_from_query("t", "SELECT 1 AS n").unwrap();
    t.wb.with_sheets(|s| s.format_cells(0, area(0, 0, 2, 2), &dressed())).unwrap();
    t.wb.with_sheets(|s| s.format_cells(0, area(3, 3, 1, 1), &format(json!({ "style": { "rotation": 255, "script": "sub" } })))).unwrap();
    t.wb.with_sheets(|s| s.apply_cell_style(0, area(5, 0, 1, 1), "Heading 1")).unwrap();
    t.wb.with_sheets(|s| s.save_cell_style("Mine", 0, 0, 0)).unwrap();
    t.wb.set_sheet_shows(0, Some(false), Some(false)).unwrap();
    for tables in [false, true] {
        let path = t.dir.path().join(format!("formats{tables}.xlsx"));
        t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], tables).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/styles.xml").unwrap(), &mut xml).unwrap();
        for part in ["<u val=\"double\"/>", "<vertAlign val=\"superscript\"/>", "indent=\"3\"", "textRotation=\"135\"", "textRotation=\"255\"", "shrinkToFit=\"1\"", "style=\"dashed\"", "style=\"hair\"",
            "name=\"Heading 1\" builtinId=\"16\"", "name=\"Mine\"/>"] {
            assert!(xml.contains(part), "{tables}: {part} in {xml}");
        }
        assert!(xml.split("<family val=\"").skip(1).all(|f| f.split('"').next().unwrap().parse::<u32>().unwrap() < 15), "no packed number in the file");
        let mut back = TempWb::new();
        back.wb.import_any(&path, None).unwrap();
        for (row, column) in [(0, 0), (0, 1), (1, 0), (1, 1), (3, 3), (5, 0)] {
            assert_eq!(style(&back, row, column), style(&t, row, column), "{tables}: {row},{column}");
        }
        let shows = back.wb.reader().unwrap().sheet_shows(0).unwrap();
        assert!(!shows.gridlines && !shows.headings);
        let styles = back.wb.sheets().cell_styles();
        assert!(styles.iter().any(|s| s.name == "Mine" && s.own));
        assert_eq!(styles.iter().filter(|s| s.name == "Heading 1").count(), 1);
    }
}

#[test]
fn a_code_shows_what_it_does() {
    let t = workbook();
    let s = t.wb.sheets();
    let p = s.preview_format(0, 1, 1, "#,##0.00").unwrap();
    assert_eq!((p.text.as_str(), p.valid, p.sample), ("-1,234.50", true, false));
    assert!(s.preview_format(0, 0, 0, "0.0").unwrap().sample, "text shows a sample");
    assert!(!s.preview_format(0, 1, 1, "0;0;0;0;0").unwrap().valid);
}

#[test]
fn a_pasted_date_or_time_shows_as_one() {
    let mut t = workbook();
    let cells: Vec<Vec<crate::sheets::PastedCell>> = serde_json::from_value(json!([[{ "value": "2026-12-24" }, { "value": "14:30" }, { "value": "12.5" }]])).unwrap();
    t.wb.with_sheets(|s| s.paste_cells(0, (20, 0), &cells, crate::sheets::PasteMode::All)).unwrap();
    let shown = |c: u32| cell_text(&t.wb, 0, 20, c).unwrap_or_default();
    assert_eq!([shown(0), shown(1), shown(2)], ["2026-12-24", "14:30", "12.5"]);
}
