//! 2.03: XLSX round trips and compatibility warnings.

use super::*;
use serde_json::json;
use std::io::{Read, Write};

/// Every non-empty cell of every sheet: (sheet, row, col) -> (display, align, input).
fn snapshot(wb: &Workbook) -> Vec<(String, u32, u32, String, String, Option<String>)> {
    let mut out = Vec::new();
    // Bind the list first: a guard in the `for` expression would live for the whole loop.
    let list = wb.sheets().list();
    for info in list {
        let block = wb.sheets().fetch(info.index, 0, info.rows.max(1), info.columns.max(1)).unwrap();
        for (r, row) in block.rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                if let Some(cell) = cell {
                    out.push((info.name.clone(), r as u32, c as u32, cell.0.clone(), format!("{:?}", cell.1), cell.2.clone()));
                }
            }
        }
    }
    out
}

fn rich_workbook() -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        let a = s.create("Inputs")?.index;
        s.set(a, &[
            sheet_input(0, 0, "label"), sheet_input(0, 1, "value"),
            sheet_input(1, 0, "integer"), sheet_input(1, 1, "42"),
            sheet_input(2, 0, "decimal"), sheet_input(2, 1, "3.14159"),
            sheet_input(3, 0, "percent"), sheet_input(3, 1, "12.5%"),
            sheet_input(4, 0, "date"), sheet_input(4, 1, "2024-02-29"),
            sheet_input(5, 0, "bool"), sheet_input(5, 1, "TRUE"),
            sheet_input(6, 0, "text number"), sheet_input(6, 1, "'00123"),
            sheet_input(7, 0, "unicode"), sheet_input(7, 1, "東京 🚀 \"q\""),
            sheet_input(8, 0, "error"), sheet_input(8, 1, "=1/0"),
            sheet_input(9, 0, "sum"), sheet_input(9, 1, "=SUM(B2:B3)"),
        ])?;
        let b = s.create("Report")?.index;
        s.set(b, &[
            sheet_input(0, 0, "=Inputs!B2*2"),
            sheet_input(1, 0, "=IF(Inputs!B6,\"yes\",\"no\")"),
            sheet_input(2, 0, "=XLOOKUP(\"decimal\",Inputs!A2:A11,Inputs!B2:B11)"),
            sheet_input(3, 0, "=ROUND(Inputs!B3,2)&\" \"&Inputs!A2"),
        ])
    })
    .unwrap();
    wb
}

