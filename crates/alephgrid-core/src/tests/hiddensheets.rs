//! Hiding a sheet changes what is shown, not what is calculated (#393). Most tests take the same
//! steps with the sheet left visible and with it hidden, and want the same numbers.
use super::*;
use crate::analysis::Aggregate;
use crate::table_formula::CellValue;
use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};

/// `sales` has 1,000 records; the amounts add up to 46995 and the first is 0. `Report` is an ordinary
/// sheet, and so is `Calc`, whose A1 is the total of the amounts.
struct Book {
    t: TempWb,
    report: u32,
    calc: u32,
}

impl Book {
    fn new() -> Book {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("sales", "SELECT 'r' || (i % 20) AS region, (i % 97)::DOUBLE AS amount FROM range(1000) t(i)").unwrap();
        let (report, calc) = t.wb.with_sheets(|s| Ok((s.create("Report")?.index, s.create("Calc")?.index))).unwrap();
        let mut b = Book { t, report, calc };
        b.set(calc, &[(0, 0, "=SUM(sales[amount])")]);
        b
    }

    fn set(&mut self, sheet: u32, cells: &[(u32, u32, &str)]) {
        self.t.wb.set_sheet_cells(sheet, &cells.iter().map(|(r, c, v)| sheet_input(*r, *c, v)).collect::<Vec<_>>()).unwrap();
    }

    fn hide(&mut self, sheet: u32) {
        self.t.wb.with_sheets(|s| s.hide_sheet(sheet)).unwrap();
    }

    fn first_amount(&mut self, value: &str) {
        let view = self.t.wb.shared.table_view("sales").id;
        self.t.wb.edit(view, &[edit(0, "amount", value)]).unwrap();
    }

    /// What column A of `Report` shows, from the top.
    fn shown<const N: usize>(&self) -> [String; N] {
        std::array::from_fn(|r| cell_text(&self.t.wb, self.report, r as u32, 0).unwrap_or_default())
    }

    /// The cells of `Report` that are marked as waiting.
    fn waits(&self) -> Vec<(u32, u32)> {
        self.t.wb.sheets().fetch(self.report, 0, 20, 5).unwrap().stale
    }

    /// Work out what waits, as the server's task does.
    fn settle(&mut self) {
        for _ in 0..10 {
            let Some(results) = self.t.wb.reader().unwrap().waiting_results().unwrap() else { return };
            self.t.wb.store_results(results).unwrap();
        }
        panic!("something still waits");
    }

    /// Give the sheet at `index` another state in the file, and open it.
    fn open_with_state(&mut self, index: u32, state: ironcalc::base::types::SheetState) {
        let bytes: Vec<u8> = self.t.wb.conn.query_row("SELECT data FROM _rf_sheets", [], |r| r.get(0)).unwrap();
        let mut model = ironcalc::base::Model::from_bytes(&bytes, "en").unwrap();
        model.set_sheet_state(index, state).unwrap();
        self.t.wb.conn.execute("UPDATE _rf_sheets SET data = ?", duckdb::params![model.to_bytes()]).unwrap();
        self.t.reopen();
    }
}

/// Whatever state the file gives a sheet that is not shown, and although nobody hid it here.
#[test]
fn a_file_opened_with_the_sheet_hidden_follows_its_table() {
    use ironcalc::base::types::SheetState::*;
    for state in [Visible, Hidden, VeryHidden] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(report, &[(0, 0, "=Calc!A1")]);
        b.open_with_state(calc, state.clone());
        assert_eq!(b.shown(), ["46995"], "{state:?}, opened");
        b.first_amount("500");
        assert_eq!(b.shown(), ["47495"], "{state:?}, changed");
    }
}

/// The total goes on through another hidden sheet, a defined name, a column of a Table, a
/// formula entered after the sheet was hidden, and a chart.
#[test]
fn whatever_reads_a_total_on_a_hidden_sheet_follows() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        let more = b.t.wb.with_sheets(|s| s.create("More")).unwrap().index;
        b.set(more, &[(0, 0, "=Calc!A1*2")]);
        b.t.wb.with_sheets(|s| s.define_name("total", None, "=Calc!$A$1")).unwrap();
        b.set(report, &[(0, 0, "=More!A1"), (1, 0, "=total+1")]);
        b.t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
        b.t.wb.add_formula_column_as("offers", "all", "=[@id]+Calc!$A$1", FormulaLanguage::Sheet).unwrap();
        if hide {
            b.hide(calc);
            b.hide(more);
        }
        b.set(report, &[(2, 0, "=Calc!A1+2"), (3, 0, "=SUM(offers[all])")]);
        let added = b.t.wb.add_formula_column_as("offers", "later", "=[@id]*0+Calc!$A$1", FormulaLanguage::Sheet);
        assert!(added.is_ok(), "hidden {hide}: {added:?}");
        for (value, total) in [("0", 46995), ("500", 47495), ("7", 47002)] {
            b.first_amount(value);
            let want = [total * 2, total + 1, total + 2, 6 + 3 * total].map(|n| n.to_string());
            assert_eq!(b.shown(), want, "hidden {hide}, the first amount is {value}");
            let view = b.t.wb.open_view(spec("offers")).unwrap().view_id;
            let rows: Vec<Vec<f64>> = all_rows(&b.t.wb, view).iter().map(|r| r.iter().map(|v| v.as_f64().unwrap()).collect()).collect();
            let total = total as f64;
            assert_eq!(rows, [1.0, 2.0, 3.0].map(|id| vec![id, id + total, total]), "hidden {hide}, the first amount is {value}");
            let id = b.t.wb.sheets().sheet_id(calc).unwrap();
            let chart = b.t.wb.reader().unwrap().chart_cells(id, &CellArea { row: 0, column: 0, rows: 1, columns: 1 }).unwrap();
            assert_eq!(chart.numbers, [[Some(total)]], "hidden {hide}, the first amount is {value}");
        }
        let formula = b.t.wb.columns("offers").unwrap().into_iter().find(|c| c.name == "all").and_then(|c| c.formula);
        assert_eq!(formula.as_deref(), Some("=[@id]+Calc!$A$1"), "hidden {hide}");
    }
}

/// A formula over a Table takes its criterion, and ordinary cells it adds, from a hidden sheet.
#[test]
fn a_formula_over_a_table_reads_cells_of_a_hidden_sheet() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(calc, &[(0, 1, "r0"), (1, 1, "3"), (2, 1, "4")]);
        b.set(report, &[(0, 0, "=COUNTIFS(sales[region],Calc!B1)"), (1, 0, "=SUM(sales[amount],Calc!B2:B3)")]);
        if hide {
            b.hide(calc);
        }
        assert_eq!(b.shown(), ["50", "47002"], "hidden {hide}");
        b.first_amount("500");
        assert_eq!(b.shown(), ["50", "47502"], "hidden {hide}");
        b.t.reopen();
        b.first_amount("600");
        assert_eq!(b.shown(), ["50", "47602"], "hidden {hide}, opened again");
    }
}

/// The Table itself stands on a hidden sheet, and formulas read it by address and through a name.
#[test]
fn a_table_on_a_hidden_sheet_is_read_by_address() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, home) = (b.report, b.t.wb.sheet_table("sales").unwrap().unwrap().sheet);
        b.t.wb.with_sheets(|s| s.define_name("amounts", None, "=sales!$B$2:$B$1001")).unwrap();
        b.set(report, &[(0, 0, "=SUM(sales!B2:B1001)"), (1, 0, "=SUM(amounts)")]);
        if hide {
            b.hide(home);
        }
        assert_eq!(b.shown(), ["46995", "46995"], "hidden {hide}");
        b.first_amount("500");
        assert_eq!(b.shown(), ["47495", "47495"], "hidden {hide}");
        b.set(report, &[(2, 0, "=sales!B2")]);
        assert_eq!(b.shown(), ["47495", "47495", "500"], "hidden {hide}, entered afterwards");
        b.t.reopen();
        b.first_amount("600");
        assert_eq!(b.shown(), ["47595", "47595", "600"], "hidden {hide}, opened again");
    }
}

/// Cells that a formula on a hidden sheet adds up become a Table.
#[test]
fn a_formula_on_a_hidden_sheet_follows_cells_that_become_a_table() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        let plain = b.t.wb.with_sheets(|s| s.create("Plain")).unwrap().index;
        b.set(plain, &[(0, 0, "n"), (1, 0, "1"), (2, 0, "2")]);
        b.set(calc, &[(1, 0, "=SUM(Plain!A2:A3)")]);
        b.set(report, &[(0, 0, "=Calc!A2")]);
        if hide {
            b.hide(calc);
        }
        assert!(b.t.wb.range_to_table(plain, CellArea { row: 0, column: 0, rows: 3, columns: 1 }, "things", true).unwrap().in_place);
        assert_eq!(b.shown(), ["3"], "hidden {hide}");
        let view = b.t.wb.shared.table_view("things").id;
        b.t.wb.edit(view, &[edit(0, "n", "10")]).unwrap();
        assert_eq!(b.shown(), ["12"], "hidden {hide}");
    }
}

/// Results that are put off are marked on the way through a hidden sheet, from a total there
/// and from a visible one.
#[test]
fn the_waiting_mark_passes_through_a_hidden_sheet() {
    let mut b = Book::new();
    let (report, calc) = (b.report, b.calc);
    b.set(calc, &[(1, 0, "=Report!A3*2"), (2, 0, "=MAX(sales[amount])")]);
    b.set(report, &[(6, 0, "=Calc!A3"), (0, 0, "=Calc!A1"), (1, 0, "=Calc!A2"), (2, 0, "=MAX(sales[amount])"), (3, 0, "7"), (4, 0, "=A4+1")]);
    b.hide(calc);
    b.t.wb.put_off_results(Some(0));
    b.set(report, &[(5, 0, "=Calc!A1+Calc!A2")]);
    b.first_amount("500");
    // The sum moves with the edit; the largest amount is read again.
    assert_eq!(b.waits(), [(1, 0), (2, 0), (5, 0), (6, 0)]);
    b.settle();
    assert_eq!(b.shown(), ["47495", "1000", "500", "7", "8", "48495", "500"]);
    assert_eq!(b.waits(), []);
}

