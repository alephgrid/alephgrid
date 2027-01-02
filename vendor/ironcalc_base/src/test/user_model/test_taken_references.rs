#![allow(clippy::unwrap_used)]

//! Alephgrid patch: what formulas and names lose with deleted rows or columns comes back with them. See
//! `StepDiffs` in `user_model/steps.rs`.

use std::collections::BTreeSet;

use crate::test::user_model::util::new_empty_user_model;
use crate::{StepDiffs, StepReplayed, UserModel};

const DATA: u32 = 0;
const FRONT: u32 = 1;

/// Formulas of `Sheet1` in the row below the data, and of `Front`.
const FORMULAS: [(u32, i32, i32, &str); 6] = [
    (DATA, 9, 3, "=B2+B3"),
    (FRONT, 1, 1, "=Sheet1!B2"),
    (FRONT, 2, 1, "=SUM(Sheet1!B2:B4)"),
    (FRONT, 3, 1, "=SUM(Sheet1!$B$1:$B$2)"),
    (FRONT, 4, 1, "=SUM(Sheet1!B1:B5)"),
    (FRONT, 5, 1, "=SUM(part)"),
];

fn book<'a>() -> UserModel<'a> {
    let mut model = new_empty_user_model();
    model.new_sheet_called("Front").unwrap();
    for row in 1..=5 {
        model
            .set_user_input(DATA, row, 2, &format!("{}", 10 * row))
            .unwrap();
    }
    model
        .new_defined_name("part", None, "Sheet1!$B$2:$B$3")
        .unwrap();
    for (sheet, row, column, formula) in FORMULAS {
        model.set_user_input(sheet, row, column, formula).unwrap();
    }
    step(&mut model, |_| {});
    model
}

/// What a change did, as the host stores it and reads it again.
fn step(model: &mut UserModel, change: impl FnOnce(&mut UserModel)) -> StepDiffs {
    let before = model.sheet_ids();
    change(model);
    StepDiffs::from_bytes(&model.take_step(before).to_bytes()).unwrap()
}

/// All formulas with what they show, and the names.
fn told(model: &UserModel) -> Vec<String> {
    let mut out = Vec::new();
    for sheet in 0..model.sheet_ids().len() as u32 {
        for row in 1..=12 {
            for column in 1..=4 {
                let text = model.get_cell_content(sheet, row, column).unwrap();
                if text.starts_with('=') {
                    let shown = model.get_formatted_cell_value(sheet, row, column).unwrap();
                    out.push(format!("{sheet} {row} {column} {text} {shown}"));
                }
            }
        }
    }
    let names = model.get_defined_name_list();
    out.extend(
        names
            .into_iter()
            .map(|(name, _, formula)| format!("{name} {formula}")),
    );
    out
}

/// Undoes or redoes a step, and gives it as it is from then on.
fn replay(model: &mut UserModel, step: StepDiffs, undo: bool) -> StepDiffs {
    let StepReplayed { step: new, .. } = model.replay_lines(&step, undo, &[], true).unwrap();
    StepDiffs::from_bytes(&new.unwrap_or(step).to_bytes()).unwrap()
}

#[test]
fn what_a_deletion_takes_comes_back() {
    let deletions: [(&str, fn(&mut UserModel)); 4] = [
        ("row 2", |m| m.delete_rows(DATA, 2, 1).unwrap()),
        ("rows 2 to 4", |m| m.delete_rows(DATA, 2, 3).unwrap()),
        ("column B", |m| m.delete_columns(DATA, 2, 1).unwrap()),
        ("two, one after the other", |m| {
            m.delete_rows(DATA, 2, 1).unwrap();
            m.delete_rows(DATA, 2, 1).unwrap();
        }),
    ];
    for (what, deletion) in deletions {
        let mut model = book();
        let before = told(&model);
        let mut done = step(&mut model, deletion);
        let after = told(&model);
        assert_ne!(before, after, "{what}");
        for round in 0..2 {
            done = replay(&mut model, done, true);
            assert_eq!(told(&model), before, "{what}, undone, round {round}");
            done = replay(&mut model, done, false);
            assert_eq!(told(&model), after, "{what}, redone, round {round}");
        }
    }
}