#[test]
fn xlsx_round_trip_keeps_values_formulas_and_types() {
    let dir = tempfile::tempdir().unwrap();
    let wb = rich_workbook();
    let before = snapshot(&wb);
    assert!(before.len() >= 24, "fixture should be non-trivial: {}", before.len());
    let path = dir.path().join("rich.xlsx");
    wb.sheets().export_xlsx(&path).unwrap();

    // Into an empty workbook: the model is adopted, every cell matches exactly.
    let mut fresh = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { sheets, warnings } = fresh.import_any(&path, None).unwrap() else { panic!("sheets expected") };
    assert_eq!(sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Inputs", "Report"]);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(snapshot(&fresh), before);
    // Independent spot checks of computed values.
    assert_eq!(cell_text(&fresh, 1, 0, 0).as_deref(), Some("84"));
    assert_eq!(cell_text(&fresh, 1, 1, 0).as_deref(), Some("yes"));
    assert_eq!(cell_text(&fresh, 1, 3, 0).as_deref(), Some("3.14 integer"));
    assert_eq!(cell_text(&fresh, 0, 8, 1).as_deref(), Some("#DIV/0!"));
    // Second generation: export the import again; nothing drifts.
    let again = dir.path().join("again.xlsx");
    fresh.sheets().export_xlsx(&again).unwrap();
    let mut third = Workbook::open_in_memory().unwrap();
    third.import_any(&again, None).unwrap();
    assert_eq!(snapshot(&third), before);
}

#[test]
fn importing_next_to_existing_sheets_copies_inputs_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rich.xlsx");
    rich_workbook().sheets().export_xlsx(&path).unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("Inputs")).unwrap();
    let Imported::Sheets { sheets, warnings } = wb.import_any(&path, None).unwrap() else { panic!() };
    assert_eq!(sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Inputs 2", "Report"]);
    assert!(warnings.iter().any(|w| w.contains("formatting")), "{warnings:?}");
    // Formulas follow the renamed copy, not the unrelated sheet that had the name.
    let report = wb.sheets().list().into_iter().find(|s| s.name == "Report").unwrap().index;
    let block = wb.sheets().fetch(report, 0, 4, 1).unwrap();
    assert_eq!(block.rows[0][0].as_ref().unwrap().0, "84");
    assert_eq!(block.rows[0][0].as_ref().unwrap().2.as_deref(), Some("='Inputs 2'!B2*2"));
    assert_eq!(block.rows[1][0].as_ref().unwrap().0, "yes");
    assert_eq!(block.rows[2][0].as_ref().unwrap().0, "3.14159");
    assert_eq!(wb.sheets().list().len(), 3);
    // The whole import is one undo step.
    assert!(wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(wb.sheets().list().len(), 1);
}

/// Re-pack an .xlsx with extra package parts, as Excel writes for charts, macros and so on.
fn with_parts(xlsx: &[u8], extra: &[&str]) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(xlsx)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&data).unwrap();
    }
    for part in extra {
        out.start_file(*part, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(b"<x/>").unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[test]
fn unsupported_parts_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.xlsx");
    rich_workbook().sheets().export_xlsx(&plain).unwrap();
    let bytes = with_parts(
        &std::fs::read(&plain).unwrap(),
        &["xl/charts/chart1.xml", "xl/vbaProject.bin", "xl/drawings/drawing1.xml", "xl/threadedComments/threadedComment1.xml"],
    );
    let path = dir.path().join("extras.xlsx");
    std::fs::write(&path, bytes).unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { warnings, .. } = wb.import_any(&path, None).unwrap() else { panic!() };
    let joined = warnings.join("\n");
    for expected in ["1 chart ", "Macros", "Other shapes"] {
        assert!(joined.contains(expected), "missing {expected}: {joined}");
    }
    assert!(!joined.contains("Pivot"), "only parts that exist are reported: {joined}");
    // The cells still came across.
    assert_eq!(cell_text(&wb, 0, 1, 1).as_deref(), Some("42"));
}

#[test]
fn unknown_functions_are_counted_and_named() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        let i = s.create("S")?.index;
        s.set(i, &[
            sheet_input(0, 0, "=FOOBAR(1)+SUM(1)"),
            sheet_input(1, 0, "=NOTAFUNC(\"BAZ(\")"),
            sheet_input(2, 0, "=SUM(1)"),
        ])
    })
    .unwrap();
    assert_eq!(cell_text(&wb, 0, 0, 0).as_deref(), Some("#NAME?"));
    let path = dir.path().join("names.xlsx");
    wb.sheets().export_xlsx(&path).unwrap();
    let mut other = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { warnings, .. } = other.import_any(&path, None).unwrap() else { panic!() };
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("2 cells show #NAME?"), "{}", warnings[0]);
    assert!(warnings[0].contains("FOOBAR") && warnings[0].contains("NOTAFUNC"), "{}", warnings[0]);
    assert!(!warnings[0].contains("BAZ"), "names inside strings are ignored: {}", warnings[0]);
    // One cell is told of as one.
    wb.with_sheets(|s| s.set(0, &[sheet_input(1, 0, "1")])).unwrap();
    wb.sheets().export_xlsx(&path).unwrap();
    let mut one = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { warnings, .. } = one.import_any(&path, None).unwrap() else { panic!() };
    assert!(warnings[0].starts_with("1 cell shows #NAME? because it uses functions or names"), "{}", warnings[0]);
}

