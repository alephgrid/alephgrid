//! References across sheets, calculating by hand, circular references that go round, and
//! links to other workbooks.

use super::*;
use std::io::{Read, Write};

fn set(wb: &mut Workbook, sheet: u32, row: u32, column: u32, value: &str) {
    wb.set_sheet_cells(sheet, &[sheet_input(row, column, value)]).unwrap();
}

fn shown(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    cell_text(wb, sheet, row, column).unwrap_or_default()
}

fn typed(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    wb.sheets().typed_in(sheet, row, column)
}

/// Sheets A, B, C, D with 1, 2, 3, 4 in A1, and Total.
fn four() -> Workbook {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| {
        for name in ["Aa", "Bb", "Cc", "Dd", "Total"] {
            s.create(name)?;
        }
        Ok(())
    })
    .unwrap();
    for i in 0..4 {
        set(&mut wb, i, 0, 0, &format!("{}", i + 1));
    }
    wb
}

#[test]
fn a_function_reads_the_same_cells_of_several_sheets() {
    let mut wb = four();
    set(&mut wb, 1, 1, 0, "text");
    set(&mut wb, 2, 1, 0, "TRUE");
    for (formula, value) in [
        ("=SUM(Aa:Cc!A1)", "6"),
        ("=SUM(Cc:Aa!A1,10)", "16"),
        ("=SUM(aa:dd!A1:B2)", "10"),
        ("=SUM('Aa:Dd'!$A$1)", "10"),
        ("=AVERAGE(Aa:Dd!A1)", "2.5"),
        ("=COUNT(Aa:Dd!A1:A2)", "4"),
        ("=COUNTA(Aa:Dd!A1:A2)", "6"),
        ("=MAX(Aa:Dd!A:A)", "4"),
        ("=MIN(Bb:Dd!A1)", "2"),
        ("=PRODUCT(Aa:Dd!A1)", "24"),
        ("=ROUND(STDEV.P(Aa:Dd!A1),3)", "1.118"),
        ("=ROUND(VAR.S(Aa:Dd!A1),3)", "1.667"),
        ("=AND(Aa:Dd!A1)", "TRUE"),
        ("=LARGE(Aa:Dd!A1:A2,2)", "3"),
        ("=MEDIAN(Aa:Dd!A1)", "2.5"),
        ("=TEXTJOIN(\"-\",TRUE,Aa:Dd!A1)", "1-2-3-4"),
        ("=Aa:Dd!A1", "#VALUE!"),
        ("=VLOOKUP(1,Aa:Dd!A1:B2,1)", "#VALUE!"),
        ("=SUM(Aa:Nope!A1)", "#REF!"),
        ("=SUM(Bb:Bb!A1)", "2"),
    ] {
        set(&mut wb, 4, 0, 1, formula);
        assert_eq!(shown(&wb, 4, 0, 1), value, "{formula}");
    }
    // Two references with the range operator between them are not a span.
    set(&mut wb, 4, 0, 1, "=SUM(A1:Total!A3)");
    assert_ne!(shown(&wb, 4, 0, 1), "#VALUE!");
}

#[test]
fn a_span_follows_the_sheets() {
    let mut wb = four();
    set(&mut wb, 4, 0, 0, "=SUM(Aa:Cc!A1)");
    set(&mut wb, 4, 1, 0, "=SUM(Aa:Cc!$A$1)");
    // Renamed.
    wb.with_sheets(|s| s.rename(0, "First one")).unwrap();
    assert_eq!(typed(&wb, 4, 0, 0), "=SUM('First one:Cc'!A1)");
    assert_eq!(shown(&wb, 4, 0, 0), "6");
    // Dd moved between the ends counts; a live change in it too.
    wb.with_sheets(|s| s.move_tab(3, 1)).unwrap();
    assert_eq!(shown(&wb, 4, 0, 0), "10");
    set(&mut wb, 1, 0, 0, "40");
    assert_eq!(shown(&wb, 4, 0, 0), "46");
    wb.undo_step(None, false).unwrap();
    wb.undo_step(None, false).unwrap();
    assert_eq!(shown(&wb, 4, 0, 0), "6");
    // The sheet at an end goes: the next one inside takes its place.
    wb.delete_sheet(0).unwrap();
    assert_eq!((typed(&wb, 3, 0, 0), shown(&wb, 3, 0, 0)), ("=SUM(Bb:Cc!A1)".into(), "5".into()));
    assert_eq!(typed(&wb, 3, 1, 0), "=SUM(Bb:Cc!$A$1)");
    wb.undo_step(None, false).unwrap();
    assert_eq!((typed(&wb, 4, 0, 0), shown(&wb, 4, 0, 0)), ("=SUM('First one:Cc'!A1)".into(), "6".into()));
    wb.undo_step(None, true).unwrap();
    assert_eq!((typed(&wb, 3, 0, 0), shown(&wb, 3, 0, 0)), ("=SUM(Bb:Cc!A1)".into(), "5".into()));
    // Down to one sheet: an ordinary reference.
    wb.delete_sheet(1).unwrap();
    assert_eq!((typed(&wb, 2, 0, 0), shown(&wb, 2, 0, 0)), ("=SUM(Bb!A1)".into(), "2".into()));
}

