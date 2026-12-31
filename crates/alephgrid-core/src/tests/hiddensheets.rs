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

fn pivot(source: PivotSource, by: &str, sum: &str) -> PivotSpec {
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
