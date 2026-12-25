//! Formula scoreboard: every case in `data/function_cases.jsonl` against the sheet engine.
//!
//! The expected values come from the public function reference or an independent calculation,
//! never from the engine. This test reports, it does not judge: a wrong result is written to
//! `target/scoreboard.json` and does not fail the test. `tools/scoreboard/render.py` turns
//! that file into docs/FORMULA_SCOREBOARD.md.
//!
//! `cargo test -p alephgrid-core scoreboard -- --nocapture`
use ironcalc::base::{cell::CellValue, language::get_default_language, types::{Cell, CellType}, ExtraFunction, Model};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

const CASES: &str = include_str!("../../data/function_cases.jsonl");
/// The engine's English names. The engine cannot list them for us (its `functions` module is
/// private), so `engine_functions` proves this list equal to the engine's own enum. The
/// functions we added to the engine list themselves (`ExtraFunction::ALL`).
const NAMES: &str = include_str!("../../data/function_names.txt");
const ENGINE_FUNCTIONS: &str = include_str!("../../../../vendor/ironcalc_base/src/functions/mod.rs");

/// These change on every calculation, so their cases check a range, not a value.
const VOLATILE: [&str; 5] = ["NOW", "RAND", "RANDARRAY", "RANDBETWEEN", "TODAY"];
/// Every formula goes in Z100, away from the input cells.
const FORMULA_CELL: (i32, i32) = (100, 26);
/// Results with more cells than this are reported by shape only.
const MAX_CELLS: i64 = 10_000;

