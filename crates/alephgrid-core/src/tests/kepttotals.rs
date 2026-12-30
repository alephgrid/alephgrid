//! Totals kept between changes (`formula_route::carry`): one kept for a filter or a sort that is
//! not on now must be as right as the one shown (#281), and after an edit of one cell the totals
//! that formulas show now are adjusted, not read from the Table again (#278).
//!
//! What a formula must show is worked out here from the rows the grid shows, never from another
//! formula: a formula typed to compare with could get the same kept total.
use super::*;
use serde_json::json;

/// Where the formulas stand: beside the Table, with room for a calculated column.
const COLUMN: u32 = 8;

/// Formulas over `sales`, in the order of [`expected`]. All but the last two read by address, so
/// they follow the filter; those two read whole columns by name and do not.
const FORMULAS: [&str; 13] = [
    "=SUM(B2:B50)",
    "=SUM(C:C)",
    "=COUNT(B:B)",
    "=COUNTA(D2:D50)",
    "=AVERAGE(B2:B50)",
    "=SUMIFS(C2:C50,D2:D50,\"x\")",
    "=COUNTIFS(D2:D50,\"x\",B2:B50,\">20\")",
    // Rows of the range below the last record are blank too.
    "=COUNTIF(D2:D50,\"\")",
    // The column's name is a cell of the range.
    "=COUNTIF(A:A,\"kind\")",
    "=MAX(B2:B50)",
    "=B2+0",
    "=SUM(sales[amount])",
    "=COUNTIFS(sales[note],\"x\")",
];

/// What the formulas must show for the rows `shown` in the grid and `every` record: columns
/// kind, amount, qty, note. `None` is a division by zero.
fn expected(shown: &[Vec<Value>], every: &[Vec<Value>]) -> Vec<Option<f64>> {
    let amounts: Vec<f64> = shown.iter().filter_map(|r| number(&r[1])).collect();
    let is_x = |r: &&Vec<Value>| r[3].as_str() == Some("x");
    let notes = shown.iter().filter(|r| !r[3].is_null()).count() as f64;
    let sum: f64 = amounts.iter().sum();
    vec![
        Some(sum),
        Some(shown.iter().filter_map(|r| number(&r[2])).sum()),
        Some(amounts.len() as f64),
        Some(notes),
        (!amounts.is_empty()).then(|| sum / amounts.len() as f64),
        Some(shown.iter().filter(is_x).filter_map(|r| number(&r[2])).sum()),
        Some(shown.iter().filter(is_x).filter(|r| number(&r[1]).is_some_and(|n| n > 20.0)).count() as f64),
        Some(49.0 - notes),
        Some(1.0),
        Some(amounts.iter().copied().fold(0.0, f64::max)),
        Some(shown.first().and_then(|r| number(&r[1])).unwrap_or(0.0)),
        Some(every.iter().filter_map(|r| number(&r[1])).sum()),
        Some(every.iter().filter(is_x).count() as f64),
    ]
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// The records most tests use, by record id. Kind `a`: 0 and 4, `b`: 1 and 2, `c`: 3 and 5.
const ROWS: &str = "SELECT * FROM (VALUES
    ('a', 10.0::DOUBLE, 1, 'x'), ('b', 120.0, 2, 'y'), ('b', 80.0, 3, 'x'),
    ('c', 5.0, 4, 'y'), ('a', 7.0, 5, NULL), ('c', 300.0, 6, 'x')) v(kind, amount, qty, note)";

fn all_of() -> ViewSpec {
    spec("sales")
}

fn where_is(column: &str, op: FilterOp, value: Value) -> ViewSpec {
    ViewSpec { filters: vec![Filter { column: column.into(), op, value }], ..spec("sales") }
}

fn kind(k: &str) -> ViewSpec {
    where_is("kind", FilterOp::Eq, json!(k))
}

/// The largest amount first.
fn largest_first() -> ViewSpec {
    ViewSpec { sort: vec![SortKey { column: "amount".into(), desc: true }], ..spec("sales") }
}

/// The Table `sales` at A1 of its sheet, and formulas beside it.
struct Book {
    t: TempWb,
    sheet: u32,
    /// A view of every record, for edits of records the filter does not show.
    whole: u64,
}

impl Book {
    fn new(rows: &str) -> Book {
        let mut t = TempWb::new();
        t.wb.create_table_from_query("sales", rows).unwrap();
        let sheet = t.wb.sheet_table("sales").unwrap().unwrap().sheet;
        let whole = t.wb.open_view(spec("sales")).unwrap().view_id;
        Book { t, sheet, whole }
    }

    /// With [`FORMULAS`] in the first rows of [`COLUMN`].
    fn with_formulas(rows: &str) -> Book {
        let mut b = Book::new(rows);
        b.enter(&FORMULAS);
        b
    }

    fn enter(&mut self, formulas: &[&str]) {
        let cells: Vec<SheetInput> = formulas.iter().enumerate().map(|(i, f)| sheet_input(i as u32, COLUMN, f)).collect();
        self.t.wb.set_sheet_cells(self.sheet, &cells).unwrap();
        settle(&mut self.t);
    }

    /// The Table's own view, which the grid shows.
    fn grid(&self) -> u64 {
        self.t.wb.shared.table_view("sales").id
    }

    /// Set the filter and sort everyone sees, and read the rows as the grid does.
    fn show(&mut self, view: ViewSpec) {
        self.t.wb.set_table_view("sales", view).unwrap();
        settle(&mut self.t);
        self.t.wb.view_info(self.grid()).unwrap();
    }

    /// Set a cell of a record, whether the filter shows it or not. Empty text clears it.
    fn set(&mut self, record: i64, column: &str, value: &str) {
        let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
        self.t.wb.edit(self.whole, &[one]).unwrap();
        settle(&mut self.t);
    }

    fn text(&self, row: u32) -> String {
        cell_text(&self.t.wb, self.sheet, row, COLUMN).unwrap_or_default()
    }

    /// Every one of [`FORMULAS`] shows what the rows in the grid say.
    fn check(&self, when: &str) {
        let (shown, every) = (all_rows(&self.t.wb, self.grid()), all_rows(&self.t.wb, self.whole));
        for (i, (formula, want)) in FORMULAS.iter().zip(expected(&shown, &every)).enumerate() {
            let got = self.text(i as u32);
            match want {
                None => assert_eq!(got, "#DIV/0!", "{when}: {formula}"),
                Some(want) => assert!(got.parse::<f64>().is_ok_and(|n| (n - want).abs() < 1e-6), "{when}: {formula} shows {got:?}, the rows say {want}"),
            }
        }
    }

    /// Look at each view in turn; every formula is right in each.
    fn check_each(&mut self, views: &[ViewSpec], when: &str) {
        for v in views {
            self.show(v.clone());
            self.check(&format!("{when}, then shown with filters {:?} and sort {:?}", v.filters, v.sort));
        }
    }
}

/// Work out what waits, as the server's task does.
fn settle(t: &mut TempWb) {
    while t.wb.waiting_cells() > 0 {
        let results = t.wb.reader().unwrap().waiting_results().unwrap().expect("something waits");
        t.wb.store_results(results).unwrap();
    }
}

// ------------------------------------------------------- #281: totals kept for other filters

/// The steps of the report.
#[test]
fn issue_281_a_total_kept_for_a_filter_is_right_after_an_edit_under_another() {
    let mut b = Book::new("SELECT * FROM (VALUES ('a', 10.0::DOUBLE), ('b', 120.0), ('b', 80.0)) v(kind, amount)");
    b.show(kind("b"));
    b.enter(&["=SUM(B2:B50)"]);
    assert_eq!(b.text(0), "200");
    b.show(kind("a"));
    assert_eq!(b.text(0), "10");
    let grid = b.grid();
    b.t.wb.edit(grid, &[edit(0, "amount", "11")]).unwrap();
    assert_eq!(b.text(0), "11");
    b.show(kind("b"));
    assert_eq!(b.text(0), "200", "no row of this filter was changed");
    b.show(kind("a"));
    assert_eq!(b.text(0), "11");
}

/// Totals kept for three filters and for no filter, with an edit under each in turn: also where
/// results are worked out after the change, as for large Tables.
#[test]
fn issue_281_totals_of_every_filter_are_right_after_an_edit_under_each() {
    for put_off in [None, Some(0)] {
        let mut b = Book::with_formulas(ROWS);
        b.t.wb.put_off_results(put_off);
        let views = [kind("a"), kind("b"), kind("c"), all_of()];
        b.check_each(&views, "before any edit");
        for (under, record) in [("a", 0), ("b", 1), ("c", 3)] {
            for (column, value) in [("amount", "41"), ("qty", "9"), ("note", ""), ("note", "x"), ("amount", ""), ("amount", "23.5")] {
                b.show(kind(under));
                b.set(record, column, value);
                let when = format!("put off {put_off:?}, {column} of a {under} row set to {value:?}");
                b.check(&when);
                b.check_each(&views, &when);
            }
        }
    }
}

/// With no filter on, an edit is no part of a total kept for a filter without its row.
#[test]
fn issue_281_an_edit_without_a_filter_leaves_other_filters_totals_right() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.check("before");
    b.show(all_of());
    b.set(0, "amount", "11");
    b.check_each(&[kind("b"), kind("a"), all_of()], "a row of kind a changed with no filter on");
}

/// The other way round: a record the filter hides is still part of the total without a filter.
#[test]
fn issue_281_an_edit_of_a_hidden_record_reaches_the_total_without_a_filter() {
    let mut b = Book::with_formulas(ROWS);
    b.check("before");
    b.show(kind("b"));
    b.set(3, "amount", "6");
    b.check("a row of kind c changed under filter b");
    b.check_each(&[all_of(), kind("c"), kind("b")], "a row of kind c changed under filter b");
}

/// The edited column is the filter's, but of a filter that is not on now. The totals of the other
/// columns change as well: the row comes or goes with all its cells.
#[test]
fn issue_281_a_row_that_moves_between_filters_that_are_not_on() {
    let large = where_is("amount", FilterOp::Gt, json!(50));
    let views = [kind("a"), kind("b"), large.clone(), all_of()];
    for under in [all_of(), large] {
        let mut b = Book::with_formulas(ROWS);
        b.check_each(&views, "before");
        for (record, to) in [(0, "b"), (1, "a"), (2, "c"), (0, "a")] {
            b.show(under.clone());
            b.set(record, "kind", to);
            b.check_each(&views, &format!("record {record} became {to} under {:?}", under.filters));
        }
    }
}

/// A filter by amount, and an edit of an amount under a filter by kind.
#[test]
fn issue_281_an_edit_of_the_column_another_filter_goes_by() {
    let views = [where_is("amount", FilterOp::Gt, json!(50)), kind("a"), all_of()];
    let mut b = Book::with_formulas(ROWS);
    b.check_each(&views, "before");
    for value in ["60", "12", ""] {
        b.show(kind("a"));
        b.set(0, "amount", value);
        b.check_each(&views, &format!("amount of record 0 set to {value:?} under filter a"));
    }
}

/// The filter goes by a calculated column, and the edit is of a column that one is made from.
#[test]
fn issue_281_a_filter_by_a_calculated_column_that_is_not_on() {
    let mut b = Book::new(ROWS);
    // 10, 60, 26.67, 1.25, 1.4 and 50.
    b.t.wb.add_formula_column_as("sales", "rate", "=[@amount]/[@qty]", FormulaLanguage::Sheet).unwrap();
    let high = where_is("rate", FilterOp::Gt, json!(55));
    b.show(high.clone());
    b.enter(&["=SUM(B2:B50)"]);
    assert_eq!(b.text(0), "120");
    b.show(kind("a"));
    b.set(2, "qty", "1");
    assert_eq!(b.text(0), "17");
    b.show(high);
    assert_eq!(b.text(0), "200", "the rate of record 2 is 80 now");
}

/// A total of the first rows, a single cell and the place of a match go by the order of rows. An
/// edit while another order is on can change it.
#[test]
fn issue_281_an_edit_of_the_column_another_sort_goes_by() {
    let mut b = Book::new(ROWS);
    b.show(largest_first());
    b.enter(&["=C2+0", "=SUM(C2:C3)", "=MATCH(\"x\",D2:D50,0)", "=SUM(B2:B50)"]);
    let now = |b: &Book| (0..4).map(|r| b.text(r)).collect::<Vec<_>>();
    // 300 (6, x), 120 (2, y), 80 (3, x), …
    assert_eq!(now(&b), ["6", "8", "1", "522"]);
    b.show(all_of());
    assert_eq!(now(&b), ["1", "3", "1", "522"]);
    b.set(3, "amount", "500");
    assert_eq!(now(&b), ["1", "3", "1", "1017"]);
    b.show(largest_first());
    // 500 (4, y), 300 (6, x), 120 (2, y), …
    assert_eq!(now(&b), ["4", "10", "2", "1017"]);
}

/// The last number of a filter goes while another filter is on, and comes back.
#[test]
fn issue_281_the_only_numbers_of_a_filter_go_and_come_back() {
    let mut b = Book::with_formulas(ROWS);
    let views = [kind("a"), kind("b")];
    b.check_each(&views, "before");
    for (first, second) in [("", ""), ("3", ""), ("3", "4")] {
        b.show(kind("b"));
        b.set(0, "amount", first);
        b.set(4, "amount", second);
        b.check_each(&views, &format!("amounts of kind a set to {first:?} and {second:?} under filter b"));
    }
}

/// An agent writes a cell of the Table where it sees it, under the filter that is on.
#[test]
fn issue_281_an_agents_write_under_another_filter() {
    let mut b = Book::with_formulas(ROWS);
    let views = [kind("b"), kind("a")];
    b.check_each(&views, "before");
    let sheet = b.t.wb.sheets().info(b.sheet).unwrap().name;
    // B2, the amount of the first row of kind a.
    let ops = [SheetOp::WriteCells { sheet, cells: vec![CellWrite { row: 1, column: 1, value: "11".into() }] }];
    let change = AgentChange { ops: &ops, id: None, actor: "user:a", writer: "agent:1", agent: "bot", run: None, label: "set an amount", summary: "set an amount".into(), taint: &[] };
    let (_, done) = b.t.wb.change_by_agent(change, |_, _, _| Ok(true)).unwrap();
    assert!(done.is_some());
    assert_eq!(b.text(0), "18", "11 and 7");
    b.check_each(&views, "an agent set an amount under filter a");
}

/// 200 edits, filter changes and undos in a fixed order that looks random. After each, every
/// formula shows what the rows in the grid say.
#[test]
fn issue_281_every_formula_is_right_through_200_mixed_changes() {
    let mut b = Book::with_formulas(
        "SELECT ['a', 'b', 'c'][1 + i % 3] AS kind, (i * 70)::DOUBLE AS amount, (i % 5 + 1)::INTEGER AS qty,
                CASE WHEN i % 4 = 0 THEN NULL ELSE ['x', 'y'][1 + i % 2] END AS note FROM range(12) r(i)",
    );
    let by_quantity = ViewSpec { sort: vec![SortKey { column: "qty".into(), desc: true }], ..kind("b") };
    let views = [kind("a"), by_quantity, where_is("amount", FilterOp::Gt, json!(500))];
    b.check_each(&views, "before");
    let base = b.t.wb.steps(1).unwrap().undo.unwrap().step;
    let mut state = 281u64;
    let mut pick = |n: u64| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) % n
    };
    for step in 0..200 {
        let record = pick(12) as i64;
        let did = match pick(10) {
            0..=3 => {
                let value = if pick(6) == 0 { String::new() } else { pick(1000).to_string() };
                b.set(record, "amount", &value);
                format!("amount of {record} = {value:?}")
            }
            4 => {
                let value = pick(9).to_string();
                b.set(record, "qty", &value);
                format!("qty of {record} = {value}")
            }
            5 => {
                let value = ["x", "y", ""][pick(3) as usize];
                b.set(record, "note", value);
                format!("note of {record} = {value:?}")
            }
            6 => {
                let value = ["a", "b", "c"][pick(3) as usize];
                b.set(record, "kind", value);
                format!("kind of {record} = {value}")
            }
            7 | 8 => {
                let now = b.t.wb.sheet_table("sales").unwrap().unwrap().view;
                let at = views.iter().position(|v| *v == now).unwrap();
                let next = (at + 1 + pick(2) as usize) % views.len();
                b.show(views[next].clone());
                format!("view {next}")
            }
            _ if b.t.wb.steps(1).unwrap().undo.is_some_and(|s| s.step > base) => {
                b.t.wb.undo_step(None, false).unwrap().unwrap();
                "undo".to_string()
            }
            _ => "nothing".to_string(),
        };
        b.check(&format!("change {step}, {did}"));
    }
    b.check_each(&views, "at the end");
}

// ------------------------------------- rows that stay shown after they left the filter
//
// Rows keep their place in a filtered grid until the filter is set again or records come or go
// (docs/COLLABORATION.md, `generation`), and an address reads what is shown.

/// A total read while a row that left the filter was still shown is not that filter's total once
/// the filter is set again and the row is gone.
#[test]
fn a_total_that_counted_a_row_still_shown_is_not_kept_for_the_filter() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    b.check("a shown row left the filter");
    // The formula reads the rows shown now.
    b.enter(&FORMULAS);
    b.check("typed again");
    b.check_each(&[kind("c"), kind("b")], "a row left filter b");
}

/// An edit of a row that is still shown, though the filter would no longer keep it, counts.
#[test]
fn an_edit_of_a_row_still_shown_reaches_the_totals() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    b.enter(&FORMULAS);
    b.check("a shown row left the filter");
    b.set(1, "amount", "130");
    b.check("its amount was changed while it was still shown");
}

// ------------------------------------------------------- right before #281 is fixed, and after

#[test]
fn edits_that_reach_no_kept_total_leave_them_right() {
    let mut b = Book::with_formulas(ROWS);
    let views = [kind("a"), kind("b")];
    b.check_each(&views, "before");
    // A row that no filter seen so far keeps.
    b.show(kind("a"));
    b.set(3, "amount", "77");
    b.check_each(&views, "an amount of kind c");
    // A column most of the formulas do not read, in a row of the filter that is on.
    let mut b = Book::new(ROWS);
    b.show(kind("b"));
    b.enter(&["=SUM(B2:B50)", "=SUM(C2:C50)"]);
    b.show(kind("a"));
    b.set(0, "note", "z");
    assert_eq!((b.text(0), b.text(1)), ("17".into(), "6".into()));
    b.show(kind("b"));
    assert_eq!((b.text(0), b.text(1)), ("200".into(), "5".into()));
}

/// The filter that is on goes by the edited column.
#[test]
fn a_row_that_moves_under_a_filter_by_the_edited_column() {
    let mut b = Book::with_formulas(ROWS);
    let views = [kind("a"), kind("b"), kind("c"), all_of()];
    b.check_each(&views, "before");
    for (under, record, to) in [("b", 1, "a"), ("b", 0, "b"), ("c", 4, "b"), ("a", 1, "b")] {
        b.show(kind(under));
        b.set(record, "kind", to);
        let when = format!("record {record} became {to} under filter {under}");
        b.check(&when);
        b.check_each(&views, &when);
    }
}

/// A sort alone changes no total of all rows.
#[test]
fn an_edit_under_a_sort_moves_the_totals_of_all_rows() {
    let mut b = Book::with_formulas(ROWS);
    b.show(largest_first());
    b.check("sorted");
    b.set(3, "qty", "40");
    b.check("a quantity under a sort by amount");
    b.set(3, "amount", "500");
    b.check("an amount under a sort by amount");
    b.check_each(&[all_of(), largest_first()], "after edits under a sort");
}

/// A whole column by name reads every record, whatever the filter, and follows every edit.
#[test]
fn whole_columns_by_name_do_not_follow_the_filter() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])", "=COUNT(sales[amount])", "=SUMIFS(sales[amount],sales[kind],\"b\")", "=SUM(B2:B50)"]);
    let now = |b: &Book| (0..4).map(|r| b.text(r)).collect::<Vec<_>>();
    assert_eq!(now(&b), ["522", "6", "200", "522"]);
    b.show(kind("a"));
    assert_eq!(now(&b), ["522", "6", "200", "17"]);
    // Shown and hidden records.
    b.set(0, "amount", "11");
    assert_eq!(now(&b), ["523", "6", "200", "18"]);
    b.set(1, "amount", "121");
    assert_eq!(now(&b), ["524", "6", "201", "18"]);
    b.set(5, "amount", "");
    assert_eq!(now(&b), ["224", "5", "201", "18"]);
    b.set(5, "kind", "b");
    b.set(5, "amount", "9");
    assert_eq!(now(&b), ["233", "6", "210", "18"]);
}

/// A number column holds no text, so a number becomes an error only in a calculated column.
#[test]
fn values_that_become_errors_show_in_the_filters_that_have_them() {
    let mut b = Book::new(ROWS);
    b.t.wb.add_formula_column_as("sales", "rate", "=[@amount]/[@qty]", FormulaLanguage::Sheet).unwrap();
    b.enter(&["=SUM(E2:E50)"]);
    b.show(kind("b"));
    let rate = |b: &Book| b.text(0).parse::<f64>().unwrap();
    assert!((rate(&b) - (60.0 + 80.0 / 3.0)).abs() < 1e-6);
    b.show(kind("a"));
    b.set(0, "qty", "0");
    assert_eq!(b.text(0), "#DIV/0!");
    b.show(kind("b"));
    assert!((rate(&b) - (60.0 + 80.0 / 3.0)).abs() < 1e-6);
    b.show(all_of());
    assert_eq!(b.text(0), "#DIV/0!");
    b.show(kind("b"));
    b.set(0, "qty", "1");
    b.show(kind("a"));
    assert!((rate(&b) - 11.4).abs() < 1e-6);
}

#[test]
fn text_in_a_number_column_is_refused_and_no_total_changes() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.show(kind("a"));
    let grid = b.grid();
    assert!(b.t.wb.edit(grid, &[edit(0, "amount", "many")]).is_err());
    b.check_each(&[kind("a"), kind("b"), all_of()], "after a refused edit");
}

/// An undo, a redo and a change by SQL adjust no kept total: each is worked out again.
#[test]
fn undo_redo_and_sql_changes_leave_every_filter_right() {
    let mut b = Book::with_formulas(ROWS);
    let views = [kind("b"), kind("c"), all_of(), kind("a")];
    b.check_each(&views, "before");
    b.set(0, "amount", "11");
    b.t.wb.undo_step(None, false).unwrap().unwrap();
    b.check("undone");
    b.check_each(&views, "undone");
    b.set(0, "amount", "12");
    b.t.wb.undo_step(None, false).unwrap().unwrap();
    b.t.wb.undo_step(None, true).unwrap().unwrap();
    b.check("done again");
    b.check_each(&views, "done again");
    b.t.wb.sql_change("UPDATE sales SET amount = 13 WHERE qty = 1", &[]).unwrap();
    b.check("changed by SQL");
    b.check_each(&views, "changed by SQL");
    b.t.wb.sql_change("UPDATE sales SET kind = 'b' WHERE qty = 1", &[]).unwrap();
    b.check_each(&views, "moved by SQL");
}

