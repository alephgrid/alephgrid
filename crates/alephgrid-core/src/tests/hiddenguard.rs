//! 0.7.0 refused to hide sheets that formulas over Tables need, and to show those that 0.6.0 damaged. Now
//! both are allowed (#393): hiding damages no formula and every number stays right, showing never stops the
//! program, and what a repair needs stays in the file until the repair is made.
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

/// The texts of the formulas over Tables.
fn formulas_of(wb: &Workbook) -> Vec<String> {
    rows_of(wb, "(SELECT slot, formula FROM _rf_table_cells)")
}

/// What a cell shows, and whether it is marked as waiting.
fn seen(wb: &Workbook, sheet: u32, row: u32, column: u32) -> (String, bool) {
    let waits = wb.sheets().fetch(sheet, 0, 20, 10).unwrap().stale.contains(&(row, column));
    (cell_text(wb, sheet, row, column).unwrap_or_default(), waits)
}

/// `Calc` is hidden, and `Report!A1`, which needs it, is right all the same: `right` says what it shows when
/// the amounts add up to a number. That holds after a change of the Table, after opening the file, after
/// undoing the hiding and doing it again, and once the sheet is shown. No formula is rewritten.
#[track_caller]
fn hidden_and_right(mut t: TempWb, right: fn(u32) -> u32) {
    let formulas = formulas_of(&t.wb);
    let all_of_calc = |wb: &Workbook| -> Vec<Vec<Option<String>>> { wb.sheets().fetch(CALC, 0, 30, 10).unwrap().rows.iter().map(|r| r.iter().map(|c| c.as_ref().map(|c| c.0.clone())).collect()).collect() };
    let (cells, links) = (all_of_calc(&t.wb), rows_of(&t.wb, "_rf_links"));
    let check = |wb: &Workbook, total: u32, hidden: bool, when: &str| {
        // A pivot table writes `46,995`.
        let (text, waits) = seen(wb, REPORT, 0, 0);
        assert_eq!((text.replace(',', ""), waits), (right(total).to_string(), false), "{when}");
        assert_eq!(wb.sheets().hidden_sheets(), if hidden { vec!["Calc"] } else { vec![] }, "{when}");
        assert_eq!(formulas_of(wb), formulas, "{when}");
    };
    check(&t.wb, 46995, false, "before");
    hide(&mut t.wb, CALC).unwrap_or_else(|e| panic!("hiding was refused: {e:#}"));
    check(&t.wb, 46995, true, "hidden");
    assert_eq!(rows_of(&t.wb, "_rf_links"), links, "the cells that formulas read are followed as before");
    t.wb.undo_sheet_step(false).unwrap();
    check(&t.wb, 46995, false, "the hiding undone");
    t.wb.undo_sheet_step(true).unwrap();
    check(&t.wb, 46995, true, "and done again");
    let view = t.wb.shared.table_view("sales").id;
    t.wb.edit(view, &[edit(0, "amount", "500")]).unwrap();
    let (text, waits) = seen(&t.wb, REPORT, 0, 0);
    assert!(waits || text.replace(',', "") == right(47495).to_string(), "right after the change it shows {text} without a mark");
    work_out(&mut t.wb);
    check(&t.wb, 47495, true, "after a change of the Table");
    t.reopen();
    work_out(&mut t.wb);
    check(&t.wb, 47495, true, "opened again");
    first_amount(&mut t.wb, "600");
    check(&t.wb, 47595, true, "changed once more");
    t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
    work_out(&mut t.wb);
    check(&t.wb, 47595, false, "shown");
    // With the first amount as it was, all of the sheet is as before it was hidden.
    first_amount(&mut t.wb, "0");
    assert_eq!(all_of_calc(&t.wb), cells);
}

#[test]
fn a_sheet_with_a_formula_over_a_table_by_name_is_hidden_and_followed() {
    hidden_and_right(book(&[(0, 0, "2"), (0, 1, "=SUM(sales[amount])*A1")], &[(0, 0, "=Calc!B1")]), |total| total * 2);
}

