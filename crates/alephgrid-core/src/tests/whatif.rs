//! Data tables, scenarios, the solver, forecasts, subtotals, consolidate, the advanced filter
//! and flash fill, over whole workbooks.

use super::*;
use crate::{AdvancedFilter, CellArea, CellPlace, CellSpot, Combine, ConsolidatePlan, DataTable, ForecastPlan, LimitKind, Scenario, ScenarioCell, SheetInput, SheetRange, SolveAim, SolveLimit, SolveMethod, SolveModel, SolveOutcome, SubtotalPlan};

fn input(row: u32, column: u32, value: &str) -> SheetInput {
    SheetInput { row, column, value: value.into(), base: None }
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

fn spot(row: u32, column: u32) -> CellSpot {
    CellSpot { row, column }
}

/// A sheet with these rows of inputs from A1.
fn sheet(rows: &[&[&str]]) -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Plan").map(|_| ())).unwrap();
    put(&mut t, 0, 0, 0, rows);
    t
}

fn put(t: &mut TempWb, sheet: u32, row: u32, column: u32, rows: &[&[&str]]) {
    let inputs: Vec<SheetInput> = rows.iter().enumerate().flat_map(|(r, l)| l.iter().enumerate().filter(|(_, v)| !v.is_empty()).map(move |(c, v)| input(row + r as u32, column + c as u32, v))).collect();
    t.wb.set_sheet_cells(sheet, &inputs).unwrap();
}

fn shown(t: &TempWb, sheet: u32, a: CellArea) -> Vec<Vec<String>> {
    let s = t.wb.sheets();
    (a.row..a.row + a.rows).map(|r| (a.column..a.column + a.columns).map(|c| s.shown_text(sheet, r, c).unwrap()).collect()).collect()
}

fn undo(t: &mut TempWb) {
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
}

#[test]
fn data_tables_follow_their_inputs() {
    // Price, amount, total; then a table of both.
    let mut t = sheet(&[&["2", "3", "=A1*B1+C5"], &[], &["=C1", "10", "20"], &["1"], &["4", "", ""]]);
    put(&mut t, 0, 4, 2, &[&[""]]);
    t.wb.set_sheet_cells(0, &[input(0, 2, "=A1*B1")]).unwrap();
    let table = DataTable::new(area(2, 0, 3, 3), Some(spot(0, 0)), Some(spot(0, 1)));
    t.wb.set_data_table(0, table).unwrap();
    let own = area(3, 1, 2, 2);
    assert_eq!(shown(&t, 0, own), [["10", "20"], ["40", "80"]]);
    // The inputs are as they were, and a change of an axis value comes through in one step.
    assert_eq!(shown(&t, 0, area(0, 0, 1, 3)), [["2", "3", "6"]]);
    t.wb.set_sheet_cells(0, &[input(2, 1, "100")]).unwrap();
    assert_eq!(shown(&t, 0, own), [["100", "20"], ["400", "80"]]);
    undo(&mut t);
    assert_eq!(shown(&t, 0, area(2, 0, 3, 3)), [["6", "10", "20"], ["1", "10", "20"], ["4", "40", "80"]]);
    // Another formula, through a cell between.
    t.wb.set_sheet_cells(0, &[input(0, 5, "1000"), input(0, 2, "=A1*B1+F1")]).unwrap();
    assert_eq!(shown(&t, 0, own), [["1010", "1020"], ["1040", "1080"]]);
    t.wb.set_sheet_cells(0, &[input(0, 5, "0")]).unwrap();
    assert_eq!(shown(&t, 0, own), [["10", "20"], ["40", "80"]]);
    // Single results stay; rows inserted above take the table along.
    let e = t.wb.set_sheet_cells(0, &[input(3, 1, "7")]).unwrap_err().to_string();
    assert!(e.contains("results of a data table"), "{e}");
    assert!(e.contains("remove the table in Data > What-if analysis > Data table."), "{e}");
    t.wb.with_sheets(|s| s.insert_rows(0, 1, 1)).unwrap();
    assert_eq!(t.wb.data_tables(0).unwrap()[0].area, area(3, 0, 3, 3));
    t.wb.set_sheet_cells(0, &[input(3, 2, "30")]).unwrap();
    assert_eq!(shown(&t, 0, area(4, 1, 2, 2)), [["10", "30"], ["40", "120"]]);
    t.reopen();
    assert_eq!(t.wb.data_tables(0).unwrap().len(), 1);
}

