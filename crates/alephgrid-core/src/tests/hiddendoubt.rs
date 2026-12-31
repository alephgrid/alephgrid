//! What a version that calculates hidden sheets says of numbers it could not check or bring up to date
//! (#393): they carry a mark, whatever reads them does as well, and a number that has nothing to do with
//! them carries none.
use super::*;
use crate::recalc::CellsBehind;
use crate::sheets::trace::MOST_FORMULAS;
use crate::{CellArea, CellSpot, DataTable, FormulaLanguage};

const TABLES: &str = "sheet_data_tables:";

fn put(wb: &mut Workbook, sheet: u32, row: u32, column: u32, value: &str) {
    wb.set_sheet_cells(sheet, &[sheet_input(row, column, value)]).unwrap_or_else(|e| panic!("typing {value} was refused: {e:#}"));
}

/// What a cell shows, and whether it is marked.
fn seen(wb: &Workbook, sheet: u32, row: u32, column: u32) -> (String, bool) {
    let marked = wb.sheets().fetch(sheet, 0, 20, 10).unwrap().stale.contains(&(row, column));
    (cell_text(wb, sheet, row, column).unwrap_or_default(), marked)
}

fn is(text: &str) -> (String, bool) {
    (text.to_string(), false)
}

/// Work out what waits, for as long as that ends.
fn work_out(wb: &mut Workbook) {
    for _ in 0..10 {
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        wb.store_results(results).unwrap_or_else(|e| panic!("the results were refused: {e:#}"));
    }
}

fn first_record(wb: &mut Workbook, column: &str, value: &str) {
    let view = wb.shared.table_view("sales").id;
    wb.edit(view, &[edit(0, column, value)]).unwrap();
}

