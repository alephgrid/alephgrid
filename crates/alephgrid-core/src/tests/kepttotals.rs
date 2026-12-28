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