/// Hiding the sheet and the changes made while it is hidden are undone and done again.
#[test]
fn undo_takes_a_total_on_a_hidden_sheet_along() {
    let mut b = Book::new();
    let (report, calc) = (b.report, b.calc);
    b.set(report, &[(0, 0, "=Calc!A1")]);
    b.hide(calc);
    b.first_amount("500");
    b.t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(b.shown(), ["46995"], "the edit is undone");
    b.t.wb.undo_step(None, false).unwrap().unwrap();
    assert!(b.t.wb.sheets().hidden_sheets().is_empty(), "the sheet is shown again");
    assert_eq!(b.shown(), ["46995"]);
    b.t.wb.undo_step(None, true).unwrap().unwrap();
    b.t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(b.t.wb.sheets().hidden_sheets(), ["Calc"]);
    assert_eq!(b.shown(), ["47495"], "both are done again");
}

/// A circle through a hidden sheet is refused as one through visible sheets is, and what a formula
/// there reads cannot be deleted.
#[test]
fn formulas_on_a_hidden_sheet_count_for_circles_and_for_deleting() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
        b.t.wb.add_formula_column_as("offers", "price", "=[@id]*2", FormulaLanguage::Sheet).unwrap();
        b.set(calc, &[(1, 0, "=SUM(offers[price])")]);
        b.set(report, &[(0, 0, "=Calc!A2")]);
        if hide {
            b.hide(calc);
        }
        let e = b.t.wb.update_formula("offers", "price", "=[@id]+Calc!$A$2").unwrap_err().to_string();
        assert!(e.contains("circular reference"), "hidden {hide}: {e}");
        let e = b.t.wb.drop_column("sales", "amount").unwrap_err().to_string();
        assert!(e.contains("Calc!A1"), "hidden {hide}: {e}");
        assert_eq!(b.shown(), ["12"], "hidden {hide}");
    }
}

/// The state 0.6.0 left: the total on the hidden sheet has no stored result, and the sheets hold an
/// earlier number that nothing marks. `noted`: this version, or one like it, wrote the file last.
fn left_wrong(noted: bool) -> Book {
    let mut b = Book::new();
    let (report, calc) = (b.report, b.calc);
    b.set(report, &[(0, 0, "=Calc!A1"), (1, 0, "=COUNT(sales[amount])")]);
    b.hide(calc);
    b.first_amount("500");
    let slot = { let s = b.t.wb.sheets(); let content = s.model().unwrap().get_cell_content(calc, 1, 1).unwrap(); crate::sheets::slot_of(&content).unwrap() };
    b.t.wb.sheets().set_slot_values(&[(slot, CellValue::Number(46995.0))], &[]).unwrap();
    b.t.wb.save_sheets().unwrap();
    crate::storage::clear_table_cell_value(&b.t.wb.conn, slot).unwrap();
    if !noted {
        assert_eq!(b.t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = 'shown_rows'", []).unwrap(), 1);
    }
    assert_eq!(b.shown(), ["46995", "1000"], "the earlier number");
    b
}

/// Opening the file marks the cells and has them worked out, without showing the sheet.
#[test]
fn a_wrong_total_on_a_hidden_sheet_is_put_right_after_opening() {
    for noted in [false, true] {
        let mut b = left_wrong(noted);
        b.t.reopen();
        assert!(b.waits().contains(&(0, 0)), "noted {noted}: marked at once, {:?}", b.waits());
        b.settle();
        assert_eq!((b.shown(), b.waits()), (["47495", "1000"].map(String::from), vec![]), "noted {noted}");
        assert_eq!(b.t.wb.sheets().hidden_sheets(), ["Calc"]);
        // Once: the next open has nothing to do.
        let before = b.t.wb.revision().unwrap();
        b.t.reopen();
        assert_eq!((b.t.wb.waiting_cells(), b.t.wb.revision().unwrap()), (0, before), "noted {noted}");
    }
}

/// Without waiting for that, any change and Calculate now do it as well.
#[test]
fn a_wrong_total_on_a_hidden_sheet_is_put_right_by_the_next_change_or_calculate_now() {
    for noted in [false, true] {
        for calculate in [false, true] {
            let mut b = left_wrong(noted);
            b.t.reopen();
            if calculate {
                b.t.wb.calculate(None).unwrap();
            } else {
                b.set(b.report, &[(9, 3, "x")]);
            }
            b.settle();
            assert_eq!((b.shown(), b.waits()), (["47495", "1000"].map(String::from), vec![]), "noted {noted}, calculate {calculate}");
        }
    }
}

/// A formula that was deleted has no result either. It is on no sheet, so nothing waits for it.
#[test]
fn a_deleted_formula_over_a_table_does_not_wait_after_opening() {
    let mut b = Book::new();
    let calc = b.calc;
    b.set(calc, &[(0, 0, "")]);
    b.t.reopen();
    assert_eq!(b.t.wb.waiting_cells(), 0);
}

/// An exported file holds the number of a total on a hidden sheet, and what reads it.
#[test]
fn an_exported_total_on_a_hidden_sheet_is_its_number() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(report, &[(0, 0, "=Calc!A1+1")]);
        if hide {
            b.hide(calc);
        }
        b.first_amount("500");
        let path = b.t.dir.path().join("book.xlsx");
        b.t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], false).unwrap();
        let book = ironcalc::import::load_from_xlsx_bytes(&std::fs::read(&path).unwrap(), "book", "en", "UTC").unwrap();
        let mut model = ironcalc::base::Model::from_workbook(book, "en").unwrap();
        model.evaluate();
        let at = |name: &str| model.get_worksheets_properties().iter().position(|p| p.name == name).unwrap() as u32;
        let texts = [at("Calc"), at("Report")].map(|i| model.get_formatted_cell_value(i, 1, 1).unwrap());
        assert_eq!(texts, ["47495", "47496"], "hidden {hide}");
    }
}

pub(super) fn pivot(source: PivotSource, by: &str, sum: &str) -> PivotSpec {
    PivotSpec {
        source,
        rows: vec![PivotField { column: by.into(), items: None, sort: PivotSort::default() }],
        columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some(sum.into()), name: None, format: None, show: PivotShow::Plain }],
        filters: vec![],
        subtotals: true,
        total_row: true,
        total_column: true,
        slicers: true,
    }
}

/// A pivot table on a hidden sheet, and one that reads the cells of a hidden sheet.
#[test]
fn pivot_tables_follow_through_a_hidden_sheet() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.t.wb.create_table_from_query("few", "SELECT 'a' AS kind, 5 AS n").unwrap();
        b.t.wb.create_pivot(Some(calc), (0, 3), pivot(PivotSource::Table { table: "few".into() }, "kind", "n")).unwrap();
        b.set(calc, &[(4, 0, "who"), (4, 1, "total"), (5, 0, "all"), (5, 1, "=A1")]);
        let cells = PivotSource::Cells { sheet_id: b.t.wb.sheets().sheet_id(calc).unwrap(), area: CellArea { row: 4, column: 0, rows: 2, columns: 2 } };
        b.t.wb.create_pivot(Some(report), (0, 3), pivot(cells, "who", "total")).unwrap();
        b.set(report, &[(0, 0, "=Calc!E2")]);
        if hide {
            b.hide(calc);
        }
        assert_eq!((b.shown(), cell_text(&b.t.wb, report, 1, 4).as_deref()), (["5".to_string()], Some("46,995")), "hidden {hide}");
        let view = b.t.wb.shared.table_view("few").id;
        let edited = b.t.wb.edit(view, &[edit(0, "n", "8")]);
        assert!(edited.is_ok(), "hidden {hide}: {:?}", edited.err());
        b.first_amount("500");
        assert_eq!((b.shown(), cell_text(&b.t.wb, report, 1, 4).as_deref()), (["8".to_string()], Some("47,495")), "hidden {hide}");
        let problems: Vec<_> = b.t.wb.sheet_pivots(report).unwrap().into_iter().filter_map(|p| p.problem).collect();
        assert!(problems.is_empty(), "hidden {hide}: {problems:?}");
    }
}

/// A data table on a hidden sheet, and one whose formula reads through a hidden sheet.
#[test]
fn data_tables_follow_through_a_hidden_sheet() {
    use crate::{CellSpot, DataTable};
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        // On `Calc`: D1 is the input, E3 the result for 10. It adds what `Report` holds.
        b.set(report, &[(4, 0, "1")]);
        b.set(calc, &[(0, 3, "2"), (1, 4, "=D1+Report!A5"), (2, 3, "10"), (9, 0, "=Report!A5*100")]);
        let area = |row: u32, column: u32| CellArea { row, column, rows: 2, columns: 2 };
        b.t.wb.set_data_table(calc, DataTable::new(area(1, 3), None, Some(CellSpot { row: 0, column: 3 }))).unwrap();
        // On `Report`, through A10 of `Calc`.
        b.set(report, &[(0, 0, "=Calc!E3"), (9, 1, "2"), (10, 2, "=B10+Calc!A10"), (11, 1, "10")]);
        b.t.wb.set_data_table(report, DataTable::new(area(10, 1), None, Some(CellSpot { row: 9, column: 1 }))).unwrap();
        if hide {
            b.hide(calc);
        }
        let both = |b: &Book| (cell_text(&b.t.wb, report, 0, 0), cell_text(&b.t.wb, report, 11, 2));
        assert_eq!(both(&b), (Some("11".into()), Some("110".into())), "hidden {hide}");
        b.set(report, &[(4, 0, "3")]);
        assert_eq!(both(&b), (Some("13".into()), Some("310".into())), "hidden {hide}");
    }
}

// ------------------------------------------------------- #393, round 2: workbooks release 0.6.0 wrote

/// The sheets of the workbooks of 0.6.0, by index: the sheet of the Table is first.
const OLD_CALC: u32 = 1;
const OLD_REPORT: u32 = 2;
/// The sheet the engine keeps for itself: column B holds what a slot's formula came to.
const OLD_LINKS: u32 = 3;

