//! What-if tools where a formula over a Table stands between the value that is tried and the result
//! (#443). The tools try values on a copy of the sheets, in which what such a formula took from its Table
//! stays as it is. So they refuse, mark the results or write a note; they never show a number that did
//! not follow the value it stands for. What gives right numbers goes on working.
//!
//! The Table `big` has the records `k` 1 to 1,000, each with the `amount` 1. So
//! `SUMIFS(big[amount],big[k],">"&A1)` is 1,000 less `A1`: 900 for 100, and 100 for 900.
use super::*;
use crate::sheets::trace::MOST_FORMULAS;
use crate::{
    AdvancedFilter, CellArea, CellPlace, CellSpot, Combine, ConsolidatePlan, DataTable, FormulaLanguage, LimitKind, Scenario, ScenarioCell, SheetLocks, SheetRange, SolveAim, SolveLimit, SolveMethod,
    SolveModel,
};

const ABOVE: &str = "=SUMIFS(big[amount],big[k],\">\"&$A$1)";
/// Where the data table of these tests is: the values 100 and 900 for `A1` in `I2:I3`, the formula in
/// `J1`, the results in `J2:J3`.
const AREA: CellArea = CellArea { row: 0, column: 8, rows: 3, columns: 2 };
const A1: CellSpot = CellSpot { row: 0, column: 0 };
const J1: CellSpot = CellSpot { row: 0, column: 9 };

struct Book {
    t: TempWb,
    calc: u32,
}

/// `big`, and a sheet `Calc` with 0 in `A1` and 5 in `B1`.
fn book() -> Book {
    // What follows must not go by the speed of the machine, or by what else runs on it.
    crate::datatables::LONGEST_FOLLOW.set(std::time::Duration::from_secs(3600));
    crate::goalseek::TIME_FOR_TRIES.set(Some(u32::MAX));
    let mut t = TempWb::new();
    t.wb.create_table_from_query("big", "SELECT i AS k, 1.0::DOUBLE AS amount FROM range(1, 1001) r(i)").unwrap();
    let calc = t.wb.with_sheets(|s| s.create("Calc")).unwrap().index;
    let mut b = Book { t, calc };
    b.set("A1", "0");
    b.set("B1", "5");
    b
}

/// `D12` as row and column, from 0. One letter is enough here.
fn at(cell: &str) -> (u32, u32) {
    (cell[1..].parse::<u32>().unwrap() - 1, u32::from(cell.as_bytes()[0] - b'A'))
}

impl Book {
    fn set(&mut self, cell: &str, value: &str) {
        self.set_on(self.calc, cell, value);
    }

    fn set_on(&mut self, sheet: u32, cell: &str, value: &str) {
        let (row, column) = at(cell);
        self.t.wb.set_sheet_cells(sheet, &[sheet_input(row, column, value)]).unwrap_or_else(|e| panic!("{cell} {value} was refused: {e:#}"));
    }

    fn sheet(&mut self, name: &str) -> u32 {
        self.t.wb.with_sheets(|s| s.create(name)).unwrap().index
    }

    fn name(&mut self, name: &str, cell: &str) {
        self.t.wb.with_sheets(|s| s.define_name(name, None, cell)).unwrap();
    }

    fn column(&mut self, table: &str, name: &str, formula: &str) {
        self.t.wb.add_formula_column_as(table, name, formula, FormulaLanguage::Sheet).unwrap_or_else(|e| panic!("{table}[{name}] {formula} was refused: {e:#}"));
    }

    fn shows(&self, cell: &str) -> String {
        let (row, column) = at(cell);
        self.t.wb.sheets().shown_text(self.calc, row, column).unwrap()
    }

    fn marked(&self, cell: &str) -> bool {
        self.t.wb.sheets().fetch(self.calc, 0, 90, 20).unwrap().stale.contains(&at(cell))
    }

    fn make(&mut self) -> anyhow::Result<()> {
        self.t.wb.set_data_table(self.calc, data_table()).map(|_| ())
    }

    /// The two results, and whether they are marked.
    fn results(&self) -> [(String, bool); 2] {
        ["J2", "J3"].map(|c| (self.shows(c), self.marked(c)))
    }

    /// Why the first data table cannot be worked out, as the list of data tables is sent; empty when it can.
    /// The reason is worked out for the list and never stored.
    fn told(&self) -> String {
        let all = self.t.wb.reader().unwrap().data_tables(self.calc).unwrap();
        let kept: String = self.t.wb.conn.query_row("SELECT string_agg(value, ' ') FROM _rf_meta WHERE starts_with(key, 'sheet_data_tables:')", [], |r| r.get(0)).unwrap();
        assert!(!kept.contains("\"reason\""), "{kept}");
        reason(all.iter().find(|t| t.area == AREA).expect("the data table"))
    }

    fn flip(&mut self, redo: bool) {
        self.t.wb.undo_step(None, redo).unwrap().expect("a step");
    }

    fn place(&self, cell: &str) -> CellPlace {
        let (row, column) = at(cell);
        CellPlace { sheet: self.calc, row, column }
    }

    fn seek(&self, cell: &str, goal: f64) -> anyhow::Result<crate::GoalSought> {
        self.t.wb.reader().unwrap().goal_seek(self.place(cell), goal, self.place("A1"))
    }

    /// The value of `A1` with which `cell` is `goal`.
    fn solve(&self, cell: &str, goal: f64, limits: Vec<SolveLimit>) -> anyhow::Result<crate::Solved> {
        let (row, column) = at(cell);
        let by = vec![CellArea { row: 0, column: 0, rows: 1, columns: 1 }];
        let model = SolveModel { cell: CellSpot { row, column }, aim: SolveAim::Value, value: Some(goal), by, limits, positive: true, method: SolveMethod::Auto, seconds: Some(20) };
        self.t.wb.reader().unwrap().solve(self.calc, &model, "run")
    }
}

fn reason(t: &DataTable) -> String {
    serde_json::to_value(t).unwrap()["reason"].as_str().unwrap_or_default().to_string()
}

fn data_table() -> DataTable {
    DataTable::new(AREA, None, Some(A1))
}

fn plain(values: [&str; 2]) -> [(String, bool); 2] {
    values.map(|v| (v.to_string(), false))
}

fn marked(values: [&str; 2]) -> [(String, bool); 2] {
    values.map(|v| (v.to_string(), true))
}

fn refusal(cell: &str, who: &str) -> String {
    format!("{cell} reads a Table, and its result depends on A1. {who} cannot work that out for other values yet.")
}

fn refusal_of_a_result(cell: &str, who: &str) -> String {
    format!("{cell} is a result of a data table, and it depends on A1. {who} cannot work that out for other values yet.")
}

fn refusal_in_doubt(who: &str) -> String {
    format!("This workbook has too many formulas to tell whether the result depends on A1 through a Table. {who} cannot work that out for other values yet.")
}

/// One way from `A1` through a formula over a Table to `J1`.
struct Way {
    what: &'static str,
    lay: fn(&mut Book),
    /// The first such formula on the way back from `J1`.
    first: &'static str,
}

/// `Other!A1` is `Calc!A1`, and `Other!B1` the total above it.
fn other(b: &mut Book) -> u32 {
    let other = b.sheet("Other");
    b.set_on(other, "A1", "=Calc!$A$1");
    b.set_on(other, "B1", ABOVE);
    b.set("J1", "=Other!B1");
    other
}