#[test]
fn a_sheet_with_a_formula_over_a_table_by_address_is_hidden_and_followed() {
    hidden_and_right(book(&[(0, 0, "2"), (0, 1, "=SUM(sales!B2:B1001)*A1")], &[(0, 0, "=Calc!B1")]), |total| total * 2);
}

/// The formula stands on `Report`, and reads a cell of `Calc` that holds only a number.
#[test]
fn a_sheet_that_a_formula_over_a_table_reads_is_hidden_and_followed() {
    hidden_and_right(book(&[(0, 0, "2")], &[(0, 0, "=SUM(sales[amount])*Calc!A1")]), |total| total * 2);
}

#[test]
fn a_sheet_with_a_pivot_of_a_table_is_hidden_and_followed() {
    // The last row of the pivot holds the total: a header and 20 regions come before it.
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
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=Calc!E22*1")]).unwrap();
    hidden_and_right(t, |total| total);
}

/// The data table's own formula is an ordinary one; the total it reads is on `Report`.
#[test]
fn a_sheet_with_a_data_table_over_a_total_of_a_table_is_hidden_and_followed() {
    let mut t = book(&[(0, 3, "2"), (1, 4, "=D1+Report!B1"), (2, 3, "10")], &[(0, 1, "=SUM(sales[amount])"), (0, 0, "=Calc!E3")]);
    let area = CellArea { row: 1, column: 3, rows: 2, columns: 2 };
    t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 3 }))).unwrap();
    // The 10 beside the result takes the place of the 2.
    hidden_and_right(t, |total| total + 10);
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

/// The file is taken in, and its total follows the Table although the sheet is hidden. So no note says that
/// it does not.
#[test]
fn a_file_with_a_hidden_sheet_over_a_table_comes_in_and_follows_the_table() {
    let (mut wb, notes) = brought_in(true);
    assert_eq!(wb.sheets().hidden_sheets(), ["Calc"]);
    let report = at(&wb, "Report").unwrap();
    first_amount(&mut wb, "500");
    assert_eq!(cell_text(&wb, report, 0, 0).as_deref(), Some("94990"), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("Calc") && n.contains("hidden")), "{notes:?}");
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

/// The cell of `Report` that needs the hidden sheet, what is right there, and what is right once the Table
/// was changed as `change_table` does. B and C lost a cell for good, and D is a circle: an error says so.
fn right_in(case: &str) -> ((u32, u32), &'static str, &'static str) {
    match case {
        "A" => ((6, 5), "13250", "12747"),
        "B2" => ((1, 1), "25500", "25494"),
        "E2" => ((0, 0), "26500", "25494"),
        "B" => ((1, 1), "#REF!", "#REF!"),
        "C" => ((3, 1), "#REF!", "#REF!"),
        "D" => ((0, 1), "#CIRC!", "#CIRC!"),
        _ => panic!("no case {case}"),
    }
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

/// The most important test here. As long as the check at opening fails, all that a repair reads is still
/// there after showing the sheet, a change of the Table, Calculate now and opening again, and no number
/// that can be wrong is without a mark. The first opening that can make the repair then makes it.
#[test]
fn what_a_repair_needs_survives_showing_editing_calculating_and_opening() {
    each(&DAMAGED, |case| {
        crate::faults::reset();
        let mut t = written_by_060(case);
        let before = evidence(&t.wb);
        let (links, history) = (rows_of(&t.wb, "_rf_links"), rows_of(&t.wb, "_rf_history"));
        if case == "B2" {
            assert_eq!(before.held, [(1, "=12750*Calc!A1".to_string())], "the fixture");
        }
        let ((row, column), opened, changed) = right_in(case);
        let kept = |wb: &Workbook, right: &str, after: &str| {
            assert_eq!(evidence(wb), before, "after {after}");
            let (now, past) = (rows_of(wb, "_rf_links"), rows_of(wb, "_rf_history"));
            let lost: Vec<_> = links.iter().filter(|l| !now.contains(l)).chain(history.iter().filter(|h| !past.contains(h))).collect();
            assert!(lost.is_empty(), "after {after}, lost {lost:?}");
            let (text, waits) = seen(wb, OLD_REPORT, row, column);
            assert!(waits || text == right || text.starts_with('#'), "after {after} it shows {text} without a mark");
        };
        crate::faults::fail_times("mend", 1000);
        t.reopen();
        kept(&t.wb, opened, "opening it");
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        kept(&t.wb, opened, "showing the sheet");
        change_table(&mut t.wb, case).unwrap();
        work_out(&mut t.wb);
        kept(&t.wb, changed, "a change of the Table");
        let _ = t.wb.calculate(None);
        work_out(&mut t.wb);
        kept(&t.wb, changed, "Calculate now");
        t.reopen();
        work_out(&mut t.wb);
        kept(&t.wb, changed, "opening it again");
        crate::faults::reset();
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (changed.into(), false), "repaired");
    });
}