/// The SQL that lays the state 0.6.0 stored over a new workbook (see the README beside the files).
fn stored_by_060(case: &str) -> &'static str {
    match case {
        "A" => include_str!("../../tests/fixtures/hidden060/A.sql"),
        "B" => include_str!("../../tests/fixtures/hidden060/B.sql"),
        "B2" => include_str!("../../tests/fixtures/hidden060/B2.sql"),
        "C" => include_str!("../../tests/fixtures/hidden060/C.sql"),
        "D" => include_str!("../../tests/fixtures/hidden060/D.sql"),
        "E1" => include_str!("../../tests/fixtures/hidden060/E1.sql"),
        "E2" => include_str!("../../tests/fixtures/hidden060/E2.sql"),
        "E3" => include_str!("../../tests/fixtures/hidden060/E3.sql"),
        "G" => include_str!("../../tests/fixtures/hidden060/G.sql"),
        _ => panic!("no case {case}"),
    }
}

/// A workbook with the state 0.6.0 stored, not opened with it yet.
fn written_by_060(case: &str) -> TempWb {
    let mut t = TempWb::new();
    let (table, sql) = match case {
        "D" => ("offers", "SELECT i AS id FROM range(1,6) t(i)".to_string()),
        _ => {
            let end = if case == "E1" { 1001 } else { 51 };
            ("sales", format!("SELECT i AS id, CASE i%3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE 'east' END AS region, (i*10)::DOUBLE AS amount FROM range(1,{end}) t(i)"))
        }
    };
    t.wb.create_table_from_query(table, &sql).unwrap();
    t.wb.conn.execute_batch(stored_by_060(case)).unwrap();
    t
}

/// Change the sheets in the file with the sheet engine alone, which follows cells as 0.6.0's did. The
/// cells keep what a formula over a Table last gave.
fn on_the_sheets(t: &TempWb, f: impl FnOnce(&mut ironcalc::base::Model)) {
    let bytes: Vec<u8> = t.wb.conn.query_row("SELECT data FROM _rf_sheets", [], |r| r.get(0)).unwrap();
    let mut model = ironcalc::base::Model::from_bytes(&bytes, "en").unwrap();
    f(&mut model);
    model.evaluate();
    t.wb.conn.execute("UPDATE _rf_sheets SET data = ?", duckdb::params![model.to_bytes()]).unwrap();
}

/// Note a change after the last one, as 0.6.0 noted one that moved cells of the sheet with id `moved`.
fn note_a_move(t: &TempWb, op: &str, moved: u32) {
    let revision: i64 = t.wb.conn.query_row("SELECT max(revision) + 1 FROM _rf_history", [], |r| r.get(0)).unwrap();
    let sql = format!(
        r#"INSERT INTO _rf_history (revision, op, actor, at_ms, summary, result) VALUES ({revision}, '{op}', 'local', 1798689415971, '', '');
        UPDATE _rf_meta SET value = '{revision}' WHERE key = 'revision';
        UPDATE _rf_meta SET value = replace(value, '"moved":{{}}', '"moved":{{"{moved}":{revision}}}') WHERE key = 'label_places';"#
    );
    t.wb.conn.execute_batch(&sql).unwrap();
}

/// The same, opened by this version.
fn from_060(case: &str) -> TempWb {
    let mut t = written_by_060(case);
    t.reopen();
    t
}

/// Run `check` for each case on its own, on a thread that may panic or never end, and tell all
/// that went wrong together.
fn each<T: std::fmt::Debug + Copy + Send + 'static>(cases: &[T], check: fn(T)) {
    each_within(60, cases, check);
}

fn each_within<T: std::fmt::Debug + Copy + Send + 'static>(seconds: u64, cases: &[T], check: fn(T)) {
    let mut wrong = Vec::new();
    for case in cases.iter().copied() {
        if let Err(why) = watch::within(std::time::Duration::from_secs(seconds), case, check) {
            wrong.push(format!("{case:?}: {why}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

/// Work out what waits, as the server's task does.
fn work_out(wb: &mut Workbook) {
    for _ in 0..10 {
        watch::step("- ask for results");
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        watch::step("- store them");
        wb.store_results(results).unwrap();
    }
    panic!("something still waits");
}

/// What a cell shows, and whether it is marked as waiting.
fn seen(wb: &Workbook, sheet: u32, row: u32, column: u32) -> (String, bool) {
    let waits = wb.sheets().fetch(sheet, 0, 20, 10).unwrap().stale.contains(&(row, column));
    (cell_text(wb, sheet, row, column).unwrap_or_default(), waits)
}

fn type_in(wb: &mut Workbook, sheet: u32, row: u32, column: u32, text: &str) {
    wb.set_sheet_cells(sheet, &[sheet_input(row, column, text)]).unwrap_or_else(|e| panic!("typing {text} was refused: {e:#}"));
}

fn change_record(wb: &mut Workbook, table: &str, column: &str, value: &str) {
    let view = wb.shared.table_view(table).id;
    wb.edit(view, &[edit(0, column, value)]).unwrap_or_else(|e| panic!("the edit of {table} was refused: {e:#}"));
}

fn show_again(wb: &mut Workbook, name: &str) {
    wb.with_sheets(|s| s.unhide_sheet(name)).unwrap_or_else(|e| panic!("showing {name} was refused: {e:#}"));
}

/// Cases with a formula that lost a cell of its own sheet: the case, the lost formula's cell on `Calc`,
/// and the cell of `Report` that reads it (straight, or in E2 through a data table).
type Lost = (&'static str, (u32, u32), (u32, u32));
const LOST: [Lost; 3] = [("B2", (0, 1), (1, 1)), ("B", (0, 1), (1, 1)), ("E2", (0, 3), (0, 0))];

/// What the cell of `Report` shows in such a case when the amounts add up to `total`. In B2 and E2 the file
/// still says which cell was lost (`what_060_still_holds_of_a_lost_reference`): B2 has a 2 in it, and the
/// data table of E2 puts a 2 there. In B it does not.
fn read_in(case: &str, total: u32) -> String {
    if case == "B" { "#REF!".into() } else { (total * 2).to_string() }
}

/// The premise of the numbers below, read from the sheets 0.6.0 wrote with nothing but the sheet engine:
/// the formula it was last given for the slot, with a number in place of what it read in the Table.
#[test]
fn what_060_still_holds_of_a_lost_reference() {
    let held = |case: &str| {
        let bytes: Vec<u8> = written_by_060(case).wb.conn.query_row("SELECT data FROM _rf_sheets", [], |r| r.get(0)).unwrap();
        ironcalc::base::Model::from_bytes(&bytes, "en").unwrap().get_localized_cell_content(OLD_LINKS, 1, 2).unwrap()
    };
    assert_eq!(["B2", "E2", "B", "C"].map(held), ["=12750*Calc!A1", "=12750*Calc!$A$1", "16", "16"]);
}

/// 0.6.0 wrote `SUM(sales[amount])*#REF!` (B2, E2) and `COUNTIFS(sales[region],#REF!)` (B). The cell that
/// reads it is right where the lost cell is certain, and says `#REF!` where it is not: never an earlier
/// number, and not 0. Until then it is marked.
#[test]
fn a_lost_reference_of_060_is_right_or_an_error() {
    each(&LOST, |(case, _, (row, column))| {
        let mut t = from_060(case);
        let (text, waits) = seen(&t.wb, OLD_REPORT, row, column);
        // The first amount of E2 is 510 and not 10.
        let right = read_in(case, if case == "E2" { 13250 } else { 12750 });
        assert!(waits || text == right, "opened, it shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right, false), "worked out");
    });
}

/// Guard: that is what a lost reference gives in a formula of an ordinary sheet. (A COUNTIFS over cells
/// whose criterion was deleted gives 0 there. Hiding a sheet deletes nothing, so case B wants the error.)
#[test]
fn a_lost_reference_in_an_ordinary_sheet_is_an_error() {
    let mut b = Book::new();
    let report = b.report;
    b.set(report, &[(0, 1, "1"), (0, 2, "2"), (0, 0, "=SUM(B1:B1)*C1")]);
    b.t.wb.with_sheets(|s| s.delete_columns(report, 2, 1)).unwrap();
    assert_eq!(b.shown(), ["#REF!"]);
}

/// Such a workbook takes changes like any other, also after it was closed and opened again.
#[test]
fn a_workbook_of_060_with_a_lost_reference_stays_editable() {
    each(&LOST, |(case, _, (row, column))| {
        let mut t = from_060(case);
        for round in 0..2 {
            change_record(&mut t.wb, "sales", "amount", ["20", "30"][round]);
            type_in(&mut t.wb, OLD_REPORT, 9, 5, ["1", "2"][round]);
            t.wb.with_sheets(|s| s.create(["One", "Two"][round])).unwrap();
            work_out(&mut t.wb);
            assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (read_in(case, [12760, 12770][round]), false), "round {round}");
            assert_eq!(seen(&t.wb, OLD_REPORT, 9, 5).0, ["1", "2"][round]);
            t.reopen();
        }
    });
}

/// Showing the sheet again shows the same there, and the formula can be typed anew.
#[test]
fn a_sheet_with_a_lost_reference_of_060_can_be_shown_and_mended() {
    each(&LOST, |(case, (r, c), (row, column))| {
        let mut t = from_060(case);
        show_again(&mut t.wb, "Calc");
        work_out(&mut t.wb);
        // On the sheet itself E2 has a 1 in the cell that was lost.
        let own = match case { "B" => "#REF!", "E2" => "13250", _ => "25500" };
        assert_eq!(seen(&t.wb, OLD_CALC, r, c), (own.into(), false), "the formula's own cell");
        // B2: 12750 * 2. B: the first region became north, so 17. E2: 2 * 13250.
        let (formula, right) = match case {
            "B" => ("=COUNTIFS(sales[region],A1)", "17"),
            "E2" => ("=SUM(sales[amount])*$A$1", "26500"),
            _ => ("=SUM(sales[amount])*A1", "25500"),
        };
        type_in(&mut t.wb, OLD_CALC, r, c, formula);
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right.into(), false), "mended");
    });
}

/// Case C: the stored text is `Report!B1`, its anchor is gone, and then a row came in above, so the text
/// is wrong by one row. The file says that cells moved on that sheet, so the address is not certain: an
/// error, with the undo steps kept and without them.
#[test]
fn an_address_060_stopped_following_is_an_error_when_its_cell_moved() {
    each(&[true, false], |steps| {
        let mut t = written_by_060("C");
        if !steps {
            t.wb.conn.execute("DELETE FROM _rf_steps", []).unwrap();
        }
        t.reopen();
        let (text, waits) = seen(&t.wb, OLD_REPORT, 3, 1);
        assert!(waits || text == "#REF!", "opened, it shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("#REF!".into(), false), "worked out");
        change_record(&mut t.wb, "sales", "region", "north");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("#REF!".into(), false), "after a change of the Table");
    });
}

/// Case C one change earlier, before the row came in. No cell moved since the sheet was hidden, and
/// the file says so: the address is right. When the start of the history is gone, it is not certain.
#[test]
fn an_address_060_stopped_following_is_kept_when_no_cell_can_have_moved() {
    each(&[true, false], |whole| {
        let mut t = written_by_060("C");
        on_the_sheets(&t, |m| m.delete_rows(2, 1, 1).unwrap());
        let sql = r#"DELETE FROM _rf_steps WHERE step = 8; DELETE FROM _rf_history WHERE revision = 8;
            UPDATE _rf_meta SET value = '7' WHERE key = 'revision';
            UPDATE _rf_meta SET value = replace(value, '"moved":{"3":8}', '"moved":{}') WHERE key = 'label_places';"#;
        t.wb.conn.execute_batch(sql).unwrap();
        if !whole {
            t.wb.conn.execute("DELETE FROM _rf_history WHERE revision < 5", []).unwrap();
        }
        t.reopen();
        for (region, right) in [("south", "16"), ("north", "17")] {
            change_record(&mut t.wb, "sales", "region", region);
            work_out(&mut t.wb);
            let right = if whole { right } else { "#REF!" };
            assert_eq!(seen(&t.wb, OLD_REPORT, 2, 1), (right.into(), false), "the first region is {region}");
        }
    });
}

/// In whatever way that ends, typing the formula again on the shown sheet mends it.
#[test]
fn a_dropped_anchor_of_060_can_be_mended() {
    each(&["C"], |case| {
        let mut t = from_060(case);
        show_again(&mut t.wb, "Calc");
        type_in(&mut t.wb, OLD_CALC, 0, 2, "=COUNTIFS(sales[region],Report!B2)");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("16".into(), false));
    });
}

/// Guard: in a workbook of this version the anchor of a cell read from a hidden sheet follows an insert.
#[test]
fn the_anchor_of_a_formula_on_a_hidden_sheet_follows_an_insert() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(report, &[(0, 1, "r1")]);
        b.set(calc, &[(1, 0, "=COUNTIFS(sales[region],Report!B1)")]);
        b.set(report, &[(2, 1, "=Calc!A2")]);
        if hide {
            b.hide(calc);
        }
        b.t.wb.with_sheets(|s| s.insert_rows(report, 0, 1)).unwrap();
        b.settle();
        assert_eq!(seen(&b.t.wb, report, 3, 1), ("50".into(), false), "hidden {hide}, after the insert");
        b.t.reopen();
        b.set(report, &[(1, 1, "none")]);
        b.settle();
        assert_eq!(seen(&b.t.wb, report, 3, 1), ("0".into(), false), "hidden {hide}, B2 names no region");
        b.set(report, &[(1, 1, "r2"), (0, 1, "none")]);
        b.settle();
        assert_eq!(seen(&b.t.wb, report, 3, 1), ("50".into(), false), "hidden {hide}, B2 decides and B1 does not");
        if hide {
            show_again(&mut b.t.wb, "Calc");
        }
        assert_eq!(b.t.wb.sheets().cell_detail(calc, 1, 0).unwrap().input, "=COUNTIFS(sales[region],Report!B2)", "hidden {hide}");
    }
}

