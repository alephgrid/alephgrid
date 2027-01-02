//! More about data tables and pivots that go by each other, and about what a data table goes by (#443, #446).
use super::*;
use crate::analysis::Aggregate;
use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};

/// A pivot at column `J` of this row (from 1) over `F:G`, with names in `F` and numbers in `G`, both with a
/// heading in the same row. Returns the cell of its grand total.
pub(super) fn pivot(b: &mut Book, row: u32, first: &str, second: &str) -> String {
    for (c, r, v) in [("F", 0, "r"), ("G", 0, "v"), ("F", 1, "x"), ("G", 1, first), ("F", 2, "y"), ("G", 2, second)] {
        b.set(&format!("{c}{}", row + r), v);
    }
    let sheet_id = b.t.wb.sheets().sheet_id(b.calc).unwrap();
    let spec = PivotSpec {
        source: PivotSource::Cells { sheet_id, area: CellArea { row: row - 1, column: 5, rows: 3, columns: 2 } },
        rows: vec![PivotField { column: "r".into(), items: None, sort: PivotSort::default() }],
        columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("v".into()), name: None, format: None, show: PivotShow::Plain }],
        filters: vec![],
        subtotals: true,
        total_row: true,
        total_column: true,
        slicers: true,
    };
    let p = b.t.wb.create_pivot(Some(b.calc), (row - 1, 9), spec).unwrap();
    format!("{}{}", (b'A' + (p.area.column + p.area.columns - 1) as u8) as char, p.area.row + p.area.rows)
}

/// A data table in `C3:D5` that tries 1 and 2 in `B1`, which is 0, with this formula in `D3`.
pub(super) fn one_and_two(b: &mut Book, formula: &str) {
    for (c, v) in [("B1", "0"), ("C4", "1"), ("C5", "2"), ("D3", formula)] {
        b.set(c, v);
    }
    b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 2, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
}

pub(super) fn look<const N: usize>(b: &Book, cells: [&str; N]) -> [(String, bool); N] {
    cells.map(|c| (b.shows(c).replace(',', ""), b.marked(c)))
}

pub(super) fn fine<const N: usize>(values: [&str; N]) -> [(String, bool); N] {
    values.map(|v| (v.to_string(), false))
}

pub(super) fn why(b: &Book) -> String {
    b.t.wb.data_tables(b.calc).unwrap().iter().map(reason).collect::<Vec<_>>().join("; ")
}

/// A data table that reads its own results never comes to rest. So it is marked and says why, its numbers
/// do not go on growing, and Undo or another formula ends it.
#[test]
fn a_data_table_that_reads_its_own_results_is_marked() {
    for (what, circle) in [("through a pivot", "=P3+$A$1+$B$1"), ("itself", "=SUM($D$4:$D$5)+$A$1+$B$1"), ("through a formula", "=G4+G5+$A$1+$B$1"), ("through a formula over a Table", "=SUMIFS(big[amount],big[k],\"<=\"&$D$5)+$A$1+$B$1")] {
        let mut b = book();
        b.set("A1", "0");
        one_and_two(&mut b, "=$A$1+$B$1");
        let total = pivot(&mut b, 3, "=D4", "=D5");
        b.set("P3", &format!("={total}"));
        let cells = ["D4", "D5", "G4", "P3"];
        let before = look(&b, cells);
        assert_eq!(before, fine(["1", "2", "1", "3"]), "{what}");
        b.set("D3", circle);
        let now = look(&b, cells);
        assert!(now.iter().all(|c| c.1), "{what}: not marked {now:?}");
        assert!(b.marked("D3"), "{what}: it reads marked cells");
        assert!(why(&b).contains("its own results"), "{what}: {:?}", why(&b));
        for (c, v) in [("A1", "1"), ("E1", "1"), ("E1", "2")] {
            b.set(c, v);
            assert_eq!(look(&b, cells), now, "{what}: after {c}={v}");
        }
        b.flip(false);
        assert_eq!(look(&b, cells), now, "{what}: one step back");
        b.t.reopen();
        assert_eq!(look(&b, cells), now, "{what}: opened again");
        let steps = b.t.wb.steps(1000).unwrap().steps.len();
        b.t.wb.recalculate_data_tables(b.calc).unwrap();
        let again = look(&b, cells);
        assert!(again.iter().all(|c| c.1), "{what}: recalculated {again:?}");
        assert!(b.t.wb.steps(1000).unwrap().steps.len() > steps || again == now);
        b.set("D3", "=$A$1+$B$1");
        assert_eq!(look(&b, cells), fine(["2", "3", "2", "5"]), "{what}: with its first formula");
        assert_eq!(why(&b), "", "{what}");
        b.flip(false);
        assert!(look(&b, cells).iter().all(|c| c.1), "{what}: the circle again");
        b.flip(true);
        assert_eq!(look(&b, cells), fine(["2", "3", "2", "5"]), "{what}: and out of it");
    }
}