#[test]
fn clearing_all_results_removes_a_data_table() {
    let mut t = sheet(&[&["2", "=A1*10", "=A1+1"], &["5"], &["6"]]);
    // One input cell: values down the side, formulas across the top.
    put(&mut t, 0, 5, 0, &[&["", "=B1", "=C1"], &["1"], &["2"]]);
    t.wb.set_data_table(0, DataTable::new(area(5, 0, 3, 3), None, Some(spot(0, 0)))).unwrap();
    assert_eq!(shown(&t, 0, area(6, 1, 2, 2)), [["10", "2"], ["20", "3"]]);
    t.wb.set_sheet_cells(0, &[input(6, 1, ""), input(6, 2, ""), input(7, 1, ""), input(7, 2, "")]).unwrap();
    assert!(t.wb.data_tables(0).unwrap().is_empty());
    undo(&mut t);
    assert_eq!(t.wb.data_tables(0).unwrap().len(), 1);
    // What cannot be one is refused.
    for (a, r, c, what) in [
        (area(5, 0, 3, 3), Some(spot(6, 1)), None, "inside the table"),
        (area(5, 0, 3, 3), Some(spot(0, 1)), None, "holds a formula"),
        (area(1, 0, 2, 2), Some(spot(0, 0)), None, "must hold a formula"),
        (area(5, 0, 1, 3), Some(spot(0, 0)), None, "at least two rows"),
    ] {
        let e = t.wb.set_data_table(0, DataTable::new(a, r, c)).unwrap_err().to_string();
        assert!(e.contains(what), "{e}");
    }
}

#[test]
fn scenarios_are_shown_compared_and_kept() {
    let mut t = sheet(&[&["Price", "10"], &["Amount", "5"], &["Income", "=B1*B2"]]);
    let scenario = |name: &str, price: &str, amount: &str| Scenario { name: name.into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 1, value: price.into() }, ScenarioCell { row: 1, column: 1, value: amount.into() }] };
    t.wb.set_scenario(0, None, scenario("Good", "12", "8")).unwrap();
    t.wb.set_scenario(0, None, scenario("Bad", "7", "2")).unwrap();
    assert!(t.wb.set_scenario(0, None, scenario("good", "1", "1")).is_err());
    t.wb.show_scenario(0, "Good").unwrap();
    assert_eq!(shown(&t, 0, area(2, 1, 1, 1)), [["96"]]);
    undo(&mut t);
    let report = t.wb.report_scenarios(0, &[spot(2, 1)]).unwrap();
    assert_eq!(shown(&t, report.index, area(2, 0, 6, 4)), [
        ["", "Current", "Good", "Bad"], ["Changing cells", "", "", ""], ["Price (B1)", "10", "12", "7"], ["Amount (B2)", "5", "8", "2"], ["Results", "", "", ""], ["Income (B3)", "50", "96", "14"],
    ]);
    // Money stays money under every scenario, in the changing cells too.
    t.wb.with_sheets(|s| s.set_style(0, area(0, 1, 1, 1), &StylePatch { num_fmt: Some("$#,##0.00".into()), ..Default::default() })).unwrap();
    let money = t.wb.report_scenarios(0, &[spot(2, 1)]).unwrap();
    assert_eq!(shown(&t, money.index, area(4, 1, 1, 3)), [["$10.00", "$12.00", "$7.00"]]);
    undo(&mut t);
    undo(&mut t);
    // They follow their cells, and a deleted one is left out.
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap();
    assert_eq!(t.wb.reader().unwrap().scenarios(0).unwrap()[0].cells[0].row, 2);
    t.wb.set_scenario(0, Some("Bad"), Scenario { name: "Worst".into(), ..scenario("", "1", "1") }).unwrap();
    // It has a new name now.
    assert!(t.wb.delete_scenario(0, "Bad").is_err());
    t.wb.delete_scenario(0, "Worst").unwrap();
    t.reopen();
    assert_eq!(t.wb.reader().unwrap().scenarios(0).unwrap().len(), 1);
}