/// Case D: 0.6.0 accepted a circle that goes through a hidden sheet. It is told as one.
#[test]
fn a_circle_060_accepted_shows_as_a_circle() {
    each(&["D"], |case| {
        let mut t = from_060(case);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 0, 1);
        assert!(waits || text == "#CIRC!", "opened, B1 shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 0, 1).0, "#CIRC!", "worked out");
        assert!(t.wb.sheets().cell_detail(OLD_REPORT, 0, 1).unwrap().error.is_some(), "B1 says what is wrong");
    });
}

/// And it does not stand against changes that make no new circle, one way out of it included.
#[test]
fn a_circle_060_accepted_does_not_refuse_other_changes() {
    let changes = ["edit the Table", "show the sheet", "a new sheet", "type elsewhere", "break it at the visible cell", "clear the visible cell", "break it on the hidden sheet"];
    each(&changes, |change| {
        let mut t = from_060("D");
        for again in [false, true] {
            match change {
                "edit the Table" => change_record(&mut t.wb, "offers", "id", if again { "8" } else { "7" }),
                "show the sheet" if !again => show_again(&mut t.wb, "Calc"),
                "show the sheet" => t.wb.with_sheets(|s| s.hide_sheet(OLD_CALC)).unwrap(),
                "a new sheet" => drop(t.wb.with_sheets(|s| s.create(if again { "Two" } else { "One" })).unwrap()),
                "type elsewhere" => type_in(&mut t.wb, OLD_REPORT, 5, 3, if again { "=1+1" } else { "5" }),
                "break it at the visible cell" => type_in(&mut t.wb, OLD_REPORT, 0, 1, if again { "3" } else { "2" }),
                "clear the visible cell" => type_in(&mut t.wb, OLD_REPORT, 0, 1, ""),
                "break it on the hidden sheet" => {
                    if !again {
                        show_again(&mut t.wb, "Calc");
                    }
                    type_in(&mut t.wb, OLD_CALC, 0, 0, if again { "5" } else { "4" });
                }
                other => panic!("no change {other}"),
            }
            work_out(&mut t.wb);
            let shows = seen(&t.wb, OLD_REPORT, 0, 1).0;
            // The ids add up to 15.
            let total = |t: &mut TempWb| {
                type_in(&mut t.wb, OLD_REPORT, 8, 8, "=SUM(offers[price])");
                work_out(&mut t.wb);
                seen(&t.wb, OLD_REPORT, 8, 8)
            };
            match change {
                "break it at the visible cell" => assert_eq!(total(&mut t), (if again { "45" } else { "30" }.into(), false)),
                "clear the visible cell" => assert_eq!((shows, total(&mut t)), (String::new(), ("0".into(), false))),
                "break it on the hidden sheet" => assert_eq!((shows, total(&mut t)), if again { ("5".into(), ("75".into(), false)) } else { ("4".into(), ("60".into(), false)) }),
                _ => assert_eq!(shows, "#CIRC!", "the circle is still there"),
            }
            t.reopen();
        }
    });
}

/// Guard: a new circle is refused as before, hidden sheet or not.
#[test]
fn a_new_circle_through_a_hidden_sheet_is_refused() {
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(report, &[(0, 1, "2")]);
        b.t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1,6) t(i)").unwrap();
        b.t.wb.add_formula_column_as("offers", "price", "=[@id]*Report!$B$1", FormulaLanguage::Sheet).unwrap();
        b.set(calc, &[(1, 0, "=SUM(offers[price])")]);
        if hide {
            b.hide(calc);
        }
        let refused = b.t.wb.set_sheet_cells(report, &[sheet_input(0, 1, "=Calc!A2")]);
        assert!(refused.as_ref().is_err_and(|e| format!("{e:#}").contains("circular")), "hidden {hide}: {refused:?}");
        assert_eq!(seen(&b.t.wb, report, 0, 1), ("2".into(), false), "hidden {hide}");
    }
}

/// E1: `=SUM(sales!C2:C1001)` typed while the sheet of the Table was hidden shows 0 (5005500 is right). E3
/// and E2: a data table on a hidden sheet that is two changes behind, 14 for 18. Nothing in the file
/// marks them. They are marked or right at once, and right once worked out, without any change.
#[test]
fn results_060_left_behind_are_marked_and_then_right() {
    each(&[("E1", (1, 0, 0), "5005500"), ("E3", (2, 1, 0), "18"), ("E2", (2, 1, 0), "18")], |(case, (sheet, row, column), right)| {
        let mut t = from_060(case);
        let (text, waits) = seen(&t.wb, sheet, row, column);
        assert!(waits || text == right, "opened, it shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, sheet, row, column), (right.into(), false), "worked out");
    });
}

/// The same after a change of the Table that has nothing to do with it.
#[test]
fn results_060_left_behind_are_right_after_a_change_of_the_table() {
    each(&[("E1", (1, 0, 0), "5005490"), ("E3", (2, 1, 0), "18"), ("E2", (2, 1, 0), "18")], |(case, (sheet, row, column), right)| {
        let mut t = from_060(case);
        change_record(&mut t.wb, "sales", "amount", "500");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, sheet, row, column), (right.into(), false));
    });
}

/// Guard, case A: the total is marked until it is right.
#[test]
fn a_plain_total_060_left_behind_is_marked_and_then_right() {
    each(&["A"], |case| {
        let mut t = from_060(case);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 6, 5);
        assert!(waits || text == "13250", "opened, it shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 6, 5), ("13250".into(), false));
    });
}

/// Guard, case G: opening and closing a healthy workbook writes the two notes this version keeps, both
/// empty, and nothing else.
#[test]
fn a_healthy_workbook_of_060_is_not_changed_by_opening_it() {
    let stored = |wb: &Workbook| -> Vec<Vec<String>> {
        ["_rf_meta", "_rf_table_cells", "_rf_links", "_rf_sheets", "_rf_tables", "_rf_sheet_tables", "_rf_history", "main.sales"]
            .iter()
            .map(|t| {
                let mut q = wb.conn.prepare(&format!("SELECT CAST(t AS VARCHAR) FROM {t} t ORDER BY 1")).unwrap();
                let rows = q.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect();
                rows
            })
            .collect()
    };
    let mut t = written_by_060("G");
    let before = stored(&t.wb);
    t.reopen();
    // The file does not say which rows were shown, so the total is worked out once more (#285).
    work_out(&mut t.wb);
    assert_eq!(seen(&t.wb, OLD_REPORT, 6, 5), ("13250".into(), false));
    t.reopen();
    let mut after = stored(&t.wb);
    let added: Vec<String> = after[0].iter().filter(|m| !before[0].contains(m)).cloned().collect();
    after[0].retain(|m| before[0].contains(m));
    assert_eq!(after, before);
    assert!(added.iter().all(|m| (m.contains("waiting_cells") || m.contains("shown_rows")) && m.contains("[]")), "{added:?}");
}