/// Undo of the step that made the circle brings the numbers back.
#[test]
fn undo_ends_a_circle() {
    let mut b = book();
    one_and_two(&mut b, "=$A$1+$B$1");
    let total = pivot(&mut b, 3, "=D4", "=D5");
    b.set("P3", &format!("={total}"));
    b.set("D3", "=P3+$A$1+$B$1");
    b.flip(false);
    assert_eq!(look(&b, ["D4", "D5", "G4", "P3"]), fine(["1", "2", "1", "3"]));
}

/// What only reads a circle is marked, and follows when the circle ends. What does not goes on.
#[test]
fn beside_a_circle_the_others_follow() {
    let mut b = book();
    one_and_two(&mut b, "=$A$1+$B$1");
    let total = pivot(&mut b, 3, "=D4", "=D5");
    for (c, v) in [("C14", "1"), ("C15", "2"), ("D13", &format!("={total}+$B$1")), ("C24", "1"), ("C25", "2"), ("D23", "=$A$1*2+$B$1")] {
        b.set(c, v);
    }
    for row in [12, 22] {
        b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
    }
    assert_eq!(look(&b, ["D14", "D24"]), fine(["4", "1"]));
    b.set("D3", &format!("={total}+$A$1+$B$1"));
    b.set("A1", "5");
    let marked = |b: &Book, c: &str| { let (r, k) = at(c); b.t.wb.sheets().fetch(b.calc, 0, 40, 20).unwrap().stale.contains(&(r, k)) };
    assert!(marked(&b, "D4") && marked(&b, "D14"));
    assert!(!marked(&b, "D24"));
    assert_eq!(b.shows("D24"), "11");
    b.set("D3", "=$A$1+$B$1");
    assert_eq!((look(&b, ["D4", "D14"]), marked(&b, "D14")), (fine(["6", "14"]), false));
}

/// Pivots that read each other follow in one change, however many there are, whichever was made first.
#[test]
fn a_chain_of_pivots_follows() {
    for backwards in [false, true] {
        let mut b = book();
        let row = |i: u32| 3 + 6 * i;
        // The total of a pivot over three rows is three rows below its first.
        let total = |i: u32| format!("K{}", row(i) + 3);
        let mut order: Vec<u32> = (0..7).collect();
        if backwards {
            order.reverse();
        }
        for i in order {
            let source = if i == 0 { "$A$1".to_string() } else { total(i - 1) };
            assert_eq!(pivot(&mut b, row(i), &format!("={source}"), "1"), total(i));
        }
        b.set("A1", "10");
        let now: Vec<String> = (0..7).map(|i| b.shows(&total(i))).collect();
        assert_eq!(now, ["11", "12", "13", "14", "15", "16", "17"], "backwards: {backwards}");
    }
}

