//! A formula is stored as the text it prints as, and that text is parsed again when the file opens,
//! when a line goes in, when a cell is cut, and so on. So the text must mean what was typed (#457),
//! and a formula that a change does not concern keeps its text (#451).
use super::*;
use crate::functions::{FunctionDefinition, FunctionKind, FunctionTest};
use crate::sheets::{CellArea, FillDirection, PasteMode};
use crate::{CellPlace, CellShift};
use ironcalc::base::cell::CellValue;
use ironcalc::base::expressions::lexer::LexerMode;
use ironcalc::base::expressions::parser::{new_parser_english, stringify, Node};
use ironcalc::base::expressions::types::CellReferenceRC;

const OPERATORS: [&str; 12] = ["=", "<>", "<", ">", "<=", ">=", "&", "+", "-", "*", "/", "^"];
const COLUMNS: u32 = 6;
const TYPED: u32 = 3;

/// What stands before and after the inner part: every operator at either side, and the signs.
fn around(c: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for o in OPERATORS {
        out.push((String::new(), format!("{o}{c}")));
        out.push((format!("{c}{o}"), String::new()));
    }
    out.extend([("-", ""), ("+", ""), ("", "%")].map(|(a, b)| (a.to_string(), b.to_string())));
    out
}

fn within(a: &str, b: &str) -> Vec<String> {
    let mut out: Vec<String> = OPERATORS.iter().map(|o| format!("{a}{o}{b}")).collect();
    out.extend([format!("-{a}"), format!("+{a}"), format!("{a}%")]);
    out
}

/// A formula with one operator inside another, and the same sum in two cells. Each of those two has
/// one operator, so no bracket can be lost there: the second says what the formula means.
struct Made {
    typed: String,
    first: String,
    second: String,
}

fn made(a: &str, b: &str, c: &str, step: &str) -> Vec<Made> {
    let outer = around(c);
    within(a, b)
        .iter()
        .flat_map(|inner| {
            outer.iter().map(move |(before, after)| Made {
                typed: format!("={before}({inner}){after}"),
                first: format!("={inner}"),
                second: format!("={before}{step}{after}"),
            })
        })
        .collect()
}

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