/// Guard: this version does not rewrite a formula because its sheet is hidden, and the values follow
/// the Table before, while the sheet is hidden, after opening the file again, and once it is shown.
#[test]
fn hiding_a_sheet_rewrites_none_of_its_formulas() {
    let mut b = Book::new();
    let (report, calc) = (b.report, b.calc);
    b.set(report, &[(0, 1, "r1")]);
    let formulas = ["=SUM(sales[amount])", "=SUM(sales[amount])*C1", "=SUM(sales[amount])*$C$1", "=COUNTIFS(sales[region],C2)", "=COUNTIFS(sales[region],Report!B1)", "=C1*2"];
    b.set(calc, &[(0, 2, "2"), (1, 2, "r0")]);
    for (row, f) in formulas.iter().enumerate() {
        b.set(calc, &[(row as u32, 0, f)]);
        b.set(report, &[(row as u32, 0, &format!("=Calc!A{}", row + 1))]);
    }
    let texts = |b: &Book| -> Vec<String> { (0..formulas.len()).map(|r| b.t.wb.sheets().cell_detail(calc, r as u32, 0).unwrap().input).collect() };
    let stored = |b: &Book| -> Vec<String> {
        let mut q = b.t.wb.conn.prepare("SELECT formula FROM _rf_table_cells ORDER BY slot").unwrap();
        let rows = q.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        rows
    };
    assert_eq!(texts(&b), formulas);
    let kept = stored(&b);
    let follows = |b: &mut Book, value: &str, total: i64, when: &str| {
        b.first_amount(value);
        b.settle();
        let want = [total, total * 2, total * 2, 50, 50, 4].map(|n| n.to_string());
        assert_eq!((b.shown(), b.waits()), (want, vec![]), "{when}");
    };
    follows(&mut b, "1", 46996, "shown");
    b.hide(calc);
    assert_eq!(stored(&b), kept, "hidden");
    follows(&mut b, "2", 46997, "hidden");
    b.t.reopen();
    follows(&mut b, "3", 46998, "hidden and opened again");
    assert_eq!(stored(&b), kept, "hidden and opened again");
    show_again(&mut b.t.wb, "Calc");
    assert_eq!((texts(&b), stored(&b)), (formulas.map(String::from).to_vec(), kept), "shown again");
    follows(&mut b, "4", 46999, "shown again");
}

/// Leave `b` as 0.6.0 left a workbook with a hidden sheet: no result for the formulas in `slots`, no row
/// for the cells they read, and none of the notes this version keeps.
fn as_060_left_it(b: &mut Book, slots: &str) {
    b.t.wb.conn.execute_batch(&format!("UPDATE _rf_table_cells SET kind = NULL, num = NULL, text = NULL WHERE slot IN ({slots}); DELETE FROM _rf_links; DELETE FROM _rf_meta WHERE key IN ('shown_rows', 'waiting_cells');")).unwrap();
    b.t.reopen();
}

/// The other side of case C: where no cell moved since the sheet was hidden, the address is the right one
/// and stays, and it is followed from the moment the workbook is opened.
#[test]
fn an_address_060_stopped_following_stays_where_nothing_moved() {
    for moved in ["nothing", "another sheet", "the sheet it reads"] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        let more = b.t.wb.with_sheets(|s| s.create("More")).unwrap().index;
        b.set(report, &[(0, 1, "r1"), (2, 1, "=Calc!A2")]);
        b.set(calc, &[(1, 0, "=COUNTIFS(sales[region],Report!B1)")]);
        b.hide(calc);
        b.t.wb.conn.execute("UPDATE _rf_history SET op = 'sheet_hide' WHERE revision = (SELECT max(revision) FROM _rf_history)", []).unwrap();
        match moved {
            "nothing" => {}
            "another sheet" => b.t.wb.with_sheets(|s| s.insert_rows(more, 0, 1)).unwrap(),
            _ => b.t.wb.with_sheets(|s| s.insert_rows(report, 8, 1)).unwrap(),
        }
        as_060_left_it(&mut b, "1, 2");
        assert!(seen(&b.t.wb, report, 2, 1).1, "{moved} moved: marked when it is opened");
        // The first thing after opening it is an insert above the cell.
        b.t.wb.with_sheets(|s| s.insert_rows(report, 0, 1)).unwrap();
        b.settle();
        let right = if moved == "the sheet it reads" { "#REF!" } else { "50" };
        assert_eq!(seen(&b.t.wb, report, 3, 1), (right.into(), false), "{moved} moved");
        show_again(&mut b.t.wb, "Calc");
        let formula = if moved == "the sheet it reads" { "=COUNTIFS(sales[region],#REF!)" } else { "=COUNTIFS(sales[region],Report!B2)" };
        assert_eq!(b.t.wb.sheets().cell_detail(calc, 1, 0).unwrap().input, formula, "{moved} moved");
    }
}

/// When the check at opening fails, the workbook opens as it is, and the next opening makes it.
#[test]
fn a_failed_check_at_opening_changes_nothing() {
    let mut t = written_by_060("B2");
    crate::faults::fail_next("mend");
    t.reopen();
    t.reopen();
    show_again(&mut t.wb, "Calc");
    work_out(&mut t.wb);
    assert_eq!(seen(&t.wb, OLD_CALC, 0, 1), ("25500".into(), false));
}

/// A list of allowed values on a hidden sheet, where such lists are usually kept, offers its values.
#[test]
fn a_list_on_a_hidden_sheet_offers_its_values() {
    use crate::SheetRules;
    for hide in [false, true] {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        b.set(calc, &[(4, 0, "red"), (5, 0, "blue")]);
        let id = b.t.wb.sheets().sheet_id(calc).unwrap();
        let rule = serde_json::json!({ "area": { "row": 0, "column": 0, "rows": 1, "columns": 1 }, "kind": "list", "from": { "sheet_id": id, "area": { "row": 4, "column": 0, "rows": 2, "columns": 1 } } });
        b.t.wb.set_sheet_rules(report, SheetRules { validations: vec![serde_json::from_value(rule).unwrap()], ..Default::default() }).unwrap();
        if hide {
            b.hide(calc);
        }
        assert_eq!(b.t.wb.reader().unwrap().sheet_rule_list(report, 0, 0).unwrap().values, ["red", "blue"], "hidden {hide}");
        let breaks = |value: &str| b.t.wb.reader().unwrap().sheet_rule_check(report, 0, 0, value).unwrap().is_some();
        assert_eq!((breaks("blue"), breaks("green")), (false, true), "hidden {hide}");
    }
}

/// In B2 and E2 the sheet engine still holds `=12750*Calc!A1` for `SUM(sales[amount])*#REF!`: the
/// reference comes back, with the number and all that reads it, and it follows its cell again.
#[test]
fn a_reference_060_lost_comes_back_where_the_file_still_says_it() {
    let cases: [(Lost, [&str; 4]); 2] = [(LOST[0], ["25500", "25520", "=SUM(sales[amount])*A1", "=SUM(sales[amount])*A2"]), (LOST[2], ["26500", "25520", "=SUM(sales[amount])*$A$1", ""])];
    each(&cases, |((case, (r, c), (row, column)), [opened, edited, formula, moved])| {
        let mut t = from_060(case);
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (opened.into(), false), "opened");
        change_record(&mut t.wb, "sales", "amount", "20");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (edited.into(), false), "edited");
        t.reopen();
        show_again(&mut t.wb, "Calc");
        assert_eq!(t.wb.sheets().cell_detail(OLD_CALC, r, c).unwrap().input, formula);
        if case == "B2" {
            t.wb.with_sheets(|s| s.insert_rows(OLD_CALC, 0, 1)).unwrap();
            assert_eq!(t.wb.sheets().cell_detail(OLD_CALC, r + 1, c).unwrap().input, moved);
        }
    });
}

// ------------------------------------ #393, round 3: when "the same place" might be another cell

/// States that start from case B2 (`Calc!A1` is 2, `Calc!B1` is `=SUM(sales[amount])*A1`, `Report!B2` reads
/// it), made with the sheet engine. The amounts add up to 12750.
///
/// A row that came in above the lost cell, or the loss of the cell itself, after the sheet was hidden.
#[test]
fn a_lost_reference_follows_its_cell_or_stays_lost_with_it() {
    each(&[true, false], |inserted| {
        let mut t = written_by_060("B2");
        // Rows of `Calc` above the cell, or the column it is in.
        on_the_sheets(&t, |m| if inserted { m.insert_rows(1, 1, 1).unwrap() } else { m.delete_columns(1, 1, 1).unwrap() });
        note_a_move(&t, if inserted { "sheet_insert_rows" } else { "sheet_delete_columns" }, 2);
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 1, 1), (if inserted { "25500" } else { "#REF!" }.into(), false));
        show_again(&mut t.wb, "Calc");
        let (row, column, formula) = if inserted { (1, 1, "=SUM(sales[amount])*A2") } else { (0, 0, "=SUM(sales[amount])*#REF!") };
        assert_eq!(t.wb.sheets().cell_detail(OLD_CALC, row, column).unwrap().input, formula);
    });
}