/// Run `check` for each case, on a thread of its own because the fault points and the lowered limits are
/// kept by thread, and tell all that went wrong together.
fn each<T: std::fmt::Debug + Copy + Send + 'static>(cases: &[T], check: fn(T)) {
    let mut wrong = Vec::new();
    for case in cases.iter().copied() {
        if let Err(e) = std::thread::spawn(move || check(case)).join() {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            wrong.push(format!("{case:?}: {why}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

/// The settings of the workbook hold what 0.7.0 leaves there: a plain list of Tables in the place of this
/// version's note, and nothing that waits.
fn note_of_070(wb: &Workbook) {
    wb.conn.execute_batch("DELETE FROM _rf_meta WHERE key IN ('shown_rows', 'waiting_cells'); INSERT INTO _rf_meta (key, value) VALUES ('shown_rows', '[]'), ('waiting_cells', '[]')").unwrap();
}

// ---- A data table that is not followed ----

const PLAN: u32 = 0;

/// On `Plan`, in `A3:B5`, `A1` times ten plus `B1` for the values 1 and 2 of `A1`: the results are in
/// `B4:B5`, and `D1` adds them up. `F2` and `F3` have nothing to do with that.
fn plan() -> TempWb {
    let mut t = TempWb::new();
    assert_eq!(t.wb.with_sheets(|s| s.create("Plan").map(|i| i.index)).unwrap(), PLAN);
    for (row, column, value) in [(0, 0, "7"), (0, 1, "100"), (2, 1, "=A1*10+B1"), (3, 0, "1"), (4, 0, "2"), (0, 5, "5"), (1, 5, "=F1*2"), (2, 5, "=SUM(F1:F2)")] {
        put(&mut t.wb, PLAN, row, column, value);
    }
    let area = CellArea { row: 2, column: 0, rows: 3, columns: 2 };
    t.wb.set_data_table(PLAN, DataTable::new(area, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
    put(&mut t.wb, PLAN, 0, 3, "=B4+B5");
    assert_eq!([results(&t.wb), vec![seen(&t.wb, PLAN, 0, 3)]].concat(), [is("110"), is("120"), is("230")]);
    t
}

fn results(wb: &Workbook) -> Vec<(String, bool)> {
    vec![seen(wb, PLAN, 3, 1), seen(wb, PLAN, 4, 1)]
}

/// As a version leaves the file that found the data table too slow to follow every change.
fn too_slow(wb: &Workbook) {
    let changed = wb.conn.execute("UPDATE _rf_meta SET value = replace(value, '\"stale\":false', '\"stale\":true') WHERE starts_with(key, ?)", [TABLES]).unwrap();
    assert_eq!(changed, 1);
}

/// Above the limit of formulas that are looked at, it is not known what reads a data table, so none is
/// followed. Its results are marked then. The other formulas are worked out as ever: a mark on them would
/// never go away, because the next change brings back what Recalculate took off.
#[test]
fn one_data_table_does_not_mark_every_formula_of_a_large_workbook() {
    each(&["changed", "recalculated and changed", "opened with the mark in the file", "the same, recalculated and changed"], |case| {
        let mut t = plan();
        MOST_FORMULAS.set(2);
        if case.contains("file") || case.contains("same") {
            too_slow(&t.wb);
            t.reopen();
        }
        put(&mut t.wb, PLAN, 0, 1, "200");
        if case.contains("recalculated") {
            t.wb.recalculate_data_tables(PLAN).unwrap();
            assert_eq!(results(&t.wb), [is("210"), is("220")], "recalculated");
            put(&mut t.wb, PLAN, 0, 1, "300");
        }
        let right = if case.contains("recalculated") { ["310", "320"] } else { ["210", "220"] };
        put(&mut t.wb, PLAN, 0, 5, "6");
        let mut wrong = Vec::new();
        for when in ["after the change", "opened again"] {
            for ((text, marked), right) in results(&t.wb).into_iter().zip(right) {
                if !marked && text != right {
                    wrong.push(format!("{when}: a result of the data table is {text} without a mark; right is {right}"));
                }
            }
            let others = [seen(&t.wb, PLAN, 1, 5), seen(&t.wb, PLAN, 2, 5)];
            if others != [is("12"), is("18")] {
                wrong.push(format!("{when}: F2 and F3, which do not read the data table, are {others:?}; right is 12 and 18 without a mark"));
            }
            t.reopen();
        }
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    });
}

/// Guard: a total that waits is another matter. It gets its result, and until then any formula may read it.
#[test]
fn a_waiting_total_still_marks_what_reads_it_in_a_large_workbook() {
    each(&[()], |()| {
        let mut t = TempWb::new();
        t.wb.with_sheets(|s| s.create("Plan").map(|_| ())).unwrap();
        put(&mut t.wb, PLAN, 0, 5, "5");
        put(&mut t.wb, PLAN, 1, 5, "=F1*2");
        t.wb.create_table_from_query("sales", "SELECT 1 AS amount FROM range(100)").unwrap();
        put(&mut t.wb, PLAN, 7, 5, "=MAX(sales[amount])");
        put(&mut t.wb, PLAN, 8, 5, "=F8*2");
        MOST_FORMULAS.set(1);
        t.wb.put_off_above = Some(0);
        first_record(&mut t.wb, "amount", "11");
        assert_eq!([seen(&t.wb, PLAN, 7, 5), seen(&t.wb, PLAN, 8, 5)], [("1".into(), true), ("2".into(), true)]);
        work_out(&mut t.wb);
        assert_eq!([seen(&t.wb, PLAN, 7, 5), seen(&t.wb, PLAN, 8, 5), seen(&t.wb, PLAN, 1, 5)], [is("11"), is("22"), is("10")]);
    });
}

/// The row of the result of data table `i` of [`chain`].
fn result_row(i: u32) -> u32 {
    3 * i + 1
}

/// `n` data tables on `Plan`, in columns A and B below each other, each with one result. It is 1 more than
/// the result of the next one in the list; the last goes by `H1`, which holds 5. Every result is right.
fn chain(n: u32) -> TempWb {
    let mut t = TempWb::new();
    assert_eq!(t.wb.with_sheets(|s| s.create("Plan").map(|i| i.index)).unwrap(), PLAN);
    put(&mut t.wb, PLAN, 0, 7, "5");
    for i in 0..n {
        let next = if i + 1 < n { format!("$B${}", result_row(i + 1) + 1) } else { "$H$1".into() };
        put(&mut t.wb, PLAN, 3 * i, 1, &format!("=$J$1+{next}"));
        put(&mut t.wb, PLAN, result_row(i), 0, "1");
        let area = CellArea { row: 3 * i, column: 0, rows: 2, columns: 2 };
        t.wb.set_data_table(PLAN, DataTable::new(area, None, Some(CellSpot { row: 0, column: 9 }))).unwrap();
    }
    // Each change brings them some way.
    for _ in 0..n {
        put(&mut t.wb, PLAN, 19, 8, "x");
        t.wb.recalculate_data_tables(PLAN).unwrap();
    }
    assert_eq!(chained(&t.wb, n), (0..n).map(|i| is(&(5 + n - i).to_string())).collect::<Vec<_>>());
    t
}

fn chained(wb: &Workbook, n: u32) -> Vec<(String, bool)> {
    (0..n).map(|i| seen(wb, PLAN, result_row(i), 1)).collect()
}

/// `H1` is 50 now: each result is right, or marked.
#[track_caller]
fn right_or_marked(wb: &Workbook, n: u32, when: &str) {
    let now = chained(wb, n);
    let ok = (0..n).zip(&now).all(|(i, (text, marked))| *marked || *text == (50 + n - i).to_string());
    assert!(ok, "{when}: the results, and whether each is marked, are {now:?}; right is {:?}", (0..n).map(|i| 50 + n - i).collect::<Vec<_>>());
}

/// Data tables that read each other, each the next one in the list, so that one time through the list
/// brings a new value on by one table only.
#[test]
fn a_chain_of_data_tables_is_right_or_marked() {
    let sizes = [2, 3, 4, 6];
    let cases: Vec<(u32, &str)> = ["recalculated in a large workbook", "one change", "changed and recalculated"].into_iter().flat_map(|how| sizes.map(|n| (n, how))).collect();
    each(&cases, |(n, how)| {
        let mut t = chain(n);
        if how.contains("large") {
            MOST_FORMULAS.set(1);
        }
        put(&mut t.wb, PLAN, 0, 7, "50");
        right_or_marked(&t.wb, n, "after the change");
        if how.contains("recalculated") {
            t.wb.recalculate_data_tables(PLAN).unwrap();
            right_or_marked(&t.wb, n, "recalculated");
        }
        t.reopen();
        right_or_marked(&t.wb, n, "opened again");
    });
}

/// The last data table reads the first: no results fit all of them. Working them out ends all the same,
/// and a result that does not fit what its table reads now is marked.
#[test]
fn data_tables_in_a_circle_end_and_are_marked() {
    let cases: Vec<(u32, &str)> = ["recalculated in a large workbook", "one change", "changed and recalculated"].into_iter().flat_map(|how| [2, 4].map(|n| (n, how))).collect();
    each(&cases, |(n, how)| {
        let mut t = chain(n);
        if how.contains("large") {
            MOST_FORMULAS.set(1);
        }
        let fits_or_marked = |wb: &Workbook, when: &str| {
            let now = chained(wb, n);
            let value = |i: u32| now[(i % n) as usize].0.parse::<f64>().unwrap();
            assert!((0..n).all(|i| now[i as usize].1 || value(i) == value(i + 1) + 1.0), "{when}: each should be 1 more than the next, and the last than the first, or marked: {now:?}");
        };
        put(&mut t.wb, PLAN, 3 * (n - 1), 1, "=$J$1+$B$2");
        fits_or_marked(&t.wb, "after the change");
        if how.contains("recalculated") {
            t.wb.recalculate_data_tables(PLAN).unwrap();
            fits_or_marked(&t.wb, "recalculated");
        }
        t.reopen();
        fits_or_marked(&t.wb, "opened again");
    });
}

/// Recalculate is for one sheet. The data table there reads one of another sheet that is still behind, so
/// its new result goes by an old one. That is marked where the program knows what a data table reads. In a
/// workbook with too many formulas it does not know, and only the table that is behind is marked: `docs/MCP.md`
/// has to say so.
#[test]
fn a_data_table_recalculated_from_one_that_is_behind() {
    each(&[false, true], |large| {
        let mut t = chain(1);
        const OTHER: u32 = 1;
        assert_eq!(t.wb.with_sheets(|s| s.create("Other").map(|i| i.index)).unwrap(), OTHER);
        for (row, column, value) in [(0, 7, "5"), (0, 1, "=$J$1+$H$1"), (1, 0, "1")] {
            put(&mut t.wb, OTHER, row, column, value);
        }
        let area = CellArea { row: 0, column: 0, rows: 2, columns: 2 };
        t.wb.set_data_table(OTHER, DataTable::new(area, None, Some(CellSpot { row: 0, column: 9 }))).unwrap();
        put(&mut t.wb, PLAN, 0, 1, "=$J$1+Other!$B$2");
        let both = |wb: &Workbook| [seen(wb, OTHER, 1, 1), seen(wb, PLAN, 1, 1)];
        assert_eq!(both(&t.wb), [is("6"), is("7")]);
        if large {
            MOST_FORMULAS.set(1);
        } else {
            // The one on `Other` alone is too slow to follow.
            let changed = t.wb.conn.execute("UPDATE _rf_meta SET value = replace(value, '\"stale\":false', '\"stale\":true') WHERE key = (SELECT max(key) FROM _rf_meta WHERE starts_with(key, ?))", [TABLES]).unwrap();
            assert_eq!(changed, 1);
        }
        put(&mut t.wb, OTHER, 0, 7, "50");
        assert_eq!(both(&t.wb), [("6".into(), true), ("7".into(), true)], "changed");
        t.wb.recalculate_data_tables(PLAN).unwrap();
        assert_eq!(both(&t.wb), [("6".into(), true), ("7".into(), !large)], "recalculated on Plan; right is 51 and 52");
        t.wb.recalculate_data_tables(OTHER).unwrap();
        t.wb.recalculate_data_tables(PLAN).unwrap();
        assert_eq!(both(&t.wb)[1], is("52"), "recalculated on Other and then on Plan");
    });
}

/// `offers[price]` is `id` plus `Plan!D1`, which adds up the results of the data table.
fn prices(wb: &Workbook) -> Vec<f64> {
    let view = wb.shared.table_view("offers").id;
    all_rows(wb, view).iter().map(|r| r[1].as_f64().unwrap_or_else(|| r[1].as_str().unwrap().parse().unwrap())).collect()
}

/// Rows of a Table whose formula goes by a marked cell are no more certain than the cell. No total over a
/// Table waits here, which is all that such a read asked about.
#[test]
fn rows_that_go_by_a_marked_data_table_are_known_to() {
    each(&["too slow to follow", "the file could not be checked"], |case| {
        let mut t = plan();
        t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
        t.wb.add_formula_column_as("offers", "price", "=[@id]+Plan!$D$1", FormulaLanguage::Sheet).unwrap();
        assert_eq!(prices(&t.wb), [231.0, 232.0, 233.0]);
        let asked = |wb: &Workbook| {
            let r = wb.reader().unwrap();
            let (since, quiet) = r.nothing_waits().unwrap();
            (quiet, r.rows_behind(&[("offers".into(), Some(vec!["price".into()]))], since).unwrap())
        };
        assert_eq!((asked(&t.wb).0, asked(&t.wb).1.state), (true, CellsBehind::AtRest), "before");
        if case == "too slow to follow" {
            too_slow(&t.wb);
            put(&mut t.wb, PLAN, 0, 1, "200");
        } else {
            // `B1` changes and the data table does not follow, as in a version that does not see it.
            let (key, table): (String, String) = t.wb.conn.query_row("SELECT key, value FROM _rf_meta WHERE starts_with(key, ?)", [TABLES], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = ?", [&key]).unwrap();
            put(&mut t.wb, PLAN, 0, 1, "200");
            crate::storage::meta_set(&t.wb.conn, &key, &table).unwrap();
            note_of_070(&t.wb);
            crate::faults::fail_times("mend", 10);
            t.reopen();
        }
        assert_eq!((seen(&t.wb, PLAN, 0, 3), prices(&t.wb)), (("230".into(), true), vec![231.0, 232.0, 233.0]), "the cell is marked, and the rows go by it");
        let (quiet, behind) = asked(&t.wb);
        assert_eq!((quiet, behind.state), (false, CellsBehind::Waiting), "nothing waits, and the state of the rows");
        assert_eq!(behind.cells.iter().map(|c| c.cell.as_str()).collect::<Vec<_>>(), ["Plan!D1"]);
        // Rows that read no cell are as certain as ever.
        let ids = t.wb.reader().unwrap().rows_behind(&[("offers".into(), Some(vec!["id".into()]))], t.wb.revision().unwrap()).unwrap();
        assert_eq!(ids.state, CellsBehind::AtRest, "the column id");

        crate::faults::reset();
        if case == "too slow to follow" {
            t.wb.recalculate_data_tables(PLAN).unwrap();
        } else {
            t.reopen();
        }
        put(&mut t.wb, PLAN, 9, 9, "x");
        work_out(&mut t.wb);
        assert_eq!((seen(&t.wb, PLAN, 0, 3), prices(&t.wb)), (is("430"), vec![431.0, 432.0, 433.0]), "afterwards");
        assert_eq!((asked(&t.wb).0, asked(&t.wb).1.state), (true, CellsBehind::AtRest), "afterwards");
    });
}

// ---- Totals ----

const REPORT: u32 = 1;
const CALC: u32 = 2;

/// `sales` has 1,000 records, 50 of each region `r0` to `r19`, whose largest amount is 96.
fn sales() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales", "SELECT 'r' || (i % 20) AS region, (i % 97)::DOUBLE AS amount FROM range(1000) t(i)").unwrap();
    assert_eq!(t.wb.with_sheets(|s| Ok((s.create("Report")?.index, s.create("Calc")?.index))).unwrap(), (REPORT, CALC));
    t
}

/// The results of a data table that reads a total go by the earlier total until the new one is stored.
#[test]
fn a_data_table_over_a_waiting_total_is_marked_as_the_total_is() {
    each(&[(false, "changed"), (true, "changed"), (false, "opened again"), (true, "opened again"), (true, "opened after 0.7.0")], |(hidden, when)| {
        let mut t = sales();
        for (row, column, value) in [(0, 0, "2"), (0, 1, "=MAX(sales[amount])"), (2, 1, "=A1+B1"), (3, 0, "10")] {
            put(&mut t.wb, CALC, row, column, value);
        }
        let area = CellArea { row: 2, column: 0, rows: 2, columns: 2 };
        t.wb.set_data_table(CALC, DataTable::new(area, None, Some(CellSpot { row: 0, column: 0 }))).unwrap();
        put(&mut t.wb, REPORT, 0, 0, "=Calc!B4");
        put(&mut t.wb, REPORT, 1, 0, "=Calc!B1");
        if hidden {
            t.wb.with_sheets(|s| s.hide_sheet(CALC)).unwrap();
        }
        let all = |wb: &Workbook| [seen(wb, REPORT, 1, 0), seen(wb, REPORT, 0, 0)];
        assert_eq!(all(&t.wb), [is("96"), is("106")]);
        t.wb.put_off_above = Some(0);
        first_record(&mut t.wb, "amount", "500");
        if when == "opened after 0.7.0" {
            note_of_070(&t.wb);
        }
        if when != "changed" {
            t.reopen();
        }
        let [total, reader] = all(&t.wb);
        assert_eq!(total, ("96".into(), true), "what reads the total itself is marked");
        let result = if hidden { None } else { Some(("the result of the data table", seen(&t.wb, CALC, 3, 1))) };
        let wrong: Vec<_> = result.into_iter().chain([("the cell that reads it", reader)]).filter(|(_, (text, marked))| !marked && text != "510").collect();
        assert!(wrong.is_empty(), "without a mark while the total waits, where 510 is right: {wrong:?}");
        work_out(&mut t.wb);
        assert_eq!(all(&t.wb), [is("500"), is("510")], "once the total is stored");
    });
}

/// `Calc!A1` counts the records of the region that `Report!B1` names, `r3`: 50. Then a row comes in above
/// that cell while `Calc` is hidden, and `Calc` is shown again.
fn moved_while_hidden(mut t: TempWb) -> TempWb {
    // Under the names the server gives these changes: the check at opening goes by them.
    t.wb.mutating("sheet_hide", None, |wb| wb.with_sheets(|s| s.hide_sheet(CALC).map(|_| ()))).unwrap();
    t.wb.mutating("sheet_insert_rows", None, |wb| wb.with_sheets(|s| s.insert_rows(REPORT, 0, 1).map(|_| ()))).unwrap();
    t.wb.mutating("sheet_unhide", None, |wb| wb.with_sheets(|s| s.unhide_sheet("Calc").map(|_| ()))).unwrap();
    t
}

fn counted() -> TempWb {
    let mut t = sales();
    put(&mut t.wb, REPORT, 0, 1, "r3");
    put(&mut t.wb, CALC, 0, 0, "=COUNTIFS(sales[region],Report!B1)");
    assert_eq!(seen(&t.wb, CALC, 0, 0), is("50"));
    t
}

fn input_of(wb: &Workbook) -> String {
    wb.sheets().cell_detail(CALC, 0, 0).unwrap().input
}

/// This version follows the cell. That stays known after 0.7.0 had the workbook and put its own note in
/// the place of this version's: the steps alone look like those of 0.6.0, which did not follow it.
#[test]
fn a_formula_this_version_followed_stays_after_070_had_the_workbook() {
    each(&["opened in 0.7.0", "changed in 0.7.0", "opened in 0.7.0 twice"], |case| {
        let mut t = moved_while_hidden(counted());
        let followed = "=COUNTIFS(sales[region],Report!B2)";
        assert_eq!((seen(&t.wb, CALC, 0, 0), input_of(&t.wb).as_str()), (is("50"), followed));
        t.reopen();
        work_out(&mut t.wb);
        assert_eq!((seen(&t.wb, CALC, 0, 0), input_of(&t.wb).as_str()), (is("50"), followed), "opened again by this version");
        let times = if case.ends_with("twice") { 2 } else { 1 };
        for _ in 0..times {
            if case == "changed in 0.7.0" {
                first_record(&mut t.wb, "region", "r3");
            }
            note_of_070(&t.wb);
            t.reopen();
            work_out(&mut t.wb);
            let right = if case == "changed in 0.7.0" { "51" } else { "50" };
            assert_eq!((seen(&t.wb, CALC, 0, 0), input_of(&t.wb).as_str()), (is(right), followed), "{case}");
        }
    });
}

/// Guard for what keeps the case above right: 0.6.0 had the workbook after this version, did not follow
/// the cell and counted by the empty one, and then 0.7.0 had it. That address is still found.
#[test]
fn an_address_060_left_behind_after_this_version_is_still_found() {
    each(&[()], |()| {
        let t = counted();
        // What this version noted before 0.6.0 came. 0.6.0 and 0.7.0 leave what they do not know.
        t.wb.conn.execute_batch("CREATE TABLE before AS SELECT * FROM _rf_meta WHERE key NOT IN ('revision', 'label_places')").unwrap();
        let mut t = moved_while_hidden(t);
        let sql = "DELETE FROM _rf_meta WHERE key NOT IN ('revision', 'label_places'); INSERT INTO _rf_meta SELECT * FROM before; DROP TABLE before;
                   UPDATE _rf_table_cells SET formula = replace(formula, 'B2', 'B1'), kind = 'number', num = 0;";
        t.wb.conn.execute_batch(sql).unwrap();
        note_of_070(&t.wb);
        t.reopen();
        work_out(&mut t.wb);
        let (text, marked) = seen(&t.wb, CALC, 0, 0);
        assert!(marked || text == "50" || text == "#REF!", "it shows {text} without a mark; right is 50");
    });
}