#[derive(Deserialize)]
struct Case {
    #[serde(rename = "fn")]
    function: String,
    id: String,
    formula: String,
    #[serde(default)]
    cells: BTreeMap<String, String>,
    /// Sheets after the first one, for functions that count or name them.
    #[serde(default)]
    sheets: Vec<String>,
    /// A pivot the cells show: its `area`, and in `body` which cell holds which value.
    #[serde(default)]
    pivot: Option<Value>,
    expect: Value,
    tol: f64,
    status: String,
    confidence: String,
    source: String,
    note: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Scalar {
    Blank,
    Number(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

/// What the engine answered for one case.
#[derive(Clone, Debug)]
enum Got {
    /// One cell, or the block spilled from the formula cell, as rows.
    Block(Vec<Vec<Scalar>>),
    /// A block too large to compare: rows and columns.
    TooLarge(i32, i32),
    /// The engine refused an input or could not be read.
    Refused(String),
    Panicked(String),
}

impl Scalar {
    fn json(&self) -> Value {
        match self {
            Scalar::Blank => json!({"type": "blank"}),
            Scalar::Number(n) => json!({"type": "number", "value": n}),
            Scalar::Text(s) => json!({"type": "text", "value": s}),
            Scalar::Bool(b) => json!({"type": "boolean", "value": b}),
            Scalar::Error(e) => json!({"type": "error", "value": e}),
        }
    }
}

impl Got {
    /// The same shape as a case's `expect`; a 1x1 block reads as its single value.
    fn json(&self) -> Value {
        match self {
            Got::Block(rows) if rows.len() == 1 && rows[0].len() == 1 => rows[0][0].json(),
            Got::Block(rows) => {
                let rows: Vec<Vec<Value>> = rows.iter().map(|r| r.iter().map(Scalar::json).collect()).collect();
                json!({"type": "array", "value": rows})
            }
            Got::TooLarge(rows, columns) => json!({"type": "too_large", "value": format!("{rows} rows by {columns} columns")}),
            Got::Refused(message) => json!({"type": "refused", "value": message}),
            Got::Panicked(message) => json!({"type": "panic", "value": message}),
        }
    }

    /// The value of a result that fills one cell.
    fn single(&self) -> Option<&Scalar> {
        match self {
            Got::Block(rows) if rows.len() == 1 && rows[0].len() == 1 => Some(&rows[0][0]),
            _ => None,
        }
    }
}

/// `AB12` as (row, column), both from 1.
fn a1(address: &str) -> Option<(i32, i32)> {
    let digits = address.find(|c: char| c.is_ascii_digit())?;
    let (letters, row) = address.split_at(digits);
    if letters.is_empty() || !letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let column = letters.bytes().fold(0i32, |n, b| n * 26 + i32::from(b - b'A') + 1);
    Some((row.parse().ok()?, column))
}

fn read_cell(m: &Model, row: i32, column: i32) -> Result<Scalar, String> {
    let value = m.get_cell_value_by_index(0, row, column)?;
    if m.get_cell_type(0, row, column)? == CellType::ErrorValue {
        return Ok(match value {
            CellValue::String(s) => Scalar::Error(s),
            other => Scalar::Error(format!("{other:?}")),
        });
    }
    Ok(match value {
        CellValue::None => Scalar::Blank,
        CellValue::Number(n) => Scalar::Number(n),
        CellValue::String(s) => Scalar::Text(s),
        CellValue::Boolean(b) => Scalar::Bool(b),
    })
}

/// Types the cells, then the formula, into a new workbook and reads the result. It has one
/// sheet, and `sheets` after it.
fn evaluate(cells: &BTreeMap<String, String>, sheets: &[String], pivot: Option<&Value>, formula: &str) -> Result<Got, String> {
    let mut m = Model::new_empty("scoreboard", "en", "UTC", "en")?;
    if let Some(p) = pivot {
        m.set_pivots(crate::sheetpivots::Shown::on_first_sheet(p).map_err(|e| e.to_string())?.hook());
    }
    for sheet in sheets {
        m.add_sheet(sheet)?;
    }
    for (address, text) in cells {
        let (row, column) = a1(address).ok_or_else(|| format!("bad address {address}"))?;
        m.set_user_input(0, row, column, text.clone())?;
    }
    let (row, column) = FORMULA_CELL;
    m.set_user_input(0, row, column, formula.to_string())?;
    m.evaluate();
    // The formula cell of a spilled result holds its extent (width, height).
    let cell = m.workbook.worksheet(0)?.cell(row, column).map(|c| c.into_owned());
    let (width, height) = match cell {
        Some(Cell::ArrayFormula { r, .. }) => (r.0.max(1), r.1.max(1)),
        _ => (1, 1),
    };
    if i64::from(width) * i64::from(height) > MAX_CELLS {
        return Ok(Got::TooLarge(height, width));
    }
    let mut rows = Vec::new();
    for r in row..row + height {
        let mut line = Vec::new();
        for c in column..column + width {
            line.push(read_cell(&m, r, c)?);
        }
        rows.push(line);
    }
    Ok(Got::Block(rows))
}

/// [`evaluate`], with an engine panic turned into a result.
fn run(cells: &BTreeMap<String, String>, sheets: &[String], formula: &str) -> Got {
    run_over(cells, sheets, None, formula)
}

fn run_over(cells: &BTreeMap<String, String>, sheets: &[String], pivot: Option<&Value>, formula: &str) -> Got {
    match catch_unwind(AssertUnwindSafe(|| evaluate(cells, sheets, pivot, formula))) {
        Ok(Ok(got)) => got,
        Ok(Err(message)) => Got::Refused(message),
        Err(payload) => {
            let message = payload.downcast_ref::<String>().cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown panic".to_string());
            Got::Panicked(message)
        }
    }
}

/// Relative tolerance; absolute 1e-12 when the expected value is that close to zero.
fn close(expected: f64, got: f64, tol: f64) -> bool {
    let allowed = if expected.abs() < 1e-12 { 1e-12 } else { tol * expected.abs() };
    (expected - got).abs() <= allowed
}

fn scalar_matches(expect: &Value, got: &Scalar, tol: f64) -> bool {
    let value = &expect["value"];
    match (expect["type"].as_str(), got) {
        (Some("number"), Scalar::Number(n)) => match value.as_f64() {
            Some(v) => close(v, *n, tol),
            // A range case (volatile functions). A missing bound never matches.
            None => expect["min"].as_f64().is_some_and(|min| *n >= min) && expect["max"].as_f64().is_some_and(|max| *n <= max),
        },
        (Some("text"), Scalar::Text(s)) => value.as_str() == Some(s.as_str()),
        (Some("boolean"), Scalar::Bool(b)) => value.as_bool() == Some(*b),
        (Some("error"), Scalar::Error(e)) => value.as_str() == Some(e.as_str()),
        (Some("blank"), Scalar::Blank) => true,
        _ => false,
    }
}

fn matches(expect: &Value, got: &Got, tol: f64) -> bool {
    if expect["type"] != "array" {
        return got.single().is_some_and(|g| scalar_matches(expect, g, tol));
    }
    let (Some(want), Got::Block(have)) = (expect["value"].as_array(), got) else { return false };
    want.len() == have.len()
        && want.iter().zip(have).all(|(w, h)| {
            w.as_array().is_some_and(|w| w.len() == h.len() && w.iter().zip(h).all(|(w, h)| scalar_matches(w, h, tol)))
        })
}

/// Every function the engine registers: English name to the engine's own group.
///
/// The groups are the comments of the engine's `Function` enum. Fails when `function_names.txt`
/// and the enum are not exactly the same set (after an engine upgrade, add the new names).
fn engine_functions() -> BTreeMap<String, String> {
    let body = ENGINE_FUNCTIONS.split("pub enum Function {").nth(1).and_then(|s| s.split("\n}").next()).unwrap();
    let mut group = String::new();
    let mut variants = BTreeMap::new();
    // Our own functions are one variant, `Extra(…)`; they are added below.
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Extra(")) {
        if let Some(comment) = line.strip_prefix("//") {
            // "Engineering: Bit functions" and "Compatibility — aliases" are parts of one group.
            group = comment.split([':', '—']).next().unwrap_or("").trim().to_string();
        } else {
            variants.insert(line.trim_end_matches(',').to_string(), group.clone());
        }
    }
    let language = get_default_language();
    let mut names = BTreeMap::new();
    for name in NAMES.lines().filter(|l| !l.is_empty()) {
        let function = language.functions.lookup(name).unwrap_or_else(|| panic!("the engine does not register {name}"));
        assert_eq!(function.to_localized_name(language), name);
        let variant = format!("{function:?}");
        let group = variants.remove(&variant).unwrap_or_else(|| panic!("{name}: {variant} is listed twice or is not in the enum"));
        names.insert(name.to_string(), group);
    }
    assert!(variants.is_empty(), "missing from data/function_names.txt: {:?}", variants.keys());
    for extra in ExtraFunction::ALL {
        let name = extra.name().to_string();
        let found = language.functions.lookup(&name).unwrap_or_else(|| panic!("the engine does not find {name}"));
        assert_eq!(found.to_localized_name(language), name);
        assert!(names.insert(name, extra.group().to_string()).is_none(), "{} is there twice", extra.name());
    }
    names
}

/// The functions that need the network or a desktop application. The engine knows their names
/// and always answers with an error.
fn not_available() -> BTreeSet<&'static str> {
    ExtraFunction::ALL.iter().filter(|f| f.refusal().is_some()).map(|f| f.name()).collect()
}

/// Counts of one function's cases, or of a group's.
#[derive(Default)]
struct Tally {
    verified: usize,
    passed: usize,
    disputed: usize,
    disputed_passed: usize,
    /// Cases we know and accept to give another result, and how many still do.
    gaps: usize,
    gaps_open: usize,
}

fn state(name: &str, tally: &Tally, probe: impl FnOnce() -> Got) -> &'static str {
    if not_available().contains(name) {
        let got = probe();
        assert!(matches!(got.single(), Some(Scalar::Error(_))), "{name} is not available, yet it answered {got:?}");
        "not-available"
    } else if tally.passed < tally.verified {
        "fail"
    } else if tally.gaps_open > 0 {
        "known-gap"
    } else if VOLATILE.contains(&name) {
        "volatile"
    } else if tally.verified > 0 {
        "pass"
    } else if tally.disputed > 0 {
        "disputed-only"
    } else if matches!(probe().single(), Some(Scalar::Error(e)) if e.starts_with("#N/IMPL")) {
        "stub"
    } else {
        "untested"
    }
}

#[test]
fn scoreboard() {
    let functions = engine_functions();
    let cases: Vec<Case> = CASES.lines().enumerate().filter(|(_, l)| !l.trim().is_empty())
        .map(|(n, l)| serde_json::from_str(l).unwrap_or_else(|e| panic!("function_cases.jsonl line {}: {e}", n + 1)))
        .collect();
    let mut ids = BTreeSet::new();
    for c in &cases {
        assert!(ids.insert(c.id.clone()), "duplicate id {}", c.id);
        assert!(functions.contains_key(&c.function), "{}: {} is not a registered function", c.id, c.function);
        assert!(["verified", "disputed", "known_gap"].contains(&c.status.as_str()), "{}: unknown status {}", c.id, c.status);
        assert!(!c.source.is_empty(), "{}: a case needs a source", c.id);
    }

    // The engine recurses over formulas; a roomy stack keeps debug builds safe.
    let (records, roll_up, groups) = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let mut records = Vec::new();
            let mut tallies: BTreeMap<&str, Tally> = functions.keys().map(|n| (n.as_str(), Tally::default())).collect();
            for c in &cases {
                let got = run_over(&c.cells, &c.sheets, c.pivot.as_ref(), &c.formula);
                let pass = matches(&c.expect, &got, c.tol);
                let tally = tallies.get_mut(c.function.as_str()).unwrap();
                if c.status == "verified" {
                    tally.verified += 1;
                    tally.passed += usize::from(pass);
                } else if c.status == "known_gap" {
                    tally.gaps += 1;
                    tally.gaps_open += usize::from(!pass);
                } else {
                    tally.disputed += 1;
                    tally.disputed_passed += usize::from(pass);
                }
                records.push(json!({
                    "fn": c.function, "id": c.id, "status": c.status, "pass": pass, "got": got.json(),
                    "expected": c.expect, "confidence": c.confidence, "formula": c.formula, "note": c.note,
                }));
            }
            let mut roll_up = Vec::new();
            // Per group: functions in each state, and its case counts.
            let mut groups: BTreeMap<String, (BTreeMap<&'static str, usize>, Tally)> = BTreeMap::new();
            for (name, tally) in &tallies {
                let group = &functions[*name];
                let state = state(name, tally, || run(&BTreeMap::new(), &[], &format!("={name}(1,1,1)")));
                roll_up.push(json!({
                    "fn": name, "group": group, "state": state, "verified": tally.verified, "passed": tally.passed,
                    "disputed": tally.disputed, "disputed_passed": tally.disputed_passed,
                    "known_gaps": tally.gaps, "known_gaps_open": tally.gaps_open,
                }));
                let (states, total) = groups.entry(group.clone()).or_default();
                *states.entry(state).or_default() += 1;
                total.verified += tally.verified;
                total.passed += tally.passed;
                total.disputed += tally.disputed;
                total.disputed_passed += tally.disputed_passed;
            }
            (records, roll_up, groups)
        })
        .unwrap()
        .join()
        .unwrap();

    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).unwrap();
    let names: String = roll_up.iter().filter_map(|f| f["fn"].as_str()).map(|n| format!("{n}\n")).collect();
    std::fs::write(target.join("scoreboard-names.txt"), names).unwrap();
    let out = json!({"functions": roll_up, "cases": records});
    std::fs::write(target.join("scoreboard.json"), serde_json::to_string_pretty(&out).unwrap()).unwrap();

    const STATES: [&str; 8] = ["pass", "fail", "known-gap", "disputed-only", "stub", "volatile", "untested", "not-available"];
    println!("{:<34}{:>6}{:>6}{:>6}{:>10}{:>6}{:>10}{:>10}{:>7}   verified cases", "functions", "pass", "fail", "gap", "disputed", "stub", "volatile", "untested", "n/a");
    let mut all: (BTreeMap<&str, usize>, Tally) = Default::default();
    let print = |label: &str, states: &BTreeMap<&str, usize>, t: &Tally| {
        let n: Vec<usize> = STATES.iter().map(|s| states.get(s).copied().unwrap_or(0)).collect();
        println!("{label:<34}{:>6}{:>6}{:>6}{:>10}{:>6}{:>10}{:>10}{:>7}   {} of {} pass; disputed {} of {} agree",
            n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7], t.passed, t.verified, t.disputed_passed, t.disputed);
    };
    for (group, (states, tally)) in &groups {
        print(group, states, tally);
        for (state, n) in states {
            *all.0.entry(*state).or_default() += *n;
        }
        all.1.verified += tally.verified;
        all.1.passed += tally.passed;
        all.1.disputed += tally.disputed;
        all.1.disputed_passed += tally.disputed_passed;
    }
    print("total", &all.0, &all.1);
}