/// The formula was copied down: 0.6.0 stored the same text for both, and each lost another cell.
#[test]
fn two_formulas_with_the_same_text_get_their_own_references_back() {
    each(&["B2"], |case| {
        let mut t = written_by_060(case);
        on_the_sheets(&t, |m| {
            let cells = [(1, 2, 1, "3"), (OLD_LINKS, 2, 2, "=12750*Calc!A2"), (1, 2, 2, "=_rf_links!$B$2"), (2, 3, 2, "=Calc!B2")];
            cells.iter().for_each(|(sheet, row, column, text)| m.set_user_input(*sheet, *row, *column, text.to_string()).unwrap());
        });
        t.wb.conn.execute("INSERT INTO _rf_table_cells (slot, formula) VALUES (2, 'SUM(sales[amount])*#REF!')", []).unwrap();
        t.reopen();
        work_out(&mut t.wb);
        // 12750 times 2 and times 3.
        assert_eq!([1, 2].map(|row| seen(&t.wb, OLD_REPORT, row, 1)), [("25500".into(), false), ("38250".into(), false)]);
        show_again(&mut t.wb, "Calc");
        let texts = [0, 1].map(|row| t.wb.sheets().cell_detail(OLD_CALC, row, 1).unwrap().input);
        assert_eq!(texts, ["=SUM(sales[amount])*A1", "=SUM(sales[amount])*A2"]);
    });
}

/// B2 with another formula in `Calc!B1`: `stored` is its text as 0.6.0 left it, `held` what the sheet engine
/// was last given. `Report` has 2 in B1 and `north` in B2, and `Calc!B1` is read by its D1.
fn with_formula(stored: &str, held: &str) -> TempWb {
    let t = written_by_060("B2");
    on_the_sheets(&t, |m| {
        let cells = [(2, 1, 2, "2"), (2, 2, 2, "north"), (2, 1, 4, "=Calc!B1"), (OLD_LINKS, 1, 2, held)];
        cells.iter().for_each(|(sheet, row, column, text)| m.set_user_input(*sheet, *row, *column, text.to_string()).unwrap());
    });
    t.wb.conn.execute("UPDATE _rf_table_cells SET formula = ?", [stored]).unwrap();
    t
}

/// A row comes in above the cell of another sheet that the formula multiplies by. The text still says
/// `Report!B1`; the sheet engine followed the cell to B2.
#[test]
fn an_address_on_another_sheet_is_the_one_the_sheet_engine_followed() {
    each(&[()], |()| {
        let mut t = with_formula("SUM(sales[amount])*Report!B1", "=12750*Report!B1");
        on_the_sheets(&t, |m| m.insert_rows(2, 1, 1).unwrap());
        note_a_move(&t, "sheet_insert_rows", 3);
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 1, 3), ("25500".into(), false));
    });
}

/// One reference of a formula is certain and another is not: the certain one says nothing of the other. So
/// it goes with `#REF!`, not with a number made of one right cell and one wrong one.
#[test]
fn a_certain_reference_does_not_vouch_for_another() {
    let cases = [
        // Both on the sheet that was hidden; only the first is still told.
        ("SUM(sales[amount])*#REF!+COUNTIFS(sales[region],#REF!)", "=12750*Calc!A1+16", false),
        // B1 and B2 of `Report`, and then a row came in above: they are B2 and B3 now. The engine followed the
        // first to B2, which is what the text still says of the second. Right is 12750 * 2 + 16; with B2 for both
        // it is 25500.
        ("SUM(sales[amount])*Report!B1+COUNTIFS(sales[region],Report!B2)", "=12750*Report!B1+16", true),
    ];
    each(&cases, |(stored, held, inserted)| {
        let mut t = with_formula(stored, held);
        if inserted {
            on_the_sheets(&t, |m| m.insert_rows(2, 1, 1).unwrap());
            note_a_move(&t, "sheet_insert_rows", 3);
        }
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, u32::from(inserted), 3), ("#REF!".into(), false));
    });
}

/// What the engine holds is not the formula with numbers put in (another shape): it tells nothing.
#[test]
fn a_reference_is_not_taken_from_a_formula_of_another_shape() {
    each(&["=Calc!A1", "=12750+Calc!A1", "=Calc!A1*12750", "=12750*Calc!A1*1", "25500"], |held| {
        let mut t = with_formula("SUM(sales[amount])*#REF!", held);
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 0, 3), ("#REF!".into(), false));
    });
}

// ------------------------------------------------ #393, round 4: what else 0.6.0 can have left in a file

/// Note a change that moved no cell, after the last one.
fn note_a_change(t: &TempWb, op: &str) {
    let revision: i64 = t.wb.conn.query_row("SELECT max(revision) + 1 FROM _rf_history", [], |r| r.get(0)).unwrap();
    let sql = format!("INSERT INTO _rf_history (revision, op, actor, at_ms, summary, result) VALUES ({revision}, '{op}', 'local', 1798689415972, '', ''); UPDATE _rf_meta SET value = '{revision}' WHERE key = 'revision';");
    t.wb.conn.execute_batch(&sql).unwrap();
}

/// 201,000 cells of a sheet, from row 1 and column 11: the first is 20 and the others are 0. That is more
/// than are followed for one formula.
fn fill_many(m: &mut ironcalc::base::Model, sheet: u32) {
    for row in 1..=1005 {
        for column in 11..=210 {
            m.set_user_input(sheet, row, column, if (row, column) == (1, 11) { "20" } else { "0" }.into()).unwrap();
        }
    }
}
const MANY: &str = "$K$1:$HB$1005";

/// 0.6.0 also notes "all sheets were replaced" (`all`) when it drops labels because more than 2,000 went away
/// with their cells. A move noted before that, or by the same change, is still a move.
#[test]
fn a_move_counts_although_many_labels_went_away_later() {
    // Case C, whose row came in with change 8.
    each(&["with a later change", "with the same change"], |when| {
        let mut t = written_by_060("C");
        let all = if when == "with a later change" {
            note_a_change(&t, "sheet_delete_rows");
            r#""moved":{"1":9,"3":8},"came":{},"all":9"#
        } else {
            r#""moved":{"3":8},"came":{},"all":8"#
        };
        let changed = t.wb.conn.execute(r#"UPDATE _rf_meta SET value = replace(value, '"moved":{"3":8},"came":{},"all":1', ?) WHERE key = 'label_places' AND contains(value, '"all":1,')"#, [all]).unwrap();
        assert_eq!(changed, 1);
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("#REF!".into(), false));
    });
}

/// 0.6.0 keeps what a restore replaced, for its undo. That comes back into an open workbook, by the same
/// rules as when a file is opened.
#[test]
fn what_comes_back_by_undoing_a_restore_of_060_is_checked_too() {
    let cases = [("A", (6, 5), "13250"), ("B", (1, 1), "#REF!"), ("B2", (1, 1), "25500"), ("C", (3, 1), "#REF!"), ("D", (0, 1), "#CIRC!")];
    each(&cases, |(case, (row, column), right)| {
        // The version: the same Table, and no other sheets.
        let mut version = TempWb::new();
        version.wb.create_table_from_query("sales", "SELECT i AS id, 'north' AS region, i::DOUBLE AS amount FROM range(1,51) t(i)").unwrap();
        version.wb.checkpoint().unwrap();
        // Closed: on Windows nobody else can read the file of an open workbook.
        version.wb = Workbook::open_in_memory().unwrap();
        let file = version.path();
        let mut t = written_by_060(case);
        t.wb.restore_version(&file, crate::Mutation { id: None, op: "restore_version", actor: None, summary: "restore".into() }).unwrap();
        // 0.6.0 has neither note, and the state it replaced is kept as it was.
        t.wb.conn.execute_batch("DELETE FROM _rf_meta WHERE key IN ('shown_rows', 'waiting_cells'); DELETE FROM _rf_was__rf_meta WHERE key IN ('shown_rows', 'waiting_cells');").unwrap();
        let kept: i64 = t.wb.conn.query_row("SELECT count(*) FROM _rf_was__rf_table_cells WHERE kind IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1);
        t.reopen();
        for round in ["undone", "undone, redone and undone"] {
            t.wb.undo_step(None, false).unwrap().unwrap();
            let (text, waits) = seen(&t.wb, OLD_REPORT, row, column);
            assert!(waits || text == right, "{round}: it shows {text} and is not marked");
            work_out(&mut t.wb);
            assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right.into(), false), "{round}");
            t.wb.undo_step(None, true).unwrap().unwrap();
        }
        t.wb.undo_step(None, false).unwrap().unwrap();
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, row, column), (right.into(), false), "opened again");
        type_in(&mut t.wb, OLD_REPORT, 9, 9, "5");
    });
}

/// 0.6.0 did not follow references into hidden sheets, so it took a visible formula that is fed by more
/// cells there than are followed. Such a workbook is not locked now, and the count is right.
#[test]
fn many_cells_on_a_hidden_sheet_do_not_lock_a_workbook_of_060() {
    each(&[()], |()| {
        let mut t = written_by_060("B2");
        // Report!B1 is the sum of many cells of `Calc`, 20, and Report!D1 counts the amounts that are 20.
        on_the_sheets(&t, |m| {
            fill_many(m, 1);
            let cells = [(1, 1, 2, String::new()), (2, 2, 2, String::new()), (2, 1, 2, format!("=SUM(Calc!{MANY})")), (OLD_LINKS, 1, 1, "=Report!$B$1".into()), (OLD_LINKS, 1, 2, "1".into()), (2, 1, 4, "=_rf_links!$B$1".into())];
            cells.into_iter().for_each(|(sheet, row, column, text)| m.set_user_input(sheet, row, column, text).unwrap());
        });
        t.wb.conn.execute_batch("UPDATE _rf_table_cells SET formula = 'COUNTIFS(sales[amount],Report!B1)', kind = 'number', num = 1; INSERT INTO _rf_links (anchor, sheet, row, col, kind, num) VALUES (1, 'Report', 1, 2, 'number', 20);").unwrap();
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 0, 3), ("1".into(), false), "opened");
        change_record(&mut t.wb, "sales", "amount", "20");
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 0, 3), ("2".into(), false), "two amounts are 20 now");
        t.reopen();
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "2");
    });
}