/// What a cell holds, in full, and not as its format shows it.
fn holds(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    let s = wb.sheets();
    match s.model().unwrap().get_model().get_cell_value_by_index(sheet, row as i32 + 1, column as i32 + 1).unwrap() {
        CellValue::Number(n) => format!("{n}"),
        CellValue::String(t) => format!("{t:?}"),
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

/// The text a person sees in the formula bar.
fn text(wb: &Workbook, sheet: u32, row: u32, column: u32) -> String {
    wb.sheets().cell_detail(sheet, row, column).unwrap().input
}

/// Any change works out every formula, from the text that was read when the file opened.
fn open_again_and_change(t: &mut TempWb, sheet: u32) {
    t.reopen();
    t.wb.set_sheet_cells(sheet, &[sheet_input(5_000, 0, "1")]).unwrap();
}

/// Every made formula, with fixed addresses and without, in its own row of the sheet `Calc`; an empty
/// sheet `Other`. No two rows have the same R1C1 text, so that none gets the meaning of another.
struct Filled {
    t: TempWb,
    typed: Vec<String>,
    right: Vec<String>,
}

fn filled() -> Filled {
    let count = made("", "", "", "").len() as u32;
    let mut inputs = Vec::new();
    let mut typed = Vec::new();
    for row in 0..count * 2 {
        for (column, value) in ["2", "3", "3"].iter().enumerate() {
            inputs.push(sheet_input(row, column as u32, value));
        }
    }
    for k in 0..count {
        let n = k + 1;
        let fixed = made(&format!("$A${n}"), &format!("$B${n}"), &format!("$C${n}"), &format!("$E${n}")).swap_remove(k as usize);
        let free = made("A1", "B1", "C1", &format!("E{}", count + n)).swap_remove(k as usize);
        for (row, one) in [(k, fixed), (count + k, free)] {
            inputs.push(sheet_input(row, TYPED, &one.typed));
            inputs.push(sheet_input(row, 4, &one.first));
            inputs.push(sheet_input(row, 5, &one.second));
            typed.push((row, one.typed));
        }
    }
    typed.sort();
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Calc").and_then(|_| s.create("Other")).map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &inputs).unwrap();
    let right = (0..count * 2).map(|row| holds(&t.wb, 0, row, 5)).collect();
    Filled { t, typed: typed.into_iter().map(|(_, f)| f).collect(), right }
}

/// The formulas that do not give what they mean, in one line, or nothing.
fn wrong(f: &Filled, sheet: u32, down: u32, right: u32, when: &str) -> Option<String> {
    let bad: Vec<String> = f
        .typed
        .iter()
        .zip(&f.right)
        .enumerate()
        .filter_map(|(row, (typed, want))| {
            let (row, column) = (row as u32 + down, TYPED + right);
            let got = holds(&f.t.wb, sheet, row, column);
            (got != *want).then(|| format!("{typed} reads {} and gives {got}, right is {want}", text(&f.t.wb, sheet, row, column)))
        })
        .collect();
    (!bad.is_empty()).then(|| format!("{when}: {} of {} wrong, as {}", bad.len(), f.typed.len(), bad.iter().take(4).cloned().collect::<Vec<_>>().join("; ")))
}

/// What is done, then where the formulas are after it: the sheet, rows down, columns to the right.
type Way = (&'static str, fn(&mut TempWb), (u32, u32, u32));

fn through(ways: &[Way]) {
    let mut bad = Vec::new();
    for (name, act, (sheet, down, right)) in ways {
        let mut f = filled();
        assert_eq!(wrong(&f, 0, 0, 0, "as typed"), None, "{name}: the start must be right");
        act(&mut f.t);
        bad.extend(wrong(&f, *sheet, *down, *right, name));
        open_again_and_change(&mut f.t, *sheet);
        bad.extend(wrong(&f, *sheet, *down, *right, &format!("{name}, then opened again and a change")));
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

fn all() -> CellArea {
    area(0, 0, made("", "", "", "").len() as u32 * 2, COLUMNS)
}

/// The text of every cell of `Calc`, typed on `Other`.
fn type_shown_text(t: &mut TempWb) {
    let a = all();
    let inputs: Vec<_> = (0..a.rows).flat_map(|r| (0..a.columns).map(move |c| (r, c))).map(|(r, c)| sheet_input(r, c, &text(&t.wb, 0, r, c))).collect();
    t.wb.set_sheet_cells(1, &inputs).unwrap();
}

fn through_a_file(t: &mut TempWb, ods: bool, beside: bool) {
    let path = t.dir.path().join(if ods { "out.ods" } else { "out.xlsx" });
    if ods {
        t.wb.reader().unwrap().export_ods(&path, &[], false).unwrap();
    } else {
        t.wb.sheets().export_xlsx(&path).unwrap();
    }
    let mut next = TempWb::new();
    if beside {
        next.wb.with_sheets(|s| s.create("Here").map(|_| ())).unwrap();
    }
    next.wb.import_any(&path, None).unwrap();
    *t = next;
}

#[test]
fn every_formula_keeps_its_value_when_lines_and_cells_move() {
    through(&[
        ("nothing", |_| {}, (0, 0, 0)),
        ("a row put in above", |t| t.wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap(), (0, 1, 0)),
        ("a column put in before", |t| t.wb.with_sheets(|s| s.insert_columns(0, 0, 1)).unwrap(), (0, 0, 1)),
        ("a row put in and deleted", |t| t.wb.with_sheets(|s| s.insert_rows(0, 0, 1).and_then(|_| s.delete_rows(0, 0, 1))).unwrap(), (0, 0, 0)),
        ("a column put in and deleted", |t| t.wb.with_sheets(|s| s.insert_columns(0, 0, 1).and_then(|_| s.delete_columns(0, 0, 1))).unwrap(), (0, 0, 0)),
        ("cells put in above", |t| t.wb.shift_sheet_cells(0, area(0, 0, 1, COLUMNS), CellShift::Down).unwrap(), (0, 1, 0)),
    ]);
}

#[test]
fn every_formula_keeps_its_value_when_cut_copied_or_typed_again() {
    through(&[
        ("a cell nobody reads cut and pasted", |t| t.wb.with_sheets(|s| s.move_cells(0, area(0, 20, 1, 1), 0, (9, 20)).map(|_| ())).unwrap(), (0, 0, 0)),
        ("all cells cut to another place", |t| t.wb.with_sheets(|s| s.move_cells(0, all(), 0, (0, 10)).map(|_| ())).unwrap(), (0, 0, 10)),
        ("all cells cut to another sheet", |t| t.wb.with_sheets(|s| s.move_cells(0, all(), 1, (0, 0)).map(|_| ())).unwrap(), (1, 0, 0)),
        ("the inputs cut to another place", |t| t.wb.with_sheets(|s| s.move_cells(0, CellArea { columns: 3, ..all() }, 0, (0, 10)).map(|_| ())).unwrap(), (0, 0, 0)),
        ("copied to another sheet", |t| t.wb.with_sheets(|s| s.paste(0, all(), 1, (0, 0), PasteMode::All, false).map(|_| ())).unwrap(), (1, 0, 0)),
        ("the shown text typed on another sheet", type_shown_text, (1, 0, 0)),
    ]);
}

#[test]
fn every_formula_keeps_its_value_when_sheets_and_names_change() {
    through(&[
        ("a new sheet", |t| t.wb.with_sheets(|s| s.create("New").map(|_| ())).unwrap(), (0, 0, 0)),
        ("the sheet renamed", |t| t.wb.with_sheets(|s| s.rename(0, "Sums")).unwrap(), (0, 0, 0)),
        ("the sheet copied", |t| t.wb.with_sheets(|s| s.duplicate(0).map(|_| ())).unwrap(), (1, 0, 0)),
        ("another sheet deleted", |t| t.wb.delete_sheet(1).unwrap(), (0, 0, 0)),
        ("a name defined", |t| t.wb.with_sheets(|s| s.define_name("Levy", None, "=Calc!$A$1")).unwrap(), (0, 0, 0)),
    ]);
}

#[test]
fn every_formula_keeps_its_value_in_a_file_and_back() {
    through(&[
        ("an .xlsx file", |t| through_a_file(t, false, false), (0, 0, 0)),
        ("an .xlsx file brought in beside a sheet", |t| through_a_file(t, false, true), (1, 0, 0)),
        ("an .ods file", |t| through_a_file(t, true, false), (0, 0, 0)),
        ("an .ods file brought in beside a sheet", |t| through_a_file(t, true, true), (1, 0, 0)),
    ]);
}

/// Each formula in a column of row 1, filled one row down. The second row has the same inputs.
#[test]
fn every_formula_keeps_its_value_when_filled() {
    let typed: Vec<String> = made("A1", "B1", "C1", "").into_iter().map(|m| m.typed).collect();
    let n = typed.len() as u32;
    let mut inputs: Vec<_> = (0..2).flat_map(|r| [(0, "2"), (1, "3"), (2, "3")].map(|(c, v)| sheet_input(r, c, v))).collect();
    inputs.extend(typed.iter().enumerate().map(|(k, f)| sheet_input(0, 5 + k as u32, f)));
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Calc").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &inputs).unwrap();
    let right: Vec<String> = (0..n).map(|k| holds(&t.wb, 0, 0, 5 + k)).collect();
    t.wb.with_sheets(|s| s.fill(0, area(0, 5, 2, n), FillDirection::Down)).unwrap();
    let mut bad = Vec::new();
    for when in ["filled", "opened again and a change"] {
        for row in 0..2 {
            bad.extend((0..n).filter(|k| holds(&t.wb, 0, row, 5 + k) != right[*k as usize]).map(|k| format!("{when}, row {}: {} reads {}", row + 1, typed[k as usize], text(&t.wb, 0, row, 5 + k))));
        }
        open_again_and_change(&mut t, 0);
    }
    assert!(bad.is_empty(), "{} wrong, as {:#?}", bad.len(), &bad[..bad.len().min(6)]);
}

/// One operator in another in a third: what is printed parses to the same formula, in the form that is
/// stored, the one that is shown and the one of an .xlsx file.
#[test]
fn what_is_printed_parses_to_the_same_formula() {
    let at = CellReferenceRC { sheet: "Calc".into(), row: 7, column: 9 };
    let mut shown = new_parser_english(vec!["Calc".into()], vec![], Default::default());
    let mut stored = new_parser_english(vec!["Calc".into()], vec![], Default::default());
    stored.set_lexer_mode(LexerMode::R1C1);
    let two: Vec<String> = made("A1", "$B$1", "C$1", "").into_iter().map(|m| m.typed[1..].to_string()).collect();
    let three = two.iter().flat_map(|inner| around("$D1").into_iter().map(move |(before, after)| format!("{before}({inner}){after}")));
    let others = [
        "(A1+SUM(A1:B1))%", "({1,2;3,4}+A1)%", "(A1:B1 B1:C1)^2", "SUM((A1&B1)=C1,(A1+B1)%)", "IF((A1=B1)=C1,(A1&B1)+1,-(A1%))",
        "LET(x,(A1+1)%,(x&1)+1)", "LAMBDA(x,(x+1)%)(4)", "(A1+#N/A)%", "@(A1:A3+B1:B3)", "\"a\"&(\"b\"=\"c\")",
    ];
    let mut bad = Vec::new();
    for typed in two.iter().cloned().chain(three).chain(others.map(String::from)) {
        let node = shown.parse(&typed, &at);
        assert!(!matches!(node, Node::ParseErrorKind { .. }), "{typed} is not a formula: {node:?}");
        let (a1, r1c1, excel) = (stringify::to_english_string(&node, &at), stringify::to_rc_format(&node), stringify::to_excel_string(&node, &at));
        for (form, again, print) in [("shown", shown.parse(&a1, &at), &a1), ("stored", stored.parse(&r1c1, &at), &r1c1), ("in a file", shown.parse(&excel, &at), &excel)] {
            // Functions newer than the file format have another name in a file.
            if again != node && !(form == "in a file" && excel.contains("_xl")) {
                bad.push(format!("{typed} is {form} as {print}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong, as {:#?}", bad.len(), &bad[..bad.len().min(12)]);
}

struct Case {
    typed: &'static str,
    shown: &'static str,
    value: &'static str,
}

/// A1 is 2, B1 and C1 are 3.
const CASES: [Case; 20] = [
    // Brackets that were lost.
    Case { typed: "=($A$1+$B$1)%", shown: "=($A$1+$B$1)%", value: "0.05" },
    Case { typed: "=($A$1*$B$1)%", shown: "=($A$1*$B$1)%", value: "0.06" },
    Case { typed: "=$A$1&($B$1=$C$1)", shown: "=$A$1&($B$1=$C$1)", value: "\"2TRUE\"" },
    Case { typed: "=$A$1+($B$1&$C$1)", shown: "=$A$1+($B$1&$C$1)", value: "35" },
    Case { typed: "=($A$1&$B$1)-$C$1", shown: "=($A$1&$B$1)-$C$1", value: "20" },
    Case { typed: "=$A$1*($B$1&$C$1)", shown: "=$A$1*($B$1&$C$1)", value: "66" },
    Case { typed: "=$A$1<($B$1=$C$1)", shown: "=$A$1<($B$1=$C$1)", value: "true" },
    Case { typed: "=$A$1+($B$1-$C$1)", shown: "=$A$1+($B$1-$C$1)", value: "2" },
    // Brackets that were kept.
    Case { typed: "=10-($A$1-$B$1)", shown: "=10-($A$1-$B$1)", value: "11" },
    Case { typed: "=($A$1+$B$1)*$C$1", shown: "=($A$1+$B$1)*$C$1", value: "15" },
    Case { typed: "=($A$1+$B$1)^$C$1", shown: "=($A$1+$B$1)^$C$1", value: "125" },
    Case { typed: "=$A$1^($B$1^$A$1)", shown: "=$A$1^($B$1^$A$1)", value: "512" },
    Case { typed: "=-($A$1+$B$1)", shown: "=-($A$1+$B$1)", value: "-5" },
    Case { typed: "=18/($A$1*$B$1)", shown: "=18/($A$1*$B$1)", value: "3" },
    // No bracket is needed.
    Case { typed: "=(-$A$1)^2", shown: "=-$A$1^2", value: "4" },
    Case { typed: "=($A$1*$B$1)+$C$1", shown: "=$A$1*$B$1+$C$1", value: "9" },
    Case { typed: "=$A$1+$B$1*$C$1", shown: "=$A$1+$B$1*$C$1", value: "11" },
    Case { typed: "=$A$1+$B$1%", shown: "=$A$1+$B$1%", value: "2.03" },
    Case { typed: "=$A$1&$B$1=$C$1", shown: "=$A$1&$B$1=$C$1", value: "false" },
    Case { typed: "=SUM($A$1:$B$1)%", shown: "=SUM($A$1:$B$1)%", value: "0.05" },
];

/// A workbook with the three inputs and, in E1, one formula.
fn with(formula: &str) -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Calc").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "2"), sheet_input(0, 1, "3"), sheet_input(0, 2, "3")]).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 4, formula)]).unwrap();
    t
}

/// The proven cases, as a person does them: text and value after each step.
#[test]
fn a_formula_keeps_its_brackets_and_its_value() {
    let mut bad = Vec::new();
    for c in &CASES {
        for free in [false, true] {
            let own = |s: &str| if free { s.replace('$', "") } else { s.to_string() };
            let lower = |s: &str| own(&s.replace("$A$1", "$A$2").replace("$B$1", "$B$2").replace("$C$1", "$C$2"));
            let beside = |s: &str| own(&s.replace("$C$", "$D$").replace("$B$", "$C$").replace("$A$", "$B$"));
            let mut look = |t: &TempWb, when: &str, row: u32, column: u32, shown: String| {
                let got = (text(&t.wb, 0, row, column), holds(&t.wb, 0, row, column));
                if got != (shown.clone(), c.value.to_string()) {
                    bad.push(format!("{} {when}: {got:?}, right is {shown} with {}", own(c.typed), c.value));
                }
            };
            let mut t = with(&own(c.typed));
            look(&t, "as typed", 0, 4, own(c.shown));
            t.wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap();
            look(&t, "after a row above", 1, 4, lower(c.shown));
            t.reopen();
            look(&t, "after a row above, opened again", 1, 4, lower(c.shown));
            open_again_and_change(&mut t, 0);
            look(&t, "after a row above, opened again and a change", 1, 4, lower(c.shown));

            let mut t = with(&own(c.typed));
            t.wb.with_sheets(|s| s.insert_columns(0, 0, 1)).unwrap();
            look(&t, "after a column before", 0, 5, beside(c.shown));
            open_again_and_change(&mut t, 0);
            look(&t, "after a column before, opened again and a change", 0, 5, beside(c.shown));

            let mut t = with(&own(c.typed));
            open_again_and_change(&mut t, 0);
            look(&t, "opened again and a change", 0, 4, own(c.shown));
            let shown = text(&t.wb, 0, 0, 4);
            t.wb.set_sheet_cells(0, &[sheet_input(0, 4, "")]).unwrap();
            t.wb.set_sheet_cells(0, &[sheet_input(0, 4, &shown)]).unwrap();
            look(&t, "its text typed again", 0, 4, own(c.shown));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// Formulas are looked up by their text: two that print alike would share one meaning.
#[test]
fn two_formulas_that_differ_by_brackets_stay_two() {
    for (one, other, values) in [("=($A$1+$B$1)%", "=$A$1+$B$1%", ["0.05", "2.03"]), ("=$A$1&($B$1=$C$1)", "=$A$1&$B$1=$C$1", ["\"2TRUE\"", "false"])] {
        for turned in [false, true] {
            let mut t = with("");
            let (mut cells, mut right) = ([one, other], values);
            if turned {
                cells.reverse();
                right.reverse();
            }
            for (row, f) in cells.iter().enumerate() {
                t.wb.set_sheet_cells(0, &[sheet_input(row as u32, 4, f)]).unwrap();
            }
            assert_eq!([holds(&t.wb, 0, 0, 4), holds(&t.wb, 0, 1, 4)], right, "{cells:?}");
        }
    }
}

#[test]
fn goal_seek_and_functions_read_the_formula_as_typed() {
    let t = with("=(A1+B1)%");
    let at = |column| CellPlace { sheet: 0, row: 0, column };
    let found = t.wb.reader().unwrap().goal_seek(at(4), 0.1, at(0)).unwrap();
    assert!(found.found && (found.value - 7.0).abs() < 1e-3, "(7 + 3)% is 0.1, and not {} with {}", found.result, found.value);

    let mut t = with("");
    let function = FunctionDefinition {
        name: "SHARE".into(),
        kind: FunctionKind::Formula,
        arguments: vec!["a".into(), "b".into()],
        argument_types: vec![],
        source: "(a+b)%".into(),
        documentation: "A share".into(),
        dependencies: Default::default(),
        returns: None,
        volatile: false,
        tests: vec![FunctionTest { arguments: vec!["2".into(), "3".into()], expected: "0.05".into() }],
    };
    t.wb.publish_function(function).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 4, "=SHARE(A1,B1)")]).unwrap();
    assert_eq!(holds(&t.wb, 0, 0, 4), "0.05");
    open_again_and_change(&mut t, 0);
    assert_eq!(holds(&t.wb, 0, 0, 4), "0.05", "opened again and a change");
}

// ------------------------------------------------------------------ cut and paste (#451)

/// The Table `orders`, and the sheet `Report` with 2, 3, 3 in A1:C1, `West` in F1 and a formula in H1.
fn report(formula: &str) -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT * FROM (VALUES (1, 'West', 100.0), (2, 'East', 50.0), (3, 'West', 25.5), (4, 'North', 10.0)) v(id, region, amount)").unwrap();
    let r = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.set_sheet_cells(r, &[sheet_input(0, 0, "2"), sheet_input(0, 1, "3"), sheet_input(0, 2, "3"), sheet_input(0, 5, "West"), sheet_input(0, 20, "9")]).unwrap();
    t.wb.set_sheet_cells(r, &[sheet_input(0, 7, formula)]).unwrap();
    (t, r)
}

/// The text of the formula, and what it and the cells it fills hold.
fn result(wb: &Workbook, r: u32, row: u32) -> (String, Vec<String>) {
    (text(wb, r, row, 7), (0..4).flat_map(|i| (0..3).map(move |j| (i, j))).map(|(i, j)| holds(wb, r, row + i, 7 + j)).collect())
}

/// A formula, what its first cell gives, and the cells it reads that are cut in turn.
type Cut = (&'static str, &'static str, &'static [(u32, &'static str)]);

const CUTS: [Cut; 10] = [
    ("=10-(A1-B1)", "11", &[(0, "A1"), (1, "B1")]),
    ("=(A1+B1)%", "0.05", &[(0, "A1"), (1, "B1")]),
    ("=A1&(B1=C1)", "\"2TRUE\"", &[(0, "A1"), (2, "C1")]),
    ("=SUM({1,2,3})", "6", &[]),
    ("=SUM(A1*{1,2;3,4})", "20", &[(0, "A1")]),
    ("=SUM({1,2,3}*{1;2})+A1", "20", &[(0, "A1")]),
    ("=SORT(UNIQUE(orders[region]))", "\"East\"", &[]),
    ("=TAKE(SORT(orders, 3, -1), 2)", "1", &[]),
    ("=FILTER(orders[amount], orders[region]=F1)", "100", &[(5, "F1")]),
    ("=SUMIFS(orders[amount], orders[region], F1)", "125.5", &[(5, "F1")]),
];

#[test]
fn a_cut_leaves_a_formula_alone_that_does_not_read_the_cell() {
    let mut bad = Vec::new();
    for (formula, first, _) in CUTS {
        let (mut t, r) = report(formula);
        let before = result(&t.wb, r, 0);
        if (before.0.as_str(), before.1[0].as_str()) != (formula, first) {
            bad.push(format!("as typed: {before:?}, right is {formula} with {first}"));
        }
        t.wb.with_sheets(|s| s.move_cells(r, area(0, 20, 1, 1), r, (8, 20)).map(|_| ())).unwrap();
        let after = result(&t.wb, r, 0);
        open_again_and_change(&mut t, r);
        for (when, got) in [("after the cut", after), ("opened again and a change", result(&t.wb, r, 0))] {
            if got != before {
                bad.push(format!("{when}: {got:?}, before {before:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// The same with the brackets a cut lost (#459), for a cut on the sheet and on another one. Undo of
/// the cut gives back every formula.
#[test]
fn a_cut_elsewhere_keeps_every_bracket_and_so_does_its_undo() {
    let formulas = ["=10-(A1-B1)", "=(A1+B1)^2", "=A1-(B1+C1)", "=100-(A1+B1)", "=2^(A1+B1)", "=(A1-B1)^2"];
    let right = ["11", "25", "-4", "95", "32", "1"];
    let (mut bad, mut undone) = (Vec::new(), Vec::new());
    for sheet in [0, 1] {
        let mut t = with("");
        t.wb.with_sheets(|s| s.create("Other").map(|_| ())).unwrap();
        t.wb.set_sheet_cells(sheet, &[sheet_input(0, 7, "9")]).unwrap();
        let inputs: Vec<_> = formulas.iter().enumerate().map(|(i, f)| sheet_input(i as u32, 4, f)).collect();
        t.wb.set_sheet_cells(0, &inputs).unwrap();
        let wrong = |t: &TempWb, when: &str| -> Vec<String> {
            let got = |i: usize| (text(&t.wb, 0, i as u32, 4), holds(&t.wb, 0, i as u32, 4));
            (0..formulas.len()).filter(|i| got(*i) != (formulas[*i].into(), right[*i].into())).map(|i| format!("{when}, a cut on sheet {sheet}: {} is {:?}", formulas[i], got(i))).collect()
        };
        assert_eq!(wrong(&t, "as typed"), Vec::<String>::new());
        t.wb.with_sheets(|s| s.move_cells(sheet, area(0, 7, 1, 1), sheet, (4, 7)).map(|_| ())).unwrap();
        bad.extend(wrong(&t, "after the cut"));
        let step = last_step(&t.wb);
        t.wb.undo_step(Some(step), false).unwrap().unwrap();
        undone.extend(wrong(&t, "after its undo"));
    }
    assert!(undone.is_empty(), "\n{}", undone.join("\n"));
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

#[test]
fn a_cut_is_followed_by_the_formulas_that_read_the_cell() {
    let mut bad = Vec::new();
    for (formula, _, reads) in CUTS {
        for (column, cell) in reads {
            let (mut t, r) = report(formula);
            let (shown, values) = result(&t.wb, r, 0);
            t.wb.with_sheets(|s| s.move_cells(r, area(0, *column, 1, 1), r, (8, *column)).map(|_| ())).unwrap();
            let right = (shown.replace(cell, &cell.replace('1', "9")), values);
            let after = result(&t.wb, r, 0);
            open_again_and_change(&mut t, r);
            for (when, got) in [("after the cut", after), ("opened again and a change", result(&t.wb, r, 0))] {
                if got != right {
                    bad.push(format!("{cell} {when}: {got:?}, right is {right:?}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

#[test]
fn a_formula_that_is_cut_itself_keeps_its_text_and_value() {
    let mut bad = Vec::new();
    for (formula, ..) in CUTS {
        let (mut t, r) = report(formula);
        let before = result(&t.wb, r, 0);
        t.wb.with_sheets(|s| s.move_cells(r, area(0, 7, 1, 1), r, (8, 7)).map(|_| ())).unwrap();
        let after = result(&t.wb, r, 8);
        open_again_and_change(&mut t, r);
        for (when, got) in [("after the cut", after), ("opened again and a change", result(&t.wb, r, 8))] {
            if got != before {
                bad.push(format!("{when}: {got:?}, before {before:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// D4:F6 with sums over each other and over A1, and a sum over the block in A8, as they read when
/// the block is `down` and `right` of its place. `home` stands before an address on the sheet of A1,
/// `away` before one in the block, each as the other side writes it.
fn block(down: i32, right: i32, home: &str, away: &str) -> (Vec<(i32, i32, String)>, String) {
    let at = |row: i32, column: i32| {
        let letter = char::from(b'A' + (column - 1 + right) as u8);
        (letter, row + down)
    };
    let to = |row, column| {
        let (letter, row) = at(row, column);
        format!("{letter}{row}")
    };
    let fixed = |row, column| {
        let (letter, row) = at(row, column);
        format!("${letter}${row}")
    };
    let cells = vec![
        (4, 4, "1".to_string()),
        (4, 5, "2".to_string()),
        (4, 6, format!("={}*100", to(4, 4))),
        (5, 4, "20".to_string()),
        (5, 5, format!("=SUM({}:{})", to(4, 4), to(4, 5))),
        (5, 6, format!("={}+{}*{home}A1", to(5, 4), fixed(4, 5))),
        (6, 4, format!("={}+{}", to(4, 6), fixed(5, 6))),
        (6, 5, format!("={}*2", fixed(5, 4))),
        (6, 6, format!("={}-({}-{})", to(6, 5), to(6, 4), to(5, 5))),
    ];
    let sum = format!("=SUM({away}{}:{})+{away}{}", to(4, 4), to(6, 6), to(6, 6));
    (cells, sum)
}

/// What the cells of `block` hold, in the same order, and the sum in A8.
const BLOCK_HOLDS: [&str; 9] = ["1", "2", "100", "20", "3", "34", "134", "40", "-91"];
const BLOCK_SUM: &str = "152";

/// What is not as it must be when the block of `block` is there.
fn misplaced(wb: &Workbook, when: &str, sheet: u32, (down, right): (i32, i32)) -> Vec<String> {
    let (home, away) = if sheet == 0 { ("", "") } else { ("Calc!", "Other!") };
    let (cells, sum) = block(down, right, home, away);
    let mut want: Vec<(u32, i32, i32, String, &str)> =
        cells.into_iter().zip(BLOCK_HOLDS).map(|((row, column, text), value)| (sheet, row + down, column + right, text, value)).collect();
    want.push((0, 8, 1, sum, BLOCK_SUM));
    // The cells that the block left are empty.
    for (row, column) in (4..=6).flat_map(|r| (4..=6).map(move |c| (r, c))) {
        if !want.iter().any(|w| (w.0, w.1, w.2) == (0, row, column)) {
            want.push((0, row, column, String::new(), ""));
        }
    }
    want.iter()
        .filter_map(|(sheet, row, column, right, value)| {
            let (r, c) = (*row as u32 - 1, *column as u32 - 1);
            let got = (text(wb, *sheet, r, c), holds(wb, *sheet, r, c));
            (got.0 != *right || got.1 != *value).then(|| format!("{when}: row {row}, column {column} is {got:?}, right is {right} with {value}"))
        })
        .collect()
}

/// A block moved by a row or a column covers a part of its old place. Every address moves once.
#[test]
fn a_cut_over_part_of_itself_moves_addresses_once() {
    let mut bad = Vec::new();
    for (sheet, down, right) in [(0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0), (0, 2, 0), (0, 0, 2), (0, 1, 1), (0, -2, -1), (0, 1, -2), (1, 0, 0), (1, 1, -1)] {
        let mut t = TempWb::new();
        t.wb.with_sheets(|s| s.create("Calc").and_then(|_| s.create("Other")).map(|_| ())).unwrap();
        let (cells, sum) = block(0, 0, "", "");
        let mut inputs: Vec<_> = cells.iter().map(|(row, column, f)| sheet_input(*row as u32 - 1, *column as u32 - 1, f)).collect();
        inputs.extend([sheet_input(0, 0, "7"), sheet_input(7, 0, &sum)]);
        t.wb.set_sheet_cells(0, &inputs).unwrap();
        assert_eq!(misplaced(&t.wb, "as typed", 0, (0, 0)), Vec::<String>::new());

        let name = format!("to sheet {sheet}, {down} down, {right} right");
        let at = ((3 + down) as u32, (3 + right) as u32);
        t.wb.with_sheets(|s| s.move_cells(0, area(3, 3, 3, 3), sheet, at).map(|_| ())).unwrap();
        bad.extend(misplaced(&t.wb, &name, sheet, (down, right)));
        let step = last_step(&t.wb);
        t.wb.undo_step(Some(step), false).unwrap().unwrap();
        bad.extend(misplaced(&t.wb, &format!("{name}, undone"), 0, (0, 0)));
        t.wb.undo_step(Some(step), true).unwrap().unwrap();
        bad.extend(misplaced(&t.wb, &format!("{name}, redone"), sheet, (down, right)));
        open_again_and_change(&mut t, 0);
        bad.extend(misplaced(&t.wb, &format!("{name}, opened again and a change"), sheet, (down, right)));
    }
    assert!(bad.is_empty(), "{} wrong\n{}", bad.len(), bad.join("\n"));
}

/// Two blocks as people have them: one row moved by a column, one column moved by two rows.
#[test]
fn a_row_moved_by_one_column_and_a_column_moved_by_two_rows() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Calc").map(|_| ())).unwrap();
    let typed = [(0, 5, "1"), (0, 6, "2"), (0, 7, "=F1*100"), (0, 0, "10"), (1, 0, "20"), (2, 0, "30"), (3, 0, "=A2*1"), (4, 0, "=SUM(A1:A2)")];
    t.wb.set_sheet_cells(0, &typed.map(|(r, c, f)| sheet_input(r, c, f))).unwrap();
    let got = |t: &TempWb, cells: [(u32, u32); 3]| cells.map(|(r, c)| (text(&t.wb, 0, r, c), holds(&t.wb, 0, r, c)));
    let pair = |f: &str, v: &str| (f.to_string(), v.to_string());
    let before = [pair("=F1*100", "100"), pair("=A2*1", "20"), pair("=SUM(A1:A2)", "30")];
    let after = [pair("=G1*100", "100"), pair("=A4*1", "20"), pair("=SUM(A3:A4)", "30")];
    let (old, new) = ([(0, 7), (3, 0), (4, 0)], [(0, 8), (5, 0), (6, 0)]);
    t.wb.with_sheets(|s| s.move_cells(0, area(0, 5, 1, 3), 0, (0, 6)).map(|_| ())).unwrap();
    let first = last_step(&t.wb);
    t.wb.with_sheets(|s| s.move_cells(0, area(0, 0, 5, 1), 0, (2, 0)).map(|_| ())).unwrap();
    let second = last_step(&t.wb);
    assert_eq!(got(&t, new), after, "after the cuts");
    t.wb.undo_step(Some(second), false).unwrap().unwrap();
    t.wb.undo_step(Some(first), false).unwrap().unwrap();
    assert_eq!(got(&t, old), before, "undone");
    t.wb.undo_step(Some(first), true).unwrap().unwrap();
    t.wb.undo_step(Some(second), true).unwrap().unwrap();
    assert_eq!(got(&t, new), after, "redone");
}

// ------------------------------------------------------------------ files and steps of 0.7.0

/// E1 holds `typed`. The file is then as 0.7.0 left it: the same numbers, and the text without the
/// brackets, which are the only ones in it.
fn left_by_070(typed: &str) -> TempWb {
    let t = with(typed);
    let bytes = {
        let sheets = t.wb.sheets();
        let mut book = sheets.model().unwrap().get_model().workbook.clone();
        for f in &mut book.worksheets[0].shared_formulas {
            *f = f.replace(['(', ')'], "");
        }
        ironcalc::base::Model::from_workbook(book, "en").unwrap().to_bytes()
    };
    t.wb.conn.execute("UPDATE _rf_sheets SET data = ?", duckdb::params![bytes]).unwrap();
    t
}

/// The brackets are gone from the file and nothing can bring them back. It opens with the numbers it
/// showed. The first change works out the formula as its text reads.
#[test]
fn a_file_that_lost_its_brackets_opens_as_it_was() {
    for (typed, left, kept, read) in [
        ("=($A$1+$B$1)%", "=$A$1+$B$1%", "0.05", "2.03"),
        ("=(A1+B1)%", "=A1+B1%", "0.05", "2.03"),
        ("=$A$1&($B$1=$C$1)", "=$A$1&$B$1=$C$1", "\"2TRUE\"", "false"),
    ] {
        let mut t = left_by_070(typed);
        for time in ["first", "second"] {
            t.reopen();
            assert_eq!((text(&t.wb, 0, 0, 4).as_str(), holds(&t.wb, 0, 0, 4).as_str()), (left, kept), "{typed}, opened the {time} time");
        }
        t.wb.set_sheet_cells(0, &[sheet_input(9, 0, "1")]).unwrap();
        assert_eq!((text(&t.wb, 0, 0, 4).as_str(), holds(&t.wb, 0, 0, 4).as_str()), (left, read), "{typed}, after a change");
    }
}

/// Typing the formula again is how a person repairs it. The list of the file still has the old text.
#[test]
fn a_formula_that_lost_its_brackets_is_repaired_by_typing_it_again() {
    for (typed, right) in [("=($A$1+$B$1)%", "0.05"), ("=(A1+B1)%", "0.05"), ("=$A$1&($B$1=$C$1)", "\"2TRUE\"")] {
        let mut t = left_by_070(typed);
        open_again_and_change(&mut t, 0);
        t.wb.set_sheet_cells(0, &[sheet_input(0, 4, typed)]).unwrap();
        for when in ["typed again", "opened again and a change"] {
            assert_eq!((text(&t.wb, 0, 0, 4).as_str(), holds(&t.wb, 0, 0, 4).as_str()), (typed, right), "{typed}, {when}");
            open_again_and_change(&mut t, 0);
        }
    }
}

/// A step keeps a mark of the text of its cells and is undone only while the mark fits. So a text that
/// 0.7.0 printed and that reads as it should must print the same, also where it has more brackets than
/// it needs.
#[test]
fn a_text_that_070_printed_prints_the_same() {
    let at = CellReferenceRC { sheet: "Calc".into(), row: 1, column: 5 };
    let mut parser = new_parser_english(vec!["Calc".into()], vec![], Default::default());
    let mut bad = Vec::new();
    for printed in [
        // More brackets than needed.
        "2^(-1)", "A1^(-B1)", "2^(B1%)", "A1^(SUM(A1:B1))", "(SUM(A1:B1))^2", "(A1^B1)^C1", "({1,2})^2",
        // As many as needed.
        "A1^(B1^C1)", "(A1*B1)^2", "(A1+B1)^C1", "(A1&B1)^2", "10-(A1-B1)", "A1-(B1+C1)", "A1/(B1*C1)", "A1*(B1/C1)", "(A1+B1)*C1", "-(A1+B1)", "1+(3<5)",
        // None.
        "A1+B1%", "A1&B1=C1", "A1=B1=C1", "A1+B1&C1", "A1&B1+C1", "-A1^2", "-A1%", "A1%^2", "A1*-B1", "A1+-B1", "A1-B1-C1", "A1*B1/C1", "A1%%", "--A1", "{1,2;3,4}+A1", "SUM(A1:B1)%",
    ] {
        let again = stringify::to_english_string(&parser.parse(printed, &at), &at);
        if again != printed {
            bad.push(format!("{printed} prints as {again}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

fn marks(t: &TempWb, step: u64) -> Vec<u8> {
    t.wb.conn.query_row("SELECT marks FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0)).unwrap()
}

fn last_step(wb: &Workbook) -> u64 {
    wb.steps(10).unwrap().undo.expect("a step to undo").step
}

/// The step typed a formula whose brackets 0.7.0 then lost; its mark is that of the text without them.
#[test]
fn a_step_of_070_is_undone_and_redone_as_typed() {
    let (typed, left) = ("=$A$1&($B$1=$C$1)", "=$A$1&$B$1=$C$1");
    let plain = with(left);
    let old = marks(&plain, last_step(&plain.wb));
    let mut t = left_by_070(typed);
    let step = last_step(&t.wb);
    t.wb.conn.execute("UPDATE _rf_steps SET marks = ? WHERE step = ?", duckdb::params![old, step as i64]).unwrap();
    t.reopen();
    assert_eq!(text(&t.wb, 0, 0, 4), left);
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    assert_eq!((text(&t.wb, 0, 0, 4), holds(&t.wb, 0, 0, 4)), (String::new(), String::new()), "undone");
    t.wb.undo_step(Some(step), true).unwrap().unwrap();
    assert_eq!((text(&t.wb, 0, 0, 4).as_str(), holds(&t.wb, 0, 0, 4).as_str()), (typed, "\"2TRUE\""), "redone");
}

/// Someone took the brackets away after the step: that is another formula, and undoing the step would
/// throw it away.
#[test]
fn a_step_is_not_undone_when_only_brackets_changed_since() {
    let mut t = with("=$A$1&($B$1=$C$1)");
    let step = last_step(&t.wb);
    t.wb.set_sheet_cells(0, &[sheet_input(0, 4, "=$A$1&$B$1=$C$1")]).unwrap();
    let e = t.wb.undo_step(Some(step), false).expect_err("the cell holds another formula now").to_string();
    assert!(e.contains("E1") && e.contains("changed since"), "{e}");
    assert_eq!((text(&t.wb, 0, 0, 4).as_str(), holds(&t.wb, 0, 0, 4).as_str()), ("=$A$1&$B$1=$C$1", "false"));
}