#[test]
fn corrupt_xlsx_fails_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.xlsx");
    std::fs::write(&path, b"PK\x03\x04 not really a zip").unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("Keep")).unwrap();
    assert!(wb.import_any(&path, None).is_err());
    assert_eq!(wb.sheets().list().len(), 1, "a failed import adds nothing");
}

/// An .xlsx with one part put in the place of the one it has, or added.
fn with_part(xlsx: &[u8], part: &str, change: impl Fn(String) -> String) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(xlsx)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut done = false;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        if name == part {
            data = change(String::from_utf8(data).unwrap()).into_bytes();
            done = true;
        }
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&data).unwrap();
    }
    assert!(done, "the file has no {part}");
    out.finish().unwrap().into_inner()
}

/// G3 of security review 2, for .xlsx: a text is in the file once, for any number of cells.
#[test]
fn a_long_text_shared_by_many_cells_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared.xlsx");
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        let i = s.create("S")?.index;
        s.set(i, &[sheet_input(0, 0, "word")])
    })
    .unwrap();
    wb.sheets().export_xlsx(&path).unwrap();
    let plain = std::fs::read(&path).unwrap();
    let long = with_part(&plain, "xl/sharedStrings.xml", |s| {
        assert!(s.contains("word"), "{s}");
        s.replacen("word", &"a".repeat(1 << 20), 1)
    });
    let many = with_part(&long, "xl/worksheets/sheet1.xml", |s| {
        let (from, to) = (s.find("<sheetData").unwrap(), s.find("</sheetData>").unwrap());
        let rows: String = (1..=300).map(|r| format!(r#"<row r="{r}"><c r="A{r}" t="s"><v>0</v></c></row>"#)).collect();
        format!("{}<sheetData>{rows}{}", &s[..from], &s[to..])
    });
    std::fs::write(&path, &many).unwrap();
    let e = Workbook::preview_xlsx_file(&path).unwrap_err();
    assert!(e.downcast_ref::<crate::limits::TooLarge>().is_some(), "{e:#}");
    assert!(e.to_string().contains("text and formulas"), "{e:#}");
    std::fs::write(&path, &plain).unwrap();
    Workbook::preview_xlsx_file(&path).unwrap();
}

/// A column 0, which there is not, neither stops an import nor an export.
#[test]
fn a_column_zero_in_a_file_is_harmless() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("columns.xlsx");
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        let i = s.create("S")?.index;
        s.set(i, &[sheet_input(0, 0, "1"), sheet_input(0, 4, "2")])
    })
    .unwrap();
    wb.sheets().export_xlsx(&path).unwrap();
    let odd = with_part(&std::fs::read(&path).unwrap(), "xl/worksheets/sheet1.xml", |s| {
        let s = match (s.find("<cols>"), s.find("</cols>")) {
            (Some(a), Some(b)) => format!("{}{}", &s[..a], &s[b + 7..]),
            _ => s,
        };
        s.replacen("<sheetData", r#"<cols><col min="0" max="1" width="12" customWidth="1" outlineLevel="1"/><col min="2" max="3" width="12" customWidth="1" outlineLevel="1"/></cols><sheetData"#, 1)
    });
    std::fs::write(&path, &odd).unwrap();
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&path, None).unwrap();
    assert_eq!(cell_text(&other, 0, 0, 4).as_deref(), Some("2"));
    other.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
}