/// The same limit does not hide a circle: case D, with many more cells that feed `Report!B1`.
#[test]
fn a_circle_fed_by_many_cells_is_not_told_as_a_number() {
    each(&[()], |()| {
        let mut t = written_by_060("D");
        on_the_sheets(&t, |m| {
            fill_many(m, 2);
            m.set_user_input(2, 1, 2, format!("=Calc!A1+0*SUM({MANY})")).unwrap();
        });
        t.reopen();
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 0, 1);
        assert!(waits || text.starts_with('#'), "B1 is in a circle and shows {text} without a mark");
    });
}

/// Case C after 0.6.0 showed `Calc` again (the "after changes" dump of the real file): it anchored the stale
/// address `Report!B1`, a blank cell now, and stored 0. `Report!D4` counts the same with a formula of a
/// sheet that was never hidden, whose address 0.6.0 followed.
fn shown_again_by_060() -> TempWb {
    let t = written_by_060("C");
    on_the_sheets(&t, |m| {
        m.set_sheet_state(1, ironcalc::base::types::SheetState::Visible).unwrap();
        let cells = [(OLD_LINKS, 1, 1, "=Report!$B$1"), (OLD_LINKS, 1, 2, "0"), (OLD_LINKS, 2, 1, "=Report!$B$2"), (OLD_LINKS, 2, 2, "16"), (2, 4, 4, "=_rf_links!$B$2")];
        cells.iter().for_each(|(sheet, row, column, text)| m.set_user_input(*sheet, *row, *column, text.to_string()).unwrap());
    });
    t.wb.conn
        .execute_batch(
            "UPDATE _rf_table_cells SET kind = 'number', num = 0;
             INSERT INTO _rf_table_cells (slot, formula, kind, num) VALUES (2, 'COUNTIFS(sales[region],Report!B2)', 'number', 16);
             INSERT INTO _rf_links (anchor, sheet, row, col, kind, num, text) VALUES (1, 'Report', 1, 2, 'blank', NULL, NULL), (2, 'Report', 2, 2, 'text', NULL, 'north');
             INSERT INTO _rf_steps BY NAME SELECT * REPLACE (9 AS step, 'sheet_unhide' AS op, 'show sheet' AS label, [9] AS flips, 9 AS last) FROM _rf_steps WHERE step = 7;",
        )
        .unwrap();
    note_a_change(&t, "sheet_unhide");
    t
}

/// While the undo steps are kept, the file says that `Calc` was hidden when a row came in above the cell
/// its formula reads, and that nothing was typed since: the address is stale.
#[test]
fn a_number_060_worked_out_from_a_stale_address_does_not_stay() {
    each(&[()], |()| {
        let mut t = shown_again_by_060();
        t.reopen();
        work_out(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 3, 1);
        assert!(waits || text == "16" || text == "#REF!", "B4 shows {text} without a mark; right is 16");
    });
}

/// Guard: what is done about that leaves the formula of a sheet that was never hidden alone, with the undo
/// steps and without them.
#[test]
fn a_formula_that_060_followed_stays_as_it_is() {
    each(&[true, false], |steps| {
        let mut t = shown_again_by_060();
        if !steps {
            t.wb.conn.execute("DELETE FROM _rf_steps", []).unwrap();
        }
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, OLD_REPORT, 3, 3), ("16".into(), false));
        assert_eq!(t.wb.sheets().cell_detail(OLD_REPORT, 3, 3).unwrap().input, "=COUNTIFS(sales[region],B2)");
    });
}

/// `SUM(sales[amount])*Report!B1` on a sheet that 0.6.0 hid, showed and hid again. When it was shown the
/// sheet engine was given the formula anew, from the text. So what it holds is a proof only when no row
/// had come in while the sheet was hidden the first time.
#[test]
fn what_the_engine_holds_proves_nothing_after_a_move_and_a_show() {
    // When the row came in above Report!B1, which holds 2.
    each(&["never", "while hidden first", "while hidden again"], |row| {
        let mut t = with_formula("SUM(sales[amount])*Report!B1", "=12750*Report!B1");
        if row == "while hidden first" {
            on_the_sheets(&t, |m| {
                m.insert_rows(2, 1, 1).unwrap();
                m.set_user_input(OLD_LINKS, 1, 2, "=12750*Report!B1".into()).unwrap();
            });
            note_a_move(&t, "sheet_insert_rows", 3);
        }
        note_a_change(&t, "sheet_unhide");
        note_a_change(&t, "sheet_hide");
        if row == "while hidden again" {
            on_the_sheets(&t, |m| m.insert_rows(2, 1, 1).unwrap());
            note_a_move(&t, "sheet_insert_rows", 3);
        }
        t.reopen();
        work_out(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, u32::from(row != "never"), 3);
        assert!(!waits && (text == "25500" || row != "never" && text == "#REF!"), "it shows {text}, waiting {waits}; right is 25500");
    });
}

/// Someone opens a workbook with this version and then goes on with 0.6.0, which keeps the notes of this
/// version and does not know them: E1 and E3 with both notes in the file.
#[test]
fn results_a_later_session_of_060_left_behind_are_found() {
    each(&[("E1", (1, 0, 0), "5005500"), ("E3", (2, 1, 0), "18")], |(case, (sheet, row, column), right)| {
        let mut t = written_by_060(case);
        t.wb.conn.execute("INSERT INTO _rf_meta VALUES ('shown_rows', '[]'), ('waiting_cells', '[]')", []).unwrap();
        t.reopen();
        let (text, waits) = seen(&t.wb, sheet, row, column);
        assert!(waits || text == right, "opened, it shows {text} and is not marked");
        work_out(&mut t.wb);
        assert_eq!(seen(&t.wb, sheet, row, column), (right.into(), false), "worked out");
    });
}

/// Longer formulas: `Calc!A1` (5) is lost and `Report!B1` (3) moved down a row. The number is that of the formula
/// as it was typed, or the cell says `#REF!`. What the sheet engine held is taken from this version.
#[test]
fn a_longer_formula_gives_what_it_gave_or_an_error() {
    let formulas = [
        "=SUM(sales[amount])*A1-Report!B1",
        "=(SUM(sales[amount])-A1)*-(Report!B1%)",
        "=IF(SUM(sales[amount])>A1,(A1+2)*Report!B1,-A1)",
        "=IF(A1>Report!B1,SUM(sales[amount])/(A1/Report!B1),1)",
        "=-(SUM(sales[amount])+A1)%*(Report!B1-A1)",
        "=(A1+SUM(sales[amount]))-(Report!B1-A1)^3",
        "=SUM(sales[amount])-(A1-(Report!B1-1))",
        "=(-A1)^2+SUM(sales[amount])-(Report!B1-A1)",
        "=A1%%*SUM(sales[amount])/(Report!B1*A1)",
    ];
    each(&formulas, |formula| {
        let value = |wb: &Workbook, sheet: &str, row: u32, column: u32| wb.sheets().cell_value(&crate::table_formula::CellRef { sheet: sheet.into(), row, column });
        let mut typed = TempWb::new();
        typed.wb.create_table_from_query("sales", "SELECT (i*10)::DOUBLE AS amount FROM range(1,51) t(i)").unwrap();
        typed.wb.with_sheets(|s| s.create("Calc").and_then(|_| s.create("Report")).map(|_| ())).unwrap();
        type_in(&mut typed.wb, OLD_REPORT, 0, 1, "3");
        type_in(&mut typed.wb, OLD_CALC, 0, 0, "5");
        type_in(&mut typed.wb, OLD_CALC, 0, 1, formula);
        work_out(&mut typed.wb);
        let right = match value(&typed.wb, "Calc", 1, 2) { Some(CellValue::Number(n)) => n, other => panic!("typed, it gives {other:?}") };
        let held = typed.wb.sheets().slot_content(1);
        let stored: String = typed.wb.conn.query_row("SELECT formula FROM _rf_table_cells", [], |r| r.get(0)).unwrap();
        assert!(stored.contains("Calc!A1") && stored.contains("Report!B1"), "{stored}");

        let mut t = with_formula(&stored.replace("Calc!A1", "#REF!"), &held);
        on_the_sheets(&t, |m| {
            m.set_user_input(1, 1, 1, "5".into()).unwrap();
            m.set_user_input(2, 1, 2, "3".into()).unwrap();
            m.insert_rows(2, 1, 1).unwrap();
        });
        note_a_move(&t, "sheet_insert_rows", 3);
        t.reopen();
        work_out(&mut t.wb);
        assert!(!seen(&t.wb, OLD_REPORT, 1, 3).1, "it still waits");
        match value(&t.wb, "Report", 2, 4) {
            Some(CellValue::Number(n)) => assert!((n - right).abs() < 1e-6, "it gives {n}; typed, it gave {right}; the engine held {held}"),
            Some(CellValue::Error(e)) => { assert_eq!(e, "#REF!"); eprintln!("{formula}: #REF!, the engine held {held}") }
            other => panic!("it gives {other:?}; typed, it gave {right}"),
        }
    });
}

// ---- After the third review ----

/// Rolling averages over the same column read each of its cells many times. They are few cells all the
/// same: 3,300 here, though the ranges of the averages have 1,100,000 cells between them.
#[test]
fn a_workbook_with_many_rolling_averages_takes_changes() {
    each(&[false, true], |hide| {
        let mut b = Book::new();
        let (report, calc) = (b.report, b.calc);
        let ones: Vec<_> = (0..2200).map(|r| sheet_input(r, 1, "1")).collect();
        let sums: Vec<_> = (0..1100).map(|r| sheet_input(r, 2, &if r == 0 { "=B1".into() } else { format!("=C{r}+AVERAGE(B{}:B{})", r + 1, r + 1000) })).collect();
        b.t.wb.set_sheet_cells(calc, &ones).unwrap();
        b.t.wb.set_sheet_cells(calc, &sums).unwrap();
        type_in(&mut b.t.wb, report, 0, 0, "=SUM(sales[amount])*Calc!C1100");
        if hide {
            b.hide(calc);
        }
        change_record(&mut b.t.wb, "sales", "amount", "5");
        type_in(&mut b.t.wb, report, 5, 5, "1");
        work_out(&mut b.t.wb);
        // The sum of the averages is 1,100 and the total 47000.
        assert_eq!(b.shown(), ["51700000".to_string()], "hidden {hide}");
    });
}

