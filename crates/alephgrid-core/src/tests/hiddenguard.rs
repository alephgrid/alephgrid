//! What 0.7.0 promises about hidden sheets that formulas over Tables need, until such sheets are
//! calculated (#393): hiding does not damage a formula, showing never stops the program, and what a
//! later version needs to repair a sheet 0.6.0 damaged stays in the file.
use super::*;
use crate::analysis::Aggregate;
use crate::{CellArea, CellSpot, DataTable, PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};
use std::panic::{catch_unwind, AssertUnwindSafe};

// ---- Hiding ----

const REPORT: u32 = 1;
const CALC: u32 = 2;

/// `sales` has 1,000 records whose amounts add up to 46995. `Report` and `Calc` are ordinary sheets.
fn book(calc: &[(u32, u32, &str)], report: &[(u32, u32, &str)]) -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales", "SELECT 'r' || (i % 20) AS region, (i % 97)::DOUBLE AS amount FROM range(1000) t(i)").unwrap();
    let made = t.wb.with_sheets(|s| Ok((s.create("Report")?.index, s.create("Calc")?.index))).unwrap();
    assert_eq!(made, (REPORT, CALC));
    for (sheet, cells) in [(CALC, calc), (REPORT, report), (CALC, calc)] {
        t.wb.set_sheet_cells(sheet, &cells.iter().map(|(r, c, v)| sheet_input(*r, *c, v)).collect::<Vec<_>>()).unwrap();
    }
    t
}

/// The one way these tests hide a sheet: change it here if hiding gets a call of its own.
fn hide(wb: &mut Workbook, sheet: u32) -> anyhow::Result<()> {
    wb.with_sheets(|s| s.hide_sheet(sheet)).map(|_| ())
}

fn rows_of(wb: &Workbook, table: &str) -> Vec<String> {
    let mut q = wb.conn.prepare(&format!("SELECT CAST(t AS VARCHAR) FROM {table} t ORDER BY 1")).unwrap();
    let rows = q.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect();
    rows
}

/// Formulas, links, anchors (they are in the sheets), settings and history, as stored.
fn stored(wb: &Workbook) -> Vec<Vec<String>> {
    ["_rf_meta", "_rf_table_cells", "_rf_links", "_rf_sheets", "_rf_history"].iter().map(|t| rows_of(wb, t)).collect()
}

/// Hiding `Calc` is refused in words a person can act on, and leaves everything as it was.
#[track_caller]
fn refused(mut t: TempWb) {
    let before = stored(&t.wb);
    let Err(e) = hide(&mut t.wb, CALC) else {
        panic!("hidden, and the formulas are now {:?}", rows_of(&t.wb, "_rf_table_cells"));
    };
    let why = format!("{e:#}");
    assert!(why.contains("Table") || why.contains("table"), "it does not say what is in the way: {why}");
    assert!(why.contains("next version"), "it does not say when this will work: {why}");
    assert!(!why.contains("internal error"), "{why}");
    assert!(t.wb.sheets().hidden_sheets().is_empty());
    assert!(stored(&t.wb) == before, "the refused request changed what is stored");
    t.reopen();
    assert!(t.wb.sheets().hidden_sheets().is_empty());
}

#[test]
fn a_sheet_with_a_formula_over_a_table_by_name_is_not_hidden() {
    refused(book(&[(0, 0, "2"), (0, 1, "=SUM(sales[amount])*A1")], &[(0, 0, "=Calc!B1")]));
}

#[test]
fn a_sheet_with_a_formula_over_a_table_by_address_is_not_hidden() {
    refused(book(&[(0, 0, "2"), (0, 1, "=SUM(sales!B2:B1001)*A1")], &[(0, 0, "=Calc!B1")]));
}

/// The formula stands on `Report`, and reads a cell of `Calc` that holds only a number.
#[test]
fn a_sheet_that_a_formula_over_a_table_reads_is_not_hidden() {
    refused(book(&[(0, 0, "2")], &[(0, 0, "=SUM(sales[amount])*Calc!A1")]));
}