const WAYS: &[Way] = &[
    Way { what: "directly", lay: |b| b.set("J1", ABOVE), first: "Calc!J1" },
    Way { what: "in a formula that reads the cell itself too", lay: |b| b.set("J1", "=$A$1*2+SUMIFS(big[amount],big[k],\">\"&$A$1)"), first: "Calc!J1" },
    Way {
        what: "through other cells",
        lay: |b| {
            b.set("D1", ABOVE);
            b.set("E1", "=D1*2");
            b.set("J1", "=E1");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through cells before it",
        lay: |b| {
            b.set("B2", "=A1+0");
            b.set("D1", "=SUMIFS(big[amount],big[k],\">\"&$B$2)");
            b.set("J1", "=D1");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through a range",
        lay: |b| {
            b.set("D1", ABOVE);
            b.set("D2", "5");
            b.set("J1", "=SUM(D1:D9)");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through a defined name",
        lay: |b| {
            b.set("D1", ABOVE);
            b.name("total", "=Calc!$D$1");
            b.set("J1", "=total+1");
        },
        first: "Calc!D1",
    },
    Way { what: "through another sheet", lay: |b| _ = other(b), first: "Other!B1" },
    Way {
        what: "through a hidden sheet",
        lay: |b| {
            let other = other(b);
            b.t.wb.with_sheets(|s| s.hide_sheet(other).map(|_| ())).unwrap();
        },
        first: "Other!B1",
    },
    Way {
        what: "through a column of the Table",
        lay: |b| {
            b.column("big", "kept", "=IF([@k]>Calc!$A$1,[@amount],0)");
            b.set("D1", "=SUM(big[kept])");
            b.set("J1", "=D1");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through a column that is read by address",
        lay: |b| {
            b.column("big", "kept", "=IF([@k]>Calc!$A$1,[@amount],0)");
            b.set("D1", "=SUM(big!C2:C1001)");
            b.set("J1", "=D1");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through a column of a second Table",
        lay: |b| {
            b.t.wb.create_table_from_query("small", "SELECT i AS id FROM range(1, 4) r(i)").unwrap();
            b.column("small", "least", "=[@id]*0+Calc!$A$1");
            b.column("big", "kept", "=IF([@k]>XLOOKUP(1,small[id],small[least]),[@amount],0)");
            b.set("D1", "=SUM(big[kept])");
            b.set("J1", "=D1");
        },
        first: "Calc!D1",
    },
    Way {
        what: "through a second formula over a Table",
        lay: |b| {
            b.set("D1", ABOVE);
            b.set("E1", "=COUNTIFS(big[k],\"<=\"&$D$1)");
            b.set("J1", "=E1");
        },
        first: "Calc!E1",
    },
    Way {
        what: "through the cells a formula fills",
        lay: |b| {
            b.set("L1", "=FILTER(big[amount],big[k]>$A$1)");
            b.set("J1", "=SUM(L1:L1000)");
        },
        first: "Calc!L1",
    },
];

/// Run `check` for every way, each on a thread of its own because lowered limits are kept by thread, and
/// tell all that went wrong together.
fn every_way(ways: &'static [Way], check: fn(&mut Book, &Way)) {
    let mut wrong = Vec::new();
    for way in ways {
        let run = move || {
            let mut b = book();
            (way.lay)(&mut b);
            check(&mut b, way);
        };
        if let Err(e) = std::thread::spawn(run).join() {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            wrong.push(format!("{}: {why}", way.what));
        }
    }
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), ways.len(), wrong.join("\n"));
}

/// Making the data table is refused with these words, and the workbook is as it was.
fn refuses(b: &mut Book, table: DataTable) -> String {
    let (before, steps) = (fingerprint(&b.t.wb), b.t.wb.steps(1000).unwrap().steps.len());
    // Some ways have a data table of their own.
    let tables = b.t.wb.data_tables(b.calc).unwrap();
    let Err(e) = b.t.wb.set_data_table(b.calc, table) else { panic!("it was made, with the results {:?}", b.results()) };
    assert_eq!(fingerprint(&b.t.wb), before, "a refused data table leaves nothing behind");
    assert_eq!(b.t.wb.steps(1000).unwrap().steps.len(), steps, "no step to undo");
    assert_eq!(b.results(), plain(["", ""]));
    assert_eq!(b.t.wb.data_tables(b.calc).unwrap(), tables, "the list of data tables is as it was");
    e.to_string()
}

fn with_values(b: &mut Book) {
    b.set("I2", "100");
    b.set("I3", "900");
}

// ---- Data tables that are made ----

#[test]
fn issue_443_a_data_table_through_a_table_is_refused() {
    every_way(WAYS, |b, way| {
        with_values(b);
        assert_eq!(refuses(b, data_table()), refusal(way.first, "A data table"));
    });
}

/// Of two inputs the message names the one the formula depends on, and one such formula among several
/// is enough.
#[test]
fn issue_443_the_refusal_names_the_input_that_matters() {
    let mut b = book();
    with_values(&mut b);
    b.set("D1", "=SUMIFS(big[amount],big[k],\">\"&$B$1)");
    b.set("I1", "=D1+A1");
    b.set("J1", "10");
    let both = DataTable::new(AREA, Some(CellSpot { row: 0, column: 1 }), Some(A1));
    assert_eq!(refuses(&mut b, both), "Calc!D1 reads a Table, and its result depends on B1. A data table cannot work that out for other values yet.");

    let mut b = book();
    with_values(&mut b);
    b.set("J1", "=A1*2");
    b.set("K1", ABOVE);
    let wide = DataTable::new(CellArea { columns: 3, ..AREA }, None, Some(A1));
    assert_eq!(refuses(&mut b, wide), refusal("Calc!K1", "A data table"));
}

/// Changing the input of a data table that is there is refused in the same way, and the table stays.
#[test]
fn issue_443_an_input_is_not_changed_to_one_that_a_table_formula_reads() {
    let mut b = book();
    with_values(&mut b);
    b.set("J1", "=$B$1+SUMIFS(big[amount],big[k],\">\"&$A$1)");
    let of_b1 = DataTable::new(AREA, None, Some(CellSpot { row: 0, column: 1 }));
    b.t.wb.set_data_table(b.calc, of_b1).unwrap();
    assert_eq!(b.results(), plain(["1100", "1900"]));
    let before = fingerprint(&b.t.wb);
    let e = b.make().expect_err("it was changed").to_string();
    assert_eq!(e, refusal("Calc!J1", "A data table"));
    assert_eq!(fingerprint(&b.t.wb), before);
    assert_eq!(b.results(), plain(["1100", "1900"]));
}

const COMPUTED: &[Way] = &[
    Way { what: "INDIRECT", lay: |b| b.set("J1", "=INDIRECT(\"D1\")"), first: "" },
    Way { what: "OFFSET", lay: |b| b.set("J1", "=OFFSET(C1,0,1)"), first: "" },
    Way {
        what: "INDIRECT in a cell between",
        lay: |b| {
            b.set("E1", "=INDIRECT(\"D\"&1)*2");
            b.set("J1", "=E1");
        },
        first: "",
    },
];

/// Where the reference is computed it is not known what is read: some formula over a Table depends on
/// the input, so the answer is no.
#[test]
fn issue_443_a_computed_reference_is_refused_beside_such_a_formula() {
    every_way(COMPUTED, |b, _| {
        b.set("D1", ABOVE);
        with_values(b);
        let e = refuses(b, data_table());
        assert!(e.contains("A1") && e.ends_with("A data table cannot work that out for other values yet."), "{e}");
    });
}

/// Too many formulas to follow, and one over a Table depends on the input: that counts as a yes, also
/// where a person can see that the formula is beside the way.
#[test]
fn issue_443_a_way_too_long_to_follow_is_refused() {
    for result in ["=E1", "=A1*2"] {
        let mut b = book();
        with_values(&mut b);
        b.set("D1", ABOVE);
        b.set("E1", "=D1*2");
        b.set("J1", result);
        MOST_FORMULAS.set(1);
        assert_eq!(refuses(&mut b, data_table()), refusal_in_doubt("A data table"), "{result}");
        assert_eq!(b.seek("J1", 500.0).expect_err("it gave an answer").to_string(), refusal_in_doubt("Goal seek"), "{result}");
        assert_eq!(b.solve("J1", 500.0, vec![]).expect_err("it gave an answer").to_string(), refusal_in_doubt("The solver"), "{result}");
        MOST_FORMULAS.set(usize::MAX);
    }
}

// ---- What goes on working ----

/// What `J1` gives for 100 and 900 in `A1`. None of these may be refused.
#[test]
fn what_follows_the_input_goes_on_working() {
    type Case = (&'static str, &'static [(&'static str, &'static str)], [&'static str; 2]);
    const RIGHT: &[Case] = &[
        ("no Table formula", &[("J1", "=A1*2")], ["200", "1800"]),
        ("a computed reference, no Table formula", &[("J1", "=INDIRECT(\"A1\")*2")], ["200", "1800"]),
        ("the formula reads the input beside a total", &[("J1", "=A1*2+SUM(big[amount])")], ["1200", "2800"]),
        ("the input times a total", &[("J1", "=SUM(big[amount])*$A$1")], ["100000", "900000"]),
        ("a total on the way", &[("D1", "=SUM(big[amount])"), ("J1", "=D1+A1")], ["1100", "1900"]),
        ("a total with another cell as its condition", &[("D1", "=SUMIFS(big[amount],big[k],\">\"&$B$1)"), ("J1", "=D1+A1")], ["1095", "1895"]),
        ("such a total in the same formula", &[("J1", "=$A$1+SUMIFS(big[amount],big[k],\">\"&$B$1)")], ["1095", "1895"]),
        ("a formula that depends on the input beside the way", &[("D1", ABOVE), ("E1", "=D1*2"), ("J1", "=A1*2")], ["200", "1800"]),
        ("one that reads the result", &[("J1", "=A1*2"), ("D1", "=SUMIFS(big[amount],big[k],\">\"&$J$1)")], ["200", "1800"]),
        ("a computed reference, and no Table formula that depends", &[("D1", "=SUM(big[amount])"), ("J1", "=INDIRECT(\"D1\")+A1")], ["1100", "1900"]),
    ];
    let mut wrong = Vec::new();
    for (what, cells, right) in RIGHT {
        let mut b = book();
        with_values(&mut b);
        for (cell, formula) in *cells {
            b.set(cell, formula);
        }
        if let Err(e) = b.make() {
            wrong.push(format!("{what}: refused: {e:#}"));
        } else if b.results() != plain(*right) {
            wrong.push(format!("{what}: {:?}, right is {right:?}", b.results()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A column that reads another cell is on the way; the input is not in it.
#[test]
fn a_column_that_reads_another_cell_is_no_obstacle() {
    let mut b = book();
    with_values(&mut b);
    b.column("big", "kept", "=IF([@k]>Calc!$B$1,[@amount],0)");
    b.set("D1", "=SUM(big[kept])");
    b.set("J1", "=D1+A1");
    b.make().unwrap();
    assert_eq!(b.results(), plain(["1095", "1895"]));
}

/// No formula over a Table depends on the input, so a large workbook is not refused either.
#[test]
fn a_large_workbook_is_not_refused_without_such_a_formula() {
    let mut b = book();
    with_values(&mut b);
    b.set("D1", "=SUM(big[amount])");
    b.set("E1", "=D1*2");
    b.set("J1", "=E1+A1");
    MOST_FORMULAS.set(1);
    b.make().unwrap();
    assert_eq!(b.results().map(|r| r.0), ["2100", "2900"]);
    assert_eq!(b.seek("J1", 2500.0).unwrap().value, 500.0);
}

/// The sheet engine holds the values of a small Table for these, or only the cell part is its own: they
/// follow the input in the copy, and did before.
#[test]
fn formulas_the_sheet_engine_works_out_go_on_working() {
    const RIGHT: &[(&str, [&str; 2])] = &[
        ("=IF($A$1>500,SUM(big[amount]),0)", ["0", "1000"]),
        ("=IF($A$1<500,SUM(big[amount]),0)", ["1000", "0"]),
        ("=SUM(big[amount],$A$1)", ["1100", "1900"]),
        ("=MAX(big[k],$A$1*2)", ["1000", "1800"]),
        ("=SUMPRODUCT((big[k]>$A$1)*big[amount])", ["900", "100"]),
        ("=SUM(big!B2:B1001)+$A$1", ["1100", "1900"]),
        ("=SUMIFS(big[amount],big[k],\">\"&least)", ["900", "100"]),
    ];
    let mut wrong = Vec::new();
    for (formula, right) in RIGHT {
        let mut b = book();
        with_values(&mut b);
        b.name("least", "=Calc!$A$1");
        b.set("J1", formula);
        if let Err(e) = b.make() {
            wrong.push(format!("{formula}: refused: {e:#}"));
        } else if b.results() != plain(*right) {
            wrong.push(format!("{formula}: {:?}, right is {right:?}", b.results()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Formulas that follow `A1` over a small Table, and what each gives for `k` 1 to `rows` and a value of `A1`.
/// The first three need the values of one or two columns in the sheet engine, which takes at most 100,000 cells for one
/// formula (`formula_route::MAX_BLOCK_CELLS`).
type Form = (&'static str, fn(f64, f64) -> f64);
const FORMS: &[Form] = &[
    ("=SUMIFS(big[amount],big[k],\">\"&least)", |rows, a| rows - a),
    ("=SUMPRODUCT((big[k]>$A$1)*big[amount])", |rows, a| rows - a),
    ("=SUMPRODUCT((big[k]>$A$1)*1)", |rows, a| rows - a),
    ("=MAX(big[amount],$A$1*2)", |_, a| (a * 2.0).max(1.0)),
    ("=IF($A$1>500,SUM(big[amount]),0)", |rows, a| if a > 500.0 { rows } else { 0.0 }),
    ("=SUM(big[amount],$A$1)", |rows, a| rows + a),
];

fn grow(b: &mut Book, rows: u32) {
    b.t.wb.sql_change(&format!("INSERT INTO big SELECT i AS k, 1.0 AS amount FROM range(1001, {rows} + 1) r(i)"), &[]).unwrap();
}

/// Work out what waits, for as long as that ends.
fn rest(b: &mut Book) {
    for _ in 0..10 {
        let Some(results) = b.t.wb.reader().unwrap().waiting_results().unwrap() else { return };
        b.t.wb.store_results(results).unwrap();
    }
    panic!("something still waits");
}

/// Over a larger Table the same formulas are right or refused, also when they are typed: 50,001 records are
/// one too many for two columns, 100,001 for one.
#[test]
fn over_a_large_table_such_formulas_are_right_or_refused() {
    let mut wrong = Vec::new();
    for rows in [50_001u32, 100_001] {
        for (formula, right) in FORMS {
            let mut b = book();
            with_values(&mut b);
            b.name("least", "=Calc!$A$1");
            grow(&mut b, rows);
            let (row, column) = at("J1");
            if let Err(e) = b.t.wb.set_sheet_cells(b.calc, &[sheet_input(row, column, formula)]) {
                eprintln!("{rows} {formula}: not taken: {e:#}");
                continue;
            }
            rest(&mut b);
            let of = |a: f64| right(rows as f64, a);
            match b.make() {
                Err(e) if e.to_string() == refusal("Calc!J1", "A data table") => eprintln!("{rows} {formula}: data table refused"),
                Err(e) => wrong.push(format!("{rows} {formula}: {e:#}")),
                Ok(()) => {
                    let want = [of(100.0), of(900.0)].map(|v| v.to_string());
                    eprintln!("{rows} {formula}: data table {:?}", b.results());
                    if b.results() != want.clone().map(|v| (v, false)) {
                        wrong.push(format!("{rows} {formula}: {:?}, right is {want:?}", b.results()));
                    }
                }
            }
            match b.seek("J1", of(900.0)) {
                Err(e) if e.to_string() == refusal("Calc!J1", "Goal seek") => eprintln!("{rows} {formula}: goal seek refused"),
                Err(e) => wrong.push(format!("{rows} {formula}: {e:#}")),
                // `k` holds whole numbers: between two of them as many are above.
                Ok(g) if g.found && (of(g.value.floor()) - g.result).abs() < 1e-6 => eprintln!("{rows} {formula}: goal seek {}", g.value),
                Ok(g) => wrong.push(format!("{rows} {formula}: {g:?}, right is {} for that value", of(g.value.floor()))),
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The Table grows past the limit under a data table that is there, and the rows go away again. Each time the
/// results are right, or they are marked with a reason. An error is right where the formula itself shows it.
#[test]
fn a_data_table_is_judged_again_when_its_table_grows() {
    let mut wrong = Vec::new();
    for (formula, right) in FORMS {
        let mut b = book();
        with_values(&mut b);
        b.name("least", "=Calc!$A$1");
        b.set("J1", formula);
        b.make().unwrap();
        let mut look = |b: &Book, when: &str, rows: f64, values: [f64; 2], follows: bool| {
            let want = values.map(|a| (right(rows, a).to_string(), false));
            let (got, why, own) = (b.results(), b.told(), b.shows("J1"));
            eprintln!("{formula} {when}: J1 {own}, {got:?}, reason {why:?}");
            let marked = got.iter().all(|(_, marked)| *marked) && !why.is_empty();
            let same_error = own.starts_with('#') && got.iter().all(|(text, _)| *text == own);
            if !(got == want || !follows && (marked || same_error)) {
                wrong.push(format!("{formula} {when}: {got:?}, reason {why:?}, J1 {own}; right is {want:?}"));
            }
        };
        look(&b, "small", 1_000.0, [100.0, 900.0], true);
        grow(&mut b, 100_001);
        rest(&mut b);
        look(&b, "grown", 100_001.0, [100.0, 900.0], false);
        b.set("I3", "800");
        rest(&mut b);
        look(&b, "grown, another value tried", 100_001.0, [100.0, 800.0], false);
        b.t.wb.recalculate_data_tables(b.calc).unwrap();
        look(&b, "grown, recalculated", 100_001.0, [100.0, 800.0], false);
        b.flip(false);
        b.flip(false);
        b.flip(false);
        rest(&mut b);
        look(&b, "small again", 1_000.0, [100.0, 900.0], true);
        b.set("I2", "200");
        look(&b, "small again, another value tried", 1_000.0, [200.0, 900.0], true);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Which record of the Table is read depends on the input.
#[test]
fn issue_443_a_lookup_by_the_input_is_refused() {
    const LOOKUPS: &[Way] = &[
        Way { what: "INDEX", lay: |b| b.set("J1", "=INDEX(big[k],$A$1+1)"), first: "Calc!J1" },
        Way { what: "XLOOKUP", lay: |b| b.set("J1", "=XLOOKUP($A$1,big[k],big[k])"), first: "Calc!J1" },
    ];
    every_way(LOOKUPS, |b, way| {
        with_values(b);
        assert_eq!(refuses(b, data_table()), refusal(way.first, "A data table"));
    });
}

// ---- Data tables that are there ----

/// `J1` is `D1`, which reads the Table without the input, and a second data table in `I6:J8` gives `A1`
/// plus `B1`.
fn standing() -> Book {
    let mut b = book();
    with_values(&mut b);
    b.set("D1", "=$A$1*2+SUM(big[amount])");
    b.set("J1", "=D1");
    for (cell, value) in [("J6", "=$A$1+$B$1"), ("I7", "1"), ("I8", "2")] {
        b.set(cell, value);
    }
    b.make().unwrap();
    b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: 5, ..AREA }, None, Some(A1))).unwrap();
    assert_eq!((b.results(), second(&b)), (plain(["1200", "2800"]), plain(["6", "7"])));
    b
}

fn second(b: &Book) -> [(String, bool); 2] {
    ["J7", "J8"].map(|c| (b.shows(c), b.marked(c)))
}

const WHY: &str = "Calc!D1 reads a Table";

#[test]
fn issue_443_a_data_table_whose_formula_changes_keeps_its_numbers_and_is_marked() {
    let mut b = standing();
    b.set("K1", "=J2+1");
    b.set("D1", ABOVE);
    let kept = marked(["1200", "2800"]);
    assert_eq!((b.results(), b.marked("K1"), second(&b)), (kept.clone(), true, plain(["6", "7"])), "the formula changed");
    assert!(b.told().contains(WHY), "{}", b.told());
    b.t.reopen();
    assert_eq!((b.results(), second(&b)), (kept.clone(), plain(["6", "7"])), "opened again");
    assert!(b.told().contains(WHY), "{}", b.told());
    // Changes beside it and of the input bring no wrong number, and the other table follows.
    b.set("B1", "7");
    b.set("A1", "50");
    assert_eq!((b.results(), second(&b)), (kept, plain(["8", "9"])), "other cells changed");
}

/// *Recalculate* cannot help this table. It says so, and works the others of the sheet out.
#[test]
fn issue_443_recalculate_leaves_it_marked_and_works_the_others_out() {
    let mut b = standing();
    b.set("D1", ABOVE);
    // As a version leaves the file that found both too slow to follow.
    b.t.wb.conn.execute_batch("UPDATE _rf_meta SET value = replace(value, '\"stale\":false', '\"stale\":true') WHERE starts_with(key, 'sheet_data_tables:')").unwrap();
    b.set("B1", "10");
    assert_eq!(second(&b), marked(["6", "7"]), "it did not follow");
    let slow = b.t.wb.reader().unwrap().data_tables(b.calc).unwrap();
    assert_eq!(reason(&slow[1]), "", "too slow is no reason: Recalculate helps");
    let all = b.t.wb.recalculate_data_tables(b.calc).unwrap();
    assert_eq!((b.results(), second(&b)), (marked(["1200", "2800"]), plain(["11", "12"])));
    assert!(reason(&all[0]).contains(WHY), "{all:?}");
    assert_eq!(reason(&all[1]), "", "{all:?}");
}

/// The mark is not for ever: with a formula that can be worked out the table follows again.
#[test]
fn issue_443_the_table_follows_again_when_the_formula_is_changed_back() {
    let mut b = standing();
    let (right, kept) = (plain(["1200", "2800"]), marked(["1200", "2800"]));
    b.set("D1", ABOVE);
    assert_eq!(b.results(), kept);
    b.flip(false);
    assert_eq!(b.results(), right, "the change undone");
    b.flip(true);
    assert_eq!(b.results(), kept, "and done again");
    b.set("D1", "=$A$1*3+SUM(big[amount])");
    let new = plain(["1300", "3700"]);
    assert_eq!(b.results(), new, "another formula");
    assert_eq!(b.told(), "");
    b.flip(false);
    assert_eq!(b.results(), kept, "the second change undone");
    b.t.reopen();
    b.flip(true);
    assert_eq!(b.results(), new, "and done again after the workbook was opened");
    b.set("A1", "1");
    assert_eq!(b.results(), new, "it follows as before");
}

/// The same when it was *Recalculate* that left the mark.
#[test]
fn issue_443_it_follows_again_after_recalculate_left_it_marked() {
    let mut b = standing();
    b.set("D1", ABOVE);
    b.t.wb.recalculate_data_tables(b.calc).unwrap();
    assert_eq!(b.results(), marked(["1200", "2800"]));
    b.set("D1", "=$A$1*3+SUM(big[amount])");
    assert_eq!(b.results(), plain(["1300", "3700"]));
}

/// No cell between changes: the column of the Table begins to read the input.
#[test]
fn issue_443_a_column_that_begins_to_read_the_input_marks_the_data_table() {
    let mut b = book();
    with_values(&mut b);
    b.column("big", "kept", "=[@amount]");
    b.set("D1", "=SUM(big[kept])");
    b.set("J1", "=D1+A1");
    b.make().unwrap();
    assert_eq!(b.results(), plain(["1100", "1900"]));
    b.t.wb.update_formula("big", "kept", "=IF([@k]>Calc!$A$1,[@amount],0)").unwrap();
    assert_eq!(b.results(), marked(["1100", "1900"]));
    b.t.wb.update_formula("big", "kept", "=[@amount]*2").unwrap();
    assert_eq!(b.results(), plain(["2100", "2900"]));
}

/// Without the data table its results are plain numbers, and a mark on them could never go.
#[test]
fn issue_443_removing_the_data_table_takes_the_mark_away() {
    let mut b = standing();
    b.set("D1", ABOVE);
    assert_eq!(b.results(), marked(["1200", "2800"]));
    b.t.wb.delete_data_table(b.calc, AREA, false).unwrap();
    assert_eq!(b.results(), plain(["1200", "2800"]));
}

/// 0.7.0 made such tables without a word: their results are the present ones, and nothing in the file says
/// that they are wrong. See `tests/fixtures/whatif070/README.md`.
#[test]
fn issue_443_data_tables_of_070_are_marked_when_the_workbook_is_opened() {
    let mut b = book();
    b.t.wb.conn.execute_batch(include_str!("../../tests/fixtures/whatif070/datatables.sql")).unwrap();
    b.t.reopen();
    let all = |b: &Book| [["J2", "J3"], ["O2", "O3"], ["D8", "D9"], ["J8", "J9"]].map(|two| two.map(|c| (b.shows(c), b.marked(c))));
    let why = |b: &Book| -> Vec<String> { b.t.wb.reader().unwrap().data_tables(b.calc).unwrap().iter().map(reason).collect() };
    let right = [plain(["1200", "2800"]), marked(["2000", "2000"]), plain(["1", "2"]), marked(["2", "2"])];
    // Totals over Tables in a file of 0.7.0 wait until they were looked at, and with them what reads them.
    // That mark goes; the one on a data table that cannot be worked out stays.
    let opened = all(&b);
    assert_eq!([&opened[1], &opened[3]], [&right[1], &right[3]], "opened, before any change");
    let mut rounds = 0;
    while let Some(results) = b.t.wb.reader().unwrap().waiting_results().unwrap() {
        b.t.wb.store_results(results).unwrap();
        rounds += 1;
        assert!(rounds < 10, "something still waits");
    }
    assert_eq!(all(&b), right, "the totals were looked at");
    let told = why(&b);
    assert!(told[0].is_empty() && told[1].contains("Calc!L1 reads a Table") && told[2].is_empty() && told[3].contains("Calc!D8 is a result of a data table"), "{told:?}");
    b.set("B1", "6");
    assert_eq!(all(&b), right, "another cell changed");
    b.t.wb.recalculate_data_tables(b.calc).unwrap();
    assert_eq!(all(&b), right, "recalculated");
    b.t.reopen();
    assert_eq!(all(&b), right, "opened again");
    b.set("L1", "=$A$1");
    b.set("J7", "=$A$1+1");
    assert_eq!(all(&b), [plain(["1200", "2800"]), plain(["200", "1800"]), plain(["1", "2"]), plain(["101", "901"])], "with formulas that can be worked out");
    assert!(why(&b).iter().all(String::is_empty), "{:?}", why(&b));
}

// ---- Scenario report ----

/// The last scenario holds the value that `A1` has, so its numbers are those of now.
#[test]
fn issue_443_a_scenario_report_writes_a_note_where_it_has_no_number() {
    let mut b = book();
    for (cell, formula) in [("D1", ABOVE), ("E1", "=D1*2+B1"), ("G1", "=$A$1*2+1"), ("H1", "=$A$1*2+SUM(big[amount])+B1")] {
        b.set(cell, formula);
    }
    let scenario = |name: &str, row: u32, column: u32, value: &str| Scenario { name: name.into(), note: String::new(), cells: vec![ScenarioCell { row, column, value: value.into() }] };
    for s in [scenario("s100", 0, 0, "100"), scenario("s900", 0, 0, "900"), scenario("b6", 0, 1, "6"), scenario("s0", 0, 0, "0")] {
        b.t.wb.set_scenario(b.calc, None, s).unwrap();
    }
    let results = ["D1", "E1", "G1", "H1"].map(|c| CellSpot { row: 0, column: at(c).1 });
    let report = b.t.wb.report_scenarios(b.calc, &results).unwrap();
    let s = b.t.wb.sheets();
    let rows: Vec<Vec<String>> = (3..11).map(|r| (0..6).map(|c| s.shown_text(report.index, r, c).unwrap()).collect()).collect();
    let note = "not worked out: Calc!D1 reads a Table";
    assert_eq!(
        rows,
        [
            ["Changing cells", "", "", "", "", ""],
            ["A1", "0", "100", "900", "0", "0"],
            ["B1", "5", "5", "5", "6", "5"],
            ["Results", "", "", "", "", ""],
            ["D1", "1000", note, note, "1000", "1000"],
            ["E1", "2005", note, note, "2006", "2005"],
            ["G1", "1", "201", "1801", "1", "1"],
            ["H1", "1005", "1205", "2805", "1006", "1005"],
        ]
    );
}

// ---- Goal seek and solver ----

#[test]
fn issue_443_goal_seek_through_a_table_is_refused() {
    every_way(WAYS, |b, way| {
        let e = b.seek("J1", 500.0).expect_err("it gave an answer").to_string();
        assert_eq!(e, refusal(way.first, "Goal seek"));
    });
}

#[test]
fn issue_443_the_solver_through_a_table_is_refused() {
    every_way(WAYS, |b, way| {
        let e = b.solve("J1", 500.0, vec![]).expect_err("it gave an answer").to_string();
        assert_eq!(e, refusal(way.first, "The solver"));
    });
}

/// The target is fine; a cell on one side of a limit is not.
#[test]
fn issue_443_a_limit_through_a_table_is_refused() {
    let cell = |c: &str| CellArea { row: at(c).0, column: at(c).1, rows: 1, columns: 1 };
    let mut b = book();
    for (c, formula) in [("J1", "=A1*2"), ("D1", ABOVE), ("E1", "=D1*2"), ("F1", "=SUM(big[amount])")] {
        b.set(c, formula);
    }
    for (what, limit) in [
        ("directly", SolveLimit { cells: cell("D1"), kind: LimitKind::Ge, value: Some(10.0), area: None }),
        ("through another cell", SolveLimit { cells: cell("E1"), kind: LimitKind::Ge, value: Some(10.0), area: None }),
        ("on the right side", SolveLimit { cells: cell("J1"), kind: LimitKind::Le, value: None, area: Some(cell("E1")) }),
    ] {
        match b.solve("J1", 500.0, vec![limit]) {
            Ok(s) => panic!("{what}: it gave an answer: {s:?}"),
            Err(e) => assert_eq!(e.to_string(), refusal("Calc!D1", "The solver"), "{what}"),
        }
    }
    let fixed = SolveLimit { cells: cell("J1"), kind: LimitKind::Le, value: None, area: Some(cell("F1")) };
    assert_eq!(b.solve("J1", 500.0, vec![fixed]).unwrap().cells[0].value, 250.0, "a total that stays as it is may be a limit");
}

#[test]
fn goal_seek_and_solver_go_on_beside_table_formulas() {
    for cells in [&[("J1", "=$A$1*2+SUM(big[amount])")][..], &[("D1", "=SUM(big[amount])"), ("J1", "=D1+A1*2")], &[("D1", ABOVE), ("J1", "=A1*2+1000")]] {
        let mut b = book();
        for (cell, formula) in cells {
            b.set(cell, formula);
        }
        let g = b.seek("J1", 1500.0).unwrap();
        assert_eq!((g.found, g.value, g.result), (true, 250.0, 1500.0), "{cells:?}");
        let s = b.solve("J1", 1500.0, vec![]).unwrap();
        assert_eq!((s.cells[0].value, s.result), (250.0, Some(1500.0)), "{cells:?}");
    }
}

// ---- Advanced filter and consolidate ----

/// `Sales` 5, 50 and 70 in `A11:A13`, and a criteria formula in `F2` without a column name over it.
fn filtered(criterion: &str, more: &[(&str, &str)]) -> anyhow::Result<u32> {
    let mut b = book();
    b.name("amounts", "=big!$B$2:$B$1001");
    for (cell, value) in [("A10", "Sales"), ("A11", "5"), ("A12", "50"), ("A13", "70"), ("F1", "Large")].iter().chain(more) {
        b.set(cell, value);
    }
    b.set("F2", criterion);
    let criteria = SheetRange { sheet: b.calc, area: CellArea { row: 0, column: 5, rows: 2, columns: 1 }, gone: None };
    let filter = AdvancedFilter { area: CellArea { row: 9, column: 0, rows: 4, columns: 1 }, criteria: Some(criteria), unique: false, to: None, replace: false };
    b.t.wb.advanced_filter(b.calc, &filter).map(|d| d.passed)
}

/// Each asks for the values above 10 with a number that comes from the Table, so 2 of 3 rows are right.
/// The copy knows no Table: by name the formula is an error there, by address it reads empty cells.
#[test]
fn issue_443_a_criteria_formula_that_reads_a_table_is_refused() {
    let words = "the criteria formula in F2 reads a Table, which the advanced filter cannot work out. Put the formula in a column of the range and name that column in the criteria.";
    let mut wrong = Vec::new();
    for criterion in ["=A11>SUM(big[amount])/100", "=A11>SUM(big!B2:B1001)/100", "=A11>big!A11", "=A11>SUM(amounts)/100"] {
        match filtered(criterion, &[]) {
            Ok(passed) => wrong.push(format!("{criterion}: not refused, {passed} of 3 rows pass; right is 2")),
            Err(e) if e.to_string() != words => wrong.push(format!("{criterion}: {e:#}")),
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_criteria_formula_may_read_a_cell_that_reads_a_table() {
    let done = filtered("=A11>$D$1", &[("D1", "=SUM(big[amount])/100")]);
    assert_eq!(done.unwrap(), 2);
}

/// A condition under a column name is taken as its cell shows it, also when a Table is behind it.
#[test]
fn a_condition_made_from_a_table_is_taken_as_it_shows() {
    let done = filtered("=\">\"&SUM(big[amount])/100", &[("F1", "Sales")]);
    assert_eq!(done.unwrap(), 2);
}

#[test]
fn consolidate_adds_up_what_cells_over_tables_show() {
    let mut b = book();
    b.set("A1", "100");
    b.set("D1", ABOVE);
    b.set("D2", "=D1*2");
    let one = |row: u32| SheetRange { sheet: b.calc, area: CellArea { row, column: 3, rows: 1, columns: 1 }, gone: None };
    let plan = ConsolidatePlan { sources: vec![one(0), one(1)], combine: Combine::Sum, top: false, left: false, linked: false, to: b.place("F9"), replace: false };
    b.t.wb.consolidate(&plan).unwrap();
    assert_eq!(b.shows("F9"), "2700");
}

// ---- What the messages tell ----

/// The formula on the locked sheet is hidden, so its cell is not named, and never is the Table.
#[test]
fn issue_443_a_hidden_formula_is_not_named() {
    let mut b = book();
    let other = other(&mut b);
    b.set_on(other, "C1", "1");
    let locks: SheetLocks = serde_json::from_value(serde_json::json!({ "sheet": true, "hidden": [{ "row": 0, "column": 1, "rows": 1, "columns": 1 }] })).unwrap();
    b.t.wb.set_sheet_locks(other, locks).unwrap();
    with_values(&mut b);
    b.t.wb.set_scenario(b.calc, None, Scenario { name: "s".into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 0, value: "100".into() }] }).unwrap();
    let said = [
        ("A data table", refuses(&mut b, data_table())),
        ("Goal seek", b.seek("J1", 500.0).expect_err("it gave an answer").to_string()),
        ("The solver", b.solve("J1", 500.0, vec![]).expect_err("it gave an answer").to_string()),
    ];
    for (who, said) in said {
        assert!(said.to_lowercase().starts_with("a formula between a1 and the result reads a table."), "{who}: {said}");
        assert!(said.ends_with(&format!("{who} cannot work that out for other values yet.")), "{who}: {said}");
        assert!(!said.contains("Other") && !said.contains("big"), "{who}: {said}");
    }
    let report = b.t.wb.report_scenarios(b.calc, &[J1]).unwrap();
    let note = b.t.wb.sheets().shown_text(report.index, 6, 2).unwrap();
    assert_eq!(note, "not worked out: a formula on the way reads a Table");
}

/// A changing cell on another sheet than the result is named with its sheet.
#[test]
fn issue_443_a_changing_cell_on_another_sheet_is_named_with_it() {
    let mut b = book();
    let input = b.sheet("Input");
    b.set_on(input, "A1", "0");
    b.set("D1", "=SUMIFS(big[amount],big[k],\">\"&Input!$A$1)");
    b.set("J1", "=D1*2");
    let by = CellPlace { sheet: input, row: 0, column: 0 };
    let e = b.t.wb.reader().unwrap().goal_seek(b.place("J1"), 500.0, by).expect_err("it gave an answer").to_string();
    assert_eq!(e, "Calc!D1 reads a Table, and its result depends on Input!A1. Goal seek cannot work that out for other values yet.");
}

// ---- Results of a data table, which are values in the copy too ----

/// In `C1:D3`, for 1 and 2 in `B1`: what `D1` gives. The results are in `D2:D3`.
fn first_table(b: &mut Book, values: [&str; 2], formula: &str) {
    for (cell, value) in [("C2", values[0]), ("C3", values[1]), ("D1", formula)] {
        b.set(cell, value);
    }
    let table = DataTable::new(CellArea { row: 0, column: 2, rows: 3, columns: 2 }, None, Some(CellSpot { row: 0, column: 1 }));
    b.t.wb.set_data_table(b.calc, table).unwrap();
}

/// How `A1` feeds the first data table, and how `J1` reads its result in `D2`.
const OVER_RESULTS: &[Way] = &[
    Way {
        what: "its formula reads the cell",
        lay: |b| {
            first_table(b, ["1", "2"], "=A1+B1");
            b.set("J1", "=D2*2");
        },
        first: "Calc!D2",
    },
    Way {
        what: "its formula reads the cell through another",
        lay: |b| {
            b.set("E1", "=A1*3");
            first_table(b, ["1", "2"], "=E1+B1");
            b.set("J1", "=D2*2");
        },
        first: "Calc!D2",
    },
    Way {
        what: "one of its values reads the cell",
        lay: |b| {
            first_table(b, ["=A1+1", "2"], "=B1*2");
            b.set("J1", "=D2*2");
        },
        first: "Calc!D2",
    },
    Way {
        what: "the result is read through another cell",
        lay: |b| {
            first_table(b, ["1", "2"], "=A1+B1");
            b.set("G1", "=D2+1");
            b.set("J1", "=G1*2");
        },
        first: "Calc!D2",
    },
];

#[test]
fn issue_443_results_of_a_data_table_are_refused_like_a_table_formula() {
    every_way(OVER_RESULTS, |b, way| {
        with_values(b);
        assert_eq!(refuses(b, data_table()), refusal_of_a_result(way.first, "A data table"));
        assert_eq!(b.seek("J1", 500.0).expect_err("goal seek gave an answer").to_string(), refusal_of_a_result(way.first, "Goal seek"));
        assert_eq!(b.solve("J1", 500.0, vec![]).expect_err("the solver gave an answer").to_string(), refusal_of_a_result(way.first, "The solver"));
        b.set("F1", "=A1*2");
        let limit = SolveLimit { cells: CellArea { row: 1, column: 3, rows: 1, columns: 1 }, kind: LimitKind::Ge, value: Some(0.0), area: None };
        assert_eq!(b.solve("F1", 500.0, vec![limit]).expect_err("the limit was taken").to_string(), refusal_of_a_result("Calc!D2", "The solver"));
    });
}

#[test]
fn issue_443_a_scenario_report_writes_a_note_for_results_of_a_data_table() {
    every_way(OVER_RESULTS, |b, way| {
        let now = b.shows("J1");
        for (name, column, value) in [("s100", 0, "100"), ("s7", 6, "7")] {
            let cells = vec![ScenarioCell { row: 9, column, value: value.into() }, ScenarioCell { row: 0, column: 0, value: if name == "s100" { "100" } else { "0" }.into() }];
            b.t.wb.set_scenario(b.calc, None, Scenario { name: name.into(), note: String::new(), cells }).unwrap();
        }
        let report = b.t.wb.report_scenarios(b.calc, &[J1]).unwrap();
        let s = b.t.wb.sheets();
        // Three changing cells, then the heading of the results.
        let row = [0, 1, 2, 3].map(|c| s.shown_text(report.index, 8, c).unwrap());
        assert_eq!(row, ["J1".to_string(), now.clone(), format!("not worked out: {} is a result of a data table", way.first), now]);
    });
}

#[test]
fn issue_443_a_data_table_that_begins_to_read_results_of_another_is_marked() {
    let mut b = book();
    with_values(&mut b);
    first_table(&mut b, ["1", "2"], "=A1+B1");
    b.set("J1", "=A1*2");
    b.make().unwrap();
    assert_eq!(b.results(), plain(["200", "1800"]));
    b.set("J1", "=D2*2");
    let kept = marked(["200", "1800"]);
    assert_eq!(b.results(), kept);
    assert!(b.told().contains("Calc!D2 is a result of a data table"), "{}", b.told());
    b.t.reopen();
    b.t.wb.recalculate_data_tables(b.calc).unwrap();
    assert_eq!((b.results(), b.marked("D2"), b.shows("D2")), (kept, false, "1".into()), "opened again and recalculated");
    b.set("J1", "=A1*3");
    assert_eq!((b.results(), b.told()), (plain(["300", "2700"]), String::new()));
}

/// The tried cell does not feed the first data table: the second may read its results, and follows when
/// an ordinary change gives new ones.
#[test]
fn a_chain_of_data_tables_follows_and_may_be_tried() {
    let mut b = book();
    b.set("G1", "0");
    b.set("I2", "10");
    b.set("I3", "20");
    first_table(&mut b, ["1", "2"], "=A1+B1");
    b.set("J1", "=D2+D3+G1");
    b.t.wb.set_data_table(b.calc, DataTable::new(AREA, None, Some(CellSpot { row: 0, column: 6 }))).unwrap();
    assert_eq!(b.results(), plain(["13", "23"]));
    b.set("A1", "5");
    assert_eq!(([b.shows("D2"), b.shows("D3")], b.results()), (["6".into(), "7".into()], plain(["23", "33"])));
    b.t.reopen();
    assert_eq!((b.results(), b.told()), (plain(["23", "33"]), String::new()));
    let g = b.t.wb.reader().unwrap().goal_seek(b.place("J1"), 20.0, b.place("G1")).unwrap();
    assert_eq!((g.found, g.value), (true, 7.0));
}

/// What stands in the input cell of a data table does not change its results: every value is tried there
/// anyway. So another tool may try values in that cell and read the results.
#[test]
fn the_input_cell_of_a_data_table_may_be_tried_by_another() {
    let mut b = book();
    b.set("I2", "10");
    b.set("I3", "20");
    first_table(&mut b, ["1", "2"], "=A1+B1");
    b.set("J1", "=D2+D3+$B$1");
    let b1 = CellSpot { row: 0, column: 1 };
    b.t.wb.set_data_table(b.calc, DataTable::new(AREA, None, Some(b1))).unwrap();
    assert_eq!(b.results(), plain(["13", "23"]));
    let g = b.t.wb.reader().unwrap().goal_seek(b.place("J1"), 20.0, b.place("B1")).unwrap();
    assert_eq!((g.found, g.value), (true, 17.0));
}

/// Above the formula limit a report says that it cannot tell, for each scenario that changes the cell.
#[test]
fn issue_443_a_scenario_report_says_when_there_are_too_many_formulas() {
    let mut b = book();
    b.set("D1", ABOVE);
    b.set("J1", "=D1*2");
    let scenario = |name: &str, column: u32, value: &str| Scenario { name: name.into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column, value: value.into() }] };
    b.t.wb.set_scenario(b.calc, None, scenario("s100", 0, "100")).unwrap();
    b.t.wb.set_scenario(b.calc, None, scenario("b6", 1, "6")).unwrap();
    MOST_FORMULAS.set(1);
    let report = b.t.wb.report_scenarios(b.calc, &[J1]).unwrap();
    let s = b.t.wb.sheets();
    // Two changing cells, then the heading of the results.
    assert_eq!([0, 1, 2, 3].map(|c| s.shown_text(report.index, 7, c).unwrap()), ["J1", "2000", "not worked out: too many formulas to follow", "2000"]);
}

// ------------------------------------------------------------------ review of #443
// Paste at the end of crates/alephgrid-core/src/tests/whatiftables.rs (it uses `Book` and the helpers there).
// Written by reading, never compiled. Expected at 40e4a09: all red, except `review_more_formulas_…`, which is a
// net (its last two formulas are the AVERAGE case and should be red), and the ignored timings.

/// `J1` for 100 and 900 in `A1`, found by typing them into the cell itself.
fn truth(b: &mut Book) -> [String; 2] {
    let out = ["100", "900"].map(|v| {
        b.set("A1", v);
        b.shows("J1")
    });
    b.set("A1", "0");
    out
}

/// R1. A pivot over cells: its results are values in the copy, and they follow `A1` in the workbook.
#[test]
fn review_results_of_a_pivot_are_refused_by_every_tool() {
    use crate::analysis::Aggregate;
    use crate::{PivotField, PivotShow, PivotSort, PivotSource, PivotSpec, PivotValue};
    let mut b = book();
    b.set("A1", "5");
    with_values(&mut b);
    for (cell, v) in [("C10", "region"), ("D10", "amount"), ("C11", "East"), ("D11", "=$A$1*2"), ("C12", "West"), ("D12", "10")] {
        b.set(cell, v);
    }
    let sheet_id = b.t.wb.sheets().sheet_id(b.calc).unwrap();
    let spec = PivotSpec {
        source: PivotSource::Cells { sheet_id, area: CellArea { row: 9, column: 2, rows: 3, columns: 2 } },
        rows: vec![PivotField { column: "region".into(), items: None, sort: PivotSort::default() }],
        columns: vec![],
        values: vec![PivotValue { aggregate: Aggregate::Sum, column: Some("amount".into()), name: None, format: None, show: PivotShow::Plain }],
        filters: vec![],
        subtotals: true,
        total_row: true,
        total_column: true,
        slicers: true,
    };
    let p = b.t.wb.create_pivot(Some(b.calc), (14, 2), spec).unwrap();
    // The last cell is the grand total: 2 * A1 + 10.
    let total = format!("{}{}", (b'A' + (p.area.column + p.area.columns - 1) as u8) as char, p.area.row + p.area.rows);
    assert_eq!(b.shows(&total), "20");
    b.set("J1", &format!("={total}"));
    assert_eq!(truth(&mut b), ["210", "1,810"], "the workbook itself follows");
    b.set("A1", "5");
    let sought = b.seek("J1", 210.0);
    let solved = b.solve("J1", 210.0, vec![]);
    let made = b.make();
    assert!(sought.is_err(), "goal seek: {:?}", sought.map(|s| s.value));
    assert!(solved.is_err(), "the solver gave an answer");
    assert!(made.is_err(), "a data table: {:?}, right is 210 and 1810", b.results());
}

/// R2. AVERAGE over addresses and a cell is held as `(SUM(n,A1)/(m+COUNT(A1)))`: `A1` twice. That hides the `A1`
/// that went into the fixed SUMIFS. Right: 1400.0999 and 600.899; the copy gives 1500.0999 and 1500.899.
#[test]
fn review_a_cell_that_is_held_twice_does_not_hide_one_that_is_fixed() {
    for formula in [
        "=AVERAGE(big!A2:A1001,$A$1)+SUMIFS(big!B2:B1001,big!A2:A1001,\">\"&$A$1)",
        "=AVERAGE(big!A2:A1001,$A$1,SUMIFS(big!B2:B1001,big!A2:A1001,\">\"&$A$1))",
    ] {
        let mut b = book();
        with_values(&mut b);
        b.set("J1", formula);
        let right = truth(&mut b);
        if b.make().is_ok() {
            assert_eq!(b.results(), plain([&right[0], &right[1]]), "{formula}");
        }
    }
}

/// R3. The values of a data table are formulas with its own input cell (`=A1+100`). Its results move with `A1`.
#[test]
fn review_a_data_table_whose_values_read_its_input() {
    let mut b = book();
    b.set("I2", "=$A$1+100");
    b.set("I3", "=$A$1+900");
    b.set("J1", "=$A$1*2");
    b.make().unwrap();
    assert_eq!(b.results(), plain(["200", "1800"]));
    b.set("M1", "=J2");
    b.set("A1", "50");
    assert_eq!(b.shows("M1"), "300", "the workbook itself follows");
    b.set("A1", "0");
    // Right is 200 in A1.
    let sought = b.seek("M1", 600.0);
    assert!(sought.is_err() || sought.as_ref().is_ok_and(|s| s.value == 200.0), "{:?}", sought.map(|s| s.value));
    let scenario = Scenario { name: "fifty".into(), note: String::new(), cells: vec![ScenarioCell { row: 0, column: 0, value: "50".into() }] };
    b.t.wb.set_scenario(b.calc, None, scenario).unwrap();
    let report = b.t.wb.report_scenarios(b.calc, &[CellSpot { row: 0, column: 12 }]).unwrap();
    let s = b.t.wb.sheets();
    let shown: Vec<String> = (0..12).flat_map(|r| (0..5).map(move |c| (r, c))).map(|(r, c)| s.shown_text(report.index, r, c).unwrap()).collect();
    assert!(shown.iter().any(|t| t == "300" || t.starts_with("not worked out")), "{shown:?}");
}

/// R4. A schedule over 24 periods: the opening amount (row 5) is the closing one (row 9) of the period before. No
/// formula over the Table reads `A1`. 0.7.0 gives the right numbers; now it is refused with "too many formulas".
#[test]
fn review_a_schedule_over_many_periods_goes_on_working() {
    let mut b = book();
    with_values(&mut b);
    for c in b'C'..=b'Z' {
        let (c, before) = (c as char, (c - 1) as char);
        b.set(&format!("{c}4"), "7");
        b.set(&format!("{c}5"), &if c == 'C' { "=$A$1".to_string() } else { format!("={before}9") });
        b.set(&format!("{c}6"), &format!("=COUNTIFS(big[k],{c}$4)"));
        b.set(&format!("{c}9"), &format!("={c}5+{c}6"));
    }
    b.set("J1", "=Z9");
    b.make().unwrap();
    assert_eq!(b.results(), plain(["124", "924"]));
    assert_eq!(b.seek("J1", 124.0).unwrap().value, 100.0);
}

/// R5. Right in 0.7.0: another column of the Table reads `A1`, and the formula does not take it.
#[test]
fn review_a_column_that_is_not_read_is_no_obstacle() {
    let mut wrong = Vec::new();
    for (formula, right) in [
        ("=VLOOKUP(5,big,2,FALSE)+$A$1", ["101", "901"]),
        ("=INDEX(big,3,2)+$A$1", ["101", "901"]),
        ("=SUM(big!B2:B1001)+$A$1", ["1100", "1900"]),
        ("=XLOOKUP(5,big[k],big[amount])+$A$1", ["101", "901"]),
    ] {
        let mut b = book();
        with_values(&mut b);
        b.column("big", "priced", "=[@amount]*Calc!$A$1");
        b.set("J1", formula);
        match b.make() {
            Err(e) => wrong.push(format!("{formula}: {e:#}")),
            Ok(()) if b.results() != plain(right) => wrong.push(format!("{formula}: {:?}", b.results())),
            Ok(()) => {}
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// R6. A formula over a Table that reads a marked result is built on a wrong number, and so is what reads it.
#[test]
fn review_a_table_formula_over_a_marked_result_is_marked() {
    let mut b = book();
    with_values(&mut b);
    b.set("D1", "=$A$1*2+SUM(big[amount])");
    b.set("J1", "=D1");
    b.make().unwrap();
    b.set("F1", "=J2*2");
    b.set("K5", "=COUNTIFS(big[k],\">\"&$J$2)");
    b.set("K6", "=K5+1");
    b.set("D1", ABOVE);
    assert!(b.marked("J2") && b.marked("F1"));
    assert!(b.marked("K5"), "the formula over the Table");
    assert!(b.marked("K6"), "what reads it");
}

/// R7. Above the formula limit, INDIRECT between the tried cell and the Table formula.
#[test]
fn review_a_computed_reference_above_the_formula_limit() {
    let mut b = book();
    b.set("E1", "=INDIRECT(\"A1\")");
    b.set("D1", "=SUMIFS(big[amount],big[k],\">\"&$E$1)");
    b.set("J1", "=D1+$A$1*0");
    MOST_FORMULAS.set(1);
    let sought = b.seek("J1", 500.0);
    assert!(sought.is_err(), "{:?}", sought.map(|s| s.value));
}

/// R8. The mark goes as soon as the results that were in the way are plain values.
#[test]
fn review_the_mark_goes_when_the_other_data_table_is_removed() {
    let mut b = book();
    with_values(&mut b);
    b.set("C8", "1");
    b.set("C9", "2");
    b.set("D7", "=$B$1*1");
    let area = CellArea { row: 6, column: 2, rows: 3, columns: 2 };
    b.t.wb.set_data_table(b.calc, DataTable::new(area, None, Some(CellSpot { row: 0, column: 1 }))).unwrap();
    b.set("J1", "=D8*2");
    b.make().unwrap();
    b.set("D7", "=$A$1+$B$1");
    assert_eq!(b.results(), marked(["2", "2"]));
    b.t.wb.delete_data_table(b.calc, area, false).unwrap();
    assert_eq!(b.results(), plain(["2", "2"]), "D8 is a plain 1 now");
}

/// A net: refused, or what the workbook gives with the value in the cell.
#[test]
fn review_more_formulas_are_right_or_refused() {
    let mut wrong = Vec::new();
    for formula in [
        "=LET(a,$A$1,a*2+SUMIFS(big[amount],big[k],\">\"&a))",
        "=LET(a,$A$1,a*2+SUMIFS(big!B2:B1001,big!A2:A1001,\">\"&a))",
        "=SUM(MAP(big[k],LAMBDA(x,IF(x>$A$1,1,0))))",
        "=CHOOSE(1+($A$1>500),SUM(big[amount]),COUNT(big[k]),$A$1)",
        "=XLOOKUP($A$1+2000,big[k],big[amount],$A$1)",
        "=XLOOKUP($A$1,big!A2:A1001,big!B2:B1001,$A$1)+$A$1",
        "=VLOOKUP($A$1+1,big!A2:B1001,2)+$A$1",
        "=INDEX(big!A2:A1001,$A$1+1)+$A$1",
        "=MATCH($A$1+1,big!A2:A1001,0)+$A$1",
        "=COUNTBLANK(big!B2:B1001)+COUNTA(big!B2:B1001,$A$1)+$A$1",
        "=SUBTOTAL(9,big!B2:B1001)+$A$1",
        "=ROWS(FILTER(big[k],big[k]>$A$1))",
        "=IFERROR(big!A5/$A$1,0)+COUNTIF(big!A2:A1001,\">\"&$A$1)",
        "=AVERAGE(big[k],$A$1)+SUMIFS(big[amount],big[k],\">\"&$A$1)",
        "=AVERAGE(big!A2:A1001,$A$1)+COUNTIF(big!A2:A1001,\">\"&$A$1)",
    ] {
        let mut b = book();
        with_values(&mut b);
        let (row, column) = at("J1");
        if let Err(e) = b.t.wb.set_sheet_cells(b.calc, &[sheet_input(row, column, formula)]) {
            eprintln!("{formula}: not taken: {e:#}");
            continue;
        }
        let right = truth(&mut b);
        match b.make() {
            Err(e) => eprintln!("{formula}: refused: {e:#}"),
            Ok(()) if b.results() != plain([&right[0], &right[1]]) => wrong.push(format!("{formula}: {:?}, right is {right:?}", b.results())),
            Ok(()) => eprintln!("{formula}: right"),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// T1. One edit beside 200,000 formulas and 20 data tables, each with an input cell of its own and a Table formula
/// behind it. The three of `time_of_an_edit_with_many_formulas` all try `A1`, so they share one answer. Run by hand, here and on main.
#[test]
#[ignore]
fn review_time_with_many_different_input_cells() {
    let mut b = book();
    let many: Vec<_> = (0..200_000u32).map(|i| sheet_input(200 + i % 20_000, 20 + i / 20_000, &format!("=$B$1+{i}"))).collect();
    b.t.wb.set_sheet_cells(b.calc, &many).unwrap();
    b.set("B2", "=OFFSET($B$1,0,0)");
    for count in [1u32, 5, 10, 20] {
        for k in b.t.wb.data_tables(b.calc).unwrap().len() as u32..count {
            let row = 30 + 4 * k;
            b.t.wb.set_sheet_cells(b.calc, &[sheet_input(row, 0, "1"), sheet_input(row + 2, 0, "3"), sheet_input(row + 1, 1, &format!("=$A${}*2+COUNTIFS(big[k],$B$1)", row + 1))]).unwrap();
            b.t.wb.set_data_table(b.calc, DataTable::new(CellArea { row: row + 1, column: 0, rows: 2, columns: 2 }, None, Some(CellSpot { row, column: 0 }))).unwrap_or_else(|e| panic!("{k}: {e:#}"));
        }
        let times: Vec<u128> = (0..5).map(|i| {
            let now = std::time::Instant::now();
            b.set("A9", &i.to_string());
            now.elapsed().as_millis()
        }).collect();
        eprintln!("TIME {count} data tables: {times:?} ms");
    }
}

/// T2. Running totals: 10,000 ranges that overlap are each looked through formula by formula, now twice.
#[test]
#[ignore]
fn review_time_with_running_totals() {
    let mut b = book();
    with_values(&mut b);
    let rows: Vec<_> = (0..10_000u32).flat_map(|i| [sheet_input(20 + i, 1, &format!("=$A$1+{i}")), sheet_input(20 + i, 2, &format!("=SUM(B$21:B{})", 21 + i))]).collect();
    b.t.wb.set_sheet_cells(b.calc, &rows).unwrap();
    b.set("D1", "=SUMIFS(big[amount],big[k],\">\"&$B$1)");
    b.set("J1", "=SUM(C21:C10020)");
    b.make().unwrap();
    let times: Vec<u128> = (0..5).map(|i| {
        let now = std::time::Instant::now();
        b.set("E9", &i.to_string());
        now.elapsed().as_millis()
    }).collect();
    eprintln!("TIME running totals: {times:?} ms");
}

mod review2;
mod round3;
mod review3;
mod review4;
mod review5;