/// A link that runs code is not shown, and does not come out again in an export.
#[test]
fn script_links_of_a_file_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("links.ods");
    let cell = |to: &str| format!(r#"<table:table-cell office:value-type="string"><text:p><text:a xlink:href="{to}">x</text:a></text:p></table:table-cell>"#);
    let content = format!(
        r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x" xmlns:xlink="l"><office:body><office:spreadsheet><table:table table:name="S"><table:table-row>{}{}{}</table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#,
        cell("javascript:alert(1)"), cell(" JavaScript:alert(2)"), cell("https://example.com/a")
    );
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    z.start_file("content.xml", zip::write::SimpleFileOptions::default()).unwrap();
    z.write_all(content.as_bytes()).unwrap();
    z.finish().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.import_any(&path, None).unwrap();
    assert_eq!(wb.sheets().outside_links().into_iter().collect::<Vec<_>>(), ["https://example.com/a"]);
    let (ods, xlsx) = (dir.path().join("out.ods"), dir.path().join("out.xlsx"));
    wb.reader().unwrap().export_ods(&ods, &[], false).unwrap();
    wb.sheets().export_xlsx(&xlsx).unwrap();
    for file in [ods, xlsx] {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(file).unwrap()).unwrap();
        let mut all = String::new();
        for i in 0..archive.len() {
            let mut part = Vec::new();
            archive.by_index(i).unwrap().read_to_end(&mut part).unwrap();
            all += &String::from_utf8_lossy(&part);
        }
        assert!(all.contains("https://example.com/a") && !all.to_lowercase().contains("javascript"));
    }
}

