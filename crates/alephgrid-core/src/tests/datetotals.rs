//! Totals over a Table with a filter on a date (#163) that are kept between changes (#281, #287):
//! what is kept, what an edit moves and what is worked out again after opening all go by the same
//! reading of the date as the grid. Wanted numbers come from the rows the grid shows, or are
//! written out.
use super::datetext::speak;
use super::*;
use serde_json::json;

/// Where the formulas stand, beside the Table.
const COLUMN: u32 = 8;
/// By address, which follows the filter, and by name, which does not.
const FORMULAS: [&str; 3] = ["=SUM(D2:D50)", "=COUNT(D2:D50)", "=SUM(visits[n])"];

struct Book {
    t: TempWb,
    sheet: u32,
    /// A view of every record, for edits of records the filter does not show.
    whole: u64,
}

impl Book {
    /// `visits`: one on each of the days that `4/1/27` may be, and one in the year 4, as which
    /// 0.6.0 read it. With `looks_up`, a calculated column that reads another Table.
    fn new(looks_up: bool) -> Book {
        let mut t = TempWb::new();
        t.wb.create_table_from_query(
            "visits",
            "SELECT * FROM (VALUES (1, DATE '2027-01-04', TIMESTAMP '2027-01-04 09:00:00', 10, 'a'), (2, DATE '2027-04-01', TIMESTAMP '2027-04-01 14:30:00', 200, 'b'), (3, DATE '0004-01-27', NULL, 3000, 'c')) v(id, day, moment, n, who)",
        )
        .unwrap();
        if looks_up {
            t.wb.create_table_from_query("names", "SELECT * FROM (VALUES ('a', 'Ann'), ('b', 'Bo'), ('c', 'Cy')) v(who, name)").unwrap();
            t.wb.add_formula_column_as("visits", "name", "=XLOOKUP([@who],names[who],names[name])", FormulaLanguage::Sheet).unwrap();
        }
        let sheet = t.wb.sheet_table("visits").unwrap().unwrap().sheet;
        let whole = t.wb.open_view(spec("visits")).unwrap().view_id;
        Book { t, sheet, whole }
    }

    fn enter(&mut self) {
        let cells: Vec<SheetInput> = FORMULAS.iter().enumerate().map(|(i, f)| sheet_input(i as u32, COLUMN, f)).collect();
        self.t.wb.set_sheet_cells(self.sheet, &cells).unwrap();
        self.settle();
    }

    fn grid(&self) -> u64 {
        self.t.wb.shared.table_view("visits").id
    }

    /// Filter the Table for everyone on a day (`None`: no filter), and look at it.
    fn show(&mut self, day: Option<&str>) {
        let filters = day.map(|d| Filter { column: "day".into(), op: FilterOp::Eq, value: json!(d) }).into_iter().collect();
        self.t.wb.set_table_view("visits", ViewSpec { filters, ..spec("visits") }).unwrap();
        self.settle();
        self.t.wb.view_info(self.grid()).unwrap();
    }

    fn set(&mut self, record: i64, column: &str, value: &str) {
        let one = CellEdit { row: 0, column: column.into(), value: Some(value.into()), record: Some(record), base: None };
        self.t.wb.edit(self.whole, &[one]).unwrap();
        self.settle();
    }

    fn settle(&mut self) {
        while self.t.wb.waiting_cells() > 0 {
            let results = self.t.wb.reader().unwrap().waiting_results().unwrap().expect("something waits");
            self.t.wb.store_results(results).unwrap();
        }
    }

    fn reopen(&mut self) {
        self.t.reopen();
        self.whole = self.t.wb.open_view(spec("visits")).unwrap().view_id;
    }

    /// What the formulas show.
    fn totals(&self) -> Vec<f64> {
        (0..FORMULAS.len() as u32).map(|r| cell_text(&self.t.wb, self.sheet, r, COLUMN).unwrap().replace(',', "").parse().unwrap()).collect()
    }