// ------------------------------------------------------- #278: which totals are adjusted

/// The regions in the order of the records: the names of `East` and `West` are shorter.
const REGIONS: [&str; 4] = ["North", "South", "East", "West"];

/// `sales` with one record for each region and product, and a sheet with a region in B1 and one
/// `SUMIFS` for each product in column D. Every read of the Table is put off, so a value that is
/// not adjusted within the change shows as a waiting cell.
fn report(products: usize) -> (TempWb, u32) {
    let mut t = TempWb::new();
    let rows = format!(
        "SELECT ['North', 'South', 'East', 'West'][1 + i // {products}] AS region, 'p' || lpad(CAST(i % {products} AS VARCHAR), 3, '0') AS product, i::DOUBLE AS amount FROM range({}) r(i)",
        products * REGIONS.len()
    );
    t.wb.create_table_from_query("sales", &rows).unwrap();
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.put_off_results(Some(0));
    choose(&mut t, s, "South");
    let cells: Vec<SheetInput> = (0..products).map(|p| sheet_input(p as u32, 3, &format!("=SUMIFS(sales[amount],sales[region],$B$1,sales[product],\"p{p:03}\")"))).collect();
    t.wb.set_sheet_cells(s, &cells).unwrap();
    settle(&mut t);
    (t, s)
}

fn choose(t: &mut TempWb, s: u32, region: &str) {
    t.wb.set_sheet_cells(s, &[sheet_input(0, 1, region)]).unwrap();
    settle(t);
}

/// Set the amount of a region and product.
fn sell(t: &mut TempWb, products: usize, region: &str, product: usize, amount: &str) {
    let row = REGIONS.iter().position(|r| *r == region).unwrap() * products + product;
    let view = t.wb.shared.table_view("sales").id;
    t.wb.edit(view, &[edit(row as u64, "amount", amount)]).unwrap();
}

/// Every formula shows the amount of its product in `region`.
fn check_report(t: &TempWb, s: u32, products: usize, region: &str) {
    let sql = format!("SELECT coalesce(sum(amount), 0) FROM sales WHERE region = '{region}' GROUP BY product ORDER BY product");
    let want = t.wb.run_query(&sql, &[], products + 1).unwrap().rows;
    assert_eq!(want.len(), products);
    for (p, want) in want.iter().enumerate() {
        let got = cell_text(&t.wb, s, p as u32, 3).unwrap_or_default();
        assert_eq!(got.parse::<f64>().ok(), number(&want[0]), "{region}, product {p}");
    }
}

/// The steps of the report: the input goes through every region and back, then a cell changes.
#[test]
fn issue_278_the_totals_in_use_are_adjusted_and_not_old_ones() {
    let (mut t, s) = report(100);
    for region in ["North", "East", "West", "South"] {
        choose(&mut t, s, region);
    }
    check_report(&t, s, 100, "South");
    // The old totals must not come first at any later edit either.
    for (product, amount) in [(7, "5000"), (8, "1.5"), (7, "")] {
        sell(&mut t, 100, "South", product, amount);
        assert_eq!(t.wb.waiting_cells(), 0, "amount = {amount:?}: the Table is not read again");
        check_report(&t, s, 100, "South");
    }
}

/// More formulas than are adjusted one by one today: the rest needs the changed rows only.
#[test]
fn issue_278_more_totals_in_use_than_the_limit_are_adjusted_too() {
    let (mut t, s) = report(200);
    sell(&mut t, 200, "South", 7, "5000");
    assert_eq!(t.wb.waiting_cells(), 0, "the Table is not read again");
    check_report(&t, s, 200, "South");
}

/// Few enough totals, all of them in use or kept: adjusted today as well.
#[test]
fn few_kept_totals_are_all_adjusted() {
    let (mut t, s) = report(30);
    for region in ["North", "East", "West", "South"] {
        choose(&mut t, s, region);
    }
    sell(&mut t, 30, "South", 7, "5000");
    assert_eq!(t.wb.waiting_cells(), 0, "the Table is not read again");
    check_report(&t, s, 30, "South");
}

/// Whichever totals are adjusted, those that are not are read again: all are right, with fewer
/// formulas than the limit and with more, for the region in use and for one chosen again.
#[test]
fn totals_are_right_whether_adjusted_or_read_again() {
    for products in [100, 200] {
        let (mut t, s) = report(products);
        for region in ["North", "East", "West", "South"] {
            choose(&mut t, s, region);
        }
        for (region, amount) in [("South", "5000"), ("East", "0.5"), ("South", "")] {
            sell(&mut t, products, region, 7, amount);
            settle(&mut t);
            check_report(&t, s, products, "South");
        }
        for region in ["East", "North", "West", "South"] {
            choose(&mut t, s, region);
            check_report(&t, s, products, region);
        }
    }
}

// ------------------------------------------------- adjusted, not read again, for every view

/// Set a cell of a record and the view everyone sees in one change, in either order.
fn set_and_show(b: &mut Book, (record, column, value): (i64, &str, &str), view: &ViewSpec, view_first: bool) {
    let whole = b.whole;
    let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
    let m = Mutation { id: None, op: "both", actor: None, summary: "a cell and the view".into() };
    b.t.wb.mutate(m, None, |wb| {
        if view_first {
            wb.set_table_view("sales", view.clone())?;
        }
        wb.edit(whole, &[one])?;
        if !view_first {
            wb.set_table_view("sales", view.clone())?;
        }
        Ok(Value::Null)
    }).unwrap();
    settle(&mut b.t);
    b.t.wb.view_info(b.grid()).unwrap();
}

/// The view and a cell change in one step: what is kept for the view before is not judged by the
/// one after.
#[test]
fn a_view_and_a_cell_changed_in_one_step_leave_every_filter_right() {
    let views = [kind("a"), kind("b"), largest_first(), all_of()];
    for put_off in [None, Some(0)] {
        for view_first in [false, true] {
            let mut b = Book::with_formulas(ROWS);
            b.t.wb.put_off_results(put_off);
            b.check_each(&views, "before");
            // Amounts, and kinds, which move the record to another filter.
            for cell in [(0, "amount", "41"), (0, "kind", "b"), (3, "amount", "900"), (1, "kind", "a")] {
                for (now, next) in [(0, 1), (1, 2), (2, 3), (3, 0)] {
                    b.show(views[now].clone());
                    set_and_show(&mut b, cell, &views[next], view_first);
                    let when = format!("put off {put_off:?}, view first {view_first}, {cell:?}, from view {now} to {next}");
                    b.check(&when);
                    b.check_each(&views, &when);
                    b.set(0, "kind", "a");
                    b.set(1, "kind", "b");
                }
            }
        }
    }
}

/// A Table whose name has capitals: its totals were always read again.
#[test]
fn totals_of_a_table_with_capitals_in_its_name_are_adjusted() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("Sales", "SELECT i::DOUBLE AS amount FROM range(100) r(i)").unwrap();
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.put_off_results(Some(0));
    t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "=SUM(Sales[amount])")]).unwrap();
    settle(&mut t);
    assert_eq!(cell_text(&t.wb, s, 0, 0).unwrap(), "4950");
    let view = t.wb.shared.table_view("Sales").id;
    for (value, total) in [("1000", "5950"), ("", "4950"), ("7", "4957")] {
        t.wb.edit(view, &[edit(0, "amount", value)]).unwrap();
        assert_eq!(t.wb.waiting_cells(), 0, "the Table is not read again");
        assert_eq!(cell_text(&t.wb, s, 0, 0).unwrap(), total);
    }
}

/// 100 totals by address over 6,000 records: an edit under a filter reads nothing again, not for
/// that filter and not while a row that left it is still shown.
#[test]
fn an_edit_under_a_filter_reads_nothing_again() {
    let mut b = Book::new("SELECT ['a', 'b', 'c'][1 + i % 3] AS kind, i::DOUBLE AS amount, (i % 100)::INTEGER AS qty, 'n' AS note FROM range(6000) r(i)");
    b.t.wb.put_off_results(Some(0));
    b.show(kind("a"));
    let formulas: Vec<String> = (0..100).map(|q| format!("=SUMIFS(B2:B7000,C2:C7000,{q})")).collect();
    b.enter(&formulas.iter().map(String::as_str).collect::<Vec<_>>());
    let check = |b: &Book, when: &str| {
        let shown = all_rows(&b.t.wb, b.grid());
        for q in 0..100 {
            let want: f64 = shown.iter().filter(|r| number(&r[2]) == Some(q as f64)).filter_map(|r| number(&r[1])).sum();
            assert_eq!(b.text(q).parse::<f64>().ok(), Some(want), "{when}: quantity {q}");
        }
    };
    b.show(kind("b"));
    b.show(kind("a"));
    let set = |b: &mut Book, record: i64, column: &str, value: &str| {
        let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
        b.t.wb.edit(b.whole, &[one]).unwrap();
        b.t.wb.waiting_cells()
    };
    // Record 0 is of kind a, record 1 of kind b.
    assert_eq!(set(&mut b, 0, "amount", "5000"), 0, "a shown record");
    check(&b, "a shown record");
    assert_eq!(set(&mut b, 1, "amount", "77"), 0, "a hidden record");
    check(&b, "a hidden record");
    b.show(kind("b"));
    check(&b, "the filter that was on before");
    // Record 1 leaves filter b and stays shown. That is read once, and moved after that.
    set(&mut b, 1, "kind", "c");
    settle(&mut b.t);
    check(&b, "a record left the filter");
    b.enter(&formulas.iter().map(String::as_str).collect::<Vec<_>>());
    for value in ["78", "79"] {
        assert_eq!(set(&mut b, 1, "amount", value), 0, "a record still shown");
        check(&b, "a record still shown");
    }
    b.show(kind("b"));
    b.show(kind("c"));
    check(&b, "where the record went");
}

/// A few totals kept for other filters are moved as well: going back to one reads nothing.
#[test]
fn totals_of_other_filters_are_adjusted_too() {
    let mut b = Book::new(ROWS);
    b.t.wb.put_off_results(Some(0));
    b.enter(&["=SUM(B2:B50)", "=COUNTIF(D2:D50,\"\")"]);
    let now = |b: &Book| (b.text(0), b.text(1));
    for k in ["a", "b", "a"] {
        b.show(kind(k));
    }
    // Record 0, of kind a, which has a blank note already.
    assert_eq!(now(&b), ("17".into(), "48".into()));
    b.set(0, "amount", "11");
    b.set(0, "note", "");
    for (view, want) in [(all_of(), ("523", "45")), (kind("b"), ("200", "47")), (kind("a"), ("18", "49"))] {
        b.t.wb.set_table_view("sales", view).unwrap();
        assert_eq!(b.t.wb.waiting_cells(), 0, "nothing is read again");
        assert_eq!(now(&b), (want.0.into(), want.1.into()));
    }
}

/// As the 200 mixed changes above, with other seeds, results put off, a sort by the edited
/// column, and changes of a cell and the view in one step.
#[test]
fn every_formula_is_right_through_changes_of_cells_and_views_at_once() {
    let by_amount = ViewSpec { sort: largest_first().sort, ..where_is("qty", FilterOp::Lte, json!(4)) };
    let views = [kind("a"), by_amount, where_is("amount", FilterOp::Gt, json!(300)), all_of()];
    for seed in 1..=4u64 {
        let mut b = Book::with_formulas(
            "SELECT ['a', 'b', 'c'][1 + i % 3] AS kind, (i * 70)::DOUBLE AS amount, (i % 5 + 1)::INTEGER AS qty,
                    CASE WHEN i % 4 = 0 THEN NULL ELSE ['x', 'y'][1 + i % 2] END AS note FROM range(12) r(i)",
        );
        b.t.wb.put_off_results((seed % 2 == 0).then_some(0));
        b.check_each(&views, "before");
        let mut state = seed;
        let mut pick = |n: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) % n
        };
        for step in 0..80 {
            let name = ["amount", "amount", "qty", "note", "kind"][pick(5) as usize];
            let value = match name {
                "kind" => ["a", "b", "c"][pick(3) as usize].to_string(),
                "amount" => pick(700).to_string(),
                "qty" => pick(8).to_string(),
                _ => ["x", "y", ""][pick(3) as usize].to_string(),
            };
            let next = views[pick(4) as usize].clone();
            let did = match pick(8) {
                0..=3 => {
                    let record = pick(12) as i64;
                    b.set(record, name, &value);
                    format!("{name} of {record} = {value:?}")
                }
                4 | 5 => {
                    b.show(next.clone());
                    format!("{next:?}")
                }
                6 => {
                    let record = pick(12) as i64;
                    let view_first = pick(2) == 0;
                    set_and_show(&mut b, (record, name, &value), &next, view_first);
                    format!("{name} of {record} = {value:?} and {next:?}, view first {view_first}")
                }
                _ => {
                    b.enter(&FORMULAS);
                    "typed again".to_string()
                }
            };
            b.check(&format!("seed {seed}, change {step}, {did}"));
        }
        b.check_each(&views, &format!("seed {seed}, at the end"));
    }
}

// ------------------------------------------------- what a cell shows, and whether it waits

/// The first `count` cells of a column: the number each shows, in full, and whether it waits for
/// a new result.
fn numbers_shown(t: &TempWb, sheet: u32, column: u32, count: usize) -> Vec<(Option<f64>, bool)> {
    let b = t.wb.sheets().fetch_from(sheet, 0, count as u32, column, 1).unwrap();
    assert_eq!(b.rows.len(), count);
    (0..count).map(|r| {
        let at = (r as u32, column);
        let full = b.numbers.iter().find(|(row, c, _)| (*row, *c) == at).map(|(.., n)| *n);
        let text = b.rows[r].first().cloned().flatten().and_then(|c| c.0.parse::<f64>().ok());
        (full.or(text), b.stale.contains(&at))
    }).collect()
}

/// Equal as far as adding the numbers up in another order can tell.
fn same(got: Option<f64>, want: f64) -> bool {
    got.is_some_and(|n| (n - want).abs() <= (want.abs() * 1e-13).max(1e-6))
}

/// Each cell shows what is wanted, or waits; once everything is worked out, each shows it and
/// none waits. A wrong number that does not wait is what must never be there.
fn right_or_waiting(t: &mut TempWb, sheet: u32, column: u32, wants: &[f64], when: &str) {
    for (r, ((got, waits), want)) in numbers_shown(t, sheet, column, wants.len()).into_iter().zip(wants).enumerate() {
        assert!(waits || same(got, *want), "{when}: the cell in row {} shows {got:?} and does not wait; the rows say {want}", r + 1);
    }
    settle(t);
    for (r, ((got, waits), want)) in numbers_shown(t, sheet, column, wants.len()).into_iter().zip(wants).enumerate() {
        assert!(!waits && same(got, *want), "{when}, worked out: the cell in row {} shows {got:?} (waits: {waits}); the rows say {want}", r + 1);
    }
}

/// Set a cell of a record, and leave what waits waiting.
fn change(b: &mut Book, record: i64, column: &str, value: &str) {
    let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
    b.t.wb.edit(b.whole, &[one]).unwrap();
}

// ------------------------------------------------------- #285: after a very large number
//
// A number has about 16 digits. Next to a very large one the last digits of a total are gone, and
// taking the large one off again does not bring them back.

/// Records 0 to 2 add up to 1234.56, or to 1234.56 less 34 for kind `a`; record 3 is the one
/// that is typed over.
fn with_last(amount: &str) -> Book {
    Book::new(&format!("SELECT * FROM (VALUES ('a', 1000.5::DOUBLE), ('a', 200.06), ('b', 34.0), ('a', {amount}::DOUBLE)) v(kind, amount)"))
}

/// Totals of [`with_last`]: a sum by address and by name, a sum with a condition, an average.
const OF_LAST: [&str; 5] = ["=SUM(B2:B50)", "=SUM(sales[amount])", "=SUMIFS(sales[amount],sales[kind],\"a\")", "=AVERAGE(sales[amount])", "=AVERAGEIFS(B2:B50,A2:A50,\"a\")"];

/// What [`OF_LAST`] must show when record 3 is `last`.
fn of_last(last: f64) -> [f64; 5] {
    let (all, a) = (1234.56 + last, 1200.56 + last);
    [all, all, a, all / 4.0, a / 3.0]
}

/// The steps of the report.
#[test]
fn issue_285_a_total_is_right_after_a_very_large_number_is_corrected() {
    for put_off in [None, Some(0)] {
        let mut b = with_last("10");
        b.enter(&["=SUM(B2:B50)"]);
        b.t.wb.put_off_results(put_off);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1244.56], "before");
        change(&mut b, 3, "amount", "5000000000000000");
        settle(&mut b.t);
        change(&mut b, 3, "amount", "50");
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1284.56], &format!("put off {put_off:?}, 50 typed over the large number"));
    }
}

/// The large number was there when the total was first added up.
#[test]
fn issue_285_a_very_large_number_there_from_the_start_is_corrected() {
    for put_off in [None, Some(0)] {
        for large in ["5000000000000000", "-5000000000000000"] {
            let mut b = with_last(large);
            b.enter(&OF_LAST);
            b.t.wb.put_off_results(put_off);
            change(&mut b, 3, "amount", "50");
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &of_last(50.0), &format!("put off {put_off:?}, 50 typed over {large}"));
        }
    }
}

/// A sum with a condition and an average are made of the same totals; a negative number loses
/// the digits as well; and the cell can be cleared.
#[test]
fn issue_285_sums_with_conditions_and_averages_after_large_numbers() {
    for put_off in [None, Some(0)] {
        for large in ["5000000000000000", "-5000000000000000"] {
            let mut b = with_last("10");
            b.enter(&OF_LAST);
            b.t.wb.put_off_results(put_off);
            change(&mut b, 3, "amount", large);
            settle(&mut b.t);
            change(&mut b, 3, "amount", "50");
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &of_last(50.0), &format!("put off {put_off:?}, 50 typed over {large}"));
            change(&mut b, 3, "amount", large);
            settle(&mut b.t);
            change(&mut b, 3, "amount", "");
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1234.56, 1234.56, 1200.56, 1234.56 / 3.0, 1200.56 / 2.0], &format!("put off {put_off:?}, {large} cleared"));
        }
    }
}

/// Digits lost are not back after a step to a smaller number that is still large, nor after
/// several, each only a thousand times smaller than the one before.
#[test]
fn issue_285_several_corrections_in_a_row() {
    for put_off in [None, Some(0)] {
        for steps in [
            &["5000000000000000", "7000000000000000", "60", "50"][..],
            &["4000000000000000", "4000000000000", "4000000000", "4000000", "4000", "50"][..],
        ] {
            let mut b = with_last("10");
            b.enter(&OF_LAST);
            b.t.wb.put_off_results(put_off);
            for value in steps {
                change(&mut b, 3, "amount", value);
                let last: f64 = value.parse().unwrap();
                if last < 1e13 {
                    right_or_waiting(&mut b.t, b.sheet, COLUMN, &of_last(last), &format!("put off {put_off:?}, {value} in {steps:?}"));
                }
                settle(&mut b.t);
            }
        }
    }
}

/// Well below 4.5e15 a total has decimals left, but not all: cents near a whole number are gone
/// and the total looks whole. No bound on the size alone tells that.
#[test]
fn issue_285_a_total_that_only_looks_whole() {
    // The large number, and an amount whose last digits do not fit beside it.
    for (large, amount) in [("1000000000000000", 200.05), ("30000000000000", 200.001)] {
        let mut b = Book::new(&format!("SELECT * FROM (VALUES ('a', 1000.0::DOUBLE), ('a', {amount}), ('a', 10.0)) v(kind, amount)"));
        b.enter(&["=SUM(B2:B50)"]);
        change(&mut b, 2, "amount", large);
        settle(&mut b.t);
        change(&mut b, 2, "amount", "50");
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1050.0 + amount], &format!("50 typed over {large}"));
    }
}

/// Ordinary amounts lose nothing: their totals are adjusted, and the Table is not read again.
#[test]
fn issue_285_ordinary_totals_are_still_adjusted() {
    // Money.
    let mut b = with_last("10");
    b.enter(&OF_LAST);
    b.t.wb.put_off_results(Some(0));
    for value in ["50", "99.95", "0.01", "12500.75", "-20.5", "50"] {
        change(&mut b, 3, "amount", value);
        assert_eq!(b.t.wb.waiting_cells(), 0, "{value}: the Table is not read again");
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &of_last(value.parse().unwrap()), value);
    }
    // Whole numbers.
    let mut b = Book::new("SELECT 'a' AS kind, i AS amount FROM range(1000) r(i)");
    b.enter(&["=SUM(sales[amount])", "=AVERAGE(sales[amount])", "=SUMIFS(sales[amount],sales[kind],\"a\")"]);
    b.t.wb.put_off_results(Some(0));
    for value in ["1000000", "7", "250000000", "0"] {
        change(&mut b, 0, "amount", value);
        assert_eq!(b.t.wb.waiting_cells(), 0, "{value}: the Table is not read again");
        let all = 499_500.0 + value.parse::<f64>().unwrap();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[all, all / 1000.0, all], value);
    }
}

// ------------------------------------------------------- #286: columns that look up another Table

/// `orders` (cid, amount, qty, region), `customers` (id, bonus, region) and `regions` (name),
/// each with columns calculated from another:
/// - `customers.total`: the amounts of the customer's orders, and the bonus;
/// - `orders.ctotal`: the total of the order's customer, and `orders.twice`, twice that;
/// - `regions.rtotal`: the totals of the region's customers;
/// - `orders.rt` and `customers.share`: the total of the region.
///
/// The formulas stand beside `orders`. Gives the workbook and the sheet of `orders`.
fn three_tables(formulas: &[&str], put_off: Option<u64>) -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT * FROM (VALUES (1, 100.0::DOUBLE, 1, 'N'), (1, 50.0, 2, 'N'), (2, 30.0, 3, 'S')) v(cid, amount, qty, region)").unwrap();
    t.wb.create_table_from_query("customers", "SELECT * FROM (VALUES (1, 1.0::DOUBLE, 'N'), (2, 2.0, 'S'), (3, 3.0, 'N')) v(id, bonus, region)").unwrap();
    t.wb.create_table_from_query("regions", "SELECT * FROM (VALUES ('N'), ('S')) v(name)").unwrap();
    for (table, name, f) in [
        ("customers", "total", "=SUMIFS(orders[amount],orders[cid],[@id])+[@bonus]"),
        ("orders", "ctotal", "=XLOOKUP([@cid],customers[id],customers[total])"),
        ("orders", "twice", "=[@ctotal]*2"),
        ("regions", "rtotal", "=SUMIFS(customers[total],customers[region],[@name])"),
        ("orders", "rt", "=XLOOKUP([@region],regions[name],regions[rtotal])"),
        ("customers", "share", "=XLOOKUP([@region],regions[name],regions[rtotal])"),
    ] {
        t.wb.add_formula_column_as(table, name, f, FormulaLanguage::Sheet).unwrap();
    }
    let s = t.wb.sheet_table("orders").unwrap().unwrap().sheet;
    let cells: Vec<SheetInput> = formulas.iter().enumerate().map(|(i, f)| sheet_input(i as u32, 12, f)).collect();
    t.wb.set_sheet_cells(s, &cells).unwrap();
    t.wb.put_off_results(put_off);
    (t, s)
}