/// The same for a pivot without a data table: its numbers do not grow with every change, they are marked, and
/// it says why. It follows again when the circle is gone.
#[test]
fn a_pivot_that_reads_its_own_numbers_is_marked() {
    for circle in ["=K6+1", "=INDIRECT(\"K6\")+1", "=SUMIFS(big[amount],big[k],\"<=\"&$K$6)+1"] {
        let mut b = book();
        assert_eq!(pivot(&mut b, 3, "=$A$1", "1"), "K6");
        b.set("M1", "=K6*2");
        b.set("G4", circle);
        let cells = ["K6", "M1", "G4"];
        let problem = |b: &Book| b.t.wb.sheet_pivots(b.calc).unwrap()[0].problem.clone();
        let now = look(&b, cells);
        assert!(now.iter().zip(cells).all(|(c, at)| c.1 || at != "K6" && circle.contains("INDIRECT")), "{circle}: {now:?}");
        assert!(problem(&b).is_some_and(|p| p.contains("its own numbers")), "{circle}");
        for v in ["1", "2"] {
            b.set("E1", v);
            assert_eq!(look(&b, cells), now, "{circle}: after another edit");
        }
        b.t.reopen();
        assert_eq!(look(&b, cells), now, "{circle}: opened again");
        b.set("G4", "=$A$1+7");
        assert_eq!((look(&b, cells), problem(&b)), (fine(["8", "16", "7"]), None), "{circle}: ended");
    }
}

/// A data table follows a cell that its formula reaches with INDIRECT or OFFSET.
#[test]
fn a_data_table_follows_through_a_computed_reference() {
    for formula in ["=INDIRECT(\"E1\")+$B$1", "=OFFSET($A$1,0,4)+$B$1", "=E2+$B$1"] {
        let mut b = book();
        b.set("E1", "5");
        b.set("E2", "=INDIRECT(\"E1\")");
        one_and_two(&mut b, formula);
        assert_eq!(look(&b, ["D4", "D5"]), fine(["6", "7"]), "{formula}");
        b.set("E1", "50");
        let now = look(&b, ["D4", "D5"]);
        assert!(now == fine(["51", "52"]) || now.iter().all(|c| c.1), "{formula}: {now:?}, right is 51 and 52");
    }
}

/// A file in which an earlier version left a data table behind: it is put right as the file is opened, and
/// with it the pivot that adds up its results.
#[test]
fn a_pivot_over_a_data_table_is_right_when_an_older_file_is_opened() {
    let mut b = book();
    one_and_two(&mut b, "=$A$1+$B$1");
    let total = pivot(&mut b, 3, "=D4", "=D5");
    b.set("P3", &format!("={total}"));
    let say = |b: &Book, from: &str, to: &str| {
        let n = b.t.wb.conn.execute("UPDATE _rf_meta SET value = replace(value, ?, ?) WHERE starts_with(key, 'sheet_data_tables:')", [from, to]).unwrap();
        assert_eq!(n, 1);
    };
    say(&b, "\"stale\":false", "\"stale\":true");
    b.set("A1", "10");
    assert_eq!(b.shows("D4"), "1", "it did not follow");
    say(&b, "\"stale\":true", "\"stale\":false");
    // The note that earlier versions do not write.
    b.t.wb.conn.execute("DELETE FROM _rf_meta WHERE key = 'shown_rows'", []).unwrap();
    b.t.reopen();
    assert_eq!(look(&b, ["D4", "D5", "G4", "P3"]), fine(["11", "12", "11", "23"]));
}

