#![allow(clippy::unwrap_used)]
//! A formula is stored as the text it prints as, so the text must parse to the same formula, on every
//! path that prints one and types it again. Alephgrid runs the same set through its own workbook in
//! `crates/alephgrid-core/src/tests/formulaprint.rs`.

use std::collections::HashMap;

use crate::cell::CellValue;
use crate::cf_types::{CfRule, CfRuleInput};
use crate::expressions::lexer::LexerMode;
use crate::expressions::parser::stringify::{
    to_english_string, to_excel_string, to_rc_format, to_string_displaced, DisplaceData,
};
use crate::expressions::parser::{new_parser_english, Node};
use crate::expressions::types::{Area, CellReferenceRC};
use crate::language::get_default_language;
use crate::locale::get_default_locale;
use crate::test::user_model::util::new_empty_user_model;
use crate::UserModel;

const OPERATORS: [&str; 12] = [
    "=", "<>", "<", ">", "<=", ">=", "&", "+", "-", "*", "/", "^",
];

/// What stands before and after the inner part: every operator at either side, and the signs.
fn around(c: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for o in OPERATORS {
        out.push((String::new(), format!("{o}{c}")));
        out.push((format!("{c}{o}"), String::new()));
    }
    for (before, after) in [("-", ""), ("+", ""), ("", "%")] {
        out.push((before.to_string(), after.to_string()));
    }
    out
}

/// A formula with one operator inside another, and the same sum in two cells. Each of those two
/// has one operator, so no bracket can be lost there: the second says what the formula means.
struct Made {
    typed: String,
    first: String,
    second: String,
}

fn made(a: &str, b: &str, c: &str, step: &str) -> Vec<Made> {
    let mut within: Vec<String> = OPERATORS.iter().map(|o| format!("{a}{o}{b}")).collect();
    within.extend([format!("-{a}"), format!("+{a}"), format!("{a}%")]);
    let mut out = Vec::new();
    for inner in &within {
        for (before, after) in around(c) {
            out.push(Made {
                typed: format!("={before}({inner}){after}"),
                first: format!("={inner}"),
                second: format!("={before}{step}{after}"),
            });
        }
    }
    out
}

/// One operator in another in a third, in the four forms a formula is printed in.
#[test]
fn what_is_printed_parses_to_the_same_formula() {
    let at = CellReferenceRC {
        sheet: "Sheet1".to_string(),
        row: 7,
        column: 9,
    };
    let sheets = || vec!["Sheet1".to_string()];
    let mut shown = new_parser_english(sheets(), vec![], HashMap::new());
    let mut stored = new_parser_english(sheets(), vec![], HashMap::new());
    stored.set_lexer_mode(LexerMode::R1C1);
    let two: Vec<String> = made("A1", "$B$1", "C$1", "")
        .into_iter()
        .map(|m| m.typed[1..].to_string())
        .collect();
    let mut all = two.clone();
    for inner in &two {
        for (before, after) in around("$D1") {
            all.push(format!("{before}({inner}){after}"));
        }
    }
    let mut bad = Vec::new();
    for typed in &all {
        let node = shown.parse(typed, &at);
        assert!(
            !matches!(node, Node::ParseErrorKind { .. }),
            "{typed} is not a formula"
        );
        // A row that is far below: no address changes.
        let moved = to_string_displaced(
            &node,
            &at,
            &DisplaceData::Row {
                sheet: 0,
                row: 1000,
                delta: 1,
            },
            get_default_locale(),
            get_default_language(),
        );
        for (form, print) in [
            ("shown", to_english_string(&node, &at)),
            ("in a file", to_excel_string(&node, &at)),
            ("after a line change", moved),
        ] {
            if shown.parse(&print, &at) != node {
                bad.push(format!("{typed} is {form} as {print}"));
            }
        }
        let print = to_rc_format(&node);
        if stored.parse(&print, &at) != node {
            bad.push(format!("{typed} is stored as {print}"));
        }
    }
    assert!(
        bad.is_empty(),
        "{} wrong, as {:#?}",
        bad.len(),
        &bad[..bad.len().min(12)]
    );
}

fn holds(model: &UserModel, sheet: u32, row: i32, column: i32) -> String {
    match model
        .get_model()
        .get_cell_value_by_index(sheet, row, column)
        .unwrap()
    {
        CellValue::Number(n) => format!("{n}"),
        CellValue::String(t) => format!("{t:?}"),
        CellValue::Boolean(b) => format!("{b}"),
        CellValue::None => String::new(),
    }
}