/// The same steps when nothing fails: the repair is made at opening, and the number is right after each.
#[test]
fn a_repaired_sheet_stays_right_after_showing_editing_calculating_and_opening() {
    each(&DAMAGED, |case| {
        let mut t = written_by_060(case);
        let history = rows_of(&t.wb, "_rf_history");
        let ((row, column), opened, changed) = right_in(case);
        let check = |wb: &mut Workbook, right: &str, after: &str| {
            let (text, waits) = seen(wb, OLD_REPORT, row, column);
            assert!(waits || text == right, "after {after} it shows {text} without a mark");
            work_out(wb);
            assert_eq!(seen(wb, OLD_REPORT, row, column), (right.into(), false), "after {after}");
            let past = rows_of(wb, "_rf_history");
            assert!(history.iter().all(|h| past.contains(h)), "after {after} the history is not whole");
        };
        t.reopen();
        check(&mut t.wb, opened, "opening it");
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        check(&mut t.wb, opened, "showing the sheet");
        change_table(&mut t.wb, case).unwrap();
        check(&mut t.wb, changed, "a change of the Table");
        t.wb.calculate(None).unwrap();
        check(&mut t.wb, changed, "Calculate now");
        t.reopen();
        check(&mut t.wb, changed, "opening it again");
    });
}

/// Shown, with an error to see where a formula lost a cell.
#[test]
fn showing_a_damaged_sheet_never_stops_the_program() {
    each(&DAMAGED, |case| {
        let mut t = from_060(case);
        let out = catch_unwind(AssertUnwindSafe(|| t.wb.with_sheets(|s| s.unhide_sheet("Calc")).map(|_| ())));
        out.unwrap_or_else(|_| panic!("the program stopped")).unwrap_or_else(|e| panic!("refused: {e:#}"));
        assert!(t.wb.sheets().hidden_sheets().is_empty());
        work_out(&mut t.wb);
        let lost = rows_of(&t.wb, "_rf_table_cells").iter().any(|c| c.contains("#REF!"));
        assert_eq!(lost, ["B", "C"].contains(&case), "only what the file does not say is lost");
        let block = t.wb.sheets().fetch(OLD_CALC, 0, 20, 10).unwrap();
        let texts: Vec<String> = block.rows.iter().flatten().flatten().map(|c| c.0.clone()).collect();
        assert!(!lost || texts.iter().any(|t| t.starts_with('#')), "a formula lost a cell, and nothing shows it: {texts:?}");
        let ((row, column), right, _) = right_in(case);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right.into(), false));
    });
}