fn set_in(t: &mut TempWb, table: &str, row: u64, column: &str, value: &str) {
    let view = t.wb.open_view(spec(table)).unwrap().view_id;
    t.wb.edit(view, &[edit(row, column, value)]).unwrap();
}

/// The steps of the report. Totals of the customers are 151 and 32; the orders show 151, 151, 32.
#[test]
fn issue_286_a_total_of_a_column_that_looks_up_another_table_follows_an_edit() {
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&["=SUM(orders[ctotal])"], put_off);
        right_or_waiting(&mut t, s, 12, &[334.0], "before");
        set_in(&mut t, "orders", 2, "amount", "40");
        right_or_waiting(&mut t, s, 12, &[344.0], &format!("put off {put_off:?}, the order of customer 2"));
        set_in(&mut t, "orders", 0, "amount", "0");
        right_or_waiting(&mut t, s, 12, &[144.0], &format!("put off {put_off:?}, an order of customer 1"));
    }
}

/// The same column by address, in another function, and through a further column of its Table.
#[test]
fn issue_286_other_formulas_over_such_a_column() {
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&["=SUM(E2:E50)", "=MAX(orders[ctotal])", "=SUM(orders[twice])", "=SUMIFS(orders[ctotal],orders[qty],\">1\")"], put_off);
        right_or_waiting(&mut t, s, 12, &[334.0, 151.0, 668.0, 183.0], "before");
        set_in(&mut t, "orders", 1, "amount", "60");
        right_or_waiting(&mut t, s, 12, &[354.0, 161.0, 708.0, 193.0], &format!("put off {put_off:?}, an order of customer 1"));
    }
}

/// From `orders` through `customers` and `regions` back to `orders`. The regions' totals are 154
/// and 32; the orders show 154, 154, 32.
#[test]
fn issue_286_a_chain_of_three_tables() {
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&["=SUM(orders[rt])"], put_off);
        right_or_waiting(&mut t, s, 12, &[340.0], "before");
        set_in(&mut t, "orders", 2, "amount", "40");
        right_or_waiting(&mut t, s, 12, &[350.0], &format!("put off {put_off:?}, an order in region S"));
    }
}

/// An edit of `customers`, in the middle: its own column looks its total up through `regions`,
/// and `orders` reads it. The bonus is of customer 3, who has no order, in region N.
#[test]
fn issue_286_an_edit_in_the_middle_table() {
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&["=SUM(orders[rt])", "=SUM(customers[share])"], put_off);
        right_or_waiting(&mut t, s, 12, &[340.0, 340.0], "before");
        set_in(&mut t, "customers", 2, "bonus", "10");
        right_or_waiting(&mut t, s, 12, &[354.0, 354.0], &format!("put off {put_off:?}, a bonus in region N"));
    }
}

/// Formulas that name the other Table themselves, alone and beside a column of `orders` that the
/// edit does not reach.
#[test]
fn issue_286_a_formula_that_reads_the_other_table_directly() {
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&["=SUM(customers[total])", "=SUM(customers[total])+SUM(orders[qty])", "=XLOOKUP(2,customers[id],customers[total])", "=SUM(orders[qty])"], put_off);
        right_or_waiting(&mut t, s, 12, &[186.0, 192.0, 32.0, 6.0], "before");
        set_in(&mut t, "orders", 2, "amount", "40");
        right_or_waiting(&mut t, s, 12, &[196.0, 202.0, 42.0, 6.0], &format!("put off {put_off:?}, the order of customer 2"));
    }
}

// ------------------------------------------------------- #287: the grid's rows are built again
//
// A row that left the filter stays shown until the rows are built again. That also happens with
// no change of the data: after a while without use, and when the workbook is opened.

/// The two ways the grid's rows are built again without a change.
#[derive(Debug, Clone, Copy)]
enum Rebuilt {
    Unused,
    Opened,
}

impl Book {
    /// Build the grid's rows again and look at them, as someone who opens the sheet does.
    fn rebuild(&mut self, how: Rebuilt) {
        match how {
            Rebuilt::Unused => {
                self.t.wb.shared().expire_views(0);
            }
            Rebuilt::Opened => {
                self.t.reopen();
                self.whole = self.t.wb.open_view(spec("sales")).unwrap().view_id;
            }
        }
        self.t.wb.view_info(self.grid()).unwrap();
    }

    /// The sum of the amounts the grid shows.
    fn shown_sum(&self) -> f64 {
        all_rows(&self.t.wb, self.grid()).iter().filter_map(|r| number(&r[1])).sum()
    }
}

/// The steps of the report.
#[test]
fn issue_287_a_total_does_not_count_a_row_that_is_gone_from_the_grid() {
    for how in [Rebuilt::Unused, Rebuilt::Opened] {
        for put_off in [None, Some(0)] {
            let mut b = Book::new("SELECT * FROM (VALUES ('open', 10.0::DOUBLE), ('open', 20.0), ('closed', 5.0)) v(status, amount)");
            b.show(where_is("status", FilterOp::Eq, json!("open")));
            b.enter(&["=SUM(B2:B50)"]);
            b.t.wb.put_off_results(put_off);
            assert_eq!(b.text(0), "30");
            b.set(0, "status", "closed");
            let want = b.shown_sum();
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "a shown row was closed");
            b.rebuild(how);
            let want = b.shown_sum();
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], &format!("{how:?}, put off {put_off:?}, the rows were built again"));
        }
    }
}

/// Every kind of formula, and an edit after the rows were built again.
#[test]
fn issue_287_every_formula_goes_by_the_rows_built_again() {
    for how in [Rebuilt::Unused, Rebuilt::Opened] {
        let mut b = Book::with_formulas(ROWS);
        b.show(kind("b"));
        b.set(1, "kind", "c");
        b.check("a shown row left the filter");
        b.rebuild(how);
        settle(&mut b.t);
        b.check(&format!("{how:?}, the rows were built again"));
        b.set(2, "note", "y");
        b.check(&format!("{how:?}, then a note was changed"));
        b.set(2, "amount", "81");
        b.check(&format!("{how:?}, then an amount was changed"));
    }
}

/// A sorted Table: a row keeps its place when its amount changes, until the rows are built again.
#[test]
fn issue_287_formulas_go_by_the_order_built_again() {
    for how in [Rebuilt::Unused, Rebuilt::Opened] {
        let mut b = Book::new(ROWS);
        b.show(largest_first());
        // The first row, and the first two.
        b.enter(&["=B2+0", "=SUM(B2:B3)"]);
        let first = |b: &Book| {
            let amounts: Vec<f64> = all_rows(&b.t.wb, b.grid()).iter().filter_map(|r| number(&r[1])).collect();
            [amounts[0], amounts[0] + amounts[1]]
        };
        assert_eq!(first(&b), [300.0, 420.0]);
        b.set(3, "amount", "500");
        let want = first(&b);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &want, "an amount was changed");
        b.rebuild(how);
        let want = first(&b);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &want, &format!("{how:?}, the rows were built again"));
    }
}

/// Rows built again as they were change nothing.
#[test]
fn issue_287_rows_built_again_as_they_were_leave_the_totals() {
    for how in [Rebuilt::Unused, Rebuilt::Opened] {
        let mut b = Book::with_formulas(ROWS);
        b.show(kind("b"));
        b.set(1, "amount", "121");
        b.rebuild(how);
        settle(&mut b.t);
        b.check(&format!("{how:?}"));
    }
}

// ------------------------------------------------- how much is adjusted inside an edit

/// `sales` with 60 records of quantity 0, 30, … 1770, and `count` different totals: of the
/// quantities above 0, 1, 2, … The last record is part of each while `count` is at most 1770.
fn totals_above(count: usize) -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales", "SELECT i::DOUBLE AS amount, (i * 30)::INTEGER AS qty FROM range(60) r(i)").unwrap();
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.put_off_results(Some(0));
    let cells: Vec<SheetInput> = (0..count).map(|n| sheet_input(n as u32, 0, &format!("=SUMIFS(sales[amount],sales[qty],\">{n}\")"))).collect();
    t.wb.set_sheet_cells(s, &cells).unwrap();
    settle(&mut t);
    (t, s)
}

/// What the totals of [`totals_above`] must show for these amounts.
fn above(amounts: &[f64], count: usize) -> Vec<f64> {
    (0..count).map(|n| amounts.iter().enumerate().filter(|(i, _)| i * 30 > n).map(|(_, a)| a).sum()).collect()
}

/// Far more totals than an edit may adjust while others wait for it: those it leaves wait, and
/// none is wrong without waiting. How many it adjusts is not said here.
#[test]
fn with_very_many_totals_each_is_right_or_waits_after_an_edit() {
    const COUNT: usize = 1500;
    let (mut t, s) = totals_above(COUNT);
    let mut amounts: Vec<f64> = (0..60).map(f64::from).collect();
    right_or_waiting(&mut t, s, 0, &above(&amounts, COUNT), "before");
    // Each total changes.
    set_in(&mut t, "sales", 59, "amount", "5000");
    amounts[59] = 5000.0;
    right_or_waiting(&mut t, s, 0, &above(&amounts, COUNT), "one edit");
    // Two edits before anything that waits is worked out: a total left out of the first must
    // not be moved by the second alone.
    set_in(&mut t, "sales", 59, "amount", "6000");
    amounts[59] = 6000.0;
    let wants = above(&amounts, COUNT);
    for (r, ((got, waits), want)) in numbers_shown(&t, s, 0, COUNT).into_iter().zip(&wants).enumerate() {
        assert!(waits || same(got, *want), "the first of two edits: the cell in row {} shows {got:?} and does not wait; the rows say {want}", r + 1);
    }
    set_in(&mut t, "sales", 40, "amount", "7");
    amounts[40] = 7.0;
    right_or_waiting(&mut t, s, 0, &above(&amounts, COUNT), "two edits in a row");
}

/// With a hundred totals there is nothing to leave for later.
#[test]
fn with_a_hundred_totals_nothing_waits_after_an_edit() {
    let (mut t, s) = totals_above(100);
    let mut amounts: Vec<f64> = (0..60).map(f64::from).collect();
    for (record, amount) in [(59, 5000.0), (2, 0.5), (59, 8.0)] {
        set_in(&mut t, "sales", record, "amount", &amount.to_string());
        amounts[record as usize] = amount;
        assert_eq!(t.wb.waiting_cells(), 0, "the Table is not read again");
        right_or_waiting(&mut t, s, 0, &above(&amounts, 100), "an edit");
    }
}

/// One change that sets a cell of the Table and then writes to the sheet twice brings the
/// formulas up to date more than once. All 200 totals are kept for the next edit.
#[test]
fn a_change_with_several_writes_keeps_every_total_in_use() {
    let (mut t, s) = report(200);
    let view = t.wb.shared.table_view("sales").id;
    let m = Mutation { id: None, op: "several", actor: None, summary: "a record and two notes".into() };
    t.wb.mutate(m, None, |wb| {
        // The product 7 of the South.
        wb.edit(view, &[edit(207, "amount", "5000")])?;
        wb.set_sheet_cells(s, &[sheet_input(0, 6, "checked")])?;
        wb.set_sheet_cells(s, &[sheet_input(1, 6, "by hand")])?;
        Ok(Value::Null)
    }).unwrap();
    assert_eq!(t.wb.waiting_cells(), 0, "the change itself reads nothing again");
    check_report(&t, s, 200, "South");
    sell(&mut t, 200, "South", 8, "6000");
    assert_eq!(t.wb.waiting_cells(), 0, "nor does the next edit");
    check_report(&t, s, 200, "South");
}

/// The last digits of 0.1 do not fit beside 208: the total must not show what is left of them.
#[test]
fn a_small_decimal_beside_a_larger_number_keeps_its_digits() {
    let mut b = Book::new("SELECT * FROM (VALUES ('a', 0.1::DOUBLE), ('a', 208.0)) v(kind, amount)");
    b.enter(&["=SUM(B2:B50)"]);
    change(&mut b, 1, "amount", "");
    assert_eq!(b.text(0), "0.1");
}

/// Several records changed in one step: what was added up for them can have lost digits too.
#[test]
fn a_large_number_among_several_changed_records() {
    let mut b = with_last("5000000000000000");
    b.enter(&["=SUM(B2:B50)"]);
    let edits: Vec<CellEdit> = [(0, "0.07"), (1, "0.05"), (3, "50")]
        .map(|(record, value)| CellEdit { row: 0, column: "amount".into(), value: Some(value.into()), record: Some(record), base: None })
        .into();
    b.t.wb.edit(b.whole, &edits).unwrap();
    let want: f64 = all_rows(&b.t.wb, b.whole).iter().filter_map(|r| number(&r[1])).sum();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "three amounts in one step");
}

/// An idle grid gives its rows up, but not while others would be shown in their place.
#[test]
fn issue_287_only_rows_that_could_differ_are_kept_for_an_idle_grid() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.t.wb.view_info(b.grid()).unwrap();
    b.set(1, "amount", "121");
    b.t.wb.shared().expire_views(0);
    assert!(b.t.wb.shared().table_view("sales").slot().is_none(), "an amount moves no row");
    b.t.wb.view_info(b.grid()).unwrap();
    b.set(1, "kind", "c");
    b.t.wb.shared().expire_views(0);
    assert!(b.t.wb.shared().table_view("sales").slot().as_ref().is_some_and(|m| m.perm.is_some()), "the row that left the filter stays shown");
}

/// Opening a workbook leaves results alone when no grid can show other rows.
#[test]
fn issue_287_opening_without_a_filter_makes_nothing_wait() {
    let mut b = Book::with_formulas(ROWS);
    b.t.reopen();
    assert_eq!(b.t.wb.waiting_cells(), 0);
}

/// An edit adjusts about a thousand totals itself; the others wait rather than hold it up.
#[test]
fn an_edit_adjusts_a_bounded_number_of_totals() {
    let (mut t, _) = totals_above(1500);
    set_in(&mut t, "sales", 59, "amount", "5000");
    let waiting = t.wb.waiting_cells();
    assert!((400..=600).contains(&waiting), "{waiting} wait");
}

/// Whether the grid still has rows built for it.
fn grid_is_built(b: &Book) -> bool {
    b.t.wb.shared().table_view("sales").slot().as_ref().is_some_and(|m| m.perm.is_some())
}

/// Without a formula that goes by the rows shown nothing is kept: a view of a very large Table
/// takes a lot of memory.
#[test]
fn an_idle_grid_no_formula_reads_gives_its_rows_up() {
    for formulas in [&[][..], &["=SUM(sales[amount])"], &["=1+1"]] {
        let mut b = Book::new(ROWS);
        b.enter(formulas);
        b.show(kind("b"));
        assert!(grid_is_built(&b));
        b.set(1, "kind", "c");
        b.t.wb.shared().expire_views(0);
        assert!(!grid_is_built(&b), "{formulas:?}");
    }
}

/// Nor are rows that cannot be shown again, because the Table or its filter changed since.
#[test]
fn an_idle_grid_of_an_earlier_table_or_filter_gives_its_rows_up() {
    for change in ["a column", "a filter", "the formulas"] {
        let mut b = Book::with_formulas(ROWS);
        b.show(kind("b"));
        b.set(1, "kind", "c");
        b.t.wb.shared().expire_views(0);
        assert!(grid_is_built(&b), "a formula reads the row that left the filter");
        match change {
            "a column" => { b.t.wb.add_column("sales", "extra", "BIGINT").unwrap(); }
            "a filter" => { b.t.wb.set_table_view("sales", kind("a")).unwrap(); }
            _ => {
                let empty: Vec<SheetInput> = (0..FORMULAS.len() as u32).map(|r| sheet_input(r, COLUMN, "")).collect();
                b.t.wb.set_sheet_cells(b.sheet, &empty).unwrap();
            }
        }
        b.t.wb.shared().expire_views(0);
        assert!(!grid_is_built(&b), "{change}");
    }
}

/// A formula taken out by a change that fails is still there, and so are the rows it reads.
#[test]
fn a_change_that_fails_leaves_the_rows_of_an_idle_grid() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    let empty: Vec<SheetInput> = (0..FORMULAS.len() as u32).map(|r| sheet_input(r, COLUMN, "")).collect();
    crate::faults::fail_next("commit");
    b.t.wb.set_sheet_cells(b.sheet, &empty).unwrap_err();
    b.t.wb.shared().expire_views(0);
    assert!(grid_is_built(&b));
    b.t.wb.view_info(b.grid()).unwrap();
    b.check("the formulas are still there");
}

/// Amounts that cancel each other hide how large they are: the total they leave had lost digits.
#[test]
fn issue_285_large_numbers_that_cancel_leave_a_sum_together() {
    for put_off in [None, Some(0)] {
        let mut b = Book::new("SELECT * FROM (VALUES ('a', 1234.56::DOUBLE), ('a', 5000000000000000.0), ('a', -5000000000000000.0)) v(kind, amount)");
        b.enter(&["=SUMIFS(sales[amount],sales[kind],\"a\")"]);
        b.t.wb.put_off_results(put_off);
        let edits: Vec<CellEdit> = [1, 2].map(|record| CellEdit { row: 0, column: "kind".into(), value: Some("b".into()), record: Some(record), base: None }).into();
        b.t.wb.edit(b.whole, &edits).unwrap();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1234.56], &format!("put off {put_off:?}, both large amounts are of another kind"));
    }
}

/// The notes in the file, but for the revision.
fn notes(wb: &Workbook) -> Vec<(String, String)> {
    let mut s = wb.conn.prepare("SELECT key, value FROM _rf_meta ORDER BY key").unwrap();
    let all = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    all.collect::<std::result::Result<_, _>>().unwrap()
}

/// Opening a workbook whose grids show what their filters give writes nothing and calculates
/// nothing, and does so again after rows that differed were put right.
#[test]
fn issue_287_opening_after_a_clean_session_makes_nothing_wait() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "amount", "121");
    for session in ["clean", "after a row left the filter"] {
        let before = notes(&b.t.wb);
        b.rebuild(Rebuilt::Opened);
        assert_eq!(b.t.wb.waiting_cells(), 0, "{session}");
        assert_eq!(notes(&b.t.wb), before, "{session}");
        b.check(session);
        // The next session has a doubt, and settles it.
        b.set(1, "kind", if session == "clean" { "c" } else { "b" });
        b.rebuild(Rebuilt::Opened);
        assert!(b.t.wb.waiting_cells() > 0, "{session}");
        settle(&mut b.t);
        b.check("worked out");
    }
}

/// The filter was set again before the workbook was closed.
#[test]
fn issue_287_a_doubt_ends_when_the_filter_is_set_again() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    b.show(kind("a"));
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), 0);
    b.check("opened again");
}

/// What cannot be marked as the workbook is opened does not keep it from opening; the next change
/// marks it.
#[test]
fn issue_287_a_failure_to_mark_does_not_stop_the_open() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    crate::faults::fail_next("shown_rows");
    b.rebuild(Rebuilt::Opened);
    crate::faults::reset();
    assert_eq!(b.t.wb.waiting_cells(), 0, "the marking failed");
    let s = b.t.wb.with_sheets(|s| s.create("Other")).unwrap().index;
    b.t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "1")]).unwrap();
    assert!(b.t.wb.waiting_cells() > 0 , "the next change marks them");
    settle(&mut b.t);
    b.check("after the next change");
}

/// `sales` with the name of each kind from `names`, shown where the name is `keep`. Results of
/// calculated columns are stored, as for a large Table.
fn by_name() -> Book {
    let mut b = Book::new(ROWS);
    b.t.wb.shared().set_results_min_rows(1);
    b.t.wb.create_table_from_query("names", "SELECT * FROM (VALUES ('a', 'keep'), ('b', 'keep'), ('c', 'other')) v(id, name)").unwrap();
    b.t.wb.add_formula_column_as("sales", "who", "=XLOOKUP([@kind],names[id],names[name])", FormulaLanguage::Sheet).unwrap();
    b.show(where_is("who", FilterOp::Eq, json!("keep")));
    b.enter(&["=SUM(B2:B50)"]);
    b
}

/// New results of a calculated column take a row out of the filter without a change of the Table.
#[test]
fn a_total_goes_by_the_grid_when_new_results_are_stored() {
    for put_off in [None, Some(0)] {
        let mut b = by_name();
        b.t.wb.put_off_results(put_off);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[217.0], "before");
        // As the server does: the build is queued with the change, and runs beside the writer.
        set_in(&mut b.t, "names", 1, "name", "other");
        let ticket = b.t.wb.shared().results_queued("sales");
        let want = b.shown_sum();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "the results are not there yet");
        assert!(b.t.wb.reader().unwrap().recalculate("sales", Some(ticket)).unwrap());
        let want = b.shown_sum();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], &format!("put off {put_off:?}, with the new results"));
        // The rows of the results before stay until the writer replaces them.
        assert_eq!(want, 217.0);
        assert!(b.t.wb.shared().grids_are_outdated());
        assert_eq!(b.t.wb.replace_grids().unwrap().1, ["sales"]);
        assert!(!b.t.wb.shared().grids_are_outdated());
        let want = b.shown_sum();
        assert_eq!(want, 17.0);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], &format!("put off {put_off:?}, with the new rows"));
        assert_eq!(b.t.wb.replace_grids().unwrap().1, [""; 0], "once is enough");
    }
}

/// A replacement that fails leaves the grid and the total as they were, and is asked for again.
#[test]
fn a_grid_that_cannot_be_replaced_keeps_its_rows() {
    let mut b = by_name();
    set_in(&mut b.t, "names", 1, "name", "other");
    settle(&mut b.t);
    b.t.wb.recalculate("sales").unwrap();
    assert_eq!(b.shown_sum(), 217.0);
    crate::faults::fail_next("replace_grids");
    b.t.wb.replace_grids().unwrap_err();
    crate::faults::reset();
    let want = b.shown_sum();
    assert_eq!(want, 217.0);
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "it failed");
    assert_eq!(b.t.wb.replace_grids().unwrap().1, ["sales"]);
    let want = b.shown_sum();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "asked again");
}