    /// Which of the formulas are shown as out of date.
    fn waits(&self) -> Vec<bool> {
        let b = self.t.wb.sheets().fetch_from(self.sheet, 0, FORMULAS.len() as u32, COLUMN, 1).unwrap();
        (0..FORMULAS.len() as u32).map(|r| b.stale.contains(&(r, COLUMN))).collect()
    }

    /// The totals are those of the rows in the grid, and nothing waits.
    fn check(&self, when: &str) {
        let numbers = |view: u64| all_rows(&self.t.wb, view).iter().map(|r| r[3].as_f64().or_else(|| r[3].as_str()?.parse().ok()).unwrap()).collect::<Vec<f64>>();
        let (shown, every) = (numbers(self.grid()), numbers(self.whole));
        assert_eq!(self.totals(), [shown.iter().sum(), shown.len() as f64, every.iter().sum()], "{when}: the grid shows {shown:?}");
        assert_eq!(self.waits(), [false; 3], "{when}");
    }

    /// Leave the file as 0.6.0 did with a filter on `4/1/27`: with totals of the year 4 (the
    /// filter now is on that day), a wrong total by name, and none of the notes of later versions.
    fn as_saved_by_0_6_0(&mut self) {
        assert_eq!(self.totals(), [3000.0, 1.0, 3210.0]);
        let conn = &self.t.wb.conn;
        assert_eq!(conn.execute("UPDATE _rf_sheet_tables SET view = replace(view, '0004-01-27', '4/1/27') WHERE contains(view, '0004-01-27')", []).unwrap(), 1);
        assert_eq!(conn.execute("UPDATE _rf_table_cells SET num = 9999 WHERE num = 3210", []).unwrap(), 1);
        conn.execute("DELETE FROM _rf_meta WHERE key IN ('shown_rows', 'filter_dates_read')", []).unwrap();
    }

    fn notes(&self) -> Vec<(String, String)> {
        let mut s = self.t.wb.conn.prepare("SELECT key, value FROM _rf_meta ORDER BY key").unwrap();
        let all = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        all.collect::<std::result::Result<_, _>>().unwrap()
    }
}

/// The first open marks every total, the renewal of filter dates adds nothing to that, and what is
/// worked out is of the rows shown. The next open writes and calculates nothing.
#[test]
fn a_file_of_0_6_0_with_a_date_filter_shows_the_totals_of_its_rows_after_the_first_open() {
    for looks_up in [false, true] {
        let mut b = Book::new(looks_up);
        b.show(Some("0004-01-27"));
        b.enter();
        b.as_saved_by_0_6_0();
        b.reopen();
        assert_eq!(b.waits(), [true; 3], "opened");
        b.t.wb.renew_filter_dates().unwrap();
        assert_eq!((b.waits(), b.t.wb.waiting_cells()), (vec![true; 3], 3), "renewed");
        b.settle();
        assert_eq!(b.totals(), [200.0, 1.0, 3210.0], "looks up: {looks_up}");
        b.check("worked out");

        let before = b.notes();
        b.reopen();
        b.t.wb.renew_filter_dates().unwrap();
        assert_eq!((b.notes(), b.t.wb.waiting_cells()), (before, 0), "once");
        b.check("opened again");
    }
}

/// The marks of the first open cannot be written. The renewal that comes next can write its own,
/// which must not end the others.
#[test]
fn renewing_filter_dates_keeps_the_marks_that_could_not_be_written() {
    let mut b = Book::new(false);
    b.show(Some("0004-01-27"));
    b.enter();
    b.as_saved_by_0_6_0();
    crate::faults::fail_next("shown_rows");
    b.reopen();
    crate::faults::reset();
    assert_eq!((b.waits(), b.t.wb.waiting_cells()), (vec![true; 3], 0), "shown from memory");
    b.t.wb.renew_filter_dates().unwrap();
    assert_eq!((b.waits(), b.t.wb.waiting_cells()), (vec![true; 3], 2), "those that follow the filter are in the file");
    b.settle();
    assert_eq!(b.totals(), [200.0, 1.0, 3210.0]);
    b.check("worked out");
    assert!(b.notes().iter().any(|(key, _)| key == "shown_rows"));
}