/// Undoing the showing hides the sheet again. Its total goes on following the Table.
#[test]
fn undoing_the_showing_of_a_sheet_over_a_table_hides_it_and_its_total_follows() {
    each(&["A", "B2", "C", "B", "E2", "D"], |case| {
        let mut t = from_060(case);
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        let formulas = formulas_of(&t.wb);
        t.wb.undo_sheet_step(false).unwrap_or_else(|e| panic!("refused: {e:#}"));
        assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
        assert_eq!(formulas_of(&t.wb), formulas);
        let ((row, column), opened, changed) = right_in(case);
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (opened.into(), false), "hidden again");
        change_table(&mut t.wb, case).unwrap();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (changed.into(), false), "after a change of the Table");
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
/// text says `Report!B1`, and that cell is `B2` by now. The hidden formula shows an error, also once its
/// sheet is shown, and the new one has its own number.
#[test]
fn a_formula_elsewhere_that_reads_the_same_address_does_not_vouch_for_a_damaged_one() {
    crate::faults::reset();
    for fails in [false, true] {
        let mut t = written_by_060("C");
        if fails {
            // The formula is typed before the check could be made.
            crate::faults::fail_times("mend", 1000);
        }
        t.reopen();
        t.wb.set_sheet_cells(OLD_REPORT, &[sheet_input(12, 0, "=COUNTIFS(sales[region],B1)")]).unwrap();
        work_out(&mut t.wb);
        assert!(rows_of(&t.wb, "_rf_links").iter().any(|l| l.contains("Report")), "the new formula follows B1");
        crate::faults::reset();
        t.reopen();
        work_out(&mut t.wb);
        // B1 is a blank cell, and no region is blank.
        let both = |wb: &Workbook| [seen(wb, OLD_REPORT, 3, 1), seen(wb, OLD_REPORT, 12, 0)];
        let right = [("#REF!".to_string(), false), ("0".to_string(), false)];
        assert_eq!(both(&t.wb), right, "hidden, the check failed first {fails}");
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        work_out(&mut t.wb);
        assert_eq!(both(&t.wb), right, "shown, the check failed first {fails}");
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(both(&t.wb), right, "opened again, the check failed first {fails}");
    }
}

/// A lost reference counts whatever the names in the formula are: `#` in the name of a column is written
/// `'#`, and `"` stands there as it is. The column gets its name while the sheet is still damaged.
#[test]
fn a_lost_reference_is_found_beside_any_column_name() {
    each(&["B2 Amount #1", "B2 Size 5\"", "B Amount #1", "B Size 5\""], |case| {
        crate::faults::reset();
        let (file, name) = case.split_once(' ').unwrap();
        let mut t = written_by_060(file);
        crate::faults::fail_times("mend", 1000);
        t.reopen();
        t.wb.rename_column("sales", if file == "B" { "region" } else { "amount" }, name).unwrap();
        let column = format!("sales[{}]", name.replace('#', "'#"));
        let formula = &evidence(&t.wb).formulas[0];
        assert!(formula.contains(&column) && formula.contains("#REF!"), "{formula}");
        crate::faults::reset();
        t.reopen();
        work_out(&mut t.wb);
        let formula = &evidence(&t.wb).formulas[0];
        assert!(formula.contains(&column) && formula.contains("#REF!") == (file == "B"), "{formula}");
        t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
        work_out(&mut t.wb);
        let ((row, column), right, _) = right_in(file);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right.into(), false));
    });
}

/// 0.6.0 hid the sheet and kept the undo step. Undoing it shows the sheet, and what was lost is an error.
#[test]
fn undoing_the_hiding_of_a_damaged_sheet_shows_it_with_its_error() {
    let mut t = written_by_060("C");
    // The hiding is the newest step then.
    t.wb.conn.execute("DELETE FROM _rf_steps WHERE step > 7", []).unwrap();
    t.reopen();
    t.wb.acting_as("local", |wb| wb.undo_sheet_step(false)).unwrap();
    assert!(t.wb.sheets().hidden_sheets().is_empty());
    let (text, waits) = seen(&t.wb, OLD_REPORT, 3, 1);
    assert!(waits || text == "#REF!", "it shows {text} without a mark");
    work_out(&mut t.wb);
    assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("#REF!".into(), false));
}

// ---- What the refusals of 0.7.0 looked at ----