#[test]
fn an_end_moved_past_the_other_leaves_the_span() {
    let mut wb = four();
    set(&mut wb, 4, 0, 0, "=SUM(Aa:Cc!A1)");
    wb.with_sheets(|s| s.move_tab(0, 3)).unwrap();
    assert_eq!((typed(&wb, 4, 0, 0), shown(&wb, 4, 0, 0)), ("=SUM(Bb:Cc!A1)".into(), "5".into()));
    wb.undo_step(None, false).unwrap();
    assert_eq!((typed(&wb, 4, 0, 0), shown(&wb, 4, 0, 0)), ("=SUM(Aa:Cc!A1)".into(), "6".into()));
}

#[test]
fn a_span_is_traced_and_survives_a_file_and_a_restart() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| {
        for name in ["Q 1", "Q 2", "Sum"] {
            s.create(name)?;
        }
        Ok(())
    })
    .unwrap();
    set(&mut t.wb, 0, 0, 0, "5");
    set(&mut t.wb, 1, 0, 0, "7");
    set(&mut t.wb, 2, 0, 0, "=SUM('Q 1:Q 2'!A1)");
    let trace = t.wb.reader().unwrap().sheet_trace(2, 0, 0).unwrap();
    assert_eq!(trace.reads.iter().map(|p| p.sheet).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(t.wb.reader().unwrap().sheet_trace(1, 0, 0).unwrap().read_by.len(), 1);
    t.reopen();
    assert_eq!(typed(&t.wb, 2, 0, 0), "=SUM('Q 1:Q 2'!A1)");
    let path = t.dir.path().join("spans.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
    let sheet = part(&path, "xl/worksheets/sheet3.xml").replace("&apos;", "'");
    assert!(sheet.contains("SUM('Q 1:Q 2'!A1)"), "{sheet}");
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&path, None).unwrap();
    assert_eq!((typed(&other, 2, 0, 0), shown(&other, 2, 0, 0)), ("=SUM('Q 1:Q 2'!A1)".into(), "12".into()));
}

fn manual() -> CalculationOptions {
    CalculationOptions { manual: true, ..Default::default() }
}

#[test]
fn by_hand_formulas_wait_until_someone_calculates() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("A").and(s.create("B")).map(|_| ())).unwrap();
    set(&mut t.wb, 0, 0, 0, "1");
    set(&mut t.wb, 0, 0, 1, "=A1*10");
    set(&mut t.wb, 1, 0, 0, "=A!B1+1");
    assert!(!t.wb.set_calculation(manual()).unwrap().pending);
    set(&mut t.wb, 0, 0, 0, "2");
    assert_eq!((shown(&t.wb, 0, 0, 1), shown(&t.wb, 1, 0, 0)), ("10".into(), "11".into()));
    assert!(t.wb.sheets().calculation().pending);
    // A formula just written has a result, from what the others hold.
    set(&mut t.wb, 0, 0, 2, "=B1+A1");
    assert_eq!(shown(&t.wb, 0, 0, 2), "12");
    // Kept over a restart.
    t.reopen();
    assert_eq!(t.wb.sheets().calculation(), CalculationState { options: manual(), pending: true });
    assert_eq!(shown(&t.wb, 0, 0, 1), "10");
    // One sheet, then all.
    assert!(t.wb.calculate(Some(0)).unwrap().pending);
    assert_eq!((shown(&t.wb, 0, 0, 1), shown(&t.wb, 1, 0, 0)), ("20".into(), "11".into()));
    assert!(!t.wb.calculate(None).unwrap().pending);
    assert_eq!(shown(&t.wb, 1, 0, 0), "21");
    // Undo takes the last change back, not the calculation.
    set(&mut t.wb, 0, 0, 0, "3");
    t.wb.calculate(None).unwrap();
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(shown(&t.wb, 0, 0, 0), "2");
    // Automatic again: everything is calculated.
    assert!(!t.wb.set_calculation(Default::default()).unwrap().pending);
    assert_eq!((shown(&t.wb, 0, 0, 1), shown(&t.wb, 1, 0, 0)), ("20".into(), "21".into()));
    assert!(t.wb.set_calculation(CalculationOptions { max_rounds: 0, ..Default::default() }).is_err());
    assert!(t.wb.set_calculation(CalculationOptions { max_change: f64::NAN, ..Default::default() }).is_err());
}