/// Totals of a few changed rows are moved without the optimizer. The next statements of the
/// workbook have it again, also after a change that failed on the way.
#[test]
fn moving_totals_leaves_the_optimizer_on() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i::DOUBLE AS n FROM range(10) r(i)").unwrap();
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "=SUM(t[n])")]).unwrap();
    let total = |t: &TempWb| t.wb.sheets().cell_value(&crate::table_formula::CellRef { sheet: "Report".into(), row: 1, column: 1 });
    let view = t.wb.shared().table_view("t").id;
    // Without the optimizer the filter that is never true stays in the plan.
    let optimizes = |t: &TempWb| {
        let plan: String = t.wb.conn.query_row("EXPLAIN SELECT n FROM main.t WHERE 1 = 2", [], |r| r.get(1)).unwrap();
        plan.contains("Empty Result")
    };
    assert!(optimizes(&t));
    t.wb.edit(view, &[edit(0, "n", "5")]).unwrap();
    assert_eq!(total(&t), Some(crate::table_formula::CellValue::Number(50.0)));
    assert!(optimizes(&t), "after a change");
    crate::faults::fail_next("move_totals");
    assert!(t.wb.edit(view, &[edit(0, "n", "6")]).is_err());
    crate::faults::reset();
    assert!(optimizes(&t), "after a change that failed");
    assert_eq!(total(&t), Some(crate::table_formula::CellValue::Number(50.0)));
}

/// A change parses each formula once; nothing is kept when it is over.
#[test]
fn formulas_are_remembered_for_one_change() {
    use crate::table_formula::{parsed, Remember};
    let same = || std::rc::Rc::ptr_eq(&parsed("SUM(t[n])").unwrap(), &parsed("SUM(t[n])").unwrap());
    assert!(!same());
    let outer = Remember::formulas();
    assert!(same());
    drop(Remember::formulas());
    assert!(same(), "the one that began ends it");
    drop(outer);
    assert!(!same());
}

/// Whether the optimizer is on. Without it a filter that is never true stays in the plan.
fn optimizes(t: &TempWb) -> bool {
    let plan: String = t.wb.conn.query_row("EXPLAIN SELECT amount FROM main.sales WHERE 1 = 2", [], |r| r.get(1)).unwrap();
    plan.contains("Empty Result")
}

/// Which changed rows are among those the grid shows is looked up in all of them: a join, which
/// needs the optimizer. Totals of every record, moved by the same change, do without it.
#[test]
fn totals_that_go_by_the_rows_of_the_grid_keep_the_optimizer() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(B2:B50)", "=SUM(sales[amount])"]);
    // Totals worked out beside the writer are kept, and moved by the next change.
    b.t.wb.put_off_results(Some(0));
    b.show(kind("b"));
    b.set(1, "kind", "c");
    crate::formula_route::plans_taken();
    b.set(2, "amount", "81");
    let want = b.shown_sum();
    assert_eq!(want, 201.0, "the row that left the filter is still shown");
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want, 523.0], "after the edit");
    let mut plans = crate::formula_route::plans_taken();
    plans.sort();
    assert_eq!(plans, [(false, true), (true, false)], "(goes by the rows of the grid, planned plainly)");
    // The rows are those of the filter again.
    b.show(kind("a"));
    crate::formula_route::plans_taken();
    b.set(0, "amount", "11");
    assert!(crate::formula_route::plans_taken().iter().all(|p| *p == (false, true)));
    let want = b.shown_sum();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want, 524.0], "under the other filter");
}

/// A panic among the sums is caught by whoever holds the workbook, not by the change: nothing takes
/// that back, and the optimizer has to be on all the same.
#[test]
fn a_panic_among_the_sums_leaves_the_optimizer_on() {
    let mut b = Book::with_formulas(ROWS);
    assert!(optimizes(&b.t));
    crate::faults::run_at("move_totals", || panic!("a test's own"));
    let one = CellEdit { row: 0, column: "amount".into(), value: Some("6".into()), record: Some(1), base: None };
    let edited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.t.wb.edit(b.whole, &[one])));
    assert!(edited.is_err(), "the panic was among the sums");
    assert!(optimizes(&b.t));
}

/// The optimizer is on again when what held it off ends, before anything is taken back.
#[test]
fn what_holds_the_optimizer_off_ends_with_its_scope() {
    let b = Book::new(ROWS);
    let held = crate::formula_route::Plainly::begin(&b.t.wb.conn).unwrap();
    assert!(!optimizes(&b.t));
    drop(held);
    assert!(optimizes(&b.t));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = crate::formula_route::Plainly::begin(&b.t.wb.conn).unwrap();
        panic!("a test's own");
    }));
    assert!(panicked.is_err() && optimizes(&b.t));
}

/// Each short cut can be turned off, and changes no answer.
#[test]
fn every_formula_is_the_same_without_the_short_cuts() {
    let mut answers: Vec<Vec<String>> = Vec::new();
    for (plainly, remember) in [(true, true), (false, true), (true, false), (false, false)] {
        for put_off in [None, Some(0)] {
            let mut b = Book::with_formulas(ROWS);
            b.t.wb.plan_sums_plainly(plainly);
            b.t.wb.remember_formulas(remember);
            b.t.wb.put_off_results(put_off);
            crate::formula_route::plans_taken();
            let when = format!("plainly {plainly}, remember {remember}, put off {put_off:?}");
            let mut seen = Vec::new();
            let mut look = |b: &Book| {
                b.check(&when);
                seen.extend((0..FORMULAS.len() as u32).map(|r| b.text(r)));
            };
            b.set(1, "amount", "121.5");
            look(&b);
            b.show(kind("b"));
            b.set(2, "note", "y");
            look(&b);
            // Still shown, and edited there.
            b.set(1, "kind", "c");
            b.set(1, "amount", "0.1");
            look(&b);
            b.show(largest_first());
            b.set(5, "qty", "");
            look(&b);
            assert_eq!(crate::formula_route::plans_taken().iter().any(|(_, plain)| *plain), plainly, "{when}");
            answers.push(seen);
        }
    }
    assert!(answers.windows(2).all(|w| w[0] == w[1]), "{answers:?}");
}

/// Replacing the grids of several Tables one after another is not a circle of cells that keep
/// changing each other.
#[test]
fn three_grids_replaced_in_a_row_are_no_circular_reference() {
    let mut t = TempWb::new();
    t.wb.shared().set_results_min_rows(1);
    t.wb.create_table_from_query("names", "SELECT * FROM (VALUES ('a', 'keep'), ('b', 'keep'), ('c', 'other')) v(id, name)").unwrap();
    let tables = ["one", "two", "three"];
    let mut sheets = Vec::new();
    for table in tables {
        t.wb.create_table_from_query(table, ROWS).unwrap();
        t.wb.add_formula_column_as(table, "who", "=XLOOKUP([@kind],names[id],names[name])", FormulaLanguage::Sheet).unwrap();
        t.wb.set_table_view(table, ViewSpec { table: table.into(), ..where_is("who", FilterOp::Eq, json!("keep")) }).unwrap();
        t.wb.view_info(t.wb.shared().table_view(table).id).unwrap();
        let sheet = t.wb.sheet_table(table).unwrap().unwrap().sheet;
        t.wb.set_sheet_cells(sheet, &[sheet_input(0, COLUMN, "=SUM(B2:B50)")]).unwrap();
        sheets.push(sheet);
    }
    t.wb.put_off_results(Some(0));
    set_in(&mut t, "names", 1, "name", "other");
    settle(&mut t);
    for (table, sheet) in tables.into_iter().zip(sheets) {
        t.wb.recalculate(table).unwrap();
        let grid = t.wb.shared().table_view(table).id;
        let sum = |t: &TempWb| all_rows(&t.wb, grid).iter().filter_map(|r| number(&r[1])).sum::<f64>();
        assert_eq!(sum(&t), 217.0, "{table}: the rows of the results before");
        assert_eq!(t.wb.replace_grids().unwrap().1, [table]);
        assert_eq!(sum(&t), 17.0, "{table}");
        right_or_waiting(&mut t, sheet, COLUMN, &[17.0], table);
    }
}

/// Take the note of the Tables that show other rows out of the file, as a version that did not
/// know of it left it.
fn without_note(b: &Book) {
    assert_eq!(b.t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = 'shown_rows'", []).unwrap(), 1);
}

fn has_note(b: &Book) -> bool {
    notes(&b.t.wb).iter().any(|(key, _)| key == "shown_rows")
}

/// A file without the note may hold totals of rows that are gone as it is opened, and totals that
/// were saved wrong: every formula over a Table waits, by address or by name, once.
#[test]
fn a_file_of_an_earlier_version_has_every_total_worked_out_at_the_first_open() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    without_note(&b);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), FORMULAS.len());
    settle(&mut b.t);
    b.check("worked out");
    assert!(has_note(&b));
    let before = notes(&b.t.wb);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), 0);
    assert_eq!(notes(&b.t.wb), before);
    b.check("opened again");
}

/// The same without a filter: the totals may have been saved wrong.
#[test]
fn a_file_of_an_earlier_version_without_a_filter_has_every_total_worked_out_once() {
    let mut b = Book::with_formulas(ROWS);
    without_note(&b);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), FORMULAS.len());
    settle(&mut b.t);
    b.check("worked out");
    assert!(has_note(&b));
    let settled = notes(&b.t.wb);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), 0);
    assert_eq!(notes(&b.t.wb), settled);
    b.check("opened again");
}

/// The marking fails: the file opens, and the next change marks them.
#[test]
fn a_file_of_an_earlier_version_opens_when_its_totals_cannot_be_marked() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    without_note(&b);
    crate::faults::fail_next("shown_rows");
    b.rebuild(Rebuilt::Opened);
    crate::faults::reset();
    assert!(!has_note(&b) && b.t.wb.waiting_cells() == 0, "the marking failed");
    let s = b.t.wb.with_sheets(|s| s.create("Other")).unwrap().index;
    b.t.wb.set_sheet_cells(s, &[sheet_input(0, 0, "1")]).unwrap();
    assert!(b.t.wb.waiting_cells() > 0, "the next change marks them");
    assert!(has_note(&b));
    settle(&mut b.t);
    b.check("after the next change");
}

/// A version brings its own note along, and undoing the restore the one of today.
#[test]
fn a_restored_version_is_judged_by_its_own_note() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("v.duckdb");
    b.t.wb.backup_to(&file).unwrap();
    b.show(kind("a"));
    b.t.wb.restore_version(&file, crate::Mutation { id: None, op: "restore_version", actor: None, summary: "restore".into() }).unwrap();
    for when in ["restored", "undone", "restored again"] {
        settle(&mut b.t);
        b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
        b.t.wb.view_info(b.grid()).unwrap();
        b.check(when);
        if when != "restored again" {
            b.t.wb.undo_step(None, when == "undone").unwrap().unwrap();
        }
    }
}

/// Someone reads the grid while its replacement is about to fail: it goes back to the rows the
/// totals are of, and is replaced later.
#[test]
fn a_grid_built_by_a_reader_goes_when_the_replacement_fails() {
    let mut b = by_name();
    set_in(&mut b.t, "names", 1, "name", "other");
    settle(&mut b.t);
    b.t.wb.recalculate("sales").unwrap();
    assert_eq!(b.shown_sum(), 217.0);
    let (reader, grid) = (b.t.wb.reader().unwrap(), b.grid());
    crate::faults::run_at("replace_grids", move || assert_eq!(reader.view_info(grid).unwrap().row_count, 2));
    crate::faults::fail_next("replace_grids");
    b.t.wb.replace_grids().unwrap_err();
    crate::faults::reset();
    let want = b.shown_sum();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "it failed");
    assert_eq!(b.t.wb.replace_grids().unwrap().1, ["sales"]);
    let want = b.shown_sum();
    assert_eq!(want, 17.0);
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "asked again");
}

/// `sales` with the name of each kind looked up in `names`, and formulas beside it. No results of
/// the calculated column are stored: the Table is small.
fn looked_up(formulas: &[&str]) -> Book {
    let mut b = Book::new(ROWS);
    b.t.wb.create_table_from_query("names", "SELECT * FROM (VALUES ('a', 'keep'), ('b', 'keep'), ('c', 'other')) v(id, name)").unwrap();
    b.t.wb.add_formula_column_as("sales", "who", "=XLOOKUP([@kind],names[id],names[name])", FormulaLanguage::Sheet).unwrap();
    b.enter(formulas);
    b
}

/// The numbers of the rows the grid shows, in its order.
fn amounts_shown(b: &Book) -> Vec<f64> {
    all_rows(&b.t.wb, b.grid()).iter().filter_map(|r| number(&r[1])).collect()
}

/// Close and open the file, twice: the totals of the rows that were still shown are marked the
/// first time and worked out from the rows there are, and nothing is marked the second time.
fn opened_twice(b: &mut Book, wants: impl Fn(&[f64]) -> Vec<f64>, when: &str) {
    let had = amounts_shown(b);
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants(&had), &format!("{when}, before"));
    b.rebuild(Rebuilt::Opened);
    let now = amounts_shown(b);
    assert_ne!(had, now, "{when}: the rows are built again");
    assert!(b.t.wb.waiting_cells() > 0, "{when}: marked");
    settle(&mut b.t);
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants(&now), &format!("{when}, opened"));
    let before = notes(&b.t.wb);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), 0, "{when}: once is enough");
    assert_eq!(notes(&b.t.wb), before, "{when}");
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants(&now), &format!("{when}, opened again"));
}

/// The filtered Table has a column that looks up another Table. Reading such a column makes a
/// scratch table, which cannot be made in the transaction that marks the totals.
#[test]
fn a_row_left_the_filter_of_a_table_with_a_looked_up_column() {
    let mut b = looked_up(&["=SUM(B2:B50)", "=SUM(C2:C50)*0+SUM(B:B)"]);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    opened_twice(&mut b, |a| vec![a.iter().sum(); 2], "the filter is on a stored column");
}

/// The same when the row leaves because of a change in the other Table.
#[test]
fn a_change_of_the_other_table_takes_a_row_out_of_the_filter() {
    let mut b = looked_up(&["=SUM(B2:B50)"]);
    b.show(where_is("who", FilterOp::Eq, json!("keep")));
    set_in(&mut b.t, "names", 1, "name", "other");
    settle(&mut b.t);
    opened_twice(&mut b, |a| vec![a.iter().sum()], "the filter is on the looked-up column");
}

/// The same with a sort: the rows change places, and a range of some rows has others.
#[test]
fn a_sorted_table_with_a_looked_up_column_is_in_order_again() {
    let mut b = looked_up(&["=SUM(B2:B3)", "=B2+0"]);
    b.show(largest_first());
    b.set(5, "amount", "1");
    opened_twice(&mut b, |a| vec![a[0] + a[1], a[0]], "sorted by the amount");
}

/// The marks cannot be written to the file: the totals are shown as out of date all the same,
/// through a change that fails too, and the next change writes the marks.
#[test]
fn totals_that_cannot_be_marked_in_the_file_are_shown_as_out_of_date() {
    let mut b = looked_up(&["=SUM(B2:B50)", "=SUM(sales[qty])"]);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    crate::faults::fail_next("shown_rows");
    b.rebuild(Rebuilt::Opened);
    crate::faults::reset();
    let marked = |b: &Book| numbers_shown(&b.t, b.sheet, COLUMN, 2).iter().map(|(_, waits)| *waits).collect::<Vec<_>>();
    assert_eq!(b.shown_sum(), 80.0);
    assert_eq!(marked(&b), [true, false], "opened");
    crate::faults::fail_next("commit");
    b.t.wb.with_sheets(|s| s.create("Fails")).unwrap_err();
    crate::faults::reset();
    assert_eq!(marked(&b), [true, false], "after a change that failed");
    b.t.wb.with_sheets(|s| s.create("Other")).unwrap();
    assert!(b.t.wb.waiting_cells() > 0);
    settle(&mut b.t);
    assert_eq!(marked(&b), [false, false]);
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[80.0], "after the next change");
}

/// Save a wrong total for a cell of [`COLUMN`] or another, as an earlier version left it.
fn save_wrong(t: &mut TempWb, column: u32, row: u32, value: f64) {
    let slot = t.wb.sheets().slot_cells().into_iter().find(|p| (p.cell.row, p.cell.column) == (row + 1, column + 1)).unwrap().slot;
    let wrong = crate::table_formula::CellValue::Number(value);
    crate::storage::set_table_cell_value(&t.wb.conn, slot, &wrong).unwrap();
    t.wb.sheets().set_slot_values(&[(slot, wrong)], &[]).unwrap();
    t.wb.save_sheets().unwrap();
}

/// Open the file as one of an earlier version: all `wants` wait, and are right once worked out.
/// The next open writes nothing and has nothing to work out.
fn first_open_repairs(t: &mut TempWb, sheet: u32, column: u32, wants: &[f64]) {
    assert_eq!(t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = 'shown_rows'", []).unwrap(), 1);
    t.reopen();
    assert!(numbers_shown(t, sheet, column, wants.len()).iter().all(|(_, waits)| *waits), "every total is out of date");
    settle(t);
    for (row, ((got, waits), want)) in numbers_shown(t, sheet, column, wants.len()).into_iter().zip(wants).enumerate() {
        assert!(same(got, *want) && !waits, "row {row}: {got:?}, right is {want}");
    }
    let before = notes(&t.wb);
    assert!(before.iter().any(|(key, _)| key == "shown_rows"));
    t.reopen();
    assert_eq!(t.wb.waiting_cells(), 0);
    assert_eq!(notes(&t.wb), before);
    assert!(numbers_shown(t, sheet, column, wants.len()).iter().zip(wants).all(|((got, _), want)| same(*got, *want)));
}

/// A total an earlier version saved wrong (#285), over a Table without a filter or a sort.
#[test]
fn a_wrong_total_saved_by_an_earlier_version_is_put_right() {
    let mut b = Book::new("SELECT * FROM (VALUES ('a', 1000.5::DOUBLE), ('b', 200.06), ('c', 34.0), ('d', 50.0)) v(kind, amount)");
    b.enter(&["=SUM(sales[amount])", "=SUM(B2:B50)"]);
    for row in 0..2 {
        save_wrong(&mut b.t, COLUMN, row, 1285.0);
    }
    assert_eq!(b.text(0), "1285");
    first_open_repairs(&mut b.t, b.sheet, COLUMN, &[1284.56, 1284.56]);
}

/// The same for a column that looks up another Table, by name (#286).
#[test]
fn a_wrong_total_of_a_looked_up_column_saved_by_an_earlier_version_is_put_right() {
    let (mut t, sheet) = three_tables(&["=SUM(orders[ctotal])", "=SUM(orders[twice])"], None);
    save_wrong(&mut t, 12, 0, 344.0);
    first_open_repairs(&mut t, sheet, 12, &[334.0, 668.0]);
}

/// A file of an earlier version without a formula over any Table gets only the note.
#[test]
fn a_file_of_an_earlier_version_without_a_formula_over_a_table_gets_only_the_note() {
    let mut b = Book::new(ROWS);
    b.enter(&["=1+2"]);
    b.show(kind("b"));
    b.set(1, "kind", "c");
    let before = notes(&b.t.wb);
    without_note(&b);
    b.rebuild(Rebuilt::Opened);
    assert_eq!(b.t.wb.waiting_cells(), 0);
    assert_eq!(notes(&b.t.wb), before);
    assert_eq!(b.text(0), "3");
}

// ------------------------------------------------------- #308: a read overlaps a change
//
// Whoever builds or looks at the grid's rows holds a lock on them. A change that finishes meanwhile
// cannot look at them. That alone is no reason to doubt a total: the next open would work it out
// again and write to the file. Rows that did leave the filter must still be doubted.

/// How long a read is held at most. A change that does not wait for the read ends long before, and
/// lets it go; one that waits for it goes on after this, and the test fails.
const HELD: std::time::Duration = std::time::Duration::from_secs(60);

/// What the read hears when the change has ended.
const LET_GO: std::result::Result<(), std::sync::mpsc::RecvTimeoutError> = Err(std::sync::mpsc::RecvTimeoutError::Disconnected);

/// What a read of the grid does while a change runs.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Overlap {
    /// It has the rows that are there.
    Looks,
    /// It builds them, from the data as it was before the change.
    Builds,
}

impl Book {
    /// Run `change` while a read on another thread holds the grid's rows, and let the read finish.
    fn during(&mut self, read: Overlap, change: impl FnOnce(&mut Book)) {
        let entry = self.t.wb.shared().table_view("sales");
        assert_eq!(grid_is_built(self), read == Overlap::Looks, "what the read finds");
        let (reader, grid) = (self.t.wb.reader().unwrap(), self.grid());
        let (holds, held) = std::sync::mpsc::channel::<()>();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let job = std::thread::spawn(move || match read {
            Overlap::Looks => {
                let _rows = entry.slot();
                holds.send(()).unwrap();
                assert_eq!(wait.recv_timeout(HELD), LET_GO, "the change waited for the read");
            }
            Overlap::Builds => {
                // The rows are read, and not handed over yet.
                crate::faults::run_at("snapshot_commit", move || {
                    assert!(entry.try_slot().is_none(), "the read is building the rows");
                    holds.send(()).unwrap();
                    assert_eq!(wait.recv_timeout(HELD), LET_GO, "the change waited for the read");
                });
                reader.view_info(grid).unwrap();
            }
        });
        held.recv().expect("the read holds the rows");
        change(self);
        drop(done);
        job.join().unwrap();
    }

    /// A change that has nothing to do with the Table.
    fn other_change(&mut self) {
        self.t.wb.with_sheets(|s| s.create("Other")).unwrap();
    }

    /// Close the workbook, and read its file.
    fn closed(&mut self) -> Vec<u8> {
        self.t.wb = Workbook::open_in_memory().unwrap();
        std::fs::read(self.t.path()).unwrap()
    }

    /// No Table is noted, the next open of the file calculates and writes nothing, and the totals
    /// are those of the rows shown.
    fn opens_quietly(&mut self, formulas: usize, when: &str) {
        assert_eq!(crate::recalc::shown_rows(&self.t.wb.conn), Some(Default::default()), "{when}: no row left the filter or its place, so no Table is noted");
        let before = (notes(&self.t.wb), totals_saved(&self.t.wb), self.t.wb.revision().unwrap());
        let closed = self.closed();
        self.t.wb = Workbook::open(&self.t.path()).unwrap();
        assert_eq!(self.t.wb.waiting_cells(), 0, "{when}: nothing to work out at the next open");
        assert_eq!((notes(&self.t.wb), totals_saved(&self.t.wb), self.t.wb.revision().unwrap()), before, "{when}: the next open writes nothing");
        assert!(self.closed() == closed, "{when}: the file is the same, byte for byte");
        self.t.wb = Workbook::open(&self.t.path()).unwrap();
        self.whole = self.t.wb.open_view(spec("sales")).unwrap().view_id;
        let want = self.shown_sum();
        right_or_waiting(&mut self.t, self.sheet, COLUMN, &vec![want; formulas], when);
    }

    /// After the next open each total is that of the rows shown, or waits and then is.
    fn opens_safely(&mut self, wants: impl Fn(&[f64]) -> Vec<f64>, when: &str) {
        self.rebuild(Rebuilt::Opened);
        let now = amounts_shown(self);
        right_or_waiting(&mut self.t, self.sheet, COLUMN, &wants(&now), when);
    }
}

/// The note that the grid of `sales` may show other rows than its filters and sort give.
fn noted_sales() -> Option<std::collections::BTreeSet<String>> {
    Some(["sales".to_string()].into())
}