/// The lists of styles may be left out of a file, and so may the part they are in; a style that
/// is not there is the plain one.
#[test]
fn files_without_some_styles_come_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plain.xlsx");
    rich_workbook().sheets().export_xlsx(&path).unwrap();
    let full = std::fs::read(&path).unwrap();
    let import = |bytes: &[u8], what: &str| {
        std::fs::write(&path, bytes).unwrap();
        if let Err(e) = Workbook::preview_xlsx_file(&path) { panic!("{what}: {e:#}") }
        let mut wb = Workbook::open_in_memory().unwrap();
        wb.import_any(&path, None).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(cell_text(&wb, 0, 9, 1).as_deref(), Some("45.14159"), "{what}");
        // Its cells can be changed and formatted, which reads every list.
        wb.set_sheet_cells(0, &[sheet_input(1, 1, "'43"), sheet_input(4, 1, "2025-01-02")]).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(cell_text(&wb, 0, 1, 1).as_deref(), Some("43"), "{what}");
    };
    let without = |xml: String, list: &str| {
        let (Some(a), Some(b)) = (xml.find(&format!("<{list}")), xml.find(&format!("</{list}>"))) else { panic!("no {list}") };
        format!("{}{}", &xml[..a], &xml[b + list.len() + 3..])
    };
    for list in ["cellStyles", "cellStyleXfs", "cellXfs", "borders", "fills", "fonts"] {
        import(&with_part(&full, "xl/styles.xml", |xml| without(xml, list)), list);
        // There, and empty.
        import(&with_part(&full, "xl/styles.xml", |xml| without(xml, list).replace("</styleSheet>", &format!("<{list} count=\"0\"/></styleSheet>"))), &format!("{list}, empty"));
    }
    import(&with_part(&full, "xl/styles.xml", |_| r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"/>"#.into()), "no lists");
    import(&with_part(&full, "xl/styles.xml", |_| r#"<x:styleSheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:fonts count="1"><x:font><x:b/></x:font></x:fonts></x:styleSheet>"#.into()), "written with a prefix");
    import(&without_part(&full, "xl/styles.xml"), "no styles part");
}

fn without_part(xlsx: &[u8], part: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(xlsx)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        if name != part {
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            out.write_all(&data).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}

/// Turned text is kept with the font, so a format that turns its text needs a font of its own.
/// Each turn of a font is made once, however many formats ask for it, and is found by its number:
/// a search through all fonts would take two equal fonts for one, and give half the count.
#[test]
fn many_formats_make_one_font_for_each_turn() {
    use ironcalc::base::types::{CellXfs, Font, Styles};
    const FORMATS: usize = 20_000;
    let turn = |i: usize| (i / 2 % 16, i / 32 % 181);
    let formats: String = (0..FORMATS).map(|i| {
        let (indent, rotation) = turn(i);
        format!(r#"<xf numFmtId="0" fontId="{}" fillId="0" borderId="0" xfId="0"><alignment indent="{indent}" textRotation="{rotation}"/></xf>"#, i % 2)
    }).collect();
    let mut file = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    file.start_file("xl/styles.xml", zip::write::SimpleFileOptions::default()).unwrap();
    write!(file, r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="{FORMATS}">{formats}</cellXfs></styleSheet>"#).unwrap();
    let file = file.finish().unwrap().into_inner();
    let mut styles = Styles { fonts: vec![Font::default(); 2], cell_xfs: (0..FORMATS).map(|i| CellXfs { font_id: (i % 2) as i32, ..Default::default() }).collect(), ..Default::default() };
    crate::xlsxstyles::read(&file, &mut styles);
    let turns: std::collections::HashSet<_> = (0..FORMATS).map(turn).filter(|t| *t != (0, 0)).collect();
    assert_eq!(styles.fonts.len(), 2 + 2 * turns.len(), "one new font for each turn of each font");
    for (i, x) in styles.cell_xfs.iter().enumerate() {
        let more = styles.fonts[x.font_id as usize].more();
        assert_eq!((more.indent as usize, more.rotation as usize), turn(i), "format {i}");
    }
}

/// Whatever else stops the reader is said in words, and brings nothing in.
#[test]
fn a_file_that_stops_the_reader_is_refused_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("odd.xlsx");
    rich_workbook().sheets().export_xlsx(&path).unwrap();
    // A name that belongs to a sheet the file does not have.
    let odd = with_part(&std::fs::read(&path).unwrap(), "xl/workbook.xml", |xml| {
        let at = xml.find("</sheets>").unwrap() + "</sheets>".len();
        format!("{}<definedNames><definedName name=\"lost\" localSheetId=\"99\">Inputs!$A$1</definedName></definedNames>{}", &xml[..at], &xml[at..])
    });
    std::fs::write(&path, odd).unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("Keep")).unwrap();
    for e in [Workbook::preview_xlsx_file(&path).unwrap_err(), wb.import_any(&path, None).unwrap_err()] {
        let e = format!("{e:#}");
        assert!(e.contains("nothing was brought in") && !e.contains("panic") && !e.contains("index out of bounds"), "{e}");
    }
    assert_eq!(wb.sheets().list().len(), 1);
}

/// A table larger than the export takes: the export says how many rows it wrote, and the file
/// says it again where it is read.
#[test]
fn a_cut_table_is_told_at_both_ends() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS id, i * 2 AS n FROM range(15000) r(i)").unwrap();
    t.wb.create_table_from_query("small", "SELECT 1 AS a").unwrap();
    let kept = crate::xlsx::TABLE_CELLS / 2 - 1;
    let (xlsx, ods) = (t.dir.path().join("cut.xlsx"), t.dir.path().join("cut.ods"));
    let r = t.wb.reader().unwrap();
    let whole = crate::xlsx::ExportedTable { table: "small".into(), sheet: "small".into(), rows: 1, written: 1 };
    let cut = crate::xlsx::ExportedTable { table: "orders".into(), sheet: "orders".into(), rows: 15_000, written: kept };
    assert_eq!((kept, cut.left_out(), whole.left_out()), (9_999, 5_001, 0));
    // Only an .xlsx file records which sheets were tables.
    for (made, again) in [(r.export_xlsx_report(&xlsx, &[], true).unwrap(), true), (r.export_ods_report(&ods, &[], true).unwrap(), false)] {
        assert_eq!(made.notes.iter().any(|n| n.contains("makes them tables again")), again, "{:?}", made.notes);
        let mut tables = made.tables.clone();
        tables.sort_by(|a, b| a.table.cmp(&b.table));
        assert_eq!(tables, [cut.clone(), whole.clone()]);
        assert!(made.notes.iter().any(|n| n.contains("9,999 of its 15,000 rows")), "{:?}", made.notes);
    }
    let told = "This file holds 9,999 of the 15,000 rows of table \"orders\": the export left out the other 5,001.";
    let crate::UploadPreview::Sheets { warnings, .. } = Workbook::preview_xlsx_file(&xlsx).unwrap() else { panic!() };
    assert_eq!(warnings.iter().filter(|w| w.starts_with("This file holds")).collect::<Vec<_>>(), [told], "{warnings:?}");
    let mut other = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { sheets, warnings } = other.import_any(&xlsx, None).unwrap() else { panic!() };
    assert!(warnings.iter().any(|w| w.contains("the export held 9,999 of its 15,000 rows")), "{warnings:?}");
    // Tables come in on sheets, and those count.
    let mut names: Vec<&str> = sheets.iter().map(|s| s.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["orders", "small"]);
}

/// A sum that is off by the last bits: people read the rounded number, the file keeps the exact
/// one in its shortest form.
#[test]
fn a_sum_is_shown_without_its_noise() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "62666510.429999687"), sheet_input(0, 1, "=A1*1"), sheet_input(1, 0, "=0.1+0.2")]).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 1).as_deref(), Some("62666510.43"));
    assert_eq!(cell_text(&t.wb, s, 1, 0).as_deref(), Some("0.3"));
    let (xlsx, ods) = (t.dir.path().join("sum.xlsx"), t.dir.path().join("sum.ods"));
    t.wb.reader().unwrap().export_xlsx_round_trip(&xlsx, &[], false).unwrap();
    t.wb.reader().unwrap().export_ods(&ods, &[], false).unwrap();
    let part = |path: &std::path::Path, name: &str| {
        let mut text = String::new();
        zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap().by_name(name).unwrap().read_to_string(&mut text).unwrap();
        text
    };
    let sheet = part(&xlsx, "xl/worksheets/sheet1.xml");
    let exact = "62666510.429999687".parse::<f64>().unwrap().to_string();
    assert!(sheet.contains(&format!("<v>{exact}</v>")), "{sheet}");
    assert!(part(&ods, "content.xml").contains(">62666510.43<"));
}