#[test]
fn a_sheet_with_a_pivot_of_a_table_is_not_hidden() {
    let mut t = book(&[(0, 0, "2")], &[]);
    let spec = PivotSpec {
        source: PivotSource::Table { table: "sales".into() },
        rows: vec![PivotField { column: "region".into(), items: None, sort: PivotSort::default() }],
        columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("amount".into()), name: None, format: None, show: PivotShow::Plain }],
        filters: vec![],
        subtotals: true,
        total_row: true,
        total_column: true,
        slicers: true,
    };
    t.wb.create_pivot(Some(CALC), (0, 3), spec).unwrap();
    refused(t);
}

/// The data table's own formula is an ordinary one; the total it reads is on `Report`.
#[test]
fn a_sheet_with_a_data_table_over_a_total_of_a_table_is_not_hidden() {
    let mut t = book(&[(0, 3, "2"), (1, 4, "=D1+Report!B1"), (2, 3, "10")], &[(0, 1, "=SUM(sales[amount])")]);
    let area = CellArea { row: 1, column: 3, rows: 2, columns: 2 };
    t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 3 }))).unwrap();
    refused(t);
}

#[test]
fn a_sheet_without_formulas_over_tables_is_hidden_and_shown_as_before() {
    let mut t = book(&[(0, 0, "5"), (0, 1, "=A1*2")], &[(0, 0, "=Calc!B1"), (1, 0, "=SUM(sales[amount])")]);
    let formulas = rows_of(&t.wb, "_rf_table_cells");
    hide(&mut t.wb, CALC).unwrap();
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
    t.wb.undo_sheet_step(false).unwrap();
    assert!(t.wb.sheets().hidden_sheets().is_empty());
    t.wb.undo_sheet_step(true).unwrap();
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"], "put back");
    t.reopen();
    assert_eq!((cell_text(&t.wb, REPORT, 0, 0), cell_text(&t.wb, REPORT, 1, 0)), (Some("10".into()), Some("46995".into())));
    t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
    assert_eq!(cell_text(&t.wb, CALC, 0, 1).as_deref(), Some("10"));
    assert_eq!(rows_of(&t.wb, "_rf_table_cells"), formulas);
}

/// `xlsx` as another program may write it: `Calc!B1` is a live formula over the sheet of the Table (our
/// own export writes the value), and `Calc` is hidden if asked.
fn from_elsewhere(xlsx: &[u8], hidden: bool) -> Vec<u8> {
    use std::io::{Read, Write};
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(xlsx)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut formulas = 0;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let part = f.name().unwrap().into_owned();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        if part.starts_with("xl/worksheets/sheet") {
            let text = String::from_utf8(data).unwrap();
            // `Report!A1` reads that cell, and has the same value behind its formula.
            let text = text.replace("</f><v>424242</v>", "</f><v>93990</v>");
            formulas += text.matches("<v>424242</v>").count();
            data = text.replace("<v>424242</v>", "<f>SUM(sales!B2:B1001)*A1</f><v>93990</v>").into_bytes();
        } else if part == "xl/workbook.xml" && hidden {
            let text = String::from_utf8(data).unwrap();
            let at = text.find("name=\"Calc\"").expect("the sheet is in the file");
            let start = text[..at].rfind('<').unwrap();
            let end = at + text[at..].find('>').unwrap();
            let tag = text[start..end].replace(" state=\"visible\"", "").replacen("<sheet ", "<sheet state=\"hidden\" ", 1);
            assert!(tag.contains("hidden"), "{tag}");
            data = format!("{}{tag}{}", &text[..start], &text[end..]).into_bytes();
        }
        out.start_file(part, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&data).unwrap();
    }
    assert_eq!(formulas, 1, "the file has the cell to change");
    out.finish().unwrap().into_inner()
}