#[test]
fn by_hand_arrays_and_tables_still_answer() {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("A").map(|_| ())).unwrap();
    set(&mut wb, 0, 0, 0, "3");
    set(&mut wb, 0, 0, 1, "=SEQUENCE(A1)");
    set(&mut wb, 0, 0, 2, "=SUM(B1:B9)");
    wb.set_calculation(manual()).unwrap();
    set(&mut wb, 0, 0, 0, "2");
    assert_eq!((shown(&wb, 0, 2, 1), shown(&wb, 0, 0, 2)), ("3".into(), "6".into()));
    set(&mut wb, 0, 0, 3, "=SUM(B1#)");
    assert_eq!(shown(&wb, 0, 0, 3), "6");
    wb.calculate(None).unwrap();
    assert_eq!((shown(&wb, 0, 2, 1), shown(&wb, 0, 0, 2), shown(&wb, 0, 0, 3)), ("".into(), "3".into(), "3".into()));
}

#[test]
fn circular_references_go_round_when_allowed() {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("A").map(|_| ())).unwrap();
    // A fee that is part of the total it is taken from.
    set(&mut wb, 0, 0, 0, "1000");
    set(&mut wb, 0, 1, 0, "=A3*0.1");
    set(&mut wb, 0, 2, 0, "=A1+A2");
    set(&mut wb, 0, 3, 0, "=ROUND(A3,2)");
    assert_eq!(shown(&wb, 0, 2, 0), "#CIRC!");
    let on = CalculationOptions { iterate: true, ..Default::default() };
    wb.set_calculation(on).unwrap();
    assert_eq!(shown(&wb, 0, 3, 0), "1111.11");
    // What reads the loop follows it, arrays too.
    set(&mut wb, 0, 0, 2, "=SEQUENCE(2,1,ROUND(A3,0))");
    assert_eq!((shown(&wb, 0, 0, 2), shown(&wb, 0, 1, 2)), ("1111".into(), "1112".into()));
    set(&mut wb, 0, 0, 0, "2000");
    assert_eq!((shown(&wb, 0, 3, 0), shown(&wb, 0, 1, 2)), ("2222.22".into(), "2223".into()));
    // Off again: an error, as before.
    wb.set_calculation(Default::default()).unwrap();
    assert_eq!(shown(&wb, 0, 2, 0), "#CIRC!");
}

#[test]
fn the_rounds_are_counted() {
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("A").map(|_| ())).unwrap();
    wb.set_calculation(CalculationOptions { iterate: true, max_rounds: 7, ..Default::default() }).unwrap();
    set(&mut wb, 0, 0, 0, "=A1+1");
    assert_eq!(shown(&wb, 0, 0, 0), "7");
    // A loop through an array has no rounds to go.
    set(&mut wb, 0, 0, 1, "=SEQUENCE(IF(ISNUMBER(C1),2,3))");
    set(&mut wb, 0, 0, 2, "=SUM(B1:B3)");
    assert_eq!(shown(&wb, 0, 0, 2), "#CIRC!");
}

fn part(path: &std::path::Path, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut out = String::new();
    archive.by_name(name).unwrap().read_to_string(&mut out).unwrap();
    out
}