fn part_of(path: &std::path::Path, name: &str) -> String {
    let mut text = String::new();
    zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap().by_name(name).unwrap().read_to_string(&mut text).unwrap();
    text
}

/// Dates of a Table are dates in the file, exactly, and come back as such.
#[test]
fn dates_of_a_table_are_dates_in_the_file() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("visits", "SELECT * FROM (VALUES
        (DATE '2026-12-25', TIMESTAMP '2026-12-25 10:11:12', TIMESTAMP '2026-12-25 10:11:12.123456', TIMESTAMPTZ '2026-12-25 12:00:00+02', TIME '08:30:00', DATE '1899-01-01'),
        (DATE '1900-03-01', TIMESTAMP '1999-12-31 23:59:59', TIMESTAMP '2026-01-01 00:00:00', NULL, NULL, DATE '2026-01-02')) v(day, moment, fine, zoned, clock, old)").unwrap();
    let (xlsx, ods) = (t.dir.path().join("d.xlsx"), t.dir.path().join("d.ods"));
    let r = t.wb.reader().unwrap();
    let made = r.export_xlsx_report(&xlsx, &[], true).unwrap();
    r.export_ods_report(&ods, &[], true).unwrap();
    for wanted in ["1 value of \"old\" is written as text", "times of \"zoned\" are in UTC", "times of day of \"clock\" are written as text"] {
        assert!(made.notes.iter().any(|n| n.contains(wanted)), "{wanted}: {:?}", made.notes);
    }
    let before = r.export_notes(false).unwrap().notes;
    for wanted in ["dates of \"old\" before March 1900", "times of \"zoned\" are in UTC", "times of day of \"clock\" are written as text"] {
        assert!(before.iter().any(|n| n.text.contains(wanted)), "{wanted}: {before:?}");
    }
    let sheet = part_of(&xlsx, "xl/worksheets/sheet1.xml");
    for n in ["<v>46381</v>", "<v>61</v>", "<v>46381.41666666", "<v>46024</v>"] {
        assert!(sheet.contains(n), "{n}: {sheet}");
    }
    let styles = part_of(&xlsx, "xl/styles.xml");
    for code in ["yyyy-mm-dd", "yyyy-mm-dd hh:mm:ss", "yyyy-mm-dd hh:mm:ss.000"] {
        assert!(styles.contains(&format!("formatCode=\"{code}\"")), "{code}: {styles}");
    }
    let content = part_of(&ods, "content.xml");
    for d in ["2026-12-25", "1900-03-01", "2026-12-25T10:00:00", "1999-12-31T23:59:59", "2026-01-02"] {
        assert!(content.contains(&format!("office:value-type=\"date\" office:date-value=\"{d}\"")), "{d}: {content}");
    }
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&xlsx, None).unwrap();
    let types: Vec<String> = other.columns("visits").unwrap().into_iter().map(|c| c.sql_type).collect();
    assert_eq!(types, ["DATE", "TIMESTAMP", "TIMESTAMP", "TIMESTAMP", "VARCHAR", "VARCHAR"]);
    assert_eq!(scalar(&other, "SELECT string_agg(concat_ws(' ', day, moment, fine), '; ' ORDER BY day DESC) FROM visits"),
        json!("2026-12-25 2026-12-25 10:11:12 2026-12-25 10:11:12.123456; 1900-03-01 1999-12-31 23:59:59 2026-01-01 00:00:00"));
}