/// The formulas over Tables with their results, as they are in the file.
fn totals_saved(wb: &Workbook) -> Vec<String> {
    let mut s = wb.conn.prepare("SELECT CAST(t AS VARCHAR) FROM _rf_table_cells t ORDER BY slot").unwrap();
    let all = s.query_map([], |r| r.get(0)).unwrap();
    all.collect::<std::result::Result<_, _>>().unwrap()
}

/// The report: the grid is read for the first time while the first open's results are stored.
#[test]
fn issue_308_a_grid_built_while_the_first_open_stores_its_results_leaves_no_doubt() {
    for (view, looks_up) in [(kind("b"), false), (largest_first(), false), (where_is("who", FilterOp::Eq, json!("keep")), true)] {
        let mut b = if looks_up { looked_up(&["=SUM(B2:B50)"]) } else { Book::new(ROWS) };
        b.enter(&["=SUM(B2:B50)"]);
        b.show(view.clone());
        without_note(&b);
        b.t.reopen();
        assert_eq!(b.t.wb.waiting_cells(), 1);
        let results = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
        b.during(Overlap::Builds, |b| { b.t.wb.store_results(results).unwrap(); });
        assert_eq!(b.t.wb.waiting_cells(), 0);
        b.opens_quietly(1, &format!("{:?} {:?}", view.filters, view.sort));
    }
}

/// A look at rows that are those of the filter, while something else in the workbook changes.
#[test]
fn issue_308_a_look_at_the_grid_during_another_change_leaves_no_doubt() {
    for (view, looks_up) in [(kind("b"), false), (largest_first(), false), (where_is("who", FilterOp::Eq, json!("keep")), true)] {
        let mut b = if looks_up { looked_up(&["=SUM(B2:B50)"]) } else { Book::new(ROWS) };
        b.enter(&["=SUM(B2:B50)"]);
        b.show(view.clone());
        b.during(Overlap::Looks, Book::other_change);
        b.opens_quietly(1, &format!("{:?} {:?}", view.filters, view.sort));
    }
}

/// An amount moves no row of a filter by kind. That holds for the change the look overlaps, and is
/// not forgotten by the ones after it.
#[test]
fn issue_308_a_look_at_the_grid_during_an_edit_that_moves_no_row_leaves_no_doubt() {
    for more in [false, true] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B50)"]);
        b.show(kind("b"));
        b.during(Overlap::Looks, |b| change(b, 1, "amount", "121"));
        settle(&mut b.t);
        if more {
            b.set(2, "amount", "81");
        }
        b.opens_quietly(1, &format!("edited again: {more}"));
    }
}

/// The same while the rows are being built from the data before the edits: they are put in place
/// after them, and hold for the data after them too. An edit before the build, which did move a
/// row, does not count: the rows are read after it.
#[test]
fn issue_308_a_grid_built_during_edits_that_move_no_row_leaves_no_doubt() {
    for moved_before in [false, true] {
        for edits in [1, 2] {
            for more in [false, true] {
                let mut b = Book::new(ROWS);
                b.enter(&["=SUM(B2:B50)"]);
                b.show(kind("b"));
                b.t.reopen();
                b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
                if moved_before {
                    b.set(4, "kind", "b");
                }
                b.during(Overlap::Builds, |b| {
                    for n in 0..edits {
                        change(b, 1, "amount", &format!("{}", 121 + n));
                    }
                });
                settle(&mut b.t);
                if more {
                    b.set(2, "amount", "81");
                }
                b.opens_quietly(1, &format!("a row moved before: {moved_before}, edits: {edits}, edited again: {more}"));
            }
        }
    }
}

/// The rows are put in place in the middle of the edit: before its end, and after its formulas began.
#[test]
fn issue_308_a_grid_put_in_place_inside_an_edit_that_moves_no_row_leaves_no_doubt() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(B2:B50)"]);
    b.show(kind("b"));
    b.t.reopen();
    b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
    let (reader, grid) = (b.t.wb.reader().unwrap(), b.grid());
    let built = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = built.clone();
    crate::faults::run_at("table_cell", move || {
        reader.view_info(grid).unwrap();
        done.set(true);
    });
    assert!(!grid_is_built(&b));
    change(&mut b, 1, "amount", "121");
    assert!(built.get() && grid_is_built(&b), "the rows were built inside the edit");
    settle(&mut b.t);
    b.opens_quietly(1, "built inside the edit");
}

/// Several edits during one build, one of which takes a row out of the filter: the rows put in
/// place still have it, and what goes by them later is doubted, whichever edit came last.
#[test]
fn issue_308_a_grid_built_while_one_of_several_edits_moves_a_row_is_doubted() {
    for edits in [[("kind", "c"), ("amount", "121")], [("amount", "121"), ("kind", "c")]] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B3)", "=B2+0"]);
        b.show(kind("b"));
        b.t.reopen();
        b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
        b.during(Overlap::Builds, |b| edits.iter().for_each(|(column, value)| change(b, 1, column, value)));
        settle(&mut b.t);
        b.set(2, "amount", "81");
        opened_twice(&mut b, |a| vec![a.iter().take(2).sum(), a[0]], &format!("{edits:?}"));
    }
}

/// An edit that moves no row fails at its very end, during a look. The next one gets the revision it
/// would have had, and takes a row out: nothing of the first may count for the second, also when
/// something else in the workbook changes after it.
#[test]
fn issue_308_an_edit_that_failed_during_a_look_says_nothing_about_the_rows() {
    for more in [false, true] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B3)", "=B2+0"]);
        b.show(kind("b"));
        let before = b.t.wb.revision().unwrap();
        b.during(Overlap::Looks, |b| {
            crate::faults::fail_next("commit");
            let one = CellEdit { row: 0, column: "amount".into(), value: Some("121".into()), record: Some(1), base: None };
            b.t.wb.edit(b.whole, &[one]).unwrap_err();
        });
        assert_eq!(b.t.wb.revision().unwrap(), before, "the edit was taken back");
        change(&mut b, 1, "kind", "c");
        assert_eq!(b.t.wb.revision().unwrap(), before + 1, "the revision the failed edit would have had");
        settle(&mut b.t);
        if more {
            b.other_change();
        }
        assert_eq!(crate::recalc::shown_rows(&b.t.wb.conn), noted_sales(), "a row left; changed again: {more}");
        opened_twice(&mut b, |a| vec![a.iter().take(2).sum(), a[0]], &format!("changed again: {more}"));
    }
}

/// Edits during a build that move no row, and between them a change that does and that the undo log
/// does not hold as an edit of cells: what the edits say does not reach across it.
#[test]
fn issue_308_a_grid_built_during_a_change_without_a_record_between_edits_is_doubted() {
    for undone in [false, true] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B3)", "=B2+0"]);
        b.show(kind("b"));
        if undone {
            b.set(1, "kind", "c");
        }
        b.t.reopen();
        b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
        b.during(Overlap::Builds, |b| {
            change(b, 2, "amount", "81");
            if undone {
                // The edit just made, then the one that took the row out: it comes back.
                for _ in 0..2 {
                    b.t.wb.undo_change(None, false).unwrap().expect("something to take back");
                }
            } else {
                let step = crate::Mutation { id: None, op: "edit", actor: None, summary: "two edits".into() };
                let whole = b.whole;
                b.t.wb.mutate(step, None, |wb| {
                    for (record, column, value) in [(1, "kind", "c"), (2, "qty", "9")] {
                        wb.edit(whole, &[CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None }])?;
                    }
                    Ok(Value::Null)
                }).unwrap();
            }
            change(b, 2, "amount", "82");
        });
        settle(&mut b.t);
        b.set(2, "amount", "83");
        assert_eq!(crate::recalc::shown_rows(&b.t.wb.conn), noted_sales(), "the rows built are those of before; undone: {undone}");
        opened_twice(&mut b, |a| vec![a.iter().take(2).sum(), a[0]], &format!("undone: {undone}"));
    }
}

/// A sorted grid built during an edit of a column it is not sorted by: every row keeps its place.
#[test]
fn issue_308_a_sorted_grid_built_during_an_edit_of_another_column_leaves_no_doubt() {
    for more in [false, true] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B50)"]);
        b.show(largest_first());
        b.t.reopen();
        b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
        b.during(Overlap::Builds, |b| change(b, 1, "kind", "c"));
        settle(&mut b.t);
        if more {
            b.set(2, "kind", "a");
        }
        b.opens_quietly(1, &format!("edited again: {more}"));
    }
}

/// An edit of the column a grid is sorted by, to a value that leaves every row in its place. That
/// it does cannot be told without reading the rows, so the Table is noted, with a read in progress
/// as without one: the next open works the totals out once more, and they are the same.
#[test]
fn issue_308_an_edit_of_the_sort_column_is_doubted_also_when_no_row_moves() {
    for read in [None, Some(Overlap::Looks), Some(Overlap::Builds)] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B3)", "=B2+0"]);
        b.show(largest_first());
        if read == Some(Overlap::Builds) {
            b.t.reopen();
            b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
        }
        match read {
            Some(read) => b.during(read, |b| change(b, 1, "amount", "121")),
            None => change(&mut b, 1, "amount", "121"),
        }
        settle(&mut b.t);
        // Rows built meanwhile are in place only now: the next change is the first to see them.
        b.other_change();
        assert_eq!(crate::recalc::shown_rows(&b.t.wb.conn), noted_sales(), "{read:?}");
        let had = amounts_shown(&b);
        b.t.reopen();
        assert!(b.t.wb.waiting_cells() > 0, "{read:?}: marked");
        b.opens_safely(|a| vec![a.iter().take(2).sum(), a[0]], &format!("{read:?}"));
        assert_eq!(amounts_shown(&b), had, "{read:?}: no row moved");
    }
}

/// Another filter is set during a look at the rows of the one before: those are shown no more.
#[test]
fn issue_308_a_look_at_the_grid_while_another_filter_is_set_leaves_no_doubt() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(B2:B50)"]);
    b.show(kind("b"));
    b.during(Overlap::Looks, |b| { b.t.wb.set_table_view("sales", kind("a")).unwrap(); });
    settle(&mut b.t);
    b.opens_quietly(1, "another filter");
}

/// Rows left the filter, or their place in the sort, before the look: the change it overlaps cannot
/// see that, and must not take the doubt away.
#[test]
fn issue_308_a_look_at_the_grid_does_not_end_a_doubt_that_is_right() {
    for (view, column, value) in [(kind("b"), "kind", "c"), (largest_first(), "amount", "1")] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(B2:B3)", "=B2+0"]);
        b.show(view);
        b.set(if column == "kind" { 1 } else { 5 }, column, value);
        b.during(Overlap::Looks, Book::other_change);
        opened_twice(&mut b, |a| vec![a.iter().take(2).sum(), a[0]], column);
    }
}

/// Rows leave the filter, or their place, by the very change that a read overlaps, whether the read
/// has the rows or is building those of before. No total of other rows is taken for right at the
/// next open, also when more changes follow.
#[test]
fn issue_308_rows_that_leave_during_a_read_leave_no_wrong_total_in_the_file() {
    for read in [Overlap::Looks, Overlap::Builds] {
        for put_off in [None, Some(0)] {
            for more in [false, true] {
                for (view, record, column, value) in [(kind("b"), 1, "kind", "c"), (largest_first(), 5, "amount", "1")] {
                    let mut b = Book::new(ROWS);
                    b.enter(&["=SUM(B2:B3)", "=B2+0"]);
                    b.show(view);
                    if read == Overlap::Builds {
                        b.t.reopen();
                        b.whole = b.t.wb.open_view(spec("sales")).unwrap().view_id;
                    }
                    b.t.wb.put_off_results(put_off);
                    b.during(read, |b| change(b, record, column, value));
                    settle(&mut b.t);
                    if more {
                        b.set(2, "amount", "81");
                    }
                    b.opens_safely(|a| vec![a.iter().take(2).sum(), a[0]], &format!("{read:?}, put off {put_off:?}, {column}, edited again: {more}"));
                }
            }
        }
    }
}

/// The same where the results are worked out after the change, from the rows still shown, and
/// another look at the grid overlaps storing them.
#[test]
fn issue_308_results_of_rows_that_left_stored_during_a_look_are_doubted() {
    for (view, record, column, value) in [(kind("b"), 1, "kind", "c"), (largest_first(), 5, "amount", "1")] {
        for first in [false, true] {
            let mut b = Book::new(ROWS);
            b.enter(&["=SUM(B2:B3)", "=B2+0"]);
            b.show(view.clone());
            b.t.wb.put_off_results(Some(0));
            if first {
                b.during(Overlap::Looks, |b| change(b, record, column, value));
            } else {
                change(&mut b, record, column, value);
            }
            let results = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
            b.during(Overlap::Looks, |b| { b.t.wb.store_results(results).unwrap(); });
            opened_twice(&mut b, |a| vec![a.iter().take(2).sum(), a[0]], &format!("{column}, a look during the change too: {first}"));
        }
    }
}

/// Until the rows are built again the total goes by the grid, which still shows the row that left.
/// Not part of #308: the file is safe, the number on the screen is not that of the rows beside it.
#[test]
#[ignore = "another fault than #308: a total worked out during a read of the grid goes by the filter, not by the rows still shown"]
fn a_total_worked_out_during_a_read_goes_by_the_rows_shown() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(B2:B50)"]);
    b.show(kind("b"));
    b.during(Overlap::Looks, |b| change(b, 1, "kind", "c"));
    let want = b.shown_sum();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], "a shown row left the filter during a look");
}

// ------------------------------------------------------- #290: Calculate now goes by the rows
//
// Two ways to a wrong total, both without a mark that says so:
// - `save_wrong` writes the number that a cell holds, as a version with a fault left it. Opening
//   the file repairs that only when the note `shown_rows` is missing. These files have the note,
//   as one does that this version opened first and 0.6.0 changed after it.
// - `behind_the_totals` changes the rows and nothing else. Every total is then of earlier rows:
//   the saved one, and the one kept in memory for the next formula that asks.

/// Change rows of a Table so that no total can know of it.
fn behind_the_totals(t: &TempWb, sql: &str) {
    assert!(t.wb.conn.execute(sql, []).unwrap() > 0, "{sql}");
}

/// The numbers saved in the file for formulas over Tables, by slot.
fn results_saved(t: &TempWb) -> Vec<(u32, Option<crate::table_formula::CellValue>)> {
    crate::storage::table_cells(&t.wb.conn).unwrap().into_iter().map(|c| (c.slot, c.value)).collect()
}

/// The steps of the report, from the wrong totals on: right after Calculate now, and after the
/// file is opened again. Within the change and put off, with formulas calculated by hand and not.
#[test]
fn issue_290_calculate_now_puts_saved_totals_right() {
    let formulas = ["=SUM(sales[amount])", "=SUMIFS(sales[amount],sales[kind],\"open\")", "=SUM(B2:B3000)", "=AVERAGE(B2:B3000)", "=MAX(sales[amount])", "=XLOOKUP(\"lost\",A2:A5,B2:B5)", "=MEDIAN(B2:B5)"];
    let wants = [1284.56, 1250.56, 1284.56, 321.14, 1000.5, 34.0, 125.03];
    for (put_off, manual) in [(None, false), (Some(0), false), (None, true)] {
        let when = format!("Calculate now, put off {put_off:?}, by hand {manual}");
        let mut b = Book::new("SELECT * FROM (VALUES ('open', 1000.5::DOUBLE), ('open', 200.06), ('lost', 34.0), ('open', 50.0)) v(kind, amount)");
        b.enter(&formulas);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants, "entered");
        if manual {
            b.t.wb.set_calculation(crate::CalculationOptions { manual, ..Default::default() }).unwrap();
        }
        for row in 0..formulas.len() as u32 {
            save_wrong(&mut b.t, COLUMN, row, 1285.0);
        }
        assert_eq!((b.text(0), b.text(6)), ("1285".into(), "1285".into()));
        // As the report has it: nothing is kept in memory.
        b.rebuild(Rebuilt::Opened);
        b.t.wb.put_off_results(put_off);
        b.t.wb.calculate(None).unwrap();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants, &when);
        b.rebuild(Rebuilt::Opened);
        assert_eq!(b.t.wb.waiting_cells(), 0, "{when}: nothing is left to do");
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &wants, &format!("{when}, opened again"));
    }
}

/// Formulas by address go by the filter and the sort, those by name do not; each is put right.
#[test]
fn issue_290_calculate_now_puts_totals_of_a_filtered_or_sorted_table_right() {
    for view in [kind("b"), largest_first()] {
        let mut b = Book::with_formulas(ROWS);
        b.show(view.clone());
        b.check("before");
        for row in 0..FORMULAS.len() as u32 {
            save_wrong(&mut b.t, COLUMN, row, 987654.0);
        }
        assert_eq!(b.text(0), "987654");
        b.rebuild(Rebuilt::Opened);
        b.t.wb.calculate(None).unwrap();
        settle(&mut b.t);
        let when = format!("filters {:?}, sort {:?}", view.filters, view.sort);
        b.check(&format!("Calculate now, {when}"));
        b.rebuild(Rebuilt::Opened);
        b.check(&format!("opened again, {when}"));
        b.check_each(&[all_of(), kind("a"), view], "afterwards");
    }
}

/// Totals over a column whose formula looks up another Table (#286).
#[test]
fn issue_290_calculate_now_puts_totals_of_a_looked_up_column_right() {
    let formulas = ["=SUM(orders[ctotal])", "=SUM(orders[twice])", "=SUMIFS(orders[ctotal],orders[region],\"N\")", "=SUM(E2:E50)"];
    for put_off in [None, Some(0)] {
        let (mut t, s) = three_tables(&formulas, put_off);
        settle(&mut t);
        right_or_waiting(&mut t, s, 12, &[334.0, 668.0, 302.0, 334.0], "entered");
        for row in 0..formulas.len() as u32 {
            save_wrong(&mut t, 12, row, 344.0);
        }
        t.reopen();
        t.wb.put_off_results(put_off);
        t.wb.calculate(None).unwrap();
        right_or_waiting(&mut t, s, 12, &[334.0, 668.0, 302.0, 334.0], &format!("Calculate now, put off {put_off:?}"));
        // The orders of customer 1 are 100 less than any total knows of: 51, 51 and 32.
        behind_the_totals(&t, "UPDATE main.orders SET amount = 0 WHERE amount = 100");
        // Opened again, so that the column itself is worked out anew: only the totals are old.
        t.reopen();
        t.wb.put_off_results(put_off);
        t.wb.calculate(None).unwrap();
        right_or_waiting(&mut t, s, 12, &[134.0, 268.0, 102.0, 134.0], &format!("Calculate now after the rows changed, put off {put_off:?}"));
        t.reopen();
        assert_eq!(t.wb.waiting_cells(), 0);
        right_or_waiting(&mut t, s, 12, &[134.0, 268.0, 102.0, 134.0], "opened again");
    }
}

/// Totals kept in memory are no better than the saved ones: Calculate now goes by neither.
#[test]
fn issue_290_calculate_now_does_not_go_by_totals_kept_in_memory() {
    for put_off in [None, Some(0)] {
        let mut b = Book::with_formulas(ROWS);
        b.t.wb.set_sheet_cells(b.sheet, &[sheet_input(0, COLUMN + 1, "=MEDIAN(B2:B7)")]).unwrap();
        b.t.wb.put_off_results(put_off);
        // Totals of both are kept, and the filter is on.
        b.check_each(&[all_of(), kind("b")], "before");
        behind_the_totals(&b.t, "UPDATE main.sales SET amount = amount + 1000, qty = qty + 10, note = 'x'");
        assert_eq!(b.text(0), "200", "the total is of the earlier rows");
        b.t.wb.calculate(None).unwrap();
        settle(&mut b.t);
        b.check(&format!("Calculate now, put off {put_off:?}"));
        // Of 1080 and 1120: this formula gets the values of the rows, not a total.
        right_or_waiting(&mut b.t, b.sheet, COLUMN + 1, &[1100.0], "Calculate now, values of the rows");
        b.check_each(&[all_of(), kind("b"), largest_first()], "afterwards");
        b.rebuild(Rebuilt::Opened);
        b.check("opened again");
    }
}

/// An ordinary formula, a column of another Table and a total of that column read the total.
#[test]
fn issue_290_what_reads_a_corrected_total_follows() {
    for put_off in [None, Some(0)] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(sales[amount])", "=I1*2"]);
        b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
        let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
        b.t.wb.add_formula_column_as("rates", "y", &format!("=[@x]*'{home}'!I1"), FormulaLanguage::Sheet).unwrap();
        b.t.wb.set_sheet_cells(b.sheet, &[sheet_input(2, COLUMN, "=SUM(rates[y])")]).unwrap();
        settle(&mut b.t);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0, 1044.0, 1566.0], "before");
        b.t.wb.put_off_results(put_off);
        behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
        b.t.wb.calculate(None).unwrap();
        settle(&mut b.t);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1522.0, 3044.0, 4566.0], &format!("Calculate now, put off {put_off:?}"));
        b.rebuild(Rebuilt::Opened);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1522.0, 3044.0, 4566.0], "opened again");
    }
}

/// Calculate sheet does the same for the formulas of that sheet, wherever their Table is.
#[test]
fn issue_290_calculate_sheet_puts_the_totals_of_that_sheet_right() {
    let mut b = Book::new(ROWS);
    let other = b.t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    let range = format!("=SUM('{home}'!B2:B50)");
    b.t.wb.set_sheet_cells(other, &[sheet_input(0, COLUMN, "=SUM(sales[amount])"), sheet_input(1, COLUMN, &range)]).unwrap();
    settle(&mut b.t);
    for row in 0..2 {
        save_wrong(&mut b.t, COLUMN, row, 1285.0);
    }
    assert_eq!(numbers_shown(&b.t, other, COLUMN, 2), [(Some(1285.0), false); 2]);
    b.t.wb.calculate(Some(other)).unwrap();
    right_or_waiting(&mut b.t, other, COLUMN, &[522.0; 2], "Calculate sheet");
    b.rebuild(Rebuilt::Opened);
    right_or_waiting(&mut b.t, other, COLUMN, &[522.0; 2], "opened again");
}

/// Where nothing is wrong, Calculate now changes no value: also not of a total that counts a row
/// that left the filter and is still shown. Undo then takes back the change before it.
#[test]
fn issue_290_calculate_now_leaves_right_totals_as_they_are() {
    for put_off in [None, Some(0)] {
        let mut b = Book::with_formulas(ROWS);
        b.t.wb.put_off_results(put_off);
        b.show(kind("b"));
        b.set(1, "kind", "c");
        assert_eq!(b.shown_sum(), 200.0, "the row that left is still shown");
        b.check("before");
        let had = results_saved(&b.t);
        for _ in 0..2 {
            b.t.wb.calculate(None).unwrap();
            settle(&mut b.t);
            b.check(&format!("Calculate now, put off {put_off:?}"));
            assert_eq!(results_saved(&b.t), had);
        }
        b.set(2, "amount", "85");
        assert_eq!(b.shown_sum(), 205.0);
        b.check("edited");
        b.t.wb.calculate(None).unwrap();
        b.t.wb.undo_step(None, false).unwrap().unwrap();
        settle(&mut b.t);
        assert_eq!(b.shown_sum(), 200.0, "undo takes the edit back, not the calculation");
        b.check("undone");
        // Built again, the grid and the totals lose the row together.
        b.rebuild(Rebuilt::Opened);
        settle(&mut b.t);
        assert_eq!(b.shown_sum(), 80.0);
        b.check("opened again");
        b.t.wb.calculate(None).unwrap();
        settle(&mut b.t);
        b.check("opened again, Calculate now");
    }
}