/// A number that INDEX finds, beside arithmetic: the same results as before this version.
#[test]
fn a_formula_with_index_gives_what_it_gave() {
    let mut b = book();
    b.t.wb.create_table_from_query("mix", "SELECT * FROM (VALUES (1::BIGINT, 1.5::DOUBLE, 1e300::DOUBLE, 0::DOUBLE), (2, 0.1, -1e300, 0)) v(k,n,huge,zero)").unwrap();
    let mut wrong = Vec::new();
    for (a, formula, right) in [
        ("=1/0", "=OR(INDEX(mix,2,1),$A$1)", "#DIV/0!"),
        ("=1/0", "=IF(OR(INDEX(mix,2,1),$A$1),1,2)", "#DIV/0!"),
        ("=1/0", "=AND(INDEX(mix,2,4),$A$1)", "#DIV/0!"),
        ("", "=INDEX(mix,2,3)^2+$A$1", "#NUM!"),
        ("3", "=-INDEX(mix,2,3)^2+$A$1", "#NUM!"),
        ("3", "=2^INDEX(mix,1,3)+$A$1", "#NUM!"),
        ("1e300", "=INDEX(mix,2,1)&$A$1", "21e+300"),
        ("1e300", "=$A$1&\"|\"&INDEX(mix,2,1)", "1e+300|2"),
        ("1e-300", "=$A$1&\"|\"&INDEX(mix,2,1)", "1e-300|2"),
        ("3", "=INDEX(mix,2,3)&$A$1", "-1e+3003"),
        ("3", "=INDEX(mix,2,1)*2+$A$1", "7"),
        ("3", "=ROUND(INDEX(mix,2,2),0)+$A$1", "3"),
    ] {
        b.set("A1", "7");
        b.set("J1", formula);
        b.set("A1", a);
        let later = b.shows("J1");
        b.set("J1", formula);
        let now = b.shows("J1");
        if (later.as_str(), now.as_str()) != (right, right) {
            wrong.push(format!("{formula} with {a:?} in A1: {now:.40}, after a change of A1 {later:.40}, right {right}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A pivot over `RAND` gives other numbers in every round. A data table that reads it is no circle.
#[test]
fn a_data_table_over_a_moving_pivot_is_no_circle() {
    let mut b = book();
    let total = pivot(&mut b, 3, "=RAND()", "1");
    one_and_two(&mut b, &format!("={total}+$A$1+$B$1"));
    for v in ["1", "2"] {
        b.set("E1", v);
        assert_eq!(why(&b), "", "after E1={v}");
        for c in ["D4", "D5", total.as_str()] {
            assert!(!b.marked(c), "{c} after E1={v}");
        }
    }
}

/// With `INDIRECT` on the way nobody can tell whether there is a circle. Here there is one: it is marked, and the
/// reason does not claim more than is known.
#[test]
fn a_circle_through_indirect_is_marked_too() {
    let mut b = book();
    one_and_two(&mut b, "=INDIRECT(\"D5\")+$A$1+$B$1");
    b.set("E1", "1");
    let now = look(&b, ["D4", "D5"]);
    assert!(now.iter().all(|c| c.1), "{now:?}");
    assert!(why(&b).contains("may go by its own results"), "{}", why(&b));
    b.set("E1", "2");
    assert_eq!(look(&b, ["D4", "D5"]), now, "it does not go on growing");
    b.set("D3", "=$A$1+$B$1+10");
    assert!(look(&b, ["D4", "D5"]).iter().all(|c| !c.1), "the circle has ended");
}

/// The same among many pivots: it takes no more rounds than the data table needs. They are counted, so that the
/// speed of the machine does not matter. A chain beside it still gets to its end.
#[test]
fn a_moving_pivot_among_many_takes_few_rounds() {
    use crate::datatables::FOLLOW_ROUNDS;
    let mut b = book();
    let total = pivot(&mut b, 3, "=RAND()", "1");
    for i in 1..12 {
        pivot(&mut b, 3 + 6 * i, "=$A$1", "1");
    }
    one_and_two(&mut b, &format!("={total}+$A$1+$B$1"));
    for i in 0..3 {
        FOLLOW_ROUNDS.set(0);
        b.set("E1", &i.to_string());
        let rounds = FOLLOW_ROUNDS.get();
        assert!((1..=4).contains(&rounds), "{rounds} rounds");
    }
    assert_eq!(why(&b), "");
    assert!(!b.marked("D4") && !b.marked(&total), "{:?}", look(&b, ["D4", "D5"]));
    // Each pivot reads the one below it, so that they come to rest one round after the other.
    for i in 1..11u32 {
        b.set(&format!("G{}", 4 + 6 * i), &format!("=K{}", 3 + 6 * (i + 1) + 3));
    }
    b.set("A1", "100");
    assert_eq!(b.shows("K12").replace(',', ""), "111", "the end of the chain");
    assert!(!b.marked("K12") && !b.marked("D4"));
}

/// A calculated column that reads a random number changes its Table in every round. That is no circle.
#[test]
fn a_pivot_over_a_table_with_a_moving_column_has_no_mark() {
    let mut b = book();
    b.set("M1", "=RAND()");
    b.column("big", "extra", "=[amount]+Calc!$A$1+Calc!$M$1");
    let total = super::review4::over_big(&mut b);
    for (c, v) in [("A1", "5"), ("E1", "1")] {
        b.set(c, v);
        assert!(!b.marked(&total), "after {c}={v}");
    }
    let n: f64 = b.shows(&total).replace(',', "").parse().unwrap();
    assert!((6000.0..=7000.0).contains(&n), "{n}");
    assert!(b.t.wb.sheet_pivots(b.calc).unwrap().iter().all(|p| p.problem.is_none()));
}

/// These cells are marked, and keep their numbers through unrelated changes.
fn stands(b: &mut Book, what: &str, cells: &[&str]) {
    let all = |b: &Book| cells.iter().map(|c| look(b, [*c])[0].clone()).collect::<Vec<_>>();
    let now = all(b);
    assert!(now.iter().all(|c| c.1), "{what}: {now:?}");
    for v in ["1", "2", "3"] {
        b.set("E1", v);
        assert_eq!(all(b), now, "{what}: after E1={v}");
    }
}

/// A data table with this formula goes by its own results: it stands still until the formula ends that.
fn table_circle(f: &str) {
    let mut b = book();
    one_and_two(&mut b, "=$B$1");
    pivot(&mut b, 3, "=D4", "=D5");
    b.set("D3", f);
    stands(&mut b, f, &["D4", "D5"]);
    b.set("D3", "=$A$1+$B$1+10");
    assert_eq!(look(&b, ["D4", "D5"]), fine(["11", "12"]), "{f}: ended");
}

/// The same for a pivot with this formula in its source.
fn pivot_circle(f: &str) {
    let mut b = book();
    let total = pivot(&mut b, 3, "1", "1");
    b.set("G4", f);
    stands(&mut b, f, &[total.as_str()]);
    b.set("G4", "9");
    assert_eq!(look(&b, [total.as_str()]), fine(["10"]), "{f}: ended");
}

/// Circles that the formulas tell, with random numbers on the way.
#[test]
fn a_plain_circle_with_random_numbers_is_marked_and_does_not_grow() {
    for f in ["=$D$5+1+$B$1+RAND()", "=K6+1+$B$1+RAND()", "=SUM($D$4:$D$5)+$B$1+RANDBETWEEN(1,9)"] {
        table_circle(f);
    }
    for f in ["=K6+1+RAND()", "=SUM(K4:K6)+RANDBETWEEN(1,9)"] {
        pivot_circle(f);
    }
}

/// Real circles through `INDIRECT` or `OFFSET` with random numbers on the way: what is wanted.
/// Today nothing marks them, and their numbers change with every edit.
#[test]
#[ignore = "#476: a circle that INDIRECT or OFFSET hides beside random numbers is not found"]
fn a_hidden_circle_with_random_numbers_is_marked_and_does_not_grow() {
    for f in ["=INDIRECT(\"D5\")+1+$B$1+RAND()", "=OFFSET($D$3,2,0)+1+$B$1+RAND()", "=INDIRECT(\"K6\")+1+$B$1+RAND()", "=IFERROR(INDIRECT(\"D5\"),0)+1+$B$1+RAND()", "=OFFSET($D$3,$B$1,0)+1+$B$1+RAND()", "=SUMIF(INDIRECT(\"D4:D5\"),\"<1000\")+RAND()+$B$1"] {
        table_circle(f);
    }
    for f in ["=INDIRECT(\"K6\")+1+RAND()", "=OFFSET($K$3,3,0)+1+RAND()"] {
        pivot_circle(f);
    }
}
