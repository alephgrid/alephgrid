//! Tests of the second review (#443, #446).
use super::*;
use crate::analysis::Aggregate;
use crate::sheets::StylePatch;
use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};

fn spec(sheet_id: u32, area: CellArea) -> PivotSpec {
    PivotSpec {
        source: PivotSource::Cells { sheet_id, area },
        rows: vec![PivotField { column: "r".into(), items: None, sort: PivotSort::default() }],
        columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("v".into()), name: None, format: None, show: PivotShow::Plain }],
        filters: vec![], subtotals: true, total_row: true, total_column: true, slicers: true,
    }
}
fn shown(b: &Book, sheet: u32, cell: &str) -> String { let _h = crate::sheets::HiddenToo::new(); let (r, c) = at(cell); b.t.wb.sheets().shown_text(sheet, r, c).unwrap() }
fn stale(b: &Book, sheet: u32, cell: &str) -> bool { b.t.wb.sheets().fetch(sheet, 0, 60, 20).is_ok_and(|w| w.stale.contains(&at(cell))) }
fn num(s: &str) -> f64 { s.replace(',', "").parse().unwrap_or(f64::NAN) }

/// n stages: data table (result x+1, x+2), pivot over them (total 2x+3), read by the next stage.
/// `places` gives the sheet of each stage. Returns (sheet, cell of the last total).
fn chain(b: &mut Book, places: &[u32]) -> Vec<(u32, String)> {
    let mut prev = "Calc!$A$1".to_string();
    let mut out = vec![];
    for (i, sheet) in places.iter().enumerate() {
        let (base, sheet) = (i as u32 * 8 + 3, *sheet);
        let set = |b: &mut Book, c: &str, r: u32, v: &str| b.set_on(sheet, &format!("{c}{r}"), v);
        let name = b.t.wb.sheets().list().iter().find(|s| s.index == sheet).unwrap().name.clone();
        set(b, "C", base + 1, "1"); set(b, "C", base + 2, "2");
        set(b, "D", base, &format!("={prev}+$B$1"));
        b.set_on(sheet, "B1", "0");
        b.t.wb.set_data_table(sheet, DataTable::new(CellArea { row: base - 1, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
        set(b, "F", base, "r"); set(b, "G", base, "v"); set(b, "F", base + 1, "x"); set(b, "F", base + 2, "y");
        set(b, "G", base + 1, &format!("=D{}", base + 1)); set(b, "G", base + 2, &format!("=D{}", base + 2));
        let sheet_id = b.t.wb.sheets().sheet_id(sheet).unwrap();
        let p = b.t.wb.create_pivot(Some(sheet), (base - 1, 9), spec(sheet_id, CellArea { row: base - 1, column: 5, rows: 3, columns: 2 })).unwrap();
        let total = format!("{}{}", (b'A' + (p.area.column + p.area.columns - 1) as u8) as char, p.area.row + p.area.rows);
        set(b, "P", base, &format!("={total}"));
        prev = format!("{name}!$P${base}");
        out.push((sheet, format!("P{base}")));
    }
    out
}
fn right(mut x: f64, n: usize) -> f64 { for _ in 0..n { x = 2.0 * x + 3.0; } x }

#[test]
fn r2_chains() {
    for n in 1..=8usize {
        for order in ["one", "down", "up", "hidden"] {
            let mut b = book();
            b.set("B1", "0");
            let places: Vec<u32> = if order == "one" { vec![b.calc; n] } else {
                let made: Vec<u32> = (0..n).map(|i| b.sheet(&format!("S{i}"))).collect();
                if order == "up" { made.into_iter().rev().collect() } else { made }
            };
            let cells = chain(&mut b, &places);
            if order == "hidden" { for p in &places { b.t.wb.with_sheets(|s| s.hide_sheet(*p)).unwrap(); } }
            let state = |b: &Book| cells.iter().map(|(s, c)| (shown(b, *s, c), stale(b, *s, c))).collect::<Vec<_>>();
            let first = state(&b);
            let t = std::time::Instant::now();
            b.set("A1", "10");
            let took = t.elapsed();
            let second = state(&b);
            b.flip(false); let undone = state(&b);
            b.flip(true); let redone = state(&b);
            b.set("E1", "1"); let later = state(&b);
            let bad = |s: &[(String, bool)], x: f64| s.iter().enumerate().filter(|(i, (v, m))| !m && num(v) != right(x, i + 1)).map(|(i, (v, _))| format!("stage {} {v} want {}", i + 1, right(x, i + 1))).collect::<Vec<_>>();
            println!("CHAIN n={n} {order} {took:?} made:{:?} changed:{:?} undone:{:?} redone:{:?} later:{:?} marks:{}", bad(&first, 0.0), bad(&second, 10.0), bad(&undone, 0.0), bad(&redone, 10.0), bad(&later, 10.0), second.iter().filter(|s| s.1).count());
            for (when, state, x) in [("made", &first, 0.0), ("changed", &second, 10.0), ("undone", &undone, 0.0), ("redone", &redone, 10.0), ("after another edit", &later, 10.0)] {
                let all: Vec<(f64, bool)> = state.iter().map(|(v, m)| (num(v), *m)).collect();
                assert_eq!(all, (1..=n).map(|i| (right(x, i), false)).collect::<Vec<_>>(), "{n} stages, {order}, {when}");
            }
        }
    }
}

#[test]
fn r2_circle() {
    let mut b = book();
    b.set("B1", "0");
    let calc = b.calc;
    let cells = chain(&mut b, &[calc]);
    // The data table reads the pivot of its own results.
    let t = std::time::Instant::now();
    b.set("D3", "=P3+$A$1+$B$1");
    let seen = |b: &Book| ["D3", "D4", "D5", "G4", "P3"].map(|c| (b.shows(c), b.marked(c)));
    println!("CIRCLE {cells:?} {:?} {:?}", t.elapsed(), seen(&b));
    b.set("A1", "1"); println!("CIRCLE A1=1 {:?}", seen(&b));
    b.set("E1", "1"); println!("CIRCLE other edit {:?}", seen(&b));
    b.set("E1", "2"); println!("CIRCLE other edit {:?}", seen(&b));
    b.flip(false); println!("CIRCLE undo {:?}", seen(&b));
}

struct Dice(u64);
impl Dice {
    fn of(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 11) as usize % n }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str { of[self.of(of.len())] }
}

#[test]
#[ignore]
fn r2_net() {
    let from: u64 = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let count: u64 = std::env::var("COUNT").ok().and_then(|s| s.parse().ok()).unwrap_or(200);
    let (mut asked, mut refused, mut marks, mut fine, mut wrong, mut skipped, mut needless) = (0, 0, 0, 0, 0, 0, 0);
    for seed in from..from + count {
        let mut d = Dice(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        (0..5).for_each(|_| { d.of(2); });
        let mut b = book();
        let mut log: Vec<String> = vec![];
        b.name("myrate", "Calc!$B$1"); b.name("inp", "Calc!$A$1");
        let col = d.pick(&["=[k]+Calc!$A$1", "=[amount]*Calc!$B$1", "=[k]*2", "=IF([k]>Calc!$A$1,1,0)", "=[k]*3"]);
        b.column("big", "extra", col); log.push(format!("big[extra] {col}"));
        b.t.wb.with_sheets(|s| s.set_style(b.calc, CellArea { row: 0, column: 9, rows: 3, columns: 1 }, &StylePatch { num_fmt: Some("0.0000".into()), ..Default::default() })).unwrap();
        // Another data table on B1 (sometimes A1), a pivot over cells.
        let src = |d: &mut Dice, upto: usize| -> String {
            let mut names = vec!["$A$1".to_string(), "$B$1".into(), "myrate".into(), "inp".into(), "3".into()];
            (1..=upto).for_each(|i| { names.push(format!("D{i}")); names.push(format!("$D${i}")); });
            names[d.of(names.len())].clone()
        };
        let mut put = |b: &mut Book, log: &mut Vec<String>, c: &str, v: String| { let (r, k) = at(c); if b.t.wb.set_sheet_cells(b.calc, &[sheet_input(r, k, &v)]).is_ok() { log.push(format!("{c} {v}")); } };
        let make = |d: &mut Dice, i: usize| -> String {
            let (x, y) = (src(d, i), src(d, i));
            let shapes = [
                format!("={x}+{y}"), format!("={x}*2-{y}"), format!("=IF({x}>{y},{x},{y})"), format!("=SUM({x},{y})"),
                format!("=SUMIFS(big[amount],big[k],\">\"&{x})+{y}"), format!("=COUNTIFS(big[k],\"<=\"&{x})"), format!("=SUM(big[extra])+{x}"),
                format!("=AVERAGE(big[k],{x})+{y}"), format!("=INDEX(big,3,2)+{x}"), format!("=INDEX(big[k],MAX(1,MIN(900,INT(ABS({x})))+1))+{y}"),
                format!("=VLOOKUP(5,big,2,FALSE)*{x}"), format!("=XLOOKUP({x},big[k],big[amount],0)+{y}"), format!("=SUM(big[amount],{x})"),
                format!("=AVERAGE(big!A2:A1001,{x})+{y}"), format!("=SUMIFS(big!B2:B1001,big!A2:A1001,\"<\"&{x})+{x}"), format!("=SUMPRODUCT((big[k]>{x})*big[amount])+{y}"),
                format!("=MAX(big[k],{x})-{y}"), format!("=SUBTOTAL(1,big[k])*{x}"), format!("=INDIRECT(\"A1\")+{x}"), format!("=ROUND(SUM(big[amount])/({x}+7.5),3)"),
                format!("=COUNT(big[k],{x},{y})+{x}"), format!("=SUMIF(big[k],{x},big[amount])"), format!("=LET(q,{x},q*2+SUM(big[amount]))"), format!("=AVERAGEIFS(big[k],big[k],\">\"&{x})"),
                format!("=MATCH({x},big[k],1)+{y}"), format!("=SUM(FILTER(big[k],big[k]>{x},0))"), format!("=AVERAGE({x},{y},big[amount])"), format!("=AVERAGE(big[k],{x},{x})/{y}"),
                format!("=SUM($D$1:$D$3)+{x}"), format!("=(SUM(big[k],{x})/(1000+COUNT({x})))+COUNTIFS(big[k],{y})"),
            ];
            shapes[d.of(shapes.len())].clone()
        };
        let n = 2 + d.of(4);
        let pivot = d.of(3) == 0; let second = d.of(3) == 0;
        for i in 1..=n {
            let v = make(&mut d, i - 1); put(&mut b, &mut log, &format!("D{i}"), v);
        }
        let mut extra: Vec<String> = vec![];
        if pivot {
            let (x, y) = (src(&mut d, n), src(&mut d, n));
            for (c, v) in [("F10", "r".to_string()), ("G10", "v".into()), ("F11", "x".into()), ("G11", format!("={x}*2")), ("F12", "y".into()), ("G12", format!("={y}+1"))] { put(&mut b, &mut log, c, v); }
            let id = b.t.wb.sheets().sheet_id(b.calc).unwrap();
            if b.t.wb.create_pivot(Some(b.calc), (9, 9), spec(id, CellArea { row: 9, column: 5, rows: 3, columns: 2 })).is_ok() { extra.push("K13".into()); log.push("pivot J10 over F10:G12".into()); }
        }
        if second {
            let x = src(&mut d, n);
            let by = d.of(2) as u32;
            for (c, v) in [("M1", format!("={x}*3+{}1", ["$A$", "$B$"][by as usize])), ("L2", "4".into()), ("L3", "=$B$1+2".into())] { put(&mut b, &mut log, c, v); }
            if b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 0, column: 11, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: by }))).is_ok() { extra.push("M2".into()); extra.push("M3".into()); log.push(format!("data table L1:M3 input {}", ["A1", "B1"][by as usize])); }
        }
        let end = |d: &mut Dice| { let mut v = make(d, n); for e in &extra { if d.of(3) > 0 { v = format!("{v}+{e}"); } } v };
        // First a data table that works, then its formula changes: a result is right or marked.
        with_values(&mut b);
        put(&mut b, &mut log, "J1", "=$A$1+1".into());
        b.make().unwrap();
        put(&mut b, &mut log, "N2", "=J2*2".into());
        for round in 0..2 {
            let v = end(&mut d);
            put(&mut b, &mut log, "J1", v);
            if round == 1 && d.of(2) == 0 { let v = make(&mut d, 0); put(&mut b, &mut log, "D1", v); }
            let was = b.results();
            let twice = (b.shows("N2"), b.marked("N2"));
            let told = b.told();
            // The truth, from the workbook itself.
            let mut real = [0.0; 2]; let mut odd = false;
            for (i, v) in ["100", "900"].iter().enumerate() { b.set("A1", v); real[i] = num(&b.shows("J1")); odd |= b.marked("J1"); }
            b.set("A1", "0");
            let base = num(&b.shows("J1"));
            let close = |a: f64, c: f64| (a.is_nan() && c.is_nan()) || (a - c).abs() <= 2e-4 + 1e-9 * c.abs();
            if odd { skipped += 1; continue; }
            let mut fail = |what: &str| { wrong += 1; println!("WRONG seed {seed} round {round} {what}\n   {}", log.join("\n   ")); };
            for i in 0..2 {
                asked += 1;
                if was[i].1 { marks += 1; if close(num(&was[i].0), real[i]) && i == 1 { needless += 1; } }
                else if close(num(&was[i].0), real[i]) { fine += 1; } else { fail(&format!("data table {} shows {:?}, right {} told {told:?}", i, was[i], real[i])); }
            }
            if was[0].1 && !twice.1 { fail(&format!("N2 reads a marked result and is not marked {twice:?}")); }
            if was[0].1 == told.is_empty() { fail(&format!("marked {} but told {told:?}", was[0].1)); }
            // Goal seek and solver: for the truth at 100.
            for solver in [false, true] {
                if !real[0].is_finite() || (solver && seed % 4 != 0) { continue; }
                asked += 1;
                let got = if solver { b.solve("J1", real[0], vec![]).map(|s| s.cells.first().filter(|_| s.result.is_some()).map(|c| (c.value, s.result.unwrap()))) } else { b.seek("J1", real[0]).map(|g| Some((g.value, g.result))) };
                match got {
                    Err(_) => refused += 1,
                    Ok(None) => fine += 1,
                    Ok(Some((value, result))) => {
                        b.set("A1", &format!("{value:?}"));
                        let (now, mark) = (num(&b.shows("J1")), b.marked("J1"));
                        b.set("A1", "0");
                        if mark || close(now, result) || (now - result).abs() < 1e-3 { fine += 1; } else { fail(&format!("solver {solver}: A1={value} gives {result}, right {now} (base {base})")); }
                    }
                }
            }
            // A scenario report.
            if round == 1 && seed % 2 == 0 {
                asked += 1;
                b.t.wb.set_scenario(b.calc, None, Scenario { name: "s".into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 0, value: "900".into() }] }).unwrap();
                let report = b.t.wb.report_scenarios(b.calc, &[J1]).unwrap();
                let text = (0..16).filter(|r| b.t.wb.sheets().shown_text(report.index, *r, 0).unwrap() == "J1").map(|r| b.t.wb.sheets().shown_text(report.index, r, 2).unwrap()).last().unwrap_or_default();
                if text.starts_with("not worked out") { refused += 1; } else if close(num(&text), real[1]) || (num(&text) - real[1]).abs() < 1e-2 { fine += 1; } else { fail(&format!("scenario says {text:?}, right {}", real[1])); }
            }
        }
    }
    println!("NET seeds {from}..{} asked {asked} right {fine} refused {refused} marked {marks} (number right all the same {needless}) skipped {skipped} WRONG {wrong}", from + count);
}

