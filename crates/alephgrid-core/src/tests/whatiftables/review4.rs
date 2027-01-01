//! Fourth review. `mod review4;` at the end of whatiftables.rs.
use super::*;
use super::round3::{look, one_and_two, pivot, why};
use crate::analysis::Aggregate;
use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};

fn n(s: &str) -> f64 { s.replace(',', "").parse().unwrap_or(f64::NAN) }
fn problems(b: &Book) -> Vec<Option<String>> { b.t.wb.sheet_pivots(b.calc).unwrap().into_iter().map(|p| p.problem).collect() }
fn marked(b: &Book, c: &str) -> bool { let (r, k) = at(c); b.t.wb.sheets().fetch(b.calc, 0, 90, 20).unwrap().stale.contains(&(r, k)) }

/// 1. INDIRECT to a plain cell, and a RAND pivot elsewhere in the workbook: no circle, and the table follows.
#[test]
fn r4_an_indirect_table_beside_a_moving_pivot() {
    let mut b = book();
    one_and_two(&mut b, "=INDIRECT(\"A1\")+$B$1");
    pivot(&mut b, 10, "=RAND()", "1");
    for (c, v) in [("E1", "1"), ("A1", "5"), ("E1", "2"), ("A1", "7")] { b.set(c, v); println!("R4-1 {c}={v} {:?} {}", look(&b, ["D4", "D5"]), why(&b)); }
    assert_eq!(look(&b, ["D4", "D5"]), [("8".into(), false), ("9".into(), false)]);
}

/// 2. A simulation: random numbers, and a parameter picked with OFFSET.
#[test]
fn r4_a_simulation_with_offset_is_no_circle() {
    for (what, f) in [("offset", "=RAND()+OFFSET($A$1,0,4)*10+$B$1*0"), ("no offset", "=RAND()+$E$1*10+$B$1*0")] {
        let mut b = book();
        b.set("E1", "1");
        one_and_two(&mut b, f);
        for (c, v) in [("H1", "1"), ("E1", "2"), ("H1", "2"), ("E1", "3")] { b.set(c, v); println!("R4-2 {what} {c}={v} {:?} {}", look(&b, ["D4", "D5"]), why(&b)); }
        assert!(look(&b, ["D4", "D5"]).iter().all(|(v, m)| !m && n(v).floor() == 30.0), "{what}: {:?}", look(&b, ["D4", "D5"]));
    }
}

/// 3. A pivot with a random number in one row and OFFSET in the other goes on following its source.
#[test]
fn r4_a_moving_pivot_with_offset_follows() {
    let mut b = book();
    b.set("E1", "10");
    let total = pivot(&mut b, 3, "=RAND()", "=OFFSET($A$1,0,4)");
    for v in ["20", "30"] { b.set("E1", v); println!("R4-3 E1={v} {:?} {:?}", look(&b, [total.as_str()]), problems(&b)); }
    let now = &look(&b, [total.as_str()])[0];
    assert!(!now.1 && n(&now.0).floor() == 30.0, "{now:?}");
}

/// 4. Stages of data table and pivot, with and without a RAND pivot, a table over it, and a circle beside them.
#[test]
fn r4_long_chains_beside_what_moves() {
    for beside in ["nothing", "rand", "rand and a table", "circle", "circle and rand"] {
        for stages in [3u32, 7] {
            let mut b = book();
            b.set("B1", "0");
            let table = |b: &mut Book, r: u32, f: &str| {
                for (c, v) in [(format!("C{}", r + 1), "1"), (format!("C{}", r + 2), "2"), (format!("D{r}"), f)] { b.set(&c, v); }
                b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: r - 1, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
            };
            let mut prev = "A1".to_string();
            for i in 0..stages { let r = 3 + 6 * i; table(&mut b, r, &format!("={prev}+$B$1")); prev = pivot(&mut b, r, &format!("=D{}", r + 1), &format!("=D{}", r + 2)); }
            let base = 3 + 6 * stages;
            if beside.contains("rand") { let t = pivot(&mut b, base, "=RAND()", "1"); if beside != "rand" { table(&mut b, base, &format!("={t}+$B$1")); } }
            if beside.contains("circle") {
                let r = base + 6;
                table(&mut b, r, "=$B$1");
                let t = pivot(&mut b, r, &format!("=D{}", r + 1), &format!("=D{}", r + 2));
                b.set(&format!("D{r}"), &format!("={t}+$A$1+$B$1"));
            }
            let t = std::time::Instant::now();
            b.set("A1", "10");
            let took = t.elapsed();
            let mut x = 10.0; let mut bad = vec![];
            for i in 0..stages { x = 2.0 * x + 3.0; let c = format!("K{}", 3 + 6 * i + 3); if n(&b.shows(&c)) != x || marked(&b, &c) { bad.push(format!("{c} {} right {x} marked {}", b.shows(&c), marked(&b, &c))); } }
            println!("R4-4 {beside} {stages}: {took:?} {bad:?}");
            assert!(bad.is_empty(), "{beside} {stages}: {bad:?}");
            if beside.contains("circle") {
                let c = format!("K{}", base + 9); let before = b.shows(&c);
                assert!(marked(&b, &c), "{beside} {stages}: the circle has no mark");
                for v in ["1", "2", "3"] { b.set("E1", v); }
                assert_eq!(b.shows(&c), before, "{beside} {stages}: it grows");
            }
        }
    }
}