/// A report tells the values that were used, also where the cell's format rounds them.
#[test]
fn a_scenario_report_does_not_round_its_values() {
    let mut t = sheet(&[&["Rate", "0.05"], &["Price", "10"], &["Fee", "2.5"], &["Day", "46000"], &["Cost", "=B2*(1+B1)"]]);
    let formats = [(0, "0%"), (1, "$#,##0;[Red]($#,##0)"), (2, "0.00"), (3, "yyyy-mm-dd"), (4, "0")];
    for (row, f) in formats {
        t.wb.with_sheets(|s| s.set_style(0, area(row, 1, 1, 1), &StylePatch { num_fmt: Some(f.into()), ..Default::default() })).unwrap();
    }
    let cells = |values: [&str; 4]| values.iter().enumerate().map(|(row, v)| ScenarioCell { row: row as u32, column: 1, value: (*v).into() }).collect();
    t.wb.set_scenario(0, None, Scenario { name: "Low".into(), note: String::new(), cells: cells(["0.035", "10.5", "3", "46001.5"]) }).unwrap();
    t.wb.set_scenario(0, None, Scenario { name: "Least".into(), note: String::new(), cells: cells(["0.005", "-8", "1.25", "46002"]) }).unwrap();
    let report = t.wb.report_scenarios(0, &[spot(4, 1)]).unwrap();
    assert_eq!(shown(&t, report.index, area(4, 1, 4, 3)), [
        ["5.0%", "3.5%", "0.5%"],
        ["$10.0", "$10.5", "($8.0)"],
        // Wide enough already, and a date is left as it is.
        ["2.50", "3.00", "1.25"],
        ["2025-12-09", "2025-12-10", "2025-12-11"],
    ]);
    // The results 10.5, 10.8675 and -8.04 keep the format of their cell, as on the sheet.
    assert_eq!(shown(&t, report.index, area(9, 1, 1, 3)), [["11", "11", "-8"]]);
}

fn model(cell: CellSpot, aim: SolveAim, by: Vec<CellArea>, limits: Vec<SolveLimit>) -> SolveModel {
    SolveModel { cell, aim, value: None, by, limits, positive: true, method: SolveMethod::Auto, seconds: Some(20) }
}

fn limit(cells: CellArea, kind: LimitKind, value: Option<f64>, area: Option<CellArea>) -> SolveLimit {
    SolveLimit { cells, kind, value, area }
}

#[test]
fn the_solver_solves_linear_models() {
    // How many tables and chairs: wood and hours are limited.
    let t = sheet(&[&["0", "0", "=70*A1+50*B1"], &["=4*A1+3*B1", "240"], &["=2*A1+B1", "100"]]);
    let r = t.wb.reader().unwrap();
    let mut m = model(spot(0, 2), SolveAim::Max, vec![area(0, 0, 1, 2)], vec![limit(area(1, 0, 2, 1), LimitKind::Le, None, Some(area(1, 1, 2, 1)))]);
    let s = r.solve(0, &m, "a").unwrap();
    assert_eq!((s.outcome, s.linear, s.result), (SolveOutcome::Best, true, Some(4100.0)));
    assert_eq!(s.cells.iter().map(|c| c.value).collect::<Vec<_>>(), [30.0, 40.0]);
    // The workbook is as it was.
    assert_eq!(shown(&t, 0, area(0, 0, 1, 3)), [["0", "0", "0"]]);
    m.limits.push(limit(area(0, 0, 1, 1), LimitKind::Ge, Some(200.0), None));
    assert_eq!(r.solve(0, &m, "b").unwrap().outcome, SolveOutcome::Impossible);
    m.limits.clear();
    assert_eq!(r.solve(0, &m, "c").unwrap().outcome, SolveOutcome::Endless);
    assert!(!r.solve_progress("c").running);
}

#[test]
fn the_solver_keeps_whole_numbers() {
    // A knapsack: values 10, 13, 7, 8; weights 5, 6, 3, 4; room for 10.
    let t = sheet(&[&["0", "0", "0", "0"], &["10", "13", "7", "8"], &["5", "6", "3", "4"], &["=SUMPRODUCT(A1:D1,A2:D2)", "=SUMPRODUCT(A1:D1,A3:D3)"]]);
    let r = t.wb.reader().unwrap();
    let m = model(spot(3, 0), SolveAim::Max, vec![area(0, 0, 1, 4)], vec![limit(area(3, 1, 1, 1), LimitKind::Le, Some(10.0), None), limit(area(0, 0, 1, 4), LimitKind::Binary, None, None)]);
    let s = r.solve(0, &m, "a").unwrap();
    assert_eq!((s.outcome, s.result), (SolveOutcome::Best, Some(21.0)));
    assert_eq!(s.cells.iter().map(|c| c.value).collect::<Vec<_>>(), [0.0, 1.0, 0.0, 1.0]);
}