#[test]
fn scoreboard_comparison_rules() {
    assert_eq!(a1("A1"), Some((1, 1)));
    assert_eq!(a1("AB12"), Some((12, 28)));
    assert_eq!(a1("12"), None);
    assert!(close(100.0, 100.0 + 5e-8, 1e-9) && !close(100.0, 100.0 + 5e-7, 1e-9));
    assert!(close(0.0, 1e-13, 1e-9) && !close(0.0, 1e-11, 1e-9));

    let one = |s: Scalar| Got::Block(vec![vec![s]]);
    let number = json!({"type": "number", "value": 2});
    assert!(matches(&number, &one(Scalar::Number(2.0)), 1e-9));
    assert!(!matches(&number, &one(Scalar::Text("2".into())), 1e-9));
    assert!(!matches(&number, &Got::Block(vec![vec![Scalar::Number(2.0), Scalar::Number(2.0)]]), 1e-9));
    assert!(!matches(&number, &Got::Panicked("x".into()), 1e-9));
    let range = json!({"type": "number", "min": 0, "max": 1});
    assert!(matches(&range, &one(Scalar::Number(0.5)), 1e-9) && !matches(&range, &one(Scalar::Number(1.5)), 1e-9));
    // Text that looks like an error is not an error.
    let error = json!({"type": "error", "value": "#N/A"});
    assert!(matches(&error, &one(Scalar::Error("#N/A".into())), 1e-9) && !matches(&error, &one(Scalar::Text("#N/A".into())), 1e-9));
    let row = json!({"type": "array", "value": [[{"type": "number", "value": 1}, {"type": "text", "value": "a"}]]});
    let (n, t) = (Scalar::Number(1.0), Scalar::Text("a".into()));
    assert!(matches(&row, &Got::Block(vec![vec![n.clone(), t.clone()]]), 1e-9));
    assert!(!matches(&row, &Got::Block(vec![vec![n], vec![t]]), 1e-9));

    // The engine end to end: a spilled block, a typed cell, an error.
    let block = run(&BTreeMap::from([("A1".to_string(), "5".to_string())]), &[], "=SEQUENCE(1,2,A1)");
    assert!(matches!(&block, Got::Block(rows) if rows == &vec![vec![Scalar::Number(5.0), Scalar::Number(6.0)]]), "{block:?}");
    let error = run(&BTreeMap::new(), &[], "=1/0");
    assert_eq!(error.single(), Some(&Scalar::Error("#DIV/0!".to_string())), "{error:?}");
}