/// A new workbook that took in such a file, and the notes of the import.
fn brought_in(hidden: bool) -> (Workbook, Vec<String>) {
    let t = book(&[(0, 0, "2"), (0, 1, "424242")], &[(0, 0, "=Calc!B1")]);
    let path = t.dir.path().join("elsewhere.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    std::fs::write(&path, from_elsewhere(&std::fs::read(&path).unwrap(), hidden)).unwrap();
    let mut back = Workbook::open_in_memory().unwrap();
    let crate::Imported::Sheets { warnings, .. } = back.import_any(&path, None).unwrap() else { panic!("not sheets") };
    (back, warnings)
}

fn at(wb: &Workbook, name: &str) -> Option<u32> {
    wb.sheets().list().into_iter().find(|s| s.name == name).map(|s| s.index)
}

fn first_amount(wb: &mut Workbook, value: &str) {
    let view = wb.shared.table_view("sales").id;
    wb.edit(view, &[edit(0, "amount", value)]).unwrap();
    work_out(wb);
}

/// The same file with the sheet shown: what the two tests below compare with.
#[test]
fn a_file_with_a_shown_sheet_over_a_table_follows_the_table() {
    let (mut wb, notes) = brought_in(false);
    let report = at(&wb, "Report").unwrap();
    first_amount(&mut wb, "500");
    assert_eq!(cell_text(&wb, report, 0, 0).as_deref(), Some("94990"), "{notes:?} {:?}", rows_of(&wb, "_rf_table_cells"));
}

/// The file is taken in. Its total then follows the Table (the sheet may come in shown for that), or a
/// note names the sheet.
#[test]
fn a_file_with_a_hidden_sheet_over_a_table_comes_in_and_a_frozen_total_is_told() {
    let (mut wb, notes) = brought_in(true);
    let report = at(&wb, "Report").unwrap();
    first_amount(&mut wb, "500");
    let total = cell_text(&wb, report, 0, 0).unwrap_or_default();
    assert!(total == "94990" || notes.iter().any(|n| n.contains("Calc") && n.contains("hidden")), "the total is {total}, not 94990, and the notes are {notes:?}");
}

#[test]
fn a_sheet_that_came_in_hidden_is_whole_once_it_is_shown() {
    let (mut wb, notes) = brought_in(true);
    if at(&wb, "Calc").is_none() {
        wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
    }
    let calc = at(&wb, "Calc").unwrap();
    first_amount(&mut wb, "500");
    let formulas = rows_of(&wb, "_rf_table_cells");
    assert_eq!(cell_text(&wb, calc, 0, 1).as_deref(), Some("94990"), "{notes:?} {formulas:?}");
}

// ---- Workbooks 0.6.0 wrote ----

const OLD_CALC: u32 = 1;
const OLD_REPORT: u32 = 2;
/// The sheet the engine keeps for itself: column A holds the anchors, column B what a formula came to.
const OLD_LINKS: u32 = 3;
const DAMAGED: [&str; 5] = ["B2", "E2", "B", "C", "D"];

/// The file as 0.6.0 left it, not opened yet (see the README beside the fixtures).
fn written_by_060(case: &str) -> TempWb {
    let state = match case {
        "A" => include_str!("../../tests/fixtures/hidden060/A.sql"),
        "B" => include_str!("../../tests/fixtures/hidden060/B.sql"),
        "B2" => include_str!("../../tests/fixtures/hidden060/B2.sql"),
        "C" => include_str!("../../tests/fixtures/hidden060/C.sql"),
        "D" => include_str!("../../tests/fixtures/hidden060/D.sql"),
        "E2" => include_str!("../../tests/fixtures/hidden060/E2.sql"),
        "G" => include_str!("../../tests/fixtures/hidden060/G.sql"),
        _ => panic!("no case {case}"),
    };
    let mut t = TempWb::new();
    let (table, sql) = match case {
        "D" => ("offers", "SELECT i AS id FROM range(1,6) t(i)"),
        _ => ("sales", "SELECT i AS id, CASE i%3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE 'east' END AS region, (i*10)::DOUBLE AS amount FROM range(1,51) t(i)"),
    };
    t.wb.create_table_from_query(table, sql).unwrap();
    t.wb.conn.execute_batch(state).unwrap();
    t
}

fn from_060(case: &str) -> TempWb {
    let mut t = written_by_060(case);
    t.reopen();
    t
}

/// Run every case on its own and say which went wrong.
fn each(cases: &[&'static str], check: fn(&'static str)) {
    let mut wrong = Vec::new();
    for case in cases {
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| check(case))) {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            wrong.push(format!("{case}: {why}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

fn change_table(wb: &mut Workbook, case: &str) -> anyhow::Result<()> {
    let (table, column) = if case == "D" { ("offers", "id") } else { ("sales", "amount") };
    let view = wb.shared.table_view(table).id;
    wb.edit(view, &[edit(0, column, "7")]).map(|_| ())
}

/// Work out what waits, as the server's task does; what cannot be worked out stays.
fn work_out(wb: &mut Workbook) {
    for _ in 0..10 {
        let Ok(Some(results)) = wb.reader().unwrap().waiting_results() else { return };
        if wb.store_results(results).is_err() {
            return;
        }
    }
}

/// What a repair needs, read from the file itself.
#[derive(Debug, PartialEq)]
struct Evidence {
    /// The formulas over Tables, as stored.
    formulas: Vec<String>,
    /// What the engine's own sheet holds for each slot whose stored formula lost a reference.
    held: Vec<(i32, String)>,
    /// The anchors of the engine's own sheet: the cells formulas over Tables read.
    anchors: Vec<(i32, String)>,
    moves: Option<String>,
}

fn evidence(wb: &Workbook) -> Evidence {
    let bytes: Vec<u8> = wb.conn.query_row("SELECT data FROM _rf_sheets", [], |r| r.get(0)).unwrap();
    let model = ironcalc::base::Model::from_bytes(&bytes, "en").unwrap();
    let text = |row: i32, column: i32| model.get_localized_cell_content(OLD_LINKS, row, column).unwrap();
    let mut q = wb.conn.prepare("SELECT slot, formula FROM _rf_table_cells ORDER BY slot").unwrap();
    let cells: Vec<(i32, String)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
    Evidence {
        held: cells.iter().filter(|(_, f)| f.contains("#REF!")).map(|(slot, _)| (*slot, text(*slot, 2))).collect(),
        formulas: cells.iter().map(|(slot, f)| format!("{slot}: {f}")).collect(),
        anchors: (1..=50).map(|row| (row, text(row, 1))).filter(|(_, t)| !t.is_empty()).collect(),
        moves: wb.conn.query_row("SELECT value FROM _rf_meta WHERE key = 'label_places'", [], |r| r.get(0)).ok(),
    }
}

/// The most important test here. Showing the sheet may work or be refused, but after it, after a change
/// of the Table, after Calculate now and after opening again, all that a repair reads is still there.
#[test]
fn what_a_repair_needs_survives_showing_editing_calculating_and_opening() {
    each(&DAMAGED, |case| {
        let mut t = written_by_060(case);
        let before = evidence(&t.wb);
        let (links, history) = (rows_of(&t.wb, "_rf_links"), rows_of(&t.wb, "_rf_history"));
        if case == "B2" {
            assert_eq!(before.held, [(1, "=12750*Calc!A1".to_string())], "the fixture");
        }
        let kept = |wb: &Workbook, after: &str| {
            assert_eq!(evidence(wb), before, "after {after}");
            let (now, past) = (rows_of(wb, "_rf_links"), rows_of(wb, "_rf_history"));
            let lost: Vec<_> = links.iter().filter(|l| !now.contains(l)).chain(history.iter().filter(|h| !past.contains(h))).collect();
            assert!(lost.is_empty(), "after {after}, lost {lost:?}");
        };
        t.reopen();
        kept(&t.wb, "opening it");
        // One that stops the program is the next test's; the file must be whole then, too.
        if catch_unwind(AssertUnwindSafe(|| t.wb.with_sheets(|s| s.unhide_sheet("Calc")).is_ok())).is_err() {
            t.reopen();
        }
        kept(&t.wb, "showing the sheet");
        change_table(&mut t.wb, case).unwrap();
        work_out(&mut t.wb);
        kept(&t.wb, "a change of the Table");
        let _ = t.wb.calculate(None);
        work_out(&mut t.wb);
        kept(&t.wb, "Calculate now");
        t.reopen();
        work_out(&mut t.wb);
        kept(&t.wb, "opening it again");
    });
}

/// Shown with an error to see where a formula lost a cell, or refused in plain words.
#[test]
fn showing_a_damaged_sheet_never_stops_the_program() {
    each(&DAMAGED, |case| {
        let mut t = from_060(case);
        let out = catch_unwind(AssertUnwindSafe(|| t.wb.with_sheets(|s| s.unhide_sheet("Calc")).map(|_| ())));
        match out.unwrap_or_else(|_| panic!("the program stopped")) {
            Err(e) => {
                let why = format!("{e:#}");
                assert!(why.contains("Calc") && !why.contains("internal error"), "not plain: {why}");
                assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"], "refused, so still hidden");
            }
            Ok(()) => {
                let lost = rows_of(&t.wb, "_rf_table_cells").iter().any(|c| c.contains("#REF!"));
                let block = t.wb.sheets().fetch(OLD_CALC, 0, 20, 10).unwrap();
                let texts: Vec<String> = block.rows.iter().flatten().flatten().map(|c| c.0.clone()).collect();
                assert!(!lost || texts.iter().any(|t| t.starts_with('#')), "a formula lost a cell, and nothing shows it: {texts:?}");
            }
        }
    });
}

/// Undoing the showing would hide the sheet again, and its total would stop following the Table. It is
/// refused like hiding, and changes nothing. A sheet that could not be shown has nothing to undo.
#[test]
fn undoing_the_showing_of_a_sheet_over_a_table_is_refused() {
    each(&["A", "B2", "C"], |case| {
        let mut t = from_060(case);
        let shown = catch_unwind(AssertUnwindSafe(|| t.wb.with_sheets(|s| s.unhide_sheet("Calc")).is_ok()));
        if !matches!(shown, Ok(true)) {
            assert_ne!(case, "A", "nothing is wrong with this one, so it is shown");
            return;
        }
        let before = stored(&t.wb);
        let Err(e) = t.wb.undo_sheet_step(false) else { panic!("hidden again: {:?}", t.wb.sheets().hidden_sheets()) };
        let why = format!("{e:#}");
        assert!(why.contains("next version") && !why.contains("internal error"), "not plain: {why}");
        assert!(t.wb.sheets().hidden_sheets().is_empty(), "refused, so still shown");
        assert!(stored(&t.wb) == before, "the refused request changed what is stored");
    });
}

#[test]
fn a_damaged_workbook_opens_and_is_edited() {
    each(&DAMAGED, |case| {
        let mut t = from_060(case);
        t.wb.set_sheet_cells(OLD_REPORT, &[sheet_input(15, 0, "4"), sheet_input(16, 0, "=A16*2")]).unwrap();
        change_table(&mut t.wb, case).unwrap();
        t.reopen();
        assert_eq!(cell_text(&t.wb, OLD_REPORT, 16, 0).as_deref(), Some("8"));
        assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
    });
}

/// The sheet was hidden before the update and holds nothing a Table answers.
#[test]
fn a_healthy_workbook_with_a_hidden_sheet_is_left_alone() {
    let mut t = book(&[(0, 0, "5"), (0, 1, "=A1*2")], &[(0, 0, "=Calc!B1"), (1, 0, "=SUM(sales[amount])")]);
    hide(&mut t.wb, CALC).unwrap();
    t.reopen();
    let before = stored(&t.wb);
    t.reopen();
    assert!(stored(&t.wb) == before, "opening it changed what is stored");
    assert!(t.wb.sheets().fetch(REPORT, 0, 5, 5).unwrap().stale.is_empty(), "nothing waits");
    let mut old = from_060("G");
    work_out(&mut old.wb);
    assert_eq!(cell_text(&old.wb, OLD_REPORT, 6, 5).as_deref(), Some("13250"));
}

/// Another formula that reads the address says nothing of the cell that the hidden formula read: in C the
/// text says `Report!B1`, and that cell is `B2` by now.
#[test]
fn a_formula_elsewhere_that_reads_the_same_address_does_not_let_a_damaged_sheet_be_shown() {
    let mut t = from_060("C");
    t.wb.set_sheet_cells(OLD_REPORT, &[sheet_input(12, 0, "=COUNTIFS(sales[region],B1)")]).unwrap();
    work_out(&mut t.wb);
    assert!(rows_of(&t.wb, "_rf_links").iter().any(|l| l.contains("Report")), "the new formula follows B1");
    let (before, kept) = (stored(&t.wb), evidence(&t.wb));
    let shown = t.wb.with_sheets(|s| s.unhide_sheet("Calc")).map_err(|e| format!("{e:#}"));
    assert!(shown.is_err(), "shown, and the formulas are now {:?}", rows_of(&t.wb, "_rf_table_cells"));
    let why = shown.unwrap_err();
    assert!(why.contains("Calc") && why.contains("may have damaged") && why.contains("next version"), "{why}");
    assert_eq!(evidence(&t.wb), kept);
    assert!(stored(&t.wb) == before, "the refused request changed what is stored");
    t.reopen();
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
    assert_eq!(evidence(&t.wb), kept);
}

/// A lost reference counts whatever the names in the formula are: `#` in the name of a column is written
/// `'#`, and `"` stands there as it is.
#[test]
fn a_lost_reference_is_found_beside_any_column_name() {
    each(&["B2 Amount #1", "B2 Size 5\"", "B Amount #1", "B Size 5\""], |case| {
        let (file, name) = case.split_once(' ').unwrap();
        let mut t = from_060(file);
        t.wb.rename_column("sales", if file == "B" { "region" } else { "amount" }, name).unwrap();
        let (before, kept) = (stored(&t.wb), evidence(&t.wb));
        let formula = &kept.formulas[0];
        assert!(formula.contains(&format!("sales[{}]", name.replace('#', "'#"))) && formula.contains("#REF!"), "{formula}");
        let shown = t.wb.with_sheets(|s| s.unhide_sheet("Calc")).map_err(|e| format!("{e:#}"));
        assert!(shown.is_err(), "shown, and the formulas are now {:?}", rows_of(&t.wb, "_rf_table_cells"));
        let why = shown.unwrap_err();
        assert!(why.contains("\"Calc\" cannot be shown in this version") && why.contains("may have damaged"), "{why}");
        assert_eq!(evidence(&t.wb), kept);
        assert!(stored(&t.wb) == before, "the refused request changed what is stored");
    });
}

/// 0.6.0 hid the sheet and kept the undo step. Undoing it would show the damaged sheet.
#[test]
fn undoing_the_hiding_of_a_damaged_sheet_is_refused_as_an_undo() {
    let mut t = written_by_060("C");
    // The hiding is the newest step then.
    t.wb.conn.execute("DELETE FROM _rf_steps WHERE step > 7", []).unwrap();
    t.reopen();
    let (before, kept) = (stored(&t.wb), evidence(&t.wb));
    let why = format!("{:#}", t.wb.acting_as("local", |wb| wb.undo_sheet_step(false)).unwrap_err());
    for part in ["this step cannot be undone in this version because it would show the sheet \"Calc\"", "may have damaged", "The steps before it cannot be undone either"] {
        assert!(why.contains(part), "{part:?} is not in: {why}");
    }
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
    assert_eq!(evidence(&t.wb), kept);
    assert!(stored(&t.wb) == before, "the refused request changed what is stored");
}