/// `sales` is a Table with ten records that add up to 55; `Calc!A1` holds 2, and `Calc!B1` twice that.
fn ten() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales", "SELECT i AS amount FROM range(1, 11) t(i)").unwrap();
    t.wb.with_sheets(|s| s.create("Report").and_then(|_| s.create("Calc"))).unwrap();
    t.wb.set_sheet_cells(CALC, &[sheet_input(0, 0, "2"), sheet_input(0, 1, "=A1*2")]).unwrap();
    t
}

#[test]
fn a_sheet_that_a_column_of_a_table_reads_is_hidden_and_followed() {
    let mut t = ten();
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 2, "2")]).unwrap();
    t.wb.set_sheet_cells(CALC, &[sheet_input(0, 0, "=Report!C1")]).unwrap();
    t.wb.add_formula_column_as("sales", "twice", "=[@amount]*Calc!A1", crate::FormulaLanguage::Sheet).unwrap();
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=SUM(sales[twice])")]).unwrap();
    hide(&mut t.wb, CALC).unwrap();
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("110".into(), false));
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 2, "3")]).unwrap();
    work_out(&mut t.wb);
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("165".into(), false), "through the hidden cell");
    hide(&mut t.wb, REPORT).unwrap();
}

#[test]
fn a_sheet_with_a_range_that_a_formula_over_a_table_reads_is_hidden_and_followed() {
    let mut t = ten();
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=SUM(sales[amount])+SUM(Calc!A1:B1)")]).unwrap();
    hide(&mut t.wb, CALC).unwrap();
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("61".into(), false));
    first_amount(&mut t.wb, "7");
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("67".into(), false));
}

#[test]
fn a_sheet_with_a_data_table_of_its_own_cells_is_hidden() {
    let mut t = ten();
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 0, "=SUM(sales[amount])")]).unwrap();
    t.wb.set_sheet_cells(CALC, &[sheet_input(2, 1, "=A1*3"), sheet_input(3, 0, "10")]).unwrap();
    let area = CellArea { row: 2, column: 0, rows: 2, columns: 2 };
    t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
    hide(&mut t.wb, CALC).unwrap();
    t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
    assert_eq!(cell_text(&t.wb, CALC, 3, 1).as_deref(), Some("30"));
}

/// The same data table, read from a sheet that is shown: it goes on being worked out while it is hidden.
#[test]
fn a_data_table_of_a_hidden_sheet_follows_the_cells_it_reads() {
    let mut t = ten();
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 2, "1"), sheet_input(0, 0, "=Calc!B4")]).unwrap();
    t.wb.set_sheet_cells(CALC, &[sheet_input(2, 1, "=A1*3+Report!C1"), sheet_input(3, 0, "10")]).unwrap();
    let area = CellArea { row: 2, column: 0, rows: 2, columns: 2 };
    t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
    hide(&mut t.wb, CALC).unwrap();
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("31".into(), false));
    t.wb.set_sheet_cells(REPORT, &[sheet_input(0, 2, "2")]).unwrap();
    work_out(&mut t.wb);
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("32".into(), false));
}

/// Somebody else typed the formula, so the redo is still there. It hides the sheet, and the formula follows.
#[test]
fn a_redo_that_hides_a_sheet_a_formula_needs_is_allowed() {
    let mut t = ten();
    let set = |wb: &mut Workbook, sheet, cell| wb.set_sheet_cells(sheet, &[cell]).unwrap();
    t.wb.acting_as("ann", |wb| wb.with_sheets(|s| s.hide_sheet(CALC))).unwrap();
    t.wb.acting_as("ann", |wb| wb.undo_sheet_step(false)).unwrap();
    t.wb.acting_as("bob", |wb| { set(wb, REPORT, sheet_input(0, 0, "=SUM(sales[amount])*Calc!A1")); Ok(()) }).unwrap();
    t.wb.acting_as("ann", |wb| wb.undo_sheet_step(true)).unwrap();
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Calc"]);
    first_amount(&mut t.wb, "7");
    assert_eq!(seen(&t.wb, REPORT, 0, 0), ("122".into(), false));
}