/// Formulas that use the functions we added to the engine: as typed, by name and in a file.
#[test]
fn scoreboard_added_functions_in_formulas() {
    let mut m = Model::new_empty("added", "en", "UTC", "en").unwrap();
    for (row, (a, b)) in [("x", 1), ("y", 2), ("x", 3)].iter().enumerate() {
        m.set_user_input(0, row as i32 + 1, 1, a.to_string()).unwrap();
        m.set_user_input(0, row as i32 + 1, 2, b.to_string()).unwrap();
    }
    let formulas = [
        // A union of references keeps its brackets; a range operator still binds tighter.
        ("=SUM((B1,B3:B3))", "4"),
        ("=INDEX((A1:A3,B1:B3),2,1,2)", "2"),
        ("=(1+2)*3", "9"),
        // A space keeps the cells that both ranges have.
        ("=SUM(A1:B2 B1:B3)", "3"),
        ("=AREAS((A1:B2 B1:B3,A1))", "2"),
        ("=SUM(A1:A3 B1:B3)", "#NULL!"),
        // A name of the formula's own, or of the workbook, wins over a function with that name.
        ("=LET(add,LAMBDA(a,b,a*b),add(3,4))", "12"),
        ("=MINUS(9,1)", "90"),
        ("=ADD(9,1)", "10"),
        ("=ISBETWEEN(2,1,3)", "TRUE"),
        ("=SUM(FLATTEN(A1:B3))", "6"),
        ("=TEXTJOIN(\"-\",TRUE,SORT(B1:B3,1,-1))", "3-2-1"),
        ("=TEXTJOIN(\"|\",TRUE,GROUPBY(A1:A3,B1:B3,SUM))", "x|4|y|2|Total|6"),
        ("=TEXTJOIN(\"|\",TRUE,QUERY(A1:B3,\"select A, sum(B) group by A label sum(B) ''\",0))", "x|4|y|2"),
        ("=SUM(XLOOKUP(\"y\",A1:A3,A1:B3))", "2"),
        ("=FILTERXML(\"<!DOCTYPE t [<!ENTITY a SYSTEM 'file:///etc/hosts'>]><t>&a;</t>\",\"/t\")", "#VALUE!"),
        ("=WEBSERVICE(\"http://localhost/\")", "#VALUE!"),
    ];
    m.new_defined_name("MINUS", None, "=LAMBDA(a,b,a*10*b)").unwrap();
    for (i, (formula, _)) in formulas.iter().enumerate() {
        m.set_user_input(0, i as i32 + 1, 10, formula.to_string()).unwrap();
    }
    let check = |m: &Model, what: &str| {
        for (i, (formula, want)) in formulas.iter().enumerate() {
            let row = i as i32 + 1;
            assert_eq!(m.get_formatted_cell_value(0, row, 10).unwrap(), *want, "{what}: {formula}");
            assert_eq!(m.get_localized_cell_content(0, row, 10).unwrap().to_uppercase().replace(' ', ""),
                formula.to_uppercase().replace(' ', ""), "{what}");
        }
    };
    m.evaluate();
    check(&m, "typed");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("added.xlsx");
    ironcalc::export::save_to_xlsx(&m, path.to_str().unwrap()).unwrap();
    let mut again = ironcalc::import::load_from_xlsx(path.to_str().unwrap(), "en", "UTC", "en").unwrap();
    again.evaluate();
    check(&again, "read from a file");
}

/// Formula help lists every name the engine knows, with what the engine does with it.
#[test]
fn scoreboard_names_are_in_the_formula_help() {
    let catalog: Value = serde_json::from_str(include_str!("../../data/function_catalog.json")).unwrap();
    let mut listed: BTreeMap<&str, &str> = catalog["functions"].as_array().unwrap().iter()
        .map(|f| (f["name"].as_str().unwrap(), f["sheet_status"].as_str().unwrap())).collect();
    let mut wrong = Vec::new();
    for name in engine_functions().into_keys() {
        let refused = ExtraFunction::lookup(&name).is_some_and(|f| f.refusal().is_some());
        let want = if refused { "not_available" } else { "registered" };
        if listed.remove(name.as_str()) != Some(want) { wrong.push(name); }
    }
    wrong.extend(listed.iter().filter(|(_, status)| **status != "not_registered").map(|(name, _)| name.to_string()));
    assert!(wrong.is_empty(), "the catalog and the engine disagree about {wrong:?}");
}