#[test]
fn the_engines_own_undo_brings_it_back_too() {
    let mut model = book();
    let before = told(&model);
    model.delete_rows(DATA, 2, 1).unwrap();
    let after = told(&model);
    for _ in 0..2 {
        model.undo().unwrap();
        assert_eq!(told(&model), before);
        model.redo().unwrap();
        assert_eq!(told(&model), after);
    }
}

#[test]
fn kept_formulas_are_no_cells_that_the_step_changed() {
    let mut model = book();
    let done = step(&mut model, |m| m.delete_rows(DATA, 2, 1).unwrap());
    let foot = done.footprint();
    let (data, front) = (model.sheet_ids()[0], model.sheet_ids()[1]);
    assert!(done.cells().is_empty());
    assert_eq!(foot.touched, BTreeSet::from([data]));
    assert_eq!(foot.kept, BTreeSet::from([data, front]));
    assert!(foot.followed && !foot.names && !foot.formulas);
}

#[test]
fn rows_put_in_take_formulas_along_when_they_go() {
    let mut model = book();
    let done = step(&mut model, |m| m.insert_rows(DATA, 3, 1).unwrap());
    // Written since, also on a sheet that is new.
    model.set_user_input(FRONT, 7, 1, "=Sheet1!B3+1").unwrap();
    model.new_sheet_called("New").unwrap();
    model.set_user_input(2, 1, 1, "=SUM(Sheet1!B3:B4)").unwrap();
    model
        .new_defined_name("fresh", None, "Sheet1!$B$3")
        .unwrap();
    step(&mut model, |_| {});
    let with = told(&model);
    let undone = replay(&mut model, done, true);
    let without = told(&model);
    assert!(
        without.contains(&"1 7 1 =#REF!+1 #REF!".to_string()),
        "{without:?}"
    );
    assert!(
        without.contains(&"2 1 1 =SUM(Sheet1!B3:B3) 30".to_string()),
        "{without:?}"
    );
    assert!(without.contains(&"fresh #REF!".to_string()), "{without:?}");
    let done = replay(&mut model, undone, false);
    assert_eq!(told(&model), with);
    replay(&mut model, done, true);
    assert_eq!(told(&model), without);
}

#[test]
fn a_formula_that_fills_cells_fills_as_many_again() {
    let mut model = book();
    model.set_user_input(FRONT, 1, 3, "=Sheet1!B2:B4").unwrap();
    model.set_user_input(FRONT, 4, 3, "below").unwrap();
    step(&mut model, |_| {});
    let filled = |model: &UserModel| {
        [1, 2, 3, 4].map(|row| model.get_formatted_cell_value(FRONT, row, 3).unwrap())
    };
    let before = filled(&model);
    assert_eq!(before, ["20", "30", "40", "below"]);
    // The last row of the range, and the first.
    for (row, left) in [
        (4, ["20", "30", "", "below"]),
        (2, ["30", "40", "", "below"]),
    ] {
        let mut done = step(&mut model, |m| m.delete_rows(DATA, row, 1).unwrap());
        for _ in 0..2 {
            assert_eq!(filled(&model), left);
            done = replay(&mut model, done, true);
            assert_eq!(filled(&model), before);
            done = replay(&mut model, done, false);
        }
        replay(&mut model, done, true);
    }
}

#[test]
fn a_step_that_earlier_versions_refuse() {
    let mut model = book();
    let before = told(&model);
    let refused = StepDiffs::not_for_earlier_versions();
    assert!(refused.is_not_for_earlier_versions());
    // It says nothing, and nothing undoes it.
    assert!(refused.cells().is_empty() && refused.lines().is_empty() && refused.kept().is_empty());
    assert_eq!(refused.footprint(), Default::default());
    assert!(model.replay_step(&refused, true, &[]).is_err());
    assert!(model.replay_step(&refused, false, &[]).is_err());
    assert_eq!(told(&model), before);
}