#[test]
fn a_file_keeps_how_it_calculates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calc.xlsx");
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("A").map(|_| ())).unwrap();
    set(&mut wb, 0, 0, 0, "=A1/2+1");
    let options = CalculationOptions { manual: true, iterate: true, max_rounds: 50, max_change: 0.0001 };
    wb.set_calculation(options).unwrap();
    wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    assert!(part(&path, "xl/workbook.xml").contains(r#"<calcPr calcMode="manual" iterate="1" iterateCount="50" iterateDelta="0.0001"/>"#));
    let mut other = Workbook::open_in_memory().unwrap();
    other.import_any(&path, None).unwrap();
    assert_eq!(other.sheets().calculation(), CalculationState { options, pending: false });
    assert!(shown(&other, 0, 0, 0).starts_with("1.99") || shown(&other, 0, 0, 0) == "2", "{}", shown(&other, 0, 0, 0));
    // A workbook that has sheets keeps its own way.
    let mut third = four();
    third.import_any(&path, None).unwrap();
    assert_eq!(third.sheets().calculation(), CalculationState::default());
}

/// A file whose cells read two other workbooks, as other programs write it.
fn file_with_links(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("links.xlsx");
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    for row in 0..3 {
        set(&mut wb, 0, row, 0, "=1+1");
    }
    set(&mut wb, 0, 0, 1, "=A1*2");
    wb.sheets().export_xlsx(&path).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(std::fs::read(&path).unwrap())).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut put = |name: &str, data: String| {
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(data.as_bytes()).unwrap();
    };
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().into_owned();
        let mut data = String::new();
        f.read_to_string(&mut data).unwrap();
        if name == "xl/worksheets/sheet1.xml" {
            for (cell, new, value) in [("A1", "[1]Data!B2", "41"), ("A2", "SUM('[2]My sheet'!A1:A9)", "42"), ("A3", "[1]Data!B2+[2]Other!C1", "43")] {
                let at = data.find(&format!("r=\"{cell}\"")).unwrap();
                let end = at + data[at..].find("</c>").unwrap();
                let cell = data[at..end].replace("1+1", new).replace("<v>2</v>", &format!("<v>{value}</v>"));
                assert!(cell.contains(new) && cell.contains(value), "{cell}");
                data.replace_range(at..end, &cell);
            }
        }
        if name == "xl/workbook.xml" {
            data = data.replace("<definedNames>", r#"<externalReferences><externalReference r:id="rId901"/><externalReference r:id="rId902"/></externalReferences><definedNames>"#);
        }
        if name == "xl/_rels/workbook.xml.rels" {
            let rel = |n: u32| format!(r#"<Relationship Id="rId90{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLink" Target="externalLinks/externalLink{n}.xml"/>"#);
            data = data.replace("</Relationships>", &format!("{}{}</Relationships>", rel(1), rel(2)));
        }
        put(&name, data);
    }
    for (n, target) in [(1, "file:///C:\\Work\\Budget%202026.xlsx"), (2, "Plan.xlsx")] {
        put(&format!("xl/externalLinks/externalLink{n}.xml"), "<externalLink/>".into());
        put(&format!("xl/externalLinks/_rels/externalLink{n}.xml.rels"), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="t" Target="{target}" TargetMode="External"/></Relationships>"#));
    }
    std::fs::write(&path, out.finish().unwrap().into_inner()).unwrap();
    path
}

#[test]
fn cells_that_read_other_workbooks_keep_their_values_and_are_listed() {
    let t = tempfile::tempdir().unwrap();
    let path = file_with_links(t.path());
    let mut wb = Workbook::open_in_memory().unwrap();
    let Imported::Sheets { warnings, .. } = wb.import_any(&path, None).unwrap() else { panic!() };
    assert!(warnings.iter().any(|w| w.contains("Links lists them")), "{warnings:?}");
    assert_eq!([0, 1, 2].map(|r| shown(&wb, 0, r, 0)), ["41", "42", "43"]);
    assert_eq!(shown(&wb, 0, 0, 1), "82", "what reads them is calculated");
    let links = wb.reader().unwrap().book_links().unwrap();
    assert_eq!(links.count, 3);
    assert_eq!(links.links[0], BookLink { sheet: 0, row: 0, column: 0, books: vec!["Budget 2026.xlsx".into()], formula: "=[Budget 2026.xlsx]Data!B2".into(), value: "41".into() });
    assert_eq!(links.links[2].books, ["Budget 2026.xlsx", "Plan.xlsx"]);
    // They follow their cells; one that is written over is no link any more.
    wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap();
    assert_eq!(wb.reader().unwrap().book_links().unwrap().links[0].row, 2);
    set(&mut wb, 0, 2, 0, "5");
    assert_eq!(wb.reader().unwrap().book_links().unwrap().count, 2);
    // Broken by name; undo brings them back; the values stay throughout.
    assert_eq!(wb.break_book_links(Some("Plan.xlsx")).unwrap(), 2);
    assert_eq!(wb.reader().unwrap().book_links().unwrap().count, 0);
    assert_eq!(shown(&wb, 0, 3, 0), "42");
    wb.undo_step(None, false).unwrap();
    assert_eq!(wb.reader().unwrap().book_links().unwrap().count, 2);
    assert!(wb.break_book_links(Some("Nope.xlsx")).is_err());
    wb.break_book_links(None).unwrap();
    assert_eq!(wb.break_book_links(None).unwrap(), 0);
    // Into a workbook that has sheets.
    let mut other = four();
    other.import_any(&path, None).unwrap();
    assert_eq!(other.reader().unwrap().book_links().unwrap().links.iter().map(|l| (l.sheet, l.value.as_str())).collect::<Vec<_>>(), [(5, "41"), (5, "42"), (5, "43")]);
}