/// Every made formula, with fixed addresses and without, in column D of its own row of the first
/// sheet. The second sheet is empty. No two rows have the same R1C1 text, so that none gets the
/// meaning of another.
fn filled<'a>() -> (UserModel<'a>, Vec<String>, Vec<String>) {
    let count = made("", "", "", "").len();
    let mut model = new_empty_user_model();
    model.new_sheet().unwrap();
    model.set_selected_sheet(0).unwrap();
    model.pause_evaluation();
    let free_rows = made("A1", "B1", "C1", "@@");
    let mut typed = Vec::new();
    for k in 0..count * 2 {
        let row = k as i32 + 1;
        for (column, value) in ["2", "3", "3"].iter().enumerate() {
            model
                .set_user_input(0, row, column as i32 + 1, value)
                .unwrap();
        }
        let (formula, first, second) = if k < count {
            let m = made(
                &format!("$A${row}"),
                &format!("$B${row}"),
                &format!("$C${row}"),
                &format!("$E${row}"),
            )
            .swap_remove(k);
            (m.typed, m.first, m.second)
        } else {
            let m = &free_rows[k - count];
            let second = m.second.replace("@@", &format!("E{row}"));
            (m.typed.clone(), m.first.clone(), second)
        };
        for (column, text) in [(4, &formula), (5, &first), (6, &second)] {
            model.set_user_input(0, row, column, text).unwrap();
        }
        typed.push(formula);
    }
    model.resume_evaluation();
    model.evaluate();
    let right = (1..=count as i32 * 2)
        .map(|row| holds(&model, 0, row, 6))
        .collect();
    (model, typed, right)
}

fn select(model: &mut UserModel, sheet: u32, range: (i32, i32, i32, i32)) {
    model.set_selected_sheet(sheet).unwrap();
    model.set_selected_cell(range.0, range.1).unwrap();
    model
        .set_selected_range(range.0, range.1, range.2, range.3)
        .unwrap();
}

fn carry(
    model: &mut UserModel,
    range: (i32, i32, i32, i32),
    sheet: u32,
    at: (i32, i32),
    cut: bool,
) {
    select(model, 0, range);
    let copied = model.copy_to_clipboard().unwrap();
    model.set_selected_sheet(sheet).unwrap();
    model.set_selected_cell(at.0, at.1).unwrap();
    model
        .paste_from_clipboard(0, range, &copied.data, cut)
        .unwrap();
}