/// What a column looks up is kept in memory for the grid. Calculate now does not go by that
/// either: the grid is read before and after, and the file is not opened again.
#[test]
fn issue_290_calculate_now_does_not_go_by_looked_up_columns_kept_in_memory() {
    let formulas = ["=SUM(orders[ctotal])", "=SUM(orders[twice])", "=SUM(E2:E50)"];
    for (put_off, one) in [(Some(0), false), (Some(0), true), (None, false)] {
        let (mut t, s) = three_tables(&formulas, put_off);
        right_or_waiting(&mut t, s, 12, &[334.0, 668.0, 334.0], "entered");
        let look = |t: &TempWb| scalar(&t.wb, "SELECT sum(ctotal) FROM orders");
        assert_eq!(look(&t).as_f64(), Some(334.0));
        assert!(!t.wb.shared.lookups.lock().unwrap().is_empty(), "looked-up columns are kept");
        behind_the_totals(&t, "UPDATE main.orders SET amount = 0 WHERE amount = 100");
        t.wb.calculate(one.then_some(s)).unwrap();
        right_or_waiting(&mut t, s, 12, &[134.0, 268.0, 134.0], &format!("put off {put_off:?}, one sheet {one}"));
        assert_eq!(look(&t).as_f64(), Some(134.0), "the column itself too");
    }
}

/// With formulas calculated by hand, one Calculate now is enough for those that read a total it
/// puts right.
#[test]
fn issue_290_by_hand_what_reads_a_corrected_total_follows_at_once() {
    for one in [false, true] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(sales[amount])", "=I1*2"]);
        b.t.wb.set_calculation(crate::CalculationOptions { manual: true, ..Default::default() }).unwrap();
        behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
        let state = b.t.wb.calculate(one.then_some(b.sheet)).unwrap();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1522.0, 3044.0], &format!("by hand, one sheet {one}"));
        assert!(!state.pending || one, "nothing is out of date after all sheets");
        assert_eq!(b.t.wb.sheets().calculation(), state);
    }
}

// ------------------------------------------------------- #290: Calculate now as the server does it
//
// The server runs each command inside a change named after it (`op_name` of its `ws.rs`), so
// `Workbook::calculate` is part of a change with this name, and not one of its own.

/// What the server calls the change of Calculate now.
const CALCULATE_NOW: &str = "calculate";
const ADA: &str = "user:ada";

/// Run a change by Ada the way the server does.
fn by_ada(t: &mut TempWb, op: &str, f: impl FnOnce(&mut Workbook) -> anyhow::Result<()>) -> anyhow::Result<u64> {
    let m = crate::Mutation { id: None, op, actor: Some(ADA), summary: op.into() };
    Ok(t.wb.with_role("owner", |wb| wb.mutate(m, None, |wb| wb.guarding_sources(f).map(|_| Value::Null)))?.revision)
}

/// Calculate now, or Calculate sheet, by the server. Gives the revision the server is told.
fn server_calculates(t: &mut TempWb, sheet: Option<u32>) -> anyhow::Result<u64> {
    by_ada(t, CALCULATE_NOW, |wb| wb.calculate(sheet).map(|_| ()))
}

fn ada_sets(b: &mut Book, record: i64, column: &str, value: &str) {
    let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
    let whole = b.whole;
    by_ada(&mut b.t, "edit", |wb| wb.edit(whole, &[one]).map(|_| ())).unwrap();
}

fn ada_undoes(b: &mut Book) -> anyhow::Result<()> {
    by_ada(&mut b.t, "step_undo", |wb| {
        let done = wb.undo_step(None, false)?;
        anyhow::ensure!(done.is_some(), "there was nothing to undo");
        Ok(())
    })?;
    Ok(())
}

/// The revision, how many lines the history has, and how many steps the undo log.
fn recorded(t: &TempWb) -> (u64, usize, usize) {
    (t.wb.revision().unwrap(), t.wb.history(0, 10_000).unwrap().len(), t.wb.steps(10_000).unwrap().steps.len())
}

/// Calculate now, and again once the results are there: nothing goes round in a circle.
#[test]
fn issue_290_calculate_now_can_be_used_again_and_again() {
    let all = ["=SUM(sales[amount])", "=MAX(sales[amount])", "=SUM(B2:B50)"];
    let mut failed = Vec::new();
    for (count, times) in [(1, 4), (3, 6)] {
        let mut b = Book::new(ROWS);
        b.enter(&all[..count]);
        b.t.wb.put_off_results(Some(0));
        for time in 1..=times {
            if let Err(e) = server_calculates(&mut b.t, None) {
                failed.push(format!("formulas {count}, Calculate now number {time}: {e:#}"));
                break;
            }
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0, 300.0, 522.0][..count], &format!("formulas {count}, time {time}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Results are read after Calculate now, and an edit commits before they are stored: they are of
/// the rows before it. The largest amount cannot be moved by the edit, so its cell waits for a
/// result of the new rows.
#[test]
fn issue_290_an_edit_after_calculate_now_is_in_the_largest_amount() {
    let mut b = Book::new(ROWS);
    b.enter(&["=MAX(sales[amount])"]);
    b.t.wb.put_off_results(Some(0));
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(b.t.wb.waiting_cells(), 1, "Calculate now put the result off");
    let read = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    change(&mut b, 0, "amount", "900");
    b.t.wb.store_results(read).unwrap();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[900.0], "a result of the rows before the edit was stored");
}

/// The same for a sum. The sum of a looked-up column is never moved by an edit. A plain one is,
/// once it is kept in memory; an edit that commits while the rows are still being added up finds
/// none there. Taking it out after the read stands for that.
#[test]
fn issue_290_an_edit_after_calculate_now_is_in_the_sum() {
    let (mut t, s) = three_tables(&["=SUM(orders[ctotal])"], None);
    t.wb.put_off_results(Some(0));
    server_calculates(&mut t, None).unwrap();
    let read = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    set_in(&mut t, "orders", 2, "amount", "40");
    t.wb.store_results(read).unwrap();
    let looked_up = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| right_or_waiting(&mut t, s, 12, &[344.0], "the looked-up column")));

    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    b.t.wb.put_off_results(Some(0));
    server_calculates(&mut b.t, None).unwrap();
    let read = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    *b.t.wb.shared().routed.lock().unwrap() = Default::default();
    change(&mut b, 0, "amount", "900");
    b.t.wb.store_results(read).unwrap();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1412.0], "a sum read before the edit was stored");
    assert!(looked_up.is_ok(), "the sum of the looked-up column is of the rows before the edit, and does not wait");
}

/// Edit, Calculate now, Undo: the edit goes. Within the change and put off.
#[test]
fn issue_290_undo_after_the_servers_calculate_now_takes_the_edit_back() {
    for put_off in [None, Some(0)] {
        let mut b = Book::new(ROWS);
        b.enter(&["=SUM(sales[amount])"]);
        b.t.wb.put_off_results(put_off);
        ada_sets(&mut b, 0, "amount", "900");
        settle(&mut b.t);
        for _ in 0..2 {
            server_calculates(&mut b.t, None).unwrap();
            settle(&mut b.t);
        }
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1412.0], "edited");
        ada_undoes(&mut b).unwrap();
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0], &format!("undone, put off {put_off:?}"));
    }
}

/// Calculate now, edit, Undo: the edit goes too, though it is the change right after.
#[test]
fn issue_290_an_edit_right_after_the_servers_calculate_now_can_be_undone() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    server_calculates(&mut b.t, None).unwrap();
    ada_sets(&mut b, 0, "amount", "900");
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1412.0], "edited");
    if let Err(e) = ada_undoes(&mut b) {
        panic!("the edit after Calculate now cannot be undone: {e:#}");
    }
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0], "undone");
}

/// Where nothing is wrong, the server's Calculate now leaves the stored values. Storing what was
/// put off is the engine's own work: no revision, no line of history, no step, and it goes on
/// counting towards a circle that nothing else can see.
#[test]
fn issue_290_storing_results_after_calculate_now_records_nothing() {
    let mut b = Book::with_formulas(ROWS);
    b.show(kind("b"));
    b.t.wb.put_off_results(Some(0));
    let had = results_saved(&b.t);
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(b.t.wb.waiting_cells(), FORMULAS.len());
    assert_eq!(results_saved(&b.t), had, "the earlier numbers stay while the cells wait");
    let (before, chained) = (recorded(&b.t), b.t.wb.chained);
    let read = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    b.t.wb.store_results(read).unwrap();
    assert_eq!(b.t.wb.waiting_cells(), 0);
    assert_eq!(recorded(&b.t), before, "revision, lines of history, steps");
    assert_eq!(b.t.wb.chained, chained + 1);
    assert_eq!(results_saved(&b.t), had);
    b.check("nothing was wrong");
}

/// A Table on a locked sheet has a column that reads a total. Nobody changes the locked sheet by
/// calculating, so Calculate now is not refused.
#[test]
fn issue_290_the_servers_calculate_now_is_not_refused_for_a_locked_sheet() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    b.t.wb.add_formula_column_as("rates", "y", &format!("=[@x]*'{home}'!I1"), FormulaLanguage::Sheet).unwrap();
    let locked = b.t.wb.sheet_table("rates").unwrap().unwrap().sheet;
    assert_ne!(locked, b.sheet);
    b.t.wb.set_sheet_locks(locked, serde_json::from_value(json!({ "sheet": true })).unwrap()).unwrap();
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    if let Err(e) = server_calculates(&mut b.t, None) {
        panic!("Calculate now was refused: {e:#}");
    }
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[1522.0], "the total");
    assert_eq!(scalar(&b.t.wb, "SELECT sum(y) FROM rates").as_f64(), Some(4566.0));
}

/// The workbook is closed while cells wait after Calculate now: the file has the earlier number
/// and says that it waits.
#[test]
fn issue_290_a_workbook_closed_before_the_results_arrive_goes_on_when_opened() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])", "=MAX(sales[amount])"]);
    for row in 0..2 {
        save_wrong(&mut b.t, COLUMN, row, 1285.0);
    }
    b.t.wb.put_off_results(Some(0));
    server_calculates(&mut b.t, None).unwrap();
    let waits = [(Some(1285.0), true); 2];
    assert_eq!(numbers_shown(&b.t, b.sheet, COLUMN, 2), waits, "after Calculate now");
    b.rebuild(Rebuilt::Opened);
    assert_eq!(numbers_shown(&b.t, b.sheet, COLUMN, 2), waits, "opened");
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0, 300.0], "worked out");
    b.rebuild(Rebuilt::Opened);
    assert_eq!(numbers_shown(&b.t, b.sheet, COLUMN, 2), [(Some(522.0), false), (Some(300.0), false)], "opened again");
}

/// One formula reads two Tables: it is put right whichever of them its total is wrong about.
#[test]
fn issue_290_calculate_now_reads_both_tables_of_a_formula() {
    for put_off in [None, Some(0)] {
        let mut b = Book::new(ROWS);
        b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(x)").unwrap();
        b.enter(&["=SUM(sales[amount])+SUM(rates[x])"]);
        right_or_waiting(&mut b.t, b.sheet, COLUMN, &[525.0], "entered");
        b.t.wb.put_off_results(put_off);
        for (sql, want) in [("UPDATE main.rates SET x = 12 WHERE x = 2", 535.0), ("UPDATE main.sales SET amount = 1300 WHERE amount = 300", 1535.0)] {
            behind_the_totals(&b.t, sql);
            server_calculates(&mut b.t, None).unwrap();
            right_or_waiting(&mut b.t, b.sheet, COLUMN, &[want], &format!("{sql}, put off {put_off:?}"));
        }
    }
}

/// Calculate sheet for a sheet that is not there is refused, and leaves nothing for a later
/// change: that one neither fails nor calculates.
#[test]
fn issue_290_calculate_sheet_of_a_missing_sheet_leaves_nothing_behind() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    save_wrong(&mut b.t, COLUMN, 0, 1285.0);
    let before = recorded(&b.t);
    for direct in [true, false] {
        let done = if direct { b.t.wb.calculate(Some(99)).map(|_| 0) } else { server_calculates(&mut b.t, Some(99)) };
        assert!(done.is_err(), "there is no such sheet");
        assert_eq!(recorded(&b.t), before);
        assert_eq!(numbers_shown(&b.t, b.sheet, COLUMN, 1), [(Some(1285.0), false)]);
    }
    b.other_change();
    assert_eq!(numbers_shown(&b.t, b.sheet, COLUMN, 1), [(Some(1285.0), false)], "another change calculates nothing");
    server_calculates(&mut b.t, None).unwrap();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[522.0], "and Calculate now works");
}

/// A Calculate now is one revision with one line of history and one step, called "calculation",
/// whether the server runs it or it runs by itself. A locked sheet refuses neither.
#[test]
fn issue_290_each_calculate_now_is_one_recorded_change() {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    b.t.wb.add_formula_column_as("rates", "y", &format!("=[@x]*'{home}'!I1"), FormulaLanguage::Sheet).unwrap();
    let locked = b.t.wb.sheet_table("rates").unwrap().unwrap().sheet;
    b.t.wb.set_sheet_locks(locked, serde_json::from_value(json!({ "sheet": true })).unwrap()).unwrap();
    for (by_server, more) in [(true, 1000), (false, 1000), (true, 0), (false, 0)] {
        behind_the_totals(&b.t, &format!("UPDATE main.sales SET amount = amount + {more}"));
        let (revision, lines, steps) = recorded(&b.t);
        if by_server { server_calculates(&mut b.t, None).unwrap(); } else { b.t.wb.calculate(None).unwrap(); }
        assert_eq!(recorded(&b.t), (revision + 1, lines + 1, steps + 1), "by the server {by_server}, {more} more");
        assert_eq!(b.t.wb.steps(1).unwrap().steps[0].label, "calculation");
    }
}

// ------------------------------------------ #290: files of the programs before it was put right
//
// They ran the server's Calculate now as if it stored results: no revision and no line of history,
// and yet a step, under the number after the last revision. The next change got that number too.

/// Write the step of such a Calculate now by `actor` with SQL, numbered `step`, column by column
/// as `finish_step` of those programs did.
fn old_calculation(t: &TempWb, step: u64, actor: &str) {
    let sql = "INSERT INTO _rf_steps (step, actor, agent, run, op, label, at_ms, flips, last, done, blocked, parts, sheets, cells, marks, rows_kept, cells_kept)
        SELECT n, ?, NULL, NULL, 'calculate', 'calculate', 1767000000000, [n], n, true, 'calculating changes no input', '[]', NULL, NULL, NULL, 0, 0 FROM (SELECT ?::BIGINT AS n)";
    assert_eq!(t.wb.conn.execute(sql, duckdb::params![actor, step as i64]).unwrap(), 1);
}

/// Calculate now was the last thing done: its step waits above the revision.
fn old_calculation_last(t: &TempWb) {
    old_calculation(t, t.wb.revision().unwrap() + 1, ADA);
}

/// Calculate now by `actor`, then the edit that is step `step` already: two steps of one number.
/// They lie in the file as they were written, or the other way round.
fn old_calculation_before(t: &TempWb, step: u64, actor: &str, as_written: bool) {
    if as_written {
        t.wb.conn.execute_batch(&format!("CREATE TEMP TABLE own AS SELECT * FROM _rf_steps WHERE step = {step}; DELETE FROM _rf_steps WHERE step = {step};")).unwrap();
    }
    old_calculation(t, step, actor);
    if as_written {
        t.wb.conn.execute_batch("INSERT INTO _rf_steps SELECT * FROM temp.own; DROP TABLE temp.own;").unwrap();
    }
    let ops: Vec<bool> = steps_in_file(t).iter().filter(|(n, ..)| *n == step as i64).map(|(_, op, _)| op == CALCULATE_NOW).collect();
    assert_eq!(ops, [as_written, !as_written], "the edit has one step, and lies where the test wants it");
}

/// Number, operation and every column of each step, in the order they lie in the file.
fn steps_in_file(t: &TempWb) -> Vec<(i64, String, String)> {
    let mut s = t.wb.conn.prepare("SELECT step, op, CAST(s AS VARCHAR) FROM _rf_steps s").unwrap();
    let all = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    all.collect::<std::result::Result<_, _>>().unwrap()
}

/// A workbook with a total, and the edits Ada makes in it one after the other.
fn with_a_total() -> Book {
    let mut b = Book::new(ROWS);
    b.enter(&["=SUM(sales[amount])"]);
    b
}

/// Edit `n` of Ada: an amount, or for every third a cell of the sheet.
fn ada_edits(b: &mut Book, n: usize) {
    if n % 3 == 2 {
        let (sheet, cell) = (b.sheet, sheet_input(10, COLUMN, &format!("note {n}")));
        by_ada(&mut b.t, "set_cells", |wb| wb.set_sheet_cells(sheet, &[cell]).map(|_| ())).unwrap();
    } else {
        ada_sets(b, n as i64 % 6, "amount", &format!("{}", 1000 + n));
    }
    settle(&mut b.t);
}

fn ada_redoes(b: &mut Book) -> anyhow::Result<()> {
    by_ada(&mut b.t, "step_redo", |wb| {
        anyhow::ensure!(wb.undo_step(None, true)?.is_some(), "there was nothing to redo");
        Ok(())
    })?;
    Ok(())
}

/// The amounts and the cell that Ada edits. The total is that of the amounts.
fn seen(b: &mut Book, when: &str) -> (Vec<Option<f64>>, String) {
    let amounts: Vec<Option<f64>> = all_rows(&b.t.wb, b.whole).iter().map(|r| number(&r[1])).collect();
    right_or_waiting(&mut b.t, b.sheet, COLUMN, &[amounts.iter().flatten().sum()], when);
    (amounts, b.text(10))
}

/// Open the file with the program of now. That changes no value.
fn opened(b: &mut Book, when: &str) {
    let before = (seen(b, when), results_saved(&b.t), b.t.wb.revision().unwrap());
    b.rebuild(Rebuilt::Opened);
    assert_eq!((seen(b, when), results_saved(&b.t), b.t.wb.revision().unwrap()), before, "{when}: opening the file changed something");
}

/// Undo each edit down to `states[0]`, the latest first, and redo them all. `states` is what was
/// seen before the first edit and after each.
fn undo_all_and_redo(b: &mut Book, states: &[(Vec<Option<f64>>, String)], when: &str) -> std::result::Result<(), String> {
    for (n, want) in states.iter().enumerate().rev().skip(1) {
        ada_undoes(b).map_err(|e| format!("{when}: Undo of edit {}: {e:#}", n + 1))?;
        if seen(b, when) != *want {
            return Err(format!("{when}: Undo of edit {} left {:?}, not {want:?}", n + 1, seen(b, when)));
        }
    }
    for (n, want) in states.iter().enumerate().skip(1) {
        ada_redoes(b).map_err(|e| format!("{when}: Redo of edit {n}: {e:#}"))?;
        if seen(b, when) != *want {
            return Err(format!("{when}: Redo of edit {n} left {:?}, not {want:?}", seen(b, when)));
        }
    }
    Ok(())
}