/// Work out what waits, for as long as that ends; what goes on waiting stays marked.
fn work_out_or_leave(wb: &mut Workbook) {
    for _ in 0..10 {
        watch::step("- ask for results");
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        watch::step("- store them");
        wb.store_results(results).unwrap_or_else(|e| panic!("the results were refused: {e:#}"));
    }
}

/// The check at opening fails, for once or again when it is tried again, and then the workbook is changed.
/// No wrong number may be stored as if it were right, and the next opening still finds what it needs.
#[test]
fn a_change_after_a_failed_check_stores_no_wrong_number() {
    // The case, how often the check fails, the cell that shows the result, and what is right after the change.
    each(&[("B2", 1, (1, 1), "25494"), ("B2", 3, (1, 1), "25494"), ("C", 1, (3, 1), "16"), ("C", 3, (3, 1), "16")], |(case, times, (row, column), right)| {
        let mut t = written_by_060(case);
        crate::faults::fail_times("mend", times);
        t.reopen();
        change_record(&mut t.wb, "sales", "amount", "7");
        work_out_or_leave(&mut t.wb);
        crate::faults::reset();
        let fine = |(text, waits): (String, bool)| waits || text == right || text.starts_with('#');
        let shown = seen(&t.wb, OLD_REPORT, row, column);
        assert!(fine(shown.clone()), "after the change it shows {shown:?}; right is {right}");
        t.reopen();
        work_out(&mut t.wb);
        let shown = seen(&t.wb, OLD_REPORT, row, column).0;
        // Of B2 the file says which cell was lost; of C an error is right too.
        assert!(shown == right || (case == "C" && shown == "#REF!"), "opened again it shows {shown}; right is {right}");
    });
}

/// Case D: the circle of 0.6.0 is not known as one when the check failed. Changes are taken all the same.
#[test]
fn a_change_after_a_failed_check_is_not_refused_for_an_old_circle() {
    each(&[()], |()| {
        let mut t = written_by_060("D");
        crate::faults::fail_next("mend");
        t.reopen();
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out_or_leave(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 0, 1);
        assert!(waits || text.starts_with('#'), "B1 is in a circle and shows {text} without a mark");
    });
}

/// An undo step of `Calc` whose cells cannot be read, made at `revision`.
fn unreadable_step(t: &TempWb, revision: u32) {
    let sql = format!(
        "INSERT INTO _rf_steps BY NAME SELECT 100 AS step, 'local' AS actor, 'sheet_set' AS op, 'edit' AS label, 1798689415519 AS at_ms, [{revision}] AS flips, {revision} AS last, true AS done, '[]' AS parts,
         '{{\"touched\":[2],\"moved\":[],\"tabs\":[],\"settings\":[],\"lines\":false,\"reordered\":false,\"formulas\":true,\"names\":false}}' AS sheets, 'not a step'::BLOB AS cells, 0 AS rows_kept, 0 AS cells_kept;"
    );
    t.wb.conn.execute_batch(&sql).unwrap();
}

/// One step that cannot be read may have entered any formula. It does not end the whole check.
#[test]
fn an_unreadable_step_does_not_end_the_check() {
    each(&["a reference to give back", "before the sheet was hidden", "after it was shown again"], |case| {
        let mut t = if case == "a reference to give back" { written_by_060("B2") } else { shown_again_by_060() };
        unreadable_step(&t, if case == "after it was shown again" { 10 } else { 1 });
        t.reopen();
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out(&mut t.wb);
        match case {
            "a reference to give back" => assert_eq!(seen(&t.wb, OLD_REPORT, 1, 1), ("25500".into(), false)),
            // It came too early to have entered the formula after the row moved: the address is stale.
            "before the sheet was hidden" => {
                let text = seen(&t.wb, OLD_REPORT, 3, 1).0;
                assert!(text == "16" || text == "#REF!", "B4 shows {text}; right is 16");
            }
            // It may have entered this very formula, which is then right as it is.
            _ => assert_eq!(seen(&t.wb, OLD_REPORT, 3, 1), ("0".into(), false)),
        }
    });
}

/// Case D with 201,000 formulas of `Calc` before the total in what `Report!B1` reads. That is more than are
/// followed, so the circle is not found that way.
fn far_circle() -> TempWb {
    let t = written_by_060("D");
    on_the_sheets(&t, |m| {
        for row in 1..=1005 {
            for column in 11..=210 {
                m.set_user_input(1, row, column, "=0".into()).unwrap();
            }
        }
        m.set_user_input(2, 1, 2, format!("=0*SUM(Calc!{MANY})+Calc!A1")).unwrap();
    });
    t
}

/// Guard for the fixture: the circle is out of reach, or the two tests below show nothing.
fn is_far(wb: &Workbook) {
    let cell = crate::links::cells_read("Report!B1");
    let found = wb.sheets().slots_feeding(&cell, &[]);
    assert!(found.partly && found.slots.is_empty(), "the circle is found by following the cells");
}

/// Only the circle itself is an error. A formula that reads it and can do without gives its number.
#[test]
fn a_formula_that_only_reads_a_far_circle_gives_its_own_number() {
    // 9 s alone. On a loaded laptop it took 75 s, all of it work.
    each_within(180, &[()], |()| {
        let mut t = far_circle();
        // `Report!F1`, which was there when 0.6.0 wrote the file. The ids add up to 15.
        on_the_sheets(&t, |m| m.set_user_input(2, 1, 6, "=_rf_links!$B$2".into()).unwrap());
        t.wb.conn.execute_batch("INSERT INTO _rf_table_cells (slot, formula) VALUES (2, 'IFERROR(Report!B1,0)+SUM(offers[id])');").unwrap();
        t.reopen();
        is_far(&t.wb);
        let both = |wb: &Workbook| (seen(wb, OLD_REPORT, 0, 1).0, seen(wb, OLD_REPORT, 0, 5));
        work_out(&mut t.wb);
        let marked = both(&t.wb);
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out(&mut t.wb);
        let right = ("#CIRC!".to_string(), ("15".to_string(), false));
        assert_eq!([marked, both(&t.wb)], [right.clone(), right], "once the circle is marked, and after a change");
    });
}

/// The same circle, worked out in the background instead of within the change.
#[test]
fn results_of_a_far_circle_are_not_refused_in_the_background() {
    // 9 s alone. On a loaded laptop it took 81 s, all of it work.
    each_within(180, &["as opened", "after a change"], |when| {
        let mut t = far_circle();
        t.reopen();
        is_far(&t.wb);
        t.wb.put_off_above = Some(0);
        if when == "after a change" {
            change_record(&mut t.wb, "offers", "id", "7");
        }
        work_out_or_leave(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 0, 1);
        assert!(waits || text.starts_with('#'), "B1 is in a circle and shows {text} without a mark");
    });
}

/// The circle goes through the last cell of a range, behind more than a million cells of ranges that hold
/// only numbers (201,000 different ones). It refuses no change.
#[test]
fn a_circle_behind_ranges_of_plain_numbers_does_not_refuse_changes() {
    each(&[()], |()| {
        let t = written_by_060("D");
        on_the_sheets(&t, |m| {
            fill_many(m, 2);
            m.set_user_input(2, 1005, 210, "=Calc!A1".into()).unwrap();
            let sums: Vec<String> = [1004, 1003, 1002, 1001, 1005].iter().map(|row| format!("SUM($K$1:$HB${row})")).collect();
            m.set_user_input(2, 1, 2, format!("={}", sums.join("+"))).unwrap();
        });
        let mut t = t;
        t.reopen();
        type_in(&mut t.wb, OLD_REPORT, 9, 5, "1");
        work_out(&mut t.wb);
        let (text, waits) = seen(&t.wb, OLD_REPORT, 0, 1);
        assert!(waits || text.starts_with('#'), "B1 is in a circle and shows {text} without a mark");
    });
}

/// The file whose number comes from a stale address, with a step that cannot be read at all. Then neither the
/// check at opening nor the look at what must be held back can tell which numbers are wrong, so every formula
/// over a Table is held back: none is worked out from the wrong cell and shown as if it were right.
#[test]
fn every_total_is_held_back_when_the_steps_cannot_be_read() {
    each(&["changed", "changed twice", "the Table changed", "worked out"], |case| {
        use watch::step;
        step("make the file of 0.6.0");
        let mut t = shown_again_by_060();
        step("break a step");
        t.wb.conn
            .execute_batch(
                "ALTER TABLE _rf_steps ALTER COLUMN parts DROP NOT NULL;
                 INSERT INTO _rf_steps BY NAME SELECT * REPLACE (1000 AS step, NULL AS parts) FROM _rf_steps WHERE step = 9;",
            )
            .unwrap();
        step("open it");
        t.reopen();
        assert!(t.wb.unmended.is_some(), "the check failed");
        let told = |wb: &Workbook, when: &str| {
            let (text, waits) = seen(wb, OLD_REPORT, 3, 1);
            assert!(waits || text == "16" || text == "#REF!", "{when}: B4 shows {text} without a mark; right is 16");
        };
        step("read the cell");
        told(&t.wb, "opened");
        step("change something");
        match case {
            "worked out" => {}
            "the Table changed" => change_record(&mut t.wb, "sales", "amount", "7"),
            _ => type_in(&mut t.wb, OLD_REPORT, 9, 5, "1"),
        }
        if case == "changed twice" {
            step("change it again");
            type_in(&mut t.wb, OLD_REPORT, 9, 5, "2");
        }
        step("read the cell after that");
        told(&t.wb, "after that");
        step("work out what waits");
        work_out_or_leave(&mut t.wb);
        step("read the cell, worked out");
        told(&t.wb, "worked out");
        step("take the broken step away");
        // Once the steps can be read the address is found.
        t.wb.conn.execute("DELETE FROM _rf_steps WHERE parts IS NULL", []).unwrap();
        step("open it again");
        t.reopen();
        step("work out what waits, checked");
        work_out(&mut t.wb);
        step("read the cell, checked");
        let (text, waits) = seen(&t.wb, OLD_REPORT, 3, 1);
        assert!(!waits && (text == "16" || text == "#REF!"), "checked, B4 shows {text}, waiting {waits}; right is 16");
    });
}
