//! Third review. Goes to tests/whatiftables/review3.rs, with `mod review3;` at the end of round3.rs's parent.
use super::*;
use super::round3::{fine, look, one_and_two, pivot, why};
use std::time::Instant;

fn problem(b: &Book) -> Option<String> { b.t.wb.sheet_pivots(b.calc).unwrap()[0].problem.clone() }

/// A. A pivot over cells that change by themselves is no circle.
#[test]
fn r3_a_pivot_over_moving_cells_is_no_circle() {
    let mut wrong = vec![];
    for source in ["=RAND()", "=RANDBETWEEN(1,1000000)", "=NOW()-46000", "=TODAY()-46000"] {
        let mut b = book();
        let total = pivot(&mut b, 3, source, "1");
        for e in ["1", "2"] {
            let t = Instant::now();
            b.set("E1", e);
            let (p, m) = (problem(&b), b.marked(&total));
            println!("MOVING {source} {:?} marked {m} problem {p:?}", t.elapsed());
            if m || p.is_some() { wrong.push(format!("{source}: marked {m}, {p:?}")); }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// B. A table with INDIRECT beside a circle it does not read, and after the circle ended.
#[test]
fn r3_an_indirect_table_beside_a_circle() {
    let mut b = book();
    one_and_two(&mut b, "=$A$1+$B$1");
    let total = pivot(&mut b, 3, "=D4", "=D5");
    for (c, v) in [("C14", "1"), ("C15", "2"), ("D13", "=INDIRECT(\"A1\")+$B$1")] { b.set(c, v); }
    b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 12, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
    println!("BESIDE before {:?}", look(&b, ["D14", "D15"]));
    b.set("D3", &format!("={total}+$A$1+$B$1"));
    println!("BESIDE circle {:?} {}", look(&b, ["D4", "D14", "D15"]), why(&b));
    b.set("D3", "=$A$1+$B$1"); b.set("A1", "5");
    println!("BESIDE ended {:?} {}", look(&b, ["D4", "D14", "D15"]), why(&b));
    assert_eq!(look(&b, ["D14", "D15"]), fine(["6", "7"]));
}

/// A chain of data tables that read each other by INDIRECT, the worst order, is no circle.
#[test]
fn r3_a_chain_through_indirect() {
    for backwards in [false, true] {
        let mut b = book();
        b.set("B1", "0");
        let n = 6u32;
        let at = |i: u32| 3 + 4 * if backwards { n - 1 - i } else { i };
        for i in 0..n {
            let r = at(i);
            let from = if i == 0 { "A1".to_string() } else { format!("D{}", at(i - 1) + 2) };
            for (c, v) in [(format!("C{}", r + 1), "1".to_string()), (format!("C{}", r + 2), "2".into()), (format!("D{r}"), format!("=INDIRECT(\"{from}\")+$B$1"))] { b.set(&c, &v); }
            b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: r - 1, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
        }
        b.set("A1", "10");
        let now: Vec<_> = (0..n).map(|i| { let c = format!("D{}", at(i) + 2); let (r, k) = super::at(&c); (b.shows(&c), b.t.wb.sheets().fetch(b.calc, 0, 60, 20).unwrap().stale.contains(&(r, k))) }).collect();
        assert_eq!(now, (1..=n).map(|i| ((10 + 2 * i).to_string(), false)).collect::<Vec<_>>(), "backwards {backwards}");
    }
}

/// Seed 5 of the net, with the value and not its picture.
#[test]
fn r3_seed_5() {
    let mut b = book();
    b.set("D1", "=AVERAGE($B$1,3,big[amount])"); b.set("D2", "=SUM(big[amount],$B$1)");
    let total = pivot(&mut b, 10, "=$B$1*2", "=D1+1");
    with_values(&mut b);
    b.set("J1", "=$A$1+1"); b.make().unwrap();
    b.set("J1", &format!("=SUM($B$1,$D$2)+{total}"));
    b.set("D1", "=(SUM(big[k],3)/(1000+COUNT(3)))+COUNTIFS(big[k],$B$1)");
    b.set("H1", "=ROUND(J1*1000000,0)"); b.set("H2", "=ROUND(J2*1000000,0)");
    println!("SEED5 J1 {} J2 {} raw {} {}", b.shows("J1"), b.shows("J2"), b.shows("H1"), b.shows("H2"));
    assert_eq!(b.shows("H1"), b.shows("H2"));
}

/// C. What one edit costs with 290,000 formulas, and what is marked when time runs out.
#[test]
#[ignore]
fn r3_time() {
    for kind in ["none", "plain", "indirect", "five indirect", "slow chain"] {
        let mut b = book();
        crate::datatables::LONGEST_FOLLOW.set(std::time::Duration::from_millis(1500));
        b.set("B1", "0");
        // `slow chain`: 100 tried values behind long ranges, so that the 1.5 s run out.
        let many: Vec<_> = (0..size()).map(|i| sheet_input(200 + i % (size() / 10), 20 + i / (size() / 10), &if kind == "slow chain" { format!("=$B$1+$A$1+{i}") } else { format!("=$T$1+{i}") })).collect();
        b.t.wb.set_sheet_cells(b.calc, &many).unwrap();
        let count = match kind { "none" => 0, "five indirect" => 5, _ => 1 };
        for k in 0..count {
            let r = 3 + 4 * k;
            let f = match kind { "plain" => "=$A$1+$B$1", "slow chain" => "=SUM(U201:AD29200)+$B$1", _ => "=INDIRECT(\"A1\")+$B$1" };
            for (c, v) in [(format!("C{}", r + 1), "1"), (format!("C{}", r + 2), "2"), (format!("D{r}"), f)] { b.set(&c, v); }
            b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: r - 1, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
        }
        let second = kind == "slow chain";
        if second {
            // Another data table and a pivot over the first: marked too, or right.
            for (c, v) in [("C14", "1"), ("C15", "2"), ("D13", "=$D$5+$B$1")] { b.set(c, v); }
            b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 12, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
            pivot(&mut b, 3, "=D5", "1");
        }
        let times: Vec<u128> = (0..4).map(|i| { let t = Instant::now(); b.set("E9", &i.to_string()); t.elapsed().as_millis() }).collect();
        let t = Instant::now(); b.set("A1", "10"); let follow = t.elapsed().as_millis();
        println!("TIME {kind}: an unrelated edit {times:?} ms, A1 changed {follow} ms; {:?} {}", look(&b, ["D4", "D5", "D14", "G4", "K6"]), why(&b));
    }
}

/// What an edit costs when one of many pivots reads RAND, and a pivot circle beside it is still marked.
#[test]
fn r3_many_pivots_one_moves() {
    let mut b = book();
    for i in 0..12u32 { pivot(&mut b, 3 + 6 * i, if i == 0 { "=RAND()" } else { "=$A$1" }, "1"); }
    let times: Vec<u128> = (0..3).map(|i| { let t = Instant::now(); b.set("E1", &i.to_string()); t.elapsed().as_millis() }).collect();
    println!("MANY with RAND {times:?} ms");
    b.set("A1", "10");
    assert_eq!(b.shows("K12").replace(',', ""), "11");
    b.set("G4", "=$A$1");
    let times: Vec<u128> = (0..3).map(|i| { let t = Instant::now(); b.set("E1", &i.to_string()); t.elapsed().as_millis() }).collect();
    println!("MANY without {times:?} ms");
    b.set("G4", "=RAND()"); b.set("G10", "=K12+1");
    let problems: Vec<bool> = b.t.wb.sheet_pivots(b.calc).unwrap().iter().map(|p| p.problem.is_some()).collect();
    println!("MANY circle beside RAND {problems:?}");
    assert_eq!(problems.iter().filter(|p| **p).count(), 1);
    assert!(b.marked("K12"));
}

fn size() -> u32 { std::env::var("SIZE").ok().and_then(|s| s.parse().ok()).unwrap_or(290_000) }