/// What is done, then where the formulas are after it: sheet, rows down, columns to the right.
type Way = (&'static str, fn(&mut UserModel), (u32, i32, i32));

const LAST: i32 = 810;

#[test]
fn every_formula_keeps_its_value_on_every_path() {
    let ways: [Way; 17] = [
        ("nothing", |_| {}, (0, 0, 0)),
        ("a row put in", |m| m.insert_rows(0, 1, 1).unwrap(), (0, 1, 0)),
        ("a column put in", |m| m.insert_columns(0, 1, 1).unwrap(), (0, 0, 1)),
        (
            "a row put in and deleted",
            |m| {
                m.insert_rows(0, 1, 1).unwrap();
                m.delete_rows(0, 1, 1).unwrap();
            },
            (0, 0, 0),
        ),
        (
            "a column put in and deleted",
            |m| {
                m.insert_columns(0, 1, 1).unwrap();
                m.delete_columns(0, 1, 1).unwrap();
            },
            (0, 0, 0),
        ),
        (
            "an empty row moved to the top",
            |m| m.move_rows_action(0, LAST + 1, 1, -LAST).unwrap(),
            (0, 1, 0),
        ),
        (
            "an empty column moved to the front",
            |m| m.move_columns_action(0, 7, 1, -6).unwrap(),
            (0, 0, 1),
        ),
        ("a new sheet", |m| m.new_sheet().unwrap(), (0, 0, 0)),
        ("the sheet renamed", |m| m.rename_sheet(0, "Sums").unwrap(), (0, 0, 0)),
        ("the sheet copied", |m| m.duplicate_sheet(0).unwrap(), (1, 0, 0)),
        ("the sheet moved", |m| m.move_sheet(0, 1).unwrap(), (1, 0, 0)),
        ("another sheet deleted", |m| m.delete_sheet(1).unwrap(), (0, 0, 0)),
        (
            "a name defined",
            |m| m.new_defined_name("Rate", None, "Sheet1!$A$1").unwrap(),
            (0, 0, 0),
        ),
        (
            "a cell nobody reads cut",
            |m| {
                m.set_user_input(0, 1, 20, "9").unwrap();
                carry(m, (1, 20, 1, 20), 0, (9, 20), true);
            },
            (0, 0, 0),
        ),
        (
            "all cells cut to another place",
            |m| carry(m, (1, 1, LAST, 6), 0, (1, 11), true),
            (0, 0, 10),
        ),
        (
            "all cells cut to another sheet",
            |m| carry(m, (1, 1, LAST, 6), 1, (1, 1), true),
            (1, 0, 0),
        ),
        (
            "all cells copied to another sheet",
            |m| carry(m, (1, 1, LAST, 6), 1, (1, 1), false),
            (1, 0, 0),
        ),
    ];
    let mut bad = Vec::new();
    for (name, act, (sheet, down, right)) in ways {
        let (mut model, typed, want) = filled();
        assert_eq!(typed.len() as i32, LAST);
        act(&mut model);
        // Opened again, the formulas come from their text.
        let mut again = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
        again.evaluate();
        for (when, m) in [("at once", &model), ("opened again", &again)] {
            let wrong: Vec<String> = typed
                .iter()
                .zip(&want)
                .enumerate()
                .filter_map(|(k, (formula, want))| {
                    let (row, column) = (k as i32 + 1 + down, 4 + right);
                    let got = holds(m, sheet, row, column);
                    (got != *want).then(|| {
                        let text = m.get_cell_content(sheet, row, column).unwrap();
                        format!("{formula} reads {text} and gives {got}, right is {want}")
                    })
                })
                .collect();
            if !wrong.is_empty() {
                bad.push(format!(
                    "{name}, {when}: {} of {LAST} wrong, as {}",
                    wrong.len(),
                    wrong[..wrong.len().min(3)].join("; ")
                ));
            }
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

/// Each formula in a column of row 1, drawn down by the fill handle over two rows that have the
/// same inputs.
#[test]
fn every_formula_keeps_its_value_when_drawn_down() {
    let formulas = made("A1", "B1", "C1", "");
    let mut model = new_empty_user_model();
    model.pause_evaluation();
    for row in 1..=3 {
        for (column, value) in ["2", "3", "3"].iter().enumerate() {
            model
                .set_user_input(0, row, column as i32 + 1, value)
                .unwrap();
        }
    }
    for (k, m) in formulas.iter().enumerate() {
        model.set_user_input(0, 1, 5 + k as i32, &m.typed).unwrap();
    }
    model.resume_evaluation();
    model.evaluate();
    let source = Area {
        sheet: 0,
        row: 1,
        column: 5,
        width: formulas.len() as i32,
        height: 1,
    };
    let right: Vec<String> = (0..source.width)
        .map(|k| holds(&model, 0, 1, 5 + k))
        .collect();
    model.auto_fill_rows(&source, 3).unwrap();
    let mut again = UserModel::from_bytes(&model.to_bytes(), "en").unwrap();
    again.evaluate();
    let mut bad = Vec::new();
    for (when, m) in [("at once", &model), ("opened again", &again)] {
        for row in 1..=3 {
            for k in 0..source.width {
                let got = holds(m, 0, row, 5 + k);
                if got != right[k as usize] {
                    let text = m.get_cell_content(0, row, 5 + k).unwrap();
                    bad.push(format!("{when}, row {row}: {} reads {text}", formulas[k as usize].typed));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} wrong, as {:#?}",
        bad.len(),
        &bad[..bad.len().min(6)]
    );
}

/// Names and colour rules keep their formula as text too.
#[test]
fn names_and_colour_rules_keep_their_brackets() {
    let mut model = new_empty_user_model();
    model
        .new_defined_name("SHARE", None, "LAMBDA(x,(x+1)%)")
        .unwrap();
    model.set_user_input(0, 1, 1, "=SHARE(4)").unwrap();
    assert_eq!(holds(&model, 0, 1, 1), "0.05");

    let rule = CfRuleInput::Formula {
        formula: "=$B1&($C1=$D1)".to_string(),
        format: Default::default(),
        stop_if_true: false,
    };
    model.add_conditional_formatting(0, "F1:F3", rule).unwrap();
    let text = |model: &UserModel| match &model.get_conditional_formatting_list(0).unwrap()[0].cf_rule
    {
        CfRule::Formula { formula, .. } => formula.trim_start_matches('=').to_string(),
        other => format!("{other:?}"),
    };
    assert_eq!(text(&model), "$B1&($C1=$D1)");
    model.insert_columns(0, 1, 1).unwrap();
    assert_eq!(text(&model), "$C1&($D1=$E1)", "after a column before");
    model.set_user_input(0, 1, 20, "9").unwrap();
    carry(&mut model, (1, 20, 1, 20), 0, (9, 20), true);
    assert_eq!(text(&model), "$C1&($D1=$E1)", "after a cut of a cell it does not read");
}

/// A cut rewrites the addresses of the formulas that read the cell, and nothing else.
#[test]
fn a_cut_changes_addresses_only() {
    for (typed, after) in [
        ("=10-(A1-B1)", "=10-(A9-B1)"),
        ("=(A1+B1)%", "=(A9+B1)%"),
        ("=SUM({1,2;3,4})", "=SUM({1,2;3,4})"),
        ("=SUM(A1*{1,2;3,4})", "=SUM(A9*{1,2;3,4})"),
        ("=LAMBDA(x,[y],x+A1)(1)", "=LAMBDA(x,[y],x+A9)(1)"),
    ] {
        for (column, want) in [(20, typed), (1, after)] {
            let mut model = new_empty_user_model();
            for (c, value) in [(1, "2"), (2, "3"), (20, "9")] {
                model.set_user_input(0, 1, c, value).unwrap();
            }
            model.set_user_input(0, 1, 5, typed).unwrap();
            let value = holds(&model, 0, 1, 5);
            carry(&mut model, (1, column, 1, column), 0, (9, column), true);
            assert_eq!(model.get_cell_content(0, 1, 5).unwrap(), want);
            assert_eq!(holds(&model, 0, 1, 5), value, "{typed}");
        }
    }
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
fn misplaced(
    model: &UserModel,
    when: &str,
    sheet: u32,
    (down, right): (i32, i32),
) -> Vec<String> {
    let (home, away) = if sheet == 0 { ("", "") } else { ("Sheet1!", "Sheet2!") };
    let (cells, sum) = block(down, right, home, away);
    let mut want: Vec<(u32, i32, i32, String, &str)> = cells
        .into_iter()
        .zip(BLOCK_HOLDS)
        .map(|((row, column, text), value)| (sheet, row + down, column + right, text, value))
        .collect();
    want.push((0, 8, 1, sum, BLOCK_SUM));
    // The cells that the block left are empty.
    for row in 4..=6 {
        for column in 4..=6 {
            if !want.iter().any(|w| (w.0, w.1, w.2) == (0, row, column)) {
                want.push((0, row, column, String::new(), ""));
            }
        }
    }
    want.iter()
        .filter_map(|(sheet, row, column, text, value)| {
            let got = (
                model.get_cell_content(*sheet, *row, *column).unwrap(),
                holds(model, *sheet, *row, *column),
            );
            (got.0 != *text || got.1 != *value).then(|| {
                format!("{when}: row {row}, column {column} is {got:?}, right is {text} with {value}")
            })
        })
        .collect()
}

/// The paste comes before the other formulas are looked at, and the target can cover a part of the
/// source. In each direction and on both axes, and at the same place of another sheet.
#[test]
fn a_cut_over_part_of_itself_moves_addresses_once() {
    let mut ways: Vec<(u32, i32, i32)> = (-2..=2)
        .flat_map(|down| (-2..=2).map(move |right| (0, down, right)))
        .filter(|way| *way != (0, 0, 0))
        .collect();
    ways.extend([(1, 0, 0), (1, 1, -1)]);
    let mut bad = Vec::new();
    for (sheet, down, right) in ways {
        let mut model = new_empty_user_model();
        model.new_sheet().unwrap();
        let (cells, sum) = block(0, 0, "", "");
        model.set_user_input(0, 1, 1, "7").unwrap();
        for (row, column, text) in &cells {
            model.set_user_input(0, *row, *column, text).unwrap();
        }
        model.set_user_input(0, 8, 1, &sum).unwrap();
        assert_eq!(misplaced(&model, "as typed", 0, (0, 0)), Vec::<String>::new());

        let name = format!("to sheet {sheet}, {down} down, {right} right");
        let at = (4 + down, 4 + right);
        carry(&mut model, (4, 4, 6, 6), sheet, at, true);
        bad.extend(misplaced(&model, &name, sheet, (down, right)));
        model.undo().unwrap();
        bad.extend(misplaced(&model, &format!("{name}, undone"), 0, (0, 0)));
        model.redo().unwrap();
        bad.extend(misplaced(&model, &format!("{name}, redone"), sheet, (down, right)));
    }
    assert!(bad.is_empty(), "{} wrong\n{}", bad.len(), bad.join("\n"));
}

/// Two blocks as people have them: one row moved by a column, one column moved by two rows.
#[test]
fn a_row_moved_by_one_column_and_a_column_moved_by_two_rows() {
    let mut model = new_empty_user_model();
    for (column, text) in [(6, "1"), (7, "2"), (8, "=F1*100")] {
        model.set_user_input(0, 1, column, text).unwrap();
    }
    for (row, text) in [(1, "10"), (2, "20"), (3, "30"), (4, "=A2*1"), (5, "=SUM(A1:A2)")] {
        model.set_user_input(0, row, 1, text).unwrap();
    }
    carry(&mut model, (1, 6, 1, 8), 0, (1, 7), true);
    carry(&mut model, (1, 1, 5, 1), 0, (3, 1), true);
    let got = |row, column| {
        (
            model.get_cell_content(0, row, column).unwrap(),
            holds(&model, 0, row, column),
        )
    };
    let want = |text: &str, value: &str| (text.to_string(), value.to_string());
    assert_eq!(
        [got(1, 9), got(6, 1), got(7, 1)],
        [want("=G1*100", "100"), want("=A4*1", "20"), want("=SUM(A3:A4)", "30")]
    );
}