#[test]
fn the_solver_searches_curved_models() {
    let t = sheet(&[&["1", "1", "=(A1-3)^2+(B1+2)^2+5", "=A1*B1", "=EXP(A1)"]]);
    let r = t.wb.reader().unwrap();
    let mut m = model(spot(0, 2), SolveAim::Min, vec![area(0, 0, 1, 2)], vec![]);
    m.positive = false;
    let s = r.solve(0, &m, "a").unwrap();
    assert_eq!((s.outcome, s.linear), (SolveOutcome::Found, false));
    assert!((s.cells[0].value - 3.0).abs() < 1e-3 && (s.cells[1].value + 2.0).abs() < 1e-3, "{s:?}");
    // The nearest point with a product of 4 and both at least 1, whole.
    m.limits = vec![limit(area(0, 3, 1, 1), LimitKind::Eq, Some(4.0), None), limit(area(0, 0, 1, 2), LimitKind::Ge, Some(1.0), None), limit(area(0, 0, 1, 2), LimitKind::Whole, None, None)];
    let s = r.solve(0, &m, "b").unwrap();
    assert_eq!(s.cells.iter().map(|c| c.value).collect::<Vec<_>>(), [4.0, 1.0], "{s:?}");
    // A value to reach.
    let m = SolveModel { value: Some(20.0), ..model(spot(0, 4), SolveAim::Value, vec![area(0, 0, 1, 1)], vec![]) };
    let s = r.solve(0, &m, "c").unwrap();
    assert!((s.result.unwrap() - 20.0).abs() < 1e-3, "{s:?}");
    let e = r.solve(0, &SolveModel { method: SolveMethod::Linear, ..m }, "d").unwrap_err().to_string();
    assert!(e.contains("not linear"), "{e}");
}

#[test]
fn a_search_cut_short_answers_with_the_best_it_has() {
    // Twenty whole numbers on a bumpy curve: far more than a second of halving.
    let ones = ["1"; 20];
    let t = sheet(&[&ones, &["=SUMPRODUCT(SIN(A1:T1*3)*A1:T1)+SUMSQ(A1:T1)/50"]]);
    let r = t.wb.reader().unwrap();
    let all = area(0, 0, 1, 20);
    let mut m = model(spot(1, 0), SolveAim::Min, vec![all], vec![limit(all, LimitKind::Whole, None, None), limit(all, LimitKind::Le, Some(50.0), None)]);
    m.seconds = Some(1);
    let s = r.solve(0, &m, "a").unwrap();
    assert_eq!((s.cells.len(), s.unmet), (20, 0), "{s:?}");
    assert!(s.result.unwrap() <= s.before.unwrap() + 1e-9, "{s:?}");
    assert!(s.cells.iter().all(|c| c.value == c.value.round()), "{s:?}");
}