/// 5. A circle through a calculated column: the pivot over `big` reads a column that reads the pivot's total.
#[test]
fn r4_a_circle_through_a_calculated_column() {
    for rand in [false, true] {
        let mut b = book();
        if rand { pivot(&mut b, 40, "=RAND()", "1"); }
        b.column("big", "extra", "=[amount]+Calc!$A$1");
        let spec = PivotSpec { source: PivotSource::Table { table: "big".into() }, rows: vec![PivotField { column: "amount".into(), items: None, sort: PivotSort::default() }], columns: vec![],
            values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("extra".into()), name: None, format: None, show: PivotShow::Plain }], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
        let p = b.t.wb.create_pivot(Some(b.calc), (2, 9), spec).unwrap();
        let total = format!("{}{}", (b'A' + (p.area.column + p.area.columns - 1) as u8) as char, p.area.row + p.area.rows);
        b.set("A1", &format!("={total}/1000+1"));
        let first = b.shows(&total);
        for v in ["1", "2"] { b.set("E1", v); }
        println!("R4-5 rand {rand}: {first} then {} marked {} {:?}", b.shows(&total), marked(&b, &total), problems(&b));
        assert!(marked(&b, &total) && b.shows(&total) == first);
    }
}

/// 6. INDIRECT in the source of a pivot, in a workbook where nothing moves: no mark, and it follows.
#[test]
fn r4_one_indirect_is_ordinary() {
    let mut b = book();
    let a = pivot(&mut b, 3, "=INDIRECT(\"A1\")", "1");
    let c = pivot(&mut b, 9, &format!("=INDIRECT(\"{a}\")"), "1");
    for v in ["5", "6"] { b.set("A1", v); }
    assert_eq!(look(&b, [&a, &c]), [("7".into(), false), ("8".into(), false)]);
    assert!(problems(&b).iter().all(Option::is_none) && why(&b).is_empty());
}

pub(super) fn over_big(b: &mut Book) -> String {
    let spec = PivotSpec { source: PivotSource::Table { table: "big".into() }, rows: vec![PivotField { column: "amount".into(), items: None, sort: PivotSort::default() }], columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("extra".into()), name: None, format: None, show: PivotShow::Plain }], filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true };
    let p = b.t.wb.create_pivot(Some(b.calc), (40, 9), spec).unwrap();
    format!("{}{}", (b'A' + (p.area.column + p.area.columns - 1) as u8) as char, p.area.row + p.area.rows)
}

/// 5b. No circle: a pivot over cells, a cell that reads it, a calculated column over that, a pivot over the Table.
#[test]
fn r4_a_pivot_behind_a_calculated_column_behind_a_pivot() {
    let mut b = book();
    let first = pivot(&mut b, 3, "=$A$1", "0");
    b.set("M1", &format!("={first}*1"));
    b.column("big", "extra", "=[amount]+Calc!$M$1");
    let total = over_big(&mut b);
    b.set("N1", &format!("={total}*1"));
    b.set("N2", "=SUM(big[extra])");
    for v in ["5", "7"] {
        b.set("A1", v);
        let right = 1000.0 * (1.0 + n(v));
        println!("R4-5b A1={v}: {first} {} M1 {} sum {} pivot {} marked {} right {right}", b.shows(&first), b.shows("M1"), b.shows("N2"), b.shows(&total), marked(&b, &total));
    }
    b.set("E1", "1");
    println!("R4-5b later pivot {} marked {}", b.shows(&total), marked(&b, &total));
    assert!(n(&b.shows(&total)) == 8000.0 || marked(&b, &total));
}

/// 1b. As 1, with a data table over the RAND pivot, so that something is written in every round.
#[test]
fn r4_an_indirect_table_beside_a_moving_table() {
    // Not by the speed of the machine.
    crate::datatables::LONGEST_FOLLOW.set(std::time::Duration::from_secs(3600));
    let mut b = book();
    one_and_two(&mut b, "=INDIRECT(\"A1\")+$B$1");
    let t = pivot(&mut b, 10, "=RAND()", "1");
    for (c, v) in [("C21", "1"), ("C22", "2"), ("D20", &*format!("={t}+$B$1"))] { b.set(c, v); }
    b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 19, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
    for (c, v) in [("E1", "1"), ("A1", "5"), ("E1", "2"), ("A1", "7")] { b.set(c, v); println!("R4-1b {c}={v} {:?} {}", look(&b, ["D4", "D5"]), why(&b)); }
    assert_eq!(look(&b, ["D4", "D5"]), [("8".into(), false), ("9".into(), false)]);
}

/// 5d. No circle: the calculated column reads `A1` and a cell that goes by a pivot (or a data table) over `A1`. So
/// the Table changes twice in one change, and the pivot over it has to follow both times.
#[test]
fn r4_a_table_that_changes_twice_in_one_change() {
    let mut wrong = vec![];
    for (what, order) in [("pivot", 0), ("pivot", 1), ("data table", 0)] {
        let mut b = book();
        b.column("big", "extra", "=[amount]+Calc!$A$1+Calc!$M$1");
        let mut total = String::new();
        if order == 1 { total = over_big(&mut b); }
        let from = if what == "pivot" { pivot(&mut b, 3, "=$A$1", "0") } else { one_and_two(&mut b, "=$A$1+$B$1*0"); "D4".into() };
        b.set("M1", &format!("={from}*1"));
        if order == 0 { total = over_big(&mut b); }
        b.set("N2", "=SUM(big[extra])");
        b.set("A1", "5");
        let now = (b.shows("N2"), b.shows(&total), marked(&b, &total));
        b.set("E1", "1");
        let later = (b.shows(&total), marked(&b, &total));
        println!("R4-5d {what} {order}: SUM and pivot {now:?}, after another edit {later:?}, right 11000");
        if !(n(&now.1) == 11000.0 || now.2) { wrong.push(format!("{what} {order}: {now:?} {later:?}")); }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