/// An ordinary change of a cell that feeds the data table through a Table formula.
#[test]
fn r2_follows() {
    let mut wrong = Vec::new();
    for (what, first, then, middle, formula, right) in [
        ("number, whole", "5", "6", "=D1+1", "=SUBTOTAL(1,big[k])*$D$2", [3503.5, 3503.5, 3503.5]),
        ("slot, whole", "=SUM(big[amount])", "=SUM(big[amount])*3", "=D1+1", "=SUBTOTAL(1,big[k])*$D$2", [1502000.5, 1502000.5, 1502000.5]),
        ("slot, shared", "=SUM(big[amount])", "=SUM(big[amount])*3", "=D1+1", "=SUM(big[amount])*$D$2", [3001000.0, 3001000.0, 3001000.0]),
        ("slot, criterion", "=MIN(big[k])", "=MIN(big[k])+500", "=D1+1", "=COUNTIFS(big[k],\"<=\"&$D$2)", [502.0, 502.0, 502.0]),
        ("slot, criterion + A1", "=MIN(big[k])", "=MIN(big[k])+500", "=D1+1", "=COUNTIFS(big[k],\"<=\"&$D$2)+$A$1", [502.0, 602.0, 1402.0]),
        ("slot direct", "=MIN(big[k])", "=MIN(big[k])+500", "", "=COUNTIFS(big[k],\"<=\"&$D$1)", [501.0, 501.0, 501.0]),
        ("number, criterion", "5", "500", "", "=COUNTIFS(big[k],\"<=\"&$D$1)", [500.0, 500.0, 500.0]),
        ("plain over slot", "=MIN(big[k])", "=MIN(big[k])+500", "=COUNTIFS(big[k],\"<=\"&$D$1)", "=D2+$A$1", [501.0, 601.0, 1401.0]),
    ] {
        let mut b = book();
        with_values(&mut b);
        b.set("D1", first); b.set("D2", middle); b.set("J1", formula);
        b.make().unwrap();
        b.set("D1", then);
        let now = (b.shows("J1"), b.results());
        b.set("E1", "1");
        let later = b.results();
        println!("FOLLOW {what}: {} J1={} results {:?} after another edit {later:?}", if now.1 == later { "ok" } else { "OLD NUMBER" }, now.0, now.1);
        // J1 and the two results: each number is the right one and has no mark.
        let fine = num(&now.0) == right[0] && [&now.1, &later].iter().all(|r| (0..2).all(|i| !r[i].1 && num(&r[i].0) == right[i + 1]));
        if !fine { wrong.push(format!("{what}: {now:?}, after another edit {later:?}, right {right:?}")); }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