/// A color rule on dates compares with the number that the file holds.
#[test]
fn rules_on_dates_compare_with_dates() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("visits", "SELECT DATE '2026-12-25' AS day").unwrap();
    let mut look = t.wb.reader().unwrap().presentation("visits").unwrap();
    for (condition, value) in [("greater", "2026-12-01"), ("contains", "2026-12")] {
        look.colors.push(serde_json::from_value(json!({ "column": "day", "condition": condition, "value": value, "color": "#FFF2CC" })).unwrap());
    }
    t.wb.save_presentation("visits", look).unwrap();
    let xlsx = t.dir.path().join("r.xlsx");
    t.wb.reader().unwrap().export_xlsx_report(&xlsx, &[], true).unwrap();
    let sheet = part_of(&xlsx, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("operator=\"greaterThan\"") && sheet.contains("<formula>46357</formula>"), "{sheet}");
    assert!(sheet.contains("type=\"expression\"") && sheet.contains("TEXT(A2,"), "{sheet}");
}

/// A table whose sheet holds cells beside it goes to `orders (table)`, and that is said.
#[test]
fn a_table_beside_cells_has_a_sheet_that_is_named_after_it() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS id FROM range(3) r(i)").unwrap();
    let home = t.wb.sheet_table("orders").unwrap().unwrap().sheet;
    let path = t.dir.path().join("o.xlsx");
    let export = |wb: &Workbook| wb.reader().unwrap().export_xlsx_report(&path, &[], true).unwrap();
    let made = export(&t.wb);
    assert_eq!(made.tables[0].sheet, "orders");
    assert!(!made.notes.iter().any(|n| n.contains("its rows are in sheet")), "{:?}", made.notes);
    t.wb.set_sheet_cells(home, &[sheet_input(2, 6, "7")]).unwrap();
    let made = export(&t.wb);
    assert_eq!(made.tables[0].sheet, "orders (table)");
    // Said before the export too, with the same name.
    let before = t.wb.reader().unwrap().export_notes(false).unwrap();
    assert_eq!(before.tables[0].sheet, "orders (table)");
    assert!(before.notes.iter().any(|n| n.tables && !n.lost && n.text.contains("its rows are in sheet \"orders (table)\"")), "{:?}", before.notes);
    assert!(made.notes.contains(&"table orders: its rows are in sheet \"orders (table)\", because sheet \"orders\" holds the cells beside it".to_string()), "{:?}", made.notes);
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&path, None).unwrap();
    assert_eq!(scalar(&other, "SELECT count(*) FROM orders"), json!(3));
}
