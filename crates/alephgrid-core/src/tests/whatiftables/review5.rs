//! From a fifth review: data tables and pivots with random numbers beside `OFFSET` that are no circle (#443, #446).
use super::round3::{look, one_and_two, pivot, why};
use super::*;

/// The number a cell shows, and nothing for an error or a text.
fn n(s: &str) -> Option<f64> {
    s.replace(',', "").parse().ok()
}

fn problems(b: &Book) -> Vec<bool> {
    b.t.wb.sheet_pivots(b.calc).unwrap().into_iter().map(|p| p.problem.is_some()).collect()
}

/// Simulations that are no circle: errors now and then, caps, text, caught errors. None is marked after any of 12
/// unrelated changes, and they follow `E1`, which they read with `OFFSET`.
#[test]
fn r5_honest_simulations() {
    let mut wrong = vec![];
    // The last part: how far above `E1` the results are, where that can be said, and whether an error is right too.
    for (what, f, above) in [
        ("error now and then", "=1/INT(RAND()*3)+OFFSET($A$1,0,4)+$B$1*0", Some((0.5, 1.0, true))),
        ("lookup that misses", "=MATCH(RANDBETWEEN(1,6),{1,2,3},0)+OFFSET($A$1,0,4)+$B$1*0", Some((1.0, 3.0, true))),
        ("caught", "=IFERROR(1/INT(RAND()*3),0)+OFFSET($A$1,0,4)+$B$1*0", Some((0.0, 1.0, false))),
        ("capped", "=MIN(RAND()*5+OFFSET($A$1,0,4),1000)+$B$1*0", Some((0.0, 5.0, false))),
        ("text", "=IF(RAND()>0.5,\"up\",\"down\")&OFFSET($A$1,0,4)&$B$1*0", None),
        ("number test", "=IF(ISNUMBER(OFFSET($A$1,0,4)),RAND(),-1)+$B$1*0", None),
        ("large", "=RAND()*1E+60+OFFSET($A$1,0,4)+$B$1*0", None),
    ] {
        let (mut b, mut marks) = (book(), 0);
        b.set("E1", "1");
        one_and_two(&mut b, f);
        for i in 0..12 {
            b.set("H1", &i.to_string());
            marks += usize::from(!why(&b).is_empty());
        }
        if marks > 0 {
            wrong.push(format!("{what}: marked after {marks} of 12 edits, {}", why(&b)));
        }
        for e in [500.0, 700.0, 900.0] {
            b.set("E1", &e.to_string());
            let now = look(&b, ["D4", "D5"]);
            let follows = |v: &str| above.is_none_or(|(low, high, error)| n(v).map_or(error && v.starts_with('#'), |x| (e + low..=e + high).contains(&x)));
            if now.iter().any(|(v, marked)| *marked || !follows(v)) {
                wrong.push(format!("{what}: E1={e} {now:?}"));
            }
        }
    }
    for (what, f) in [("error now and then", "=IF(RAND()<0.3,NA(),OFFSET($A$1,0,4))"), ("plain", "=RAND()+OFFSET($A$1,0,4)")] {
        let (mut b, mut marks) = (book(), 0);
        b.set("E1", "1");
        // The formula comes after the pivot: one is not made over a source that shows an error just then.
        pivot(&mut b, 3, "=1", "1");
        b.set("G5", f);
        for i in 0..12 {
            b.set("H1", &i.to_string());
            // A sum over a source that shows an error is refused, and the pivot says so. That is another matter.
            marks += usize::from(b.t.wb.sheet_pivots(b.calc).unwrap()[0].problem.as_deref().is_some_and(|p| !p.contains("require a numeric column")));
        }
        if marks > 0 {
            wrong.push(format!("pivot {what}: marked after {marks} of 12 edits"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Pivots over a random number and `OFFSET`, beside many formulas. They are no circle, so they are not marked, and
/// one change writes them no more often than a chain of so many pivots needs. Rounds are counted, and the time that
/// data tables may take is set to nothing, so that the speed of the machine does not matter.
#[test]
fn r5_honest_pivots_beside_many_formulas() {
    use crate::sheetpivots::PIVOT_ROUNDS;
    for pivots in [1u32, 3, 6] {
        let mut b = book();
        crate::datatables::LONGEST_FOLLOW.set(std::time::Duration::ZERO);
        b.set("E1", "1");
        let totals: Vec<String> = (0..pivots).map(|i| pivot(&mut b, 3 + 6 * i, "=$E$2", "1")).collect();
        for i in 0..pivots {
            b.set(&format!("G{}", 4 + 6 * i), "=$E$2+OFFSET($A$1,0,4)");
        }
        let many: Vec<_> = (0..5_000u32).map(|i| sheet_input(200 + i % 1_000, 20 + i / 1_000, &format!("=$T$1+{i}"))).collect();
        b.t.wb.set_sheet_cells(b.calc, &many).unwrap();
        for (cell, value, e) in [("E2", "=RAND()", 1.0), ("H1", "1", 1.0), ("H1", "2", 1.0), ("E1", "500", 500.0)] {
            PIVOT_ROUNDS.set(0);
            b.set(cell, value);
            let rounds = PIVOT_ROUNDS.get();
            assert_eq!(problems(&b), vec![false; pivots as usize], "{pivots} pivots, {cell}={value}");
            assert!((1..=pivots.max(2) + 2).contains(&rounds), "{pivots} pivots, {cell}={value}: {rounds} rounds");
            for total in &totals {
                let now = look(&b, [total.as_str()])[0].clone();
                assert!(!now.1 && n(&now.0).is_some_and(|x| (e + 1.0..=e + 2.0).contains(&x)), "{pivots} pivots, {cell}={value}: {total} {now:?}");
            }
        }
    }
}