/// Rows enter and leave the filter, in a column shown month first and in one shown day first.
#[test]
fn a_row_moved_in_or_out_of_a_date_filter_leaves_the_totals_of_the_rows_shown() {
    for (locale, day, inside, outside) in [("en-US", "2027-04-01", 1, 0), ("en-GB", "2027-01-04", 0, 1)] {
        let mut b = Book::new(false);
        speak(&mut b.t, "visits", locale);
        b.show(Some("4/1/27"));
        b.enter();
        let n = [10.0, 200.0][inside as usize];
        assert_eq!(b.totals(), [n, 1.0, 3210.0], "{locale}");
        // Shown or not until the filter is set again, the totals go by the grid.
        let again = |b: &mut Book, when: &str, want: [f64; 2]| {
            b.check(&format!("{locale}, {when}"));
            b.show(None);
            b.check(&format!("{locale}, {when}, no filter"));
            b.show(Some("4/1/27"));
            b.check(&format!("{locale}, {when}, set again"));
            assert_eq!(b.totals()[..2], want, "{locale}, {when}");
        };
        b.set(2, "day", day);
        again(&mut b, "a row entered", [n + 3000.0, 2.0]);
        b.set(inside, "day", "2027-06-15");
        // It is still shown: its number counts as long as it is.
        b.set(inside, "n", "77");
        again(&mut b, "a row left", [3000.0, 1.0]);
        // The day that the other reading means stays outside.
        b.set(outside, "n", "5");
        again(&mut b, "a row outside changed", [3000.0, 1.0]);
        b.show(None);
        b.set(2, "n", "3001");
        b.show(Some("4/1/27"));
        b.check(&format!("{locale}, changed without the filter"));
        assert_eq!(b.totals()[0], 3001.0, "{locale}");
    }
}

/// The same text means another day once the column is shown otherwise. A total kept from before
/// is moved by an edit only for the rows it is of.
#[test]
fn a_total_kept_under_another_reading_of_the_date_goes_by_its_own_rows() {
    let mut b = Book::new(false);
    speak(&mut b.t, "visits", "en-US");
    b.show(Some("4/1/27"));
    b.enter();
    for (locale, total, record, value) in [("en-GB", 10.0, 1, "201"), ("en-US", 201.0, 0, "11"), ("en-GB", 11.0, 1, "202"), ("en-US", 202.0, 0, "12")] {
        speak(&mut b.t, "visits", locale);
        b.settle();
        assert_eq!(b.totals()[0], total, "{locale}");
        b.check(locale);
        // A row of the other reading.
        b.set(record, "n", value);
        b.check(&format!("{locale}, after an edit"));
    }
}

/// A row had left the filter, so the open marks the totals, without a revision. The file is closed
/// before they are worked out, and 0.6.0 does that by its own reading, without a revision too.
#[test]
fn totals_marked_here_and_worked_out_by_0_6_0_are_renewed() {
    let mut b = Book::new(false);
    b.show(Some("4/1/27"));
    b.enter();
    b.set(1, "day", "2027-06-15");
    b.check("still shown");
    assert_eq!(b.totals()[0], 200.0);
    let revision = b.t.wb.revision().unwrap();
    b.reopen();
    assert_eq!(b.waits(), [true, true, false], "opened");
    crate::storage::meta_set(&b.t.wb.conn, "waiting_cells", "[]").unwrap();
    assert_eq!(b.t.wb.conn.execute("UPDATE _rf_table_cells SET num = 3000 WHERE num = 200", []).unwrap(), 1);
    b.reopen();
    assert_eq!(b.t.wb.revision().unwrap(), revision);
    b.t.wb.renew_filter_dates().unwrap();
    assert_eq!(b.waits(), [true, true, false], "renewed");
    b.settle();
    assert_eq!(b.totals()[..2], [0.0, 0.0]);
    b.check("worked out");
}