#[test]
fn a_forecast_sheet_goes_on_where_the_values_end() {
    let rows: Vec<Vec<String>> = std::iter::once(vec!["Month".to_string(), "Sales".into()]).chain((1..=12).map(|m| vec![format!("2025-{m:02}-01"), format!("{}", 100 + 10 * m)])).collect();
    let rows: Vec<Vec<&str>> = rows.iter().map(|r| r.iter().map(String::as_str).collect()).collect();
    let mut t = sheet(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let plan = ForecastPlan { dates: area(0, 0, 13, 1), values: area(0, 1, 13, 1), header: true, steps: 3, confidence: None, season: Some(1) };
    let made = t.wb.forecast_sheet(0, &plan).unwrap();
    let s = t.wb.sheets();
    assert_eq!(s.shown_text(made.index, 0, 1).unwrap(), "Sales");
    assert_eq!(s.shown_text(made.index, 13, 0).unwrap(), s.shown_text(0, 1, 0).unwrap().replace("2025", "2026"));
    let next = s.held(made.index, 13, 2).unwrap().number().unwrap();
    assert!((next - 230.0).abs() < 1.0, "{next}");
    // Whole numbers go on with one decimal, not with all the digits there are.
    for c in 2..5 {
        let said = s.shown_text(made.index, 15, c).unwrap();
        assert_eq!(said.split('.').nth(1).map(str::len), Some(1), "{said}");
    }
    let (low, high) = (s.held(made.index, 15, 3).unwrap().number().unwrap(), s.held(made.index, 15, 4).unwrap().number().unwrap());
    assert!(low <= high);
    drop(s);
    assert_eq!(t.wb.sheet_charts(made.index).unwrap()[0].data, area(0, 0, 16, 5));
    undo(&mut t);
    assert_eq!(t.wb.sheets().list().len(), 1);
    let e = t.wb.forecast_sheet(0, &ForecastPlan { dates: area(0, 1, 13, 1), values: area(0, 0, 13, 1), header: false, ..plan }).unwrap_err().to_string();
    assert!(e.contains("is no date"), "{e}");
}

#[test]
fn subtotals_come_and_go() {
    let rows: [&[&str]; 6] = [&["City", "Sales"], &["Oslo", "1"], &["Lima", "10"], &["Oslo", "2"], &["Lima", "20"], &["Lima", "30"]];
    let mut t = sheet(&rows);
    t.wb.set_sheet_cells(0, &[input(5, 5, "beside")]).unwrap();
    let plan = SubtotalPlan { area: area(0, 0, 6, 2), header: true, by: 0, columns: vec![1], combine: Combine::Sum, sort: false, replace: false };
    let e = t.wb.add_subtotals(0, &plan).unwrap_err().to_string();
    assert!(e.contains("comes back further down"), "{e}");
    let made = t.wb.add_subtotals(0, &SubtotalPlan { sort: true, ..plan.clone() }).unwrap();
    assert_eq!((made.area, made.rows), (area(0, 0, 9, 2), 3));
    assert_eq!(shown(&t, 0, area(0, 0, 9, 2)), [["City", "Sales"], ["Lima", "10"], ["Lima", "20"], ["Lima", "30"], ["Lima Total", "60"], ["Oslo", "1"], ["Oslo", "2"], ["Oslo Total", "3"], ["Grand Total", "63"]]);
    let outline = t.wb.reader().unwrap().sheet_outline(0).unwrap();
    assert_eq!(outline.rows.iter().map(|g| (g.start, g.count)).collect::<Vec<_>>(), [(1, 7), (1, 3), (5, 2)]);
    // Folding hides the rows and keeps the totals.
    t.wb.fold_to_level(0, crate::Axis::Rows, 2).unwrap();
    assert_eq!(shown(&t, 0, area(8, 1, 1, 1)), [["63"]]);
    let e = t.wb.add_subtotals(0, &plan).unwrap_err().to_string();
    assert!(e.contains("already"), "{e}");
    t.wb.add_subtotals(0, &SubtotalPlan { area: area(0, 0, 9, 2), combine: Combine::Average, replace: true, ..plan }).unwrap();
    assert_eq!(shown(&t, 0, area(4, 0, 1, 2)), [["Lima Average", "20"]]);
    let left = t.wb.remove_subtotals(0, &area(0, 0, 9, 2)).unwrap();
    assert_eq!((left.area, left.rows), (area(0, 0, 6, 2), 3));
    assert_eq!(shown(&t, 0, area(0, 0, 7, 2))[5..], [["Oslo", "2"], ["", ""]]);
    assert!(t.wb.reader().unwrap().sheet_outline(0).unwrap().rows.is_empty());
    // Each command was one step.
    for _ in 0..3 { undo(&mut t); }
    undo(&mut t);
    assert_eq!(shown(&t, 0, area(0, 0, 6, 2)), rows);
}

#[test]
fn consolidate_by_place_and_by_labels() {
    let mut t = sheet(&[&["", "Jan", "Feb"], &["Oslo", "1", "2"], &["Lima", "3", "4"]]);
    t.wb.with_sheets(|s| s.create("Other").map(|_| ())).unwrap();
    put(&mut t, 1, 0, 0, &[&["", "Feb", "Mar"], &["lima", "10", "20"], &["Rome", "30", "40"]]);
    let sources = vec![SheetRange { sheet: 0, area: area(0, 0, 3, 3), gone: None }, SheetRange { sheet: 1, area: area(0, 0, 3, 3), gone: None }];
    let plan = ConsolidatePlan { sources, combine: Combine::Sum, top: true, left: true, linked: false, to: CellPlace { sheet: 0, row: 10, column: 0 }, replace: false };
    let out = t.wb.consolidate(&plan).unwrap();
    assert_eq!(out, area(10, 0, 4, 4));
    assert_eq!(shown(&t, 0, out), [["", "Jan", "Feb", "Mar"], ["Oslo", "1", "2", ""], ["Lima", "3", "14", "20"], ["Rome", "", "30", "40"]]);
    let e = t.wb.consolidate(&plan).unwrap_err().to_string();
    assert!(e.contains("already"), "{e}");
    // Linked results follow; numbers do not.
    t.wb.consolidate(&ConsolidatePlan { linked: true, to: CellPlace { sheet: 0, row: 20, column: 0 }, ..plan.clone() }).unwrap();
    put(&mut t, 1, 1, 1, &[&["100"]]);
    assert_eq!(shown(&t, 0, area(12, 2, 1, 1)), [["14"]]);
    assert_eq!(shown(&t, 0, area(22, 2, 1, 1)), [["104"]]);
    let by_place = ConsolidatePlan { top: false, left: false, combine: Combine::Max, to: CellPlace { sheet: 1, row: 10, column: 0 }, sources: vec![SheetRange { sheet: 0, area: area(1, 1, 2, 2), gone: None }, SheetRange { sheet: 1, area: area(1, 1, 2, 2), gone: None }], ..plan };
    let out = t.wb.consolidate(&by_place).unwrap();
    assert_eq!(shown(&t, 1, out), [["100", "20"], ["30", "40"]]);
}

#[test]
fn the_advanced_filter_hides_and_copies() {
    let mut t = sheet(&[&["City", "Sales", "Year"], &["Oslo", "5", "2024"], &["Lima", "50", "2024"], &["Oslo", "70", "2025"], &["Oslo", "70", "2025"], &["Rome", "9", "2025"]]);
    // Oslo above 10, or Rome.
    put(&mut t, 0, 0, 5, &[&["City", "Sales"], &["Oslo", ">10"], &["Rome"]]);
    let filter = AdvancedFilter { area: area(0, 0, 6, 3), criteria: Some(SheetRange { sheet: 0, area: area(0, 5, 3, 2), gone: None }), unique: false, to: None, replace: false };
    let done = t.wb.advanced_filter(0, &filter).unwrap();
    assert_eq!((done.passed, done.of), (3, 5));
    let hidden = |t: &TempWb| -> Vec<bool> { let l = t.wb.sheets().layout(0).unwrap(); (1..6).map(|r| l.rows.iter().any(|x| x.index == r && x.hidden)).collect() };
    assert_eq!(hidden(&t), [true, true, false, false, false]);
    undo(&mut t);
    assert_eq!(hidden(&t), [false; 5]);
    // A copy without repeats, of the columns named there.
    put(&mut t, 0, 10, 0, &[&["Year", "City"]]);
    let done = t.wb.advanced_filter(0, &AdvancedFilter { unique: true, to: Some(CellPlace { sheet: 0, row: 10, column: 0 }), ..filter.clone() }).unwrap();
    assert_eq!(done.copied, Some(area(10, 0, 3, 2)));
    assert_eq!(shown(&t, 0, area(10, 0, 4, 2)), [["Year", "City"], ["2025", "Oslo"], ["2025", "Rome"], ["", ""]]);
    // A condition that is a formula, written for the first row.
    put(&mut t, 0, 0, 8, &[&["Above average"], &["=B2>AVERAGE($B$2:$B$6)"]]);
    let done = t.wb.advanced_filter(0, &AdvancedFilter { criteria: Some(SheetRange { sheet: 0, area: area(0, 8, 2, 1), gone: None }), ..filter }).unwrap();
    assert_eq!(done.passed, 3);
}

#[test]
fn flash_fill_reads_the_cells_beside_it() {
    let mut t = sheet(&[&["Name", "First", "Born"], &["Ada Lovelace", "Ada", "1915-12-10"], &["Alan Turing", "", "1912-06-23"], &["Grace Hopper", "", "1906-12-09"]]);
    let r = t.wb.reader().unwrap();
    let f = r.flash_fill(0, 2, 1).unwrap();
    assert_eq!(f.shown, ["Alan", "Grace"]);
    assert_eq!(f.cells.iter().map(|c| (c.row, c.column)).collect::<Vec<_>>(), [(2, 1), (3, 1)]);
    // The number format of the dates is not what is read.
    put(&mut t, 0, 0, 3, &[&["Year"], &["'1915"]]);
    let f = t.wb.reader().unwrap().flash_fill(0, 2, 3).unwrap();
    assert_eq!(f.shown, ["1912", "1906"]);
    assert!(f.cells[0].value.starts_with('\''), "{f:?}");
    // Nothing typed yet, and nothing that fits.
    put(&mut t, 0, 0, 4, &[&["Note"]]);
    assert!(t.wb.reader().unwrap().flash_fill(0, 2, 4).is_err());
}