/// The step written with SQL here is the one the engine writes, but for its name and its time: a
/// calculation has the same reason, no parts, no cells and nothing kept.
#[test]
fn issue_290_the_step_of_an_old_calculation_is_as_the_engine_writes_it() {
    let mut b = with_a_total();
    server_calculates(&mut b.t, None).unwrap();
    let revision = b.t.wb.revision().unwrap();
    old_calculation(&b.t, revision, ADA);
    let same = "SELECT count(*), count(DISTINCT s) FROM (SELECT * EXCLUDE (label, at_ms) FROM _rf_steps WHERE step = ?) s";
    let found: (i64, i64) = b.t.wb.conn.query_row(same, [revision as i64], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(found, (2, 1), "{:#?}", steps_in_file(&b.t));
}

/// Calculate now, then an edit, both in the old program: Undo takes the edit back, Redo brings it
/// again, and the next Undo goes to the edit before. Whoever calculated, and in whichever order
/// the two steps lie.
#[test]
fn issue_290_an_edit_that_shares_its_number_with_an_old_calculation_can_be_undone() {
    let mut failed = Vec::new();
    for (as_written, actor, last) in [(true, ADA, 1), (false, ADA, 1), (true, "user:bob", 1), (true, ADA, 2), (false, ADA, 2)] {
        let when = format!("as written {as_written}, calculated by {actor}, edit {last} last");
        let mut b = with_a_total();
        let mut states = vec![seen(&mut b, "before")];
        for n in last - 1..=last {
            ada_edits(&mut b, n);
            states.push(seen(&mut b, "edited"));
        }
        let step = b.t.wb.revision().unwrap();
        old_calculation_before(&b.t, step, actor, as_written);
        opened(&mut b, &when);
        failed.extend(undo_all_and_redo(&mut b, &states, &when).err());
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The same edit, taken back by its revision, as from the history.
#[test]
fn issue_290_a_revision_that_shares_its_number_with_an_old_calculation_can_be_undone() {
    let mut failed = Vec::new();
    for as_written in [true, false] {
        let mut b = with_a_total();
        let before = seen(&mut b, "before");
        ada_edits(&mut b, 0);
        let step = b.t.wb.revision().unwrap();
        old_calculation_before(&b.t, step, ADA, as_written);
        opened(&mut b, "opened");
        match by_ada(&mut b.t, "undo", |wb| wb.undo_change(Some(step), false).map(|_| ())) {
            Ok(_) => assert_eq!(seen(&mut b, "undone"), before),
            Err(e) => failed.push(format!("as written {as_written}: {e:#}")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Two such pairs in one file, with an edit between them and one after.
#[test]
fn issue_290_two_old_calculations_in_one_file_leave_every_edit_to_undo() {
    let mut failed = Vec::new();
    for as_written in [true, false] {
        let mut b = with_a_total();
        let (mut states, mut steps) = (vec![seen(&mut b, "before")], Vec::new());
        for n in 0..5 {
            ada_edits(&mut b, n);
            states.push(seen(&mut b, "edited"));
            steps.push(b.t.wb.revision().unwrap());
        }
        for n in [1, 3] {
            old_calculation_before(&b.t, steps[n], ADA, as_written);
        }
        let when = format!("as written {as_written}");
        opened(&mut b, &when);
        failed.extend(undo_all_and_redo(&mut b, &states, &when).err());
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Calculate now, once or three times, was the last thing done in the old program. The edits made
/// with the program of now can all be undone, and so can the one from before.
#[test]
fn issue_290_edits_after_an_old_calculation_that_came_last_can_be_undone() {
    let mut failed = Vec::new();
    for (times, edits, calculate) in [(1, 1, false), (1, 4, false), (3, 1, false), (1, 2, true)] {
        let when = format!("calculated {times} times, then {edits} edits, Calculate now first {calculate}");
        let mut b = with_a_total();
        let mut states = vec![seen(&mut b, "before")];
        ada_edits(&mut b, 0);
        states.push(seen(&mut b, "edited"));
        for _ in 0..times {
            old_calculation_last(&b.t);
        }
        opened(&mut b, &when);
        if calculate {
            server_calculates(&mut b.t, None).unwrap();
        }
        for n in 1..=edits {
            ada_edits(&mut b, n);
            states.push(seen(&mut b, &when));
        }
        if let Err(e) = undo_all_and_redo(&mut b, &states, &when) {
            failed.push(e);
            continue;
        }
        b.rebuild(Rebuilt::Opened);
        assert_eq!(seen(&mut b, &when), *states.last().unwrap(), "{when}: opened again");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Calculate now came last, and the first thing done with the program of now is Undo.
#[test]
fn issue_290_undo_right_after_opening_a_file_with_an_old_calculation_last() {
    let mut b = with_a_total();
    let mut states = vec![seen(&mut b, "before")];
    for n in 0..3 {
        ada_edits(&mut b, n);
        states.push(seen(&mut b, "edited"));
    }
    old_calculation_last(&b.t);
    opened(&mut b, "opened");
    undo_all_and_redo(&mut b, &states, "opened").unwrap();
}

/// The numbers of the calculations in the log: those an old program wrote, and those of the program
/// of now, which gives them another label.
fn calculations(t: &TempWb) -> (Vec<i64>, Vec<i64>) {
    let labelled = |label: &str| -> Vec<i64> {
        let mut s = t.wb.conn.prepare("SELECT step FROM _rf_steps WHERE op = 'calculate' AND label = ? ORDER BY step").unwrap();
        let all = s.query_map([label], |r| r.get(0)).unwrap();
        all.collect::<std::result::Result<_, _>>().unwrap()
    };
    (labelled("calculate"), labelled("calculation"))
}

/// Calculate now came last in the old program, and comes first in the program of now, which would
/// give its own step the number of the old one. The old step goes and the new one stays, so Undo
/// has nothing left to tell apart.
#[test]
fn issue_290_a_calculation_after_an_old_one_keeps_its_step() {
    for times in [1, 3] {
        let mut b = with_a_total();
        ada_edits(&mut b, 0);
        for _ in 0..times {
            old_calculation_last(&b.t);
        }
        let old = b.t.wb.revision().unwrap() as i64 + 1;
        opened(&mut b, "opened");
        assert_eq!(calculations(&b.t), (vec![old; times], vec![]), "opening the file takes nothing out");
        let before = seen(&mut b, "opened");
        server_calculates(&mut b.t, None).unwrap();
        assert_eq!(b.t.wb.revision().unwrap() as i64, old, "the calculation of now is a revision, with the number of the old step");
        assert_eq!(seen(&mut b, "calculated"), before);
        ada_edits(&mut b, 1);
        let edited = seen(&mut b, "edited");
        assert_ne!(edited, before);
        ada_undoes(&mut b).unwrap();
        assert_eq!(seen(&mut b, "undone"), before);
        assert_eq!(calculations(&b.t), (vec![], vec![old]), "undone, {times} old: the old steps are gone, and the new one is there");
        ada_redoes(&mut b).unwrap();
        assert_eq!(seen(&mut b, "redone"), edited);
        assert_eq!(calculations(&b.t), (vec![], vec![old]), "redone");
    }
}

/// The first change in such a file is a revision without a step: a view is saved. The old step may
/// keep that number to itself; the edits after it, and the one before, can all be undone.
#[test]
fn issue_290_edits_after_a_change_without_a_step_can_be_undone() {
    let mut b = with_a_total();
    let mut states = vec![seen(&mut b, "before")];
    ada_edits(&mut b, 0);
    states.push(seen(&mut b, "edited"));
    old_calculation_last(&b.t);
    opened(&mut b, "opened");
    let (revision, _, steps) = recorded(&b.t);
    by_ada(&mut b.t, "save_view", |wb| wb.save_view(None, "Mine", spec("sales"), Default::default()).map(|_| ())).unwrap();
    let now = recorded(&b.t);
    assert_eq!((now.0, now.2), (revision + 1, steps), "a revision, and no step");
    for n in 1..=2 {
        ada_edits(&mut b, n);
        states.push(seen(&mut b, "edited"));
    }
    undo_all_and_redo(&mut b, &states, "after a saved view").unwrap();
}

/// A file without such steps keeps every one of its steps as it is, the calculations of the
/// program of now among them, and the next edit adds one.
#[test]
fn issue_290_the_steps_of_a_file_without_old_calculations_stay() {
    let mut b = with_a_total();
    let mut states = vec![seen(&mut b, "before")];
    for n in 0..4 {
        ada_edits(&mut b, n);
        states.push(seen(&mut b, "edited"));
        server_calculates(&mut b.t, None).unwrap();
    }
    ada_undoes(&mut b).unwrap();
    states.pop();
    let had = steps_in_file(&b.t);
    assert_eq!(had.iter().filter(|(_, op, _)| op == CALCULATE_NOW).count(), 4);
    opened(&mut b, "opened");
    assert_eq!(steps_in_file(&b.t), had, "opened");
    ada_edits(&mut b, 4);
    states.push(seen(&mut b, "edited"));
    let now = steps_in_file(&b.t);
    assert_eq!((now.len(), &now[..had.len()]), (had.len() + 1, &had[..]), "one more edit");
    undo_all_and_redo(&mut b, &states, "opened").unwrap();
}

// ------------------------------------------------- #290: a change that stores results and fails

/// A Table's column reads a total that is about to be corrected, so storing the result is recorded.
fn about_to_store() -> (Book, crate::recalc::WaitingResults) {
    let mut b = with_a_total();
    b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    b.t.wb.add_formula_column_as("rates", "y", &format!("=[@x]*'{home}'!I1"), FormulaLanguage::Sheet).unwrap();
    b.t.wb.put_off_results(Some(0));
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    let read = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    (b, read)
}

/// Storing results fails: the next change is a person's again, and recorded as one.
#[test]
fn issue_290_a_change_after_results_that_could_not_be_stored_is_recorded() {
    for point in ["history", "commit"] {
        let (mut b, read) = about_to_store();
        crate::faults::fail_next(point);
        let done = b.t.wb.store_results(read);
        crate::faults::reset();
        assert!(done.is_err(), "{point}: the fault was met");
        assert!(!b.t.wb.storing, "{point}");
        let (revision, lines, steps) = recorded(&b.t);
        server_calculates(&mut b.t, None).unwrap();
        assert_eq!(recorded(&b.t), (revision + 1, lines + 1, steps + 1), "{point}");
    }
}

/// The same when the change panics while it is recorded, which nothing in it catches. Only the
/// mark is looked at: such a panic leaves the transaction open too, whatever kind of change it was.
#[test]
fn issue_290_a_panic_while_results_are_stored_leaves_no_mark() {
    let mut failed = Vec::new();
    for point in ["history", "commit"] {
        let (mut b, read) = about_to_store();
        crate::faults::run_at(point, || panic!("a panic made by the test"));
        let wb = &mut b.t.wb;
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wb.store_results(read).is_ok()));
        assert!(done.is_err(), "{point}: the panic was met");
        if b.t.wb.storing {
            failed.push(format!("{point}: the mark is still set"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

// ------------------------------------------ #290: Calculate now by hand, with results put off
//
// With calculation by hand, a Calculate now ends when the results it put off are there and all that
// reads them has been worked out from them, on every sheet and through other Tables. Until then a
// cell that is not right yet says so.

/// A cell that must show a number: sheet, row, column, the number, and its formula for messages.
type Wanted = (u32, u32, u32, f64, &'static str);

/// Totals of `sales`, formulas that read them one after the other, and two on another sheet. By
/// hand, every result over a Table put off.
fn by_hand(rows: &str) -> (Book, u32) {
    let mut b = Book::new(rows);
    b.enter(&["=SUM(sales[amount])", "=I1*2", "=I2+1", "=MAX(sales[amount])", "=I4+1"]);
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    let far = b.t.wb.with_sheets(|s| s.create("Far")).unwrap().index;
    b.t.wb.set_sheet_cells(far, &[sheet_input(0, 0, &format!("='{home}'!I1+1")), sheet_input(0, 1, "=A1*10")]).unwrap();
    manually(&mut b.t, true);
    b.t.wb.put_off_results(Some(0));
    (b, far)
}

fn manually(t: &mut TempWb, manual: bool) {
    t.wb.set_calculation(crate::CalculationOptions { manual, ..Default::default() }).unwrap();
}

/// What the formulas of [`by_hand`] must show for these totals: those beside the Table, and those
/// on the other sheet.
fn by_hand_wants(near: u32, far: u32, sum: f64, max: f64) -> Vec<Wanted> {
    vec![
        (near, 0, COLUMN, sum, "the sum"),
        (near, 1, COLUMN, sum * 2.0, "the sum, twice"),
        (near, 2, COLUMN, sum * 2.0 + 1.0, "twice the sum and 1"),
        (near, 3, COLUMN, max, "the largest"),
        (near, 4, COLUMN, max + 1.0, "the largest and 1"),
        (far, 0, 0, sum + 1.0, "the sum and 1, on the other sheet"),
        (far, 0, 1, (sum + 1.0) * 10.0, "ten times that, on the other sheet"),
    ]
}

/// The number a cell shows, and whether it says that it waits.
fn shows(t: &TempWb, sheet: u32, row: u32, column: u32) -> (Option<f64>, bool) {
    let b = t.wb.sheets().fetch_from(sheet, row, 1, column, 1).unwrap();
    let full = b.numbers.iter().find(|(r, c, _)| (*r, *c) == (row, column)).map(|(.., n)| *n);
    let text = b.rows[0].first().cloned().flatten().and_then(|c| c.0.parse::<f64>().ok());
    (full.or(text), b.stale.contains(&(row, column)))
}

/// The cells that show another number than they must and do not say that they wait.
fn wrong_and_silent(t: &TempWb, wants: &[Wanted], when: &str) -> Vec<String> {
    wants.iter().filter_map(|(sheet, row, column, want, what)| {
        let (got, waits) = shows(t, *sheet, *row, *column);
        (!waits && !same(got, *want)).then(|| format!("{when}: {what} shows {got:?} and does not wait, the rows say {want}"))
    }).collect()
}

/// Let the results arrive, one store after the other as the server does, and look at the cells
/// before each. At the end all must be right, none waits, and nothing is left to calculate.
fn finishes(t: &mut TempWb, wants: &[Wanted], when: &str) -> Vec<String> {
    let mut failed = Vec::new();
    let mut stores = 0;
    while t.wb.waiting_cells() > 0 {
        failed.extend(wrong_and_silent(t, wants, &format!("{when}, while results wait, after {stores} stores")));
        let read = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
        t.wb.store_results(read).unwrap();
        stores += 1;
        assert!(stores < 20, "{when}: results keep waiting");
    }
    failed.extend(wrong_and_silent(t, wants, &format!("{when}, at rest")));
    failed.extend(wants.iter().filter(|(s, r, c, ..)| shows(t, *s, *r, *c).1).map(|w| format!("{when}, at rest: {} still waits", w.4)));
    if t.wb.sheets().calculation().pending {
        failed.push(format!("{when}, at rest: still says that something is to be calculated"));
    }
    failed
}

/// (a) A wrong total in the file. One Calculate now puts it right with all that reads it, and
/// further ones change nothing.
#[test]
fn issue_290_by_hand_one_calculate_now_finishes_what_reads_a_total_that_arrives_later() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    let wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
    let mut failed = Vec::new();
    for time in 1..=3 {
        server_calculates(&mut b.t, None).unwrap();
        assert_eq!(b.t.wb.waiting_cells(), 2, "Calculate now put both totals off");
        failed.extend(finishes(&mut b.t, &wants, &format!("Calculate now {time}")));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// While the results of that Calculate now wait, each total and each cell that reads one, on both
/// sheets, says that it waits.
#[test]
fn issue_290_by_hand_what_reads_a_total_says_that_it_waits() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    for (sheet, row, column, _, what) in by_hand_wants(b.sheet, far, 0.0, 0.0) {
        assert!(shows(&b.t, sheet, row, column).1, "{what}");
    }
}

/// (b) Nothing is wrong, and the rows are read in another order each time, so the last digits of
/// the sum differ. With 2,000,000 rows the threads do that. Here the records change places in the
/// file, each with its number and its place in the grid, so the Table is the same.
#[test]
fn issue_290_by_hand_a_sum_with_other_last_digits_leaves_nothing_to_calculate() {
    let (mut b, far) = by_hand("SELECT * FROM (VALUES ('a', 0.1::DOUBLE), ('b', 0.2), ('c', 0.3)) v(kind, amount)");
    let wants = by_hand_wants(b.sheet, far, 0.6, 0.3);
    let add_up = |t: &TempWb| -> f64 { t.wb.conn.query_row("SELECT sum(amount) FROM main.sales", [], |r| r.get(0)).unwrap() };
    let mut failed = Vec::new();
    for time in 1..=4 {
        let (before, order) = (add_up(&b.t), if time % 2 == 1 { "DESC" } else { "ASC" });
        b.t.wb.conn.execute_batch(&format!(
            "CREATE TEMP TABLE turned AS SELECT * FROM main.sales ORDER BY _rf_id {order};
             DELETE FROM main.sales; INSERT INTO main.sales SELECT * FROM temp.turned ORDER BY _rf_id {order}; DROP TABLE temp.turned;"
        )).unwrap();
        let after = add_up(&b.t);
        assert!(before != after && (before - after).abs() < 1e-12, "the last digits differ: {before:?} and {after:?}");
        server_calculates(&mut b.t, None).unwrap();
        failed.extend(finishes(&mut b.t, &wants, &format!("Calculate now {time}")));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Nothing is wrong, and each result is the one that was there: nothing is left to calculate.
#[test]
fn issue_290_by_hand_calculate_now_where_nothing_is_wrong_leaves_nothing_to_calculate() {
    let (mut b, far) = by_hand(ROWS);
    let wants = by_hand_wants(b.sheet, far, 522.0, 300.0);
    for time in 1..=3 {
        server_calculates(&mut b.t, None).unwrap();
        let failed = finishes(&mut b.t, &wants, &format!("Calculate now {time}"));
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

/// (c) A row is changed and Calculate now follows at once, before the totals of the change arrive.
/// Three times, as what reads a total was one step behind each time.
#[test]
fn issue_290_by_hand_calculate_now_right_after_an_edit_finishes() {
    let (mut b, far) = by_hand(ROWS);
    let mut failed = Vec::new();
    for amount in [1300.0, 2300.0, 3300.0] {
        // No total is kept in memory that the edit could move, as after a large change.
        *b.t.wb.shared().routed.lock().unwrap() = Default::default();
        ada_sets(&mut b, 5, "amount", &amount.to_string());
        assert!(b.t.wb.waiting_cells() > 0, "the edit put results off");
        server_calculates(&mut b.t, None).unwrap();
        let wants = by_hand_wants(b.sheet, far, 222.0 + amount, amount);
        failed.extend(finishes(&mut b.t, &wants, &format!("the amount is {amount}")));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// What reads the total is a Table, and a total of that Table is read again: first straight, then
/// with an ordinary formula in between, which nothing but the calculation works out.
#[test]
fn issue_290_by_hand_calculate_now_finishes_through_another_table() {
    let mut failed = Vec::new();
    for (cell, factor) in [("I1", 1.0), ("I2", 2.0)] {
        let (mut b, far) = by_hand(ROWS);
        manually(&mut b.t, false);
        let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
        b.t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
        b.t.wb.add_formula_column_as("rates", "y", &format!("=[@x]*'{home}'!{cell}"), FormulaLanguage::Sheet).unwrap();
        b.t.wb.set_sheet_cells(far, &[sheet_input(3, 0, "=SUM(rates[y])"), sheet_input(3, 1, "=A4+1")]).unwrap();
        settle(&mut b.t);
        manually(&mut b.t, true);
        let through = |sum: f64| [(far, 3, 0, sum * factor * 3.0, "the sum of the other Table"), (far, 3, 1, sum * factor * 3.0 + 1.0, "what reads that sum")];
        let ready = finishes(&mut b.t, &through(522.0), "before");
        assert!(ready.is_empty(), "{ready:#?}");
        behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
        server_calculates(&mut b.t, None).unwrap();
        let mut wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
        wants.extend(through(1522.0));
        failed.extend(finishes(&mut b.t, &wants, &format!("the column reads {cell}")));
        let shown = scalar(&b.t.wb, "SELECT sum(y) FROM rates").as_f64();
        if !same(shown, 1522.0 * factor * 3.0) {
            failed.push(format!("the column reads {cell}, at rest: the other Table adds up to {shown:?}, not {}", 1522.0 * factor * 3.0));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The workbook is closed while the results wait: after opening it the same Calculate now ends as
/// it would have.
#[test]
fn issue_290_by_hand_a_calculate_now_goes_on_after_the_workbook_was_closed() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    b.rebuild(Rebuilt::Opened);
    b.t.wb.put_off_results(Some(0));
    assert_eq!(b.t.wb.waiting_cells(), 2);
    let failed = finishes(&mut b.t, &by_hand_wants(b.sheet, far, 1522.0, 1300.0), "opened");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Calculate sheet finishes the formulas of that sheet. Those of the other sheet are not asked
/// for: they keep their numbers, and the workbook says that something is to be calculated.
#[test]
fn issue_290_by_hand_calculate_sheet_finishes_that_sheet() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    let sheet = b.sheet;
    server_calculates(&mut b.t, Some(sheet)).unwrap();
    let wants: Vec<Wanted> = by_hand_wants(b.sheet, far, 1522.0, 1300.0).into_iter().filter(|w| w.0 == sheet).collect();
    settle(&mut b.t);
    let failed = wrong_and_silent(&b.t, &wants, "at rest");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The other half, as it is today: what is on the other sheet stays, without a mark once the
/// totals are there, and the workbook says that something is to be calculated. Calculating that
/// sheet then takes the total that is there.
#[test]
fn issue_290_by_hand_calculate_sheet_leaves_the_other_sheets() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    let sheet = b.sheet;
    server_calculates(&mut b.t, Some(sheet)).unwrap();
    assert!(shows(&b.t, far, 0, 0).1, "it reads a total that waits");
    settle(&mut b.t);
    assert_eq!((shows(&b.t, far, 0, 0), shows(&b.t, far, 0, 1)), ((Some(523.0), false), (Some(5230.0), false)));
    assert!(b.t.wb.sheets().calculation().pending);
    server_calculates(&mut b.t, Some(far)).unwrap();
    settle(&mut b.t);
    assert_eq!((shows(&b.t, far, 0, 0), shows(&b.t, far, 0, 1)), ((Some(1523.0), false), (Some(15230.0), false)));
}

/// By hand, an edit without Calculate now: the totals follow, what reads them keeps its number,
/// and the workbook says that something is to be calculated. So it is before any Calculate now,
/// and after one that has ended.
#[test]
fn issue_290_by_hand_an_edit_alone_calculates_nothing_that_reads_a_total() {
    for calculated in [false, true] {
        let (mut b, far) = by_hand(ROWS);
        if calculated {
            server_calculates(&mut b.t, None).unwrap();
            let failed = finishes(&mut b.t, &by_hand_wants(b.sheet, far, 522.0, 300.0), "Calculate now");
            assert!(failed.is_empty(), "{failed:#?}");
        }
        ada_sets(&mut b, 5, "amount", "1300");
        settle(&mut b.t);
        let (old, new) = (by_hand_wants(b.sheet, far, 522.0, 300.0), by_hand_wants(b.sheet, far, 1522.0, 1300.0));
        for (n, (old, new)) in old.iter().zip(&new).enumerate() {
            let want = if n == 0 || n == 3 { new } else { old };
            let (got, waits) = shows(&b.t, want.0, want.1, want.2);
            assert!(!waits && same(got, want.3), "calculated before {calculated}: {} shows {got:?}, waits {waits}, not {}", want.4, want.3);
        }
        assert!(b.t.wb.sheets().calculation().pending, "calculated before {calculated}");
    }
}

/// Another cell is typed while the results of Calculate now wait. Whatever is worked out of it, at
/// rest no number is old while the workbook says that nothing is to be calculated.
#[test]
fn issue_290_by_hand_an_edit_while_results_wait_is_not_lost() {
    let (mut b, far) = by_hand(ROWS);
    b.t.wb.set_sheet_cells(far, &[sheet_input(5, 0, "1"), sheet_input(5, 1, "=A6*2")]).unwrap();
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    b.t.wb.set_sheet_cells(far, &[sheet_input(5, 0, "7")]).unwrap();
    settle(&mut b.t);
    let mut wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
    wants.push((far, 5, 1, 14.0, "twice the typed cell"));
    let old = wrong_and_silent(&b.t, &wants, "at rest");
    assert!(old.is_empty() || b.t.wb.sheets().calculation().pending, "{old:#?}");
    server_calculates(&mut b.t, None).unwrap();
    settle(&mut b.t);
    let old = wrong_and_silent(&b.t, &wants, "calculated again");
    assert!(old.is_empty(), "{old:#?}");
}

/// Calculated with every change, as before: a wrong total, other last digits or an edit, all that
/// reads a total follows as soon as it is there.
#[test]
fn issue_290_calculated_with_every_change_all_follows_as_before() {
    let (mut b, far) = by_hand(ROWS);
    manually(&mut b.t, false);
    settle(&mut b.t);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    let mut failed = finishes(&mut b.t, &by_hand_wants(b.sheet, far, 1522.0, 1300.0), "a wrong total");
    ada_sets(&mut b, 5, "amount", "2300.5");
    failed.extend(finishes(&mut b.t, &by_hand_wants(b.sheet, far, 2522.5, 2300.5), "an edit"));
    ada_sets(&mut b, 5, "amount", "3300.25");
    server_calculates(&mut b.t, None).unwrap();
    failed.extend(finishes(&mut b.t, &by_hand_wants(b.sheet, far, 3522.25, 3300.25), "an edit and Calculate now"));
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The calculations by hand that the file says still wait for results.
fn asked_in_file(t: &TempWb) -> String {
    crate::storage::meta_get(&t.wb.conn, "calculation_asked").unwrap().unwrap_or_default()
}

/// A row is changed while the results of Calculate now wait, and the change works the sum out
/// itself, by the difference. What reads the sum follows all the same, and never is old in silence.
#[test]
fn issue_290_by_hand_an_edit_that_moves_a_waiting_total_does_not_end_calculate_now() {
    let (mut b, far) = by_hand(ROWS);
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(asked_in_file(&b.t), "[null]");
    // This read keeps the totals in memory, and comes too late itself.
    let read = b.t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    ada_sets(&mut b, 5, "amount", "1300");
    let wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
    let mut failed = wrong_and_silent(&b.t, &wants[1..3], "edited");
    b.t.wb.store_results(read).unwrap();
    failed.extend(finishes(&mut b.t, &wants, "edited"));
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(asked_in_file(&b.t), "[]");
}

/// Two sheets calculated one after the other, while results wait: both are finished.
#[test]
fn issue_290_by_hand_two_sheets_calculated_are_both_finished() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    let sheet = b.sheet;
    server_calculates(&mut b.t, Some(sheet)).unwrap();
    server_calculates(&mut b.t, Some(far)).unwrap();
    settle(&mut b.t);
    let failed = wrong_and_silent(&b.t, &by_hand_wants(sheet, far, 1522.0, 1300.0), "at rest");
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(asked_in_file(&b.t), "[]");
}

/// An older program worked the results out and left the note. The next change takes it away, and
/// calculates nothing that reads a total.
#[test]
fn issue_290_by_hand_a_note_that_waits_for_nothing_goes_with_the_next_change() {
    let (mut b, far) = by_hand(ROWS);
    crate::storage::meta_set(&b.t.wb.conn, "calculation_asked", "[null]").unwrap();
    b.rebuild(Rebuilt::Opened);
    b.t.wb.put_off_results(Some(0));
    b.t.wb.set_sheet_cells(far, &[sheet_input(9, 0, "1")]).unwrap();
    assert_eq!(asked_in_file(&b.t), "[]");
    ada_sets(&mut b, 5, "amount", "1300");
    settle(&mut b.t);
    let sheet = b.sheet;
    assert_eq!((shows(&b.t, sheet, 0, COLUMN).0, shows(&b.t, sheet, 1, COLUMN).0), (Some(1522.0), Some(1044.0)));
}

// ------------------------------------------ #290: a calculation by hand that does not come to rest
//
// A cell gives another number each time it is calculated, a Table's column reads it, and a total
// reads that column. Following it would never end. Calculate now stops, and the workbook says that
// its results may be out of date.

/// How often one Calculate now may calculate the sheets, its results stored later included.
const MOST_CALCULATIONS: f64 = 3.0;
/// How many times results may be stored until none waits.
const MOST_STORES: usize = 4;

/// By hand: the sheet `Far` with `moving` in A10, the Table `rates` with a column that reads it,
/// and `totals` sums of that column in B10 and below, each with a reader beside it. A21 counts how
/// often the sheets are calculated: it adds 1 to itself, one round at a time.
fn restless(moving: &str, totals: u32) -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("rates", "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(x)").unwrap();
    let far = t.wb.with_sheets(|s| s.create("Far")).unwrap().index;
    t.wb.set_calculation(crate::CalculationOptions { manual: true, iterate: true, max_rounds: 1, ..Default::default() }).unwrap();
    t.wb.set_sheet_cells(far, &[sheet_input(9, 0, "1"), sheet_input(20, 0, "=A21+1")]).unwrap();
    t.wb.add_formula_column_as("rates", "y", "=[@x]*Far!A10", FormulaLanguage::Sheet).unwrap();
    let cells: Vec<SheetInput> = (0..totals).flat_map(|n| [sheet_input(9 + n, 1, &format!("=SUM(rates[y])+{n}")), sheet_input(9 + n, 2, &format!("=B{}+1", 10 + n))]).collect();
    t.wb.set_sheet_cells(far, &cells).unwrap();
    t.wb.set_sheet_cells(far, &[sheet_input(9, 0, moving)]).unwrap();
    settle(&mut t);
    (t, far)
}

/// How often the sheets were calculated.
fn calculations_made(t: &TempWb, far: u32) -> f64 {
    shows(t, far, 20, 0).0.expect("the counter is a number")
}

/// Calculate now, and store results until none waits, as the server does: when storing fails, the
/// cells are to say why. `pause` before each store stands for the time a large Table takes to
/// read. Gives what is not as it must be.
fn ends(t: &mut TempWb, far: u32, totals: u32, pause: std::time::Duration, when: &str) -> Vec<String> {
    let before = calculations_made(t, far);
    if let Err(e) = server_calculates(t, None) {
        return vec![format!("{when}: Calculate now was refused: {e:#}")];
    }
    let (mut failed, mut stores) = (Vec::new(), 0);
    while t.wb.waiting_cells() > 0 && stores < 2 * MOST_STORES {
        std::thread::sleep(pause);
        let read = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
        stores += 1;
        if let Err(e) = t.wb.store_results(read) {
            let tickets = t.wb.waiting_tickets();
            let told = t.wb.fail_results(&tickets, "it could not be stored").is_ok();
            // One such message is enough.
            if failed.is_empty() {
                failed.push(format!("{when}, store {stores} (the cells were told why: {told}): {e:#}"));
            }
        }
    }
    if stores > MOST_STORES {
        failed.push(format!("{when}: results were stored {stores} times, and {} cells still wait", t.wb.waiting_cells()));
    }
    let made = calculations_made(t, far) - before;
    if !(1.0..=MOST_CALCULATIONS).contains(&made) {
        failed.push(format!("{when}: the sheets were calculated {made} times"));
    }
    let mut right = true;
    let all = scalar(&t.wb, "SELECT sum(y) FROM rates").as_f64().expect("the column has numbers");
    for n in 0..totals {
        let ((total, waits), (reader, follows)) = (shows(t, far, 9 + n, 1), shows(t, far, 9 + n, 2));
        if total.is_none() || reader.is_none() || waits || follows {
            failed.push(format!("{when}: total {n} shows {total:?} (waits {waits}), what reads it {reader:?} (waits {follows})"));
        }
        right &= same(total, all + n as f64) && total.is_some_and(|total| same(reader, total + 1.0));
    }
    if !right && t.wb.waiting_cells() == 0 && !t.wb.sheets().calculation().pending {
        failed.push(format!("{when}: numbers are old, and nothing says so"));
    }
    failed
}

/// Press twice, then change the Table: nothing of a press is left that would calculate then.
fn ends_each_time(moving: &str, totals: u32, put_off: bool, pause: u64) -> Vec<String> {
    let when = format!("{moving}, {totals} totals, put off {put_off}");
    let (mut t, far) = restless(moving, totals);
    t.wb.put_off_results(put_off.then_some(0));
    let mut failed = Vec::new();
    for press in 1..=2 {
        failed.extend(ends(&mut t, far, totals, std::time::Duration::from_millis(pause), &format!("{when}, press {press}")));
        if moving != "=NOW()" && !t.wb.sheets().calculation().pending {
            failed.push(format!("{when}, press {press}: nothing says that results may be out of date"));
        }
    }
    if failed.is_empty() {
        let before = calculations_made(&t, far);
        set_in(&mut t, "rates", 0, "x", "5");
        settle(&mut t);
        assert_eq!(calculations_made(&t, far), before, "{when}: an edit alone calculates nothing");
    }
    failed
}

/// The totals are worked out within the change. With twenty of them it takes no more calculations
/// than with one.
#[test]
fn issue_290_by_hand_a_calculation_that_never_rests_ends_within_the_change() {
    let failed: Vec<String> = [("=RAND()", 1), ("=RAND()", 20), ("=INDIRECT(\"B10\")+1", 1), ("=INDIRECT(\"B10\")+1", 20)].into_iter().flat_map(|(moving, totals)| ends_each_time(moving, totals, false, 0)).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The totals are put off, as for a large Table: storing them ends too, and nothing is read again
/// and again afterwards.
#[test]
fn issue_290_by_hand_a_calculation_that_never_rests_ends_when_results_are_put_off() {
    let failed: Vec<String> = [("=RAND()", 1), ("=RAND()", 5), ("=INDIRECT(\"B10\")+1", 1)].into_iter().flat_map(|(moving, totals)| ends_each_time(moving, totals, true, 0)).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

/// `NOW()` counts whole seconds. Within a change it gives the same time, so the calculation comes
/// to rest. When reading the Table takes longer than a second it gives another one at each store.
#[test]
fn issue_290_by_hand_a_calculation_with_the_time_ends() {
    let mut failed = ends_each_time("=NOW()", 1, false, 0);
    failed.extend(ends_each_time("=NOW()", 1, true, 1100));
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The other side: a chain of Tables with ordinary formulas in between comes to rest, however
/// often a total at its end is worked out on the way. One Calculate now finishes it. Looked at only
/// at the end: on the way a total two Tables further on is old and does not say so.
#[test]
fn issue_290_by_hand_a_chain_of_tables_that_comes_to_rest_is_finished() {
    let mut failed = Vec::new();
    for put_off in [None, Some(0)] {
        let (mut b, far) = by_hand(ROWS);
        let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
        for (n, from) in [(0, format!("'{home}'!I2")), (1, "Far!B4".to_string()), (2, "Far!B5".to_string())] {
            let table = format!("link{n}");
            b.t.wb.create_table_from_query(&table, "SELECT * FROM (VALUES (1), (2)) v(x)").unwrap();
            b.t.wb.add_formula_column_as(&table, "y", &format!("=[@x]*{from}"), FormulaLanguage::Sheet).unwrap();
            b.t.wb.set_sheet_cells(far, &[sheet_input(3 + n, 0, &format!("=SUM({table}[y])")), sheet_input(3 + n, 1, &format!("=A{}+1", 4 + n))]).unwrap();
        }
        settle(&mut b.t);
        behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
        b.t.wb.put_off_results(put_off);
        server_calculates(&mut b.t, None).unwrap();
        let mut wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
        let mut before = 3044.0;
        for (n, what) in ["the first link", "the second link", "the third link"].into_iter().enumerate() {
            wants.extend([(far, 3 + n as u32, 0, before * 3.0, what), (far, 3 + n as u32, 1, before * 3.0 + 1.0, what)]);
            before = before * 3.0 + 1.0;
        }
        settle(&mut b.t);
        failed.extend(wrong_and_silent(&b.t, &wants, &format!("put off {put_off:?}, at rest")));
        assert!(!b.t.wb.sheets().calculation().pending, "put off {put_off:?}: nothing is left to calculate");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

// ------------------------------------------ #290: what can come between Calculate now and its end

/// What reads the total is too much to calculate once the total is there. The total is stored all
/// the same, and the workbook says that results may be out of date. The next Calculate now is
/// refused, as it says why, and changes nothing.
#[test]
fn issue_290_by_hand_results_are_kept_when_what_reads_them_is_too_much() {
    let (mut b, far) = by_hand(ROWS);
    let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
    let wide = b.t.wb.with_sheets(|s| s.create("Wide")).unwrap().index;
    b.t.wb.set_sheet_cells(wide, &[sheet_input(1_048_575, 16_383, "1")]).unwrap();
    b.t.wb.set_sheet_cells(far, &[sheet_input(7, 0, &format!("=IF('{home}'!I1>1000,SUM(Wide!A1:XFD1048576),0)"))]).unwrap();
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    settle(&mut b.t);
    let sheet = b.sheet;
    let kept = |t: &TempWb| ((shows(t, sheet, 0, COLUMN), shows(t, sheet, 3, COLUMN)), t.wb.sheets().calculation().pending, asked_in_file(t));
    let want = (((Some(1522.0), false), (Some(1300.0), false)), true, "[]".to_string());
    assert_eq!(kept(&b.t), want, "the totals, whether results may be out of date, and what is asked for");
    let refused = server_calculates(&mut b.t, None).unwrap_err();
    assert!(refused.downcast_ref::<crate::limits::TooLarge>().is_some(), "{refused:#}");
    assert_eq!(kept(&b.t), want, "refused");
}

/// An older program left the note of a Calculate now, and an edit whose results wait. They are
/// calculated on once, which an edit by hand would not do otherwise. Then the note is gone.
#[test]
fn issue_290_by_hand_a_note_of_an_older_program_calculates_once() {
    let (mut b, far) = by_hand(ROWS);
    *b.t.wb.shared().routed.lock().unwrap() = Default::default();
    ada_sets(&mut b, 5, "amount", "1300");
    assert!(b.t.wb.waiting_cells() > 0, "the edit put results off");
    crate::storage::meta_set(&b.t.wb.conn, "calculation_asked", "[null]").unwrap();
    b.rebuild(Rebuilt::Opened);
    b.t.wb.put_off_results(Some(0));
    let failed = finishes(&mut b.t, &by_hand_wants(b.sheet, far, 1522.0, 1300.0), "opened");
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(asked_in_file(&b.t), "[]");
    ada_sets(&mut b, 5, "amount", "2300");
    settle(&mut b.t);
    let sheet = b.sheet;
    assert_eq!((shows(&b.t, sheet, 0, COLUMN).0, shows(&b.t, sheet, 1, COLUMN).0), (Some(2522.0), Some(3044.0)), "the next edit alone calculates nothing");
    assert!(b.t.wb.sheets().calculation().pending);
}

/// Calculated with every change again while results of Calculate now wait: all is worked out, the
/// request is over, and it does not come back with calculation by hand.
#[test]
fn issue_290_by_hand_calculated_with_every_change_ends_a_waiting_calculate_now() {
    let (mut b, far) = by_hand(ROWS);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(asked_in_file(&b.t), "[null]");
    manually(&mut b.t, false);
    assert_eq!((asked_in_file(&b.t), b.t.wb.waiting_cells()), ("[]".into(), 2), "the totals still wait");
    let failed = finishes(&mut b.t, &by_hand_wants(b.sheet, far, 1522.0, 1300.0), "with every change");
    assert!(failed.is_empty(), "{failed:#?}");
    manually(&mut b.t, true);
    ada_sets(&mut b, 5, "amount", "2300");
    settle(&mut b.t);
    let sheet = b.sheet;
    assert_eq!((shows(&b.t, sheet, 0, COLUMN).0, shows(&b.t, sheet, 1, COLUMN).0), (Some(2522.0), Some(3044.0)), "by hand again");
    assert!(b.t.wb.sheets().calculation().pending);
}

fn restore(t: &mut TempWb, file: &std::path::Path) {
    t.wb.restore_version(file, crate::Mutation { id: None, op: "restore_version", actor: Some(ADA), summary: "restore".into() }).unwrap();
}

/// A version kept while a Calculate now waited goes on when it is restored, and one kept before it
/// ends the one that waits today. Undo of the restore brings today's back, which goes on too.
#[test]
fn issue_290_by_hand_a_restored_version_has_its_own_calculate_now() {
    let dir = tempfile::tempdir().unwrap();
    let (rested, waits) = (dir.path().join("rested.duckdb"), dir.path().join("waits.duckdb"));
    let (mut b, far) = by_hand(ROWS);
    let sheet = b.sheet;
    b.t.wb.backup_to(&rested).unwrap();
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    server_calculates(&mut b.t, None).unwrap();
    b.t.wb.backup_to(&waits).unwrap();

    restore(&mut b.t, &rested);
    assert_ne!(asked_in_file(&b.t), "[null]", "nothing was asked for in that version");
    let mut failed = finishes(&mut b.t, &by_hand_wants(sheet, far, 522.0, 300.0), "the version from before");
    by_ada(&mut b.t, "step_undo", |wb| wb.undo_step(None, false).map(|_| ())).unwrap();
    assert_eq!(asked_in_file(&b.t), "[null]", "it waits again");
    failed.extend(finishes(&mut b.t, &by_hand_wants(sheet, far, 1522.0, 1300.0), "the restore undone"));

    restore(&mut b.t, &waits);
    assert_eq!(asked_in_file(&b.t), "[null]", "it waited in that version");
    failed.extend(finishes(&mut b.t, &by_hand_wants(sheet, far, 1522.0, 1300.0), "the version that waited"));
    assert_eq!(asked_in_file(&b.t), "[]");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A total, a cell that reads it, and that cell is the criterion of another formula over a Table;
/// once, and three in a chain. No Table reads a cell. One press finishes all of it.
#[test]
fn issue_290_by_hand_criteria_that_read_totals_are_finished() {
    let mut failed = Vec::new();
    for links in [1, 3] {
        for put_off in [None, Some(0)] {
            let when = format!("{links} criteria, put off {put_off:?}");
            let (mut b, far) = by_hand(ROWS);
            manually(&mut b.t, false);
            let home = b.t.wb.sheets().name_of(b.sheet).unwrap();
            let criteria = [format!("='{home}'!I1-1000"), "=E1+1100".into(), "=E2-1000".into()];
            for (n, criterion) in criteria.iter().enumerate().take(links) {
                let (row, line) = (n as u32, n + 1);
                b.t.wb.set_sheet_cells(far, &[sheet_input(row, 3, criterion)]).unwrap();
                b.t.wb.set_sheet_cells(far, &[sheet_input(row, 4, &format!("=SUMIFS(sales[amount],sales[amount],\"<\"&D{line})")), sheet_input(row, 5, &format!("=E{line}+1"))]).unwrap();
            }
            settle(&mut b.t);
            manually(&mut b.t, true);
            let wants = |sum: f64, max: f64, sums: [f64; 3]| {
                let mut wants = by_hand_wants(b.sheet, far, sum, max);
                let criteria = [sum - 1000.0, sums[0] + 1100.0, sums[1] - 1000.0];
                for n in 0..links {
                    let row = n as u32;
                    wants.extend([(far, row, 3, criteria[n], "a criterion"), (far, row, 4, sums[n], "a sum by a criterion"), (far, row, 5, sums[n] + 1.0, "what reads that sum")]);
                }
                wants
            };
            let (old, new) = (wants(522.0, 300.0, [0.0, 522.0, 0.0]), wants(1522.0, 1300.0, [222.0, 1522.0, 222.0]));
            let before = wrong_and_silent(&b.t, &old, "before");
            assert!(before.is_empty(), "{before:#?}");
            behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
            b.t.wb.put_off_results(put_off);
            server_calculates(&mut b.t, None).unwrap();
            settle(&mut b.t);
            failed.extend(wrong_and_silent(&b.t, &new, &when));
            if b.t.wb.sheets().calculation().pending || asked_in_file(&b.t) == "[null]" {
                failed.push(format!("{when}: something is left to calculate"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Totals over a small and a large Table, both wrong. They are put off together, so one press
/// finishes what reads either.
#[test]
fn issue_290_by_hand_a_small_and_a_large_table_are_both_finished() {
    let (mut b, far) = by_hand(ROWS);
    manually(&mut b.t, false);
    b.t.wb.create_table_from_query("small", "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(amount)").unwrap();
    b.t.wb.set_sheet_cells(far, &[sheet_input(0, 4, "=SUM(small[amount])"), sheet_input(0, 5, "=E1+1")]).unwrap();
    settle(&mut b.t);
    manually(&mut b.t, true);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    behind_the_totals(&b.t, "UPDATE main.small SET amount = 12 WHERE amount = 2");
    // More than the small Table alone, less than the large one.
    b.t.wb.put_off_results(Some(4));
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(b.t.wb.waiting_cells(), 3);
    let mut wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
    wants.extend([(far, 0, 4, 13.0, "the small total"), (far, 0, 5, 14.0, "what reads the small total")]);
    let failed = finishes(&mut b.t, &wants, "both");
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A single cell of a Table that is wrong in the file, beside totals that are put off. The cell is
/// worked out within the press, which then calculates again. One press still finishes the totals.
#[test]
fn issue_290_by_hand_a_wrong_single_cell_beside_totals_put_off_is_finished() {
    let (mut b, far) = by_hand(ROWS);
    manually(&mut b.t, false);
    let at = scalar(&b.t.wb, "SELECT count(*) FROM sales WHERE _rf_ord <= (SELECT _rf_ord FROM sales WHERE amount = 300)").as_f64().unwrap();
    b.t.wb.set_sheet_cells(far, &[sheet_input(0, 4, &format!("=INDEX(sales[amount],{at})")), sheet_input(0, 5, "=E1+1")]).unwrap();
    settle(&mut b.t);
    assert_eq!(shows(&b.t, far, 0, 5), (Some(301.0), false));
    manually(&mut b.t, true);
    behind_the_totals(&b.t, "UPDATE main.sales SET amount = 1300 WHERE amount = 300");
    b.t.wb.put_off_results(Some(0));
    server_calculates(&mut b.t, None).unwrap();
    assert_eq!(shows(&b.t, far, 0, 5), (Some(1301.0), false), "the cell is worked out within the press");
    assert!(b.t.wb.waiting_cells() > 0, "the totals are put off");
    let mut wants = by_hand_wants(b.sheet, far, 1522.0, 1300.0);
    wants.extend([(far, 0, 4, 1300.0, "the single cell"), (far, 0, 5, 1301.0, "what reads the single cell")]);
    let failed = finishes(&mut b.t, &wants, "a single cell");
    assert!(failed.is_empty(), "{failed:#?}");
    assert_ne!(asked_in_file(&b.t), "[null]");
}

/// The same single cell beside a calculation that never comes to rest: it ends within the change
/// and put off, and says that its results may be out of date. The press takes at most 3
/// calculations here, and the results stored later 2 more.
#[test]
fn issue_290_by_hand_a_wrong_single_cell_beside_a_calculation_that_never_rests_ends() {
    let mut failed = Vec::new();
    for moving in ["=RAND()", "=INDIRECT(\"B10\")+1"] {
        for put_off in [None, Some(0)] {
            let when = format!("{moving}, put off {put_off:?}");
            let (mut t, far) = restless(moving, 1);
            t.wb.create_table_from_query("small", "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(amount)").unwrap();
            t.wb.set_sheet_cells(far, &[sheet_input(0, 4, "=INDEX(small[amount],2)")]).unwrap();
            settle(&mut t);
            t.wb.set_sheet_cells(far, &[sheet_input(0, 5, "=E1+1")]).unwrap();
            settle(&mut t);
            assert_eq!(shows(&t, far, 0, 5), (Some(3.0), false));
            behind_the_totals(&t, "UPDATE main.small SET amount = 12 WHERE amount = 2");
            t.wb.put_off_results(put_off);
            let before = calculations_made(&t, far);
            server_calculates(&mut t, None).unwrap();
            let within = calculations_made(&t, far) - before;
            let mut stores = 0;
            while t.wb.waiting_cells() > 0 && stores < 10 {
                let read = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
                t.wb.store_results(read).unwrap();
                stores += 1;
            }
            let made = calculations_made(&t, far) - before;
            if within > 3.0 || made > 5.0 || t.wb.waiting_cells() > 0 {
                failed.push(format!("{when}: {within} calculations within the press, {made} in all, {stores} stores"));
            }
            if shows(&t, far, 0, 5) != (Some(13.0), false) {
                failed.push(format!("{when}: what reads the single cell shows {:?}", shows(&t, far, 0, 5)));
            }
            if !t.wb.sheets().calculation().pending || asked_in_file(&t) == "[null]" {
                failed.push(format!("{when}: it did not end, or nothing says that results may be out of date"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
