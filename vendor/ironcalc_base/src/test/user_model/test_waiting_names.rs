#![allow(clippy::unwrap_used)]

//! Alephgrid patch: what said the name of a sheet before the sheet got it, and what goes along when
//! undo takes that name back. See `waiting.rs`.

use std::collections::BTreeSet;

use crate::new_empty::copy_name;
use crate::test::user_model::util::new_empty_user_model;
use crate::{Along, NameGiven, StepDiffs, StepSheet, UserModel, WaitingFormula, WaitingName};

/// The stable ids of the sheets in [`book`].
const REPORT: u32 = 1;
const FRONT: u32 = 3;

/// The formulas of `Front`.
const FORMULAS: [(i32, i32, &str); 5] = [
    (1, 1, "=Report!A1*2"),
    (2, 1, "=Other!A1*3"),
    (3, 1, "=Report!A1+Other!A1"),
    // One formula in two cells.
    (1, 2, "=Report!A1+1"),
    (2, 2, "=Report!A2+1"),
];

/// `Report` and `Other` hold a number. `Front` reads both, and so do two names.
fn book<'a>() -> UserModel<'a> {
    let mut model = new_empty_user_model();
    model.rename_sheet(0, "Report").unwrap();
    model.new_sheet_called("Other").unwrap();
    model.new_sheet_called("Front").unwrap();
    model.set_user_input(0, 1, 1, "7").unwrap();
    model.set_user_input(1, 1, 1, "500").unwrap();
    model
        .new_defined_name("factor", None, "Report!$A$1")
        .unwrap();
    model
        .new_defined_name("both", None, "LAMBDA(n,n*Report!$A$1+Other!$A$1)")
        .unwrap();
    for (row, column, formula) in FORMULAS {
        model.set_user_input(2, row, column, formula).unwrap();
    }
    step(&mut model, |_| {});
    model
}

/// What a change did, as the host keeps it, with what said the names before that it gave to sheets.
fn step(model: &mut UserModel, change: impl FnOnce(&mut UserModel)) -> (StepDiffs, Vec<NameGiven>) {
    let before = model.sheet_ids();
    change(model);
    (model.take_step(before), model.take_names_given())
}

fn tabs(model: &UserModel) -> Vec<String> {
    let sheets = model.get_worksheets_properties();
    sheets.into_iter().map(|sheet| sheet.name).collect()
}

/// What the cells of [`FORMULAS`] say now.
fn front(model: &UserModel) -> Vec<String> {
    let sheet = tabs(model).iter().position(|name| name == "Front").unwrap() as u32;
    FORMULAS
        .iter()
        .map(|(row, column, _)| model.get_cell_content(sheet, *row, *column).unwrap())
        .collect()
}

fn as_typed() -> Vec<&'static str> {
    FORMULAS.iter().map(|(.., formula)| *formula).collect()
}

fn names(model: &UserModel) -> Vec<String> {
    let names = model.get_defined_name_list();
    names.into_iter().map(|(.., formula)| formula).collect()
}

/// `Report` is deleted, and `Other` gets its name.
fn taken<'a>() -> (UserModel<'a>, StepDiffs, NameGiven) {
    let mut model = book();
    step(&mut model, |m| m.delete_sheet(0).unwrap());
    let (renamed, mut given) = step(&mut model, |m| m.rename_sheet(0, "Report").unwrap());
    assert_eq!((renamed.renames(), given.len()), (1, 1));
    (model, renamed, given.remove(0))
}

#[test]
fn a_new_name_tells_what_said_it_before() {
    let (model, _, given) = taken();
    assert_eq!(
        front(&model),
        [
            "=Report!A1*2",
            "=Report!A1*3",
            "=Report!A1+Report!A1",
            "=Report!A1+1",
            "=Report!A2+1"
        ]
    );
    let formula = |formula, of, cells: &[(i32, i32, i32)]| WaitingFormula {
        sheet: FRONT,
        formula,
        at: vec![0],
        of,
        cells: cells.to_vec(),
    };
    let name = |name: &str, of| WaitingName {
        sheet: None,
        name: name.to_string(),
        at: vec![0],
        of,
    };
    let right = NameGiven {
        formulas: vec![
            formula(0, 1, &[(1, 1, 1)]),
            formula(2, 2, &[(3, 1, 1)]),
            formula(3, 1, &[(1, 2, 2)]),
        ],
        names: vec![name("factor", 1), name("both", 2)],
    };
    assert_eq!(given, right);
}

#[test]
fn the_way_back_leaves_that_alone() {
    let (mut model, renamed, given) = taken();
    let along = [Along::But(&given)];
    // Nothing said `Other` while no sheet was called that.
    assert_eq!(
        model.replay_step(&renamed, true, &along).unwrap(),
        [NameGiven::default()]
    );
    assert_eq!(front(&model), as_typed());
    assert_eq!(
        names(&model),
        ["Report!$A$1", "LAMBDA(n,n*Report!$A$1+Other!$A$1)"]
    );
    assert_eq!(model.get_formatted_cell_value(1, 1, 1).unwrap(), "#REF!");
    assert_eq!(model.get_formatted_cell_value(1, 2, 1).unwrap(), "1500");

    // Forward again, and the same is told.
    let again = model.replay_step(&renamed, false, &[]).unwrap();
    assert_eq!(again, std::slice::from_ref(&given));
    // Without it all goes along, and the first formula reads the other sheet.
    model.replay_step(&renamed, true, &[]).unwrap();
    assert_eq!(front(&model)[0], "=Other!A1*2");
    assert_eq!(names(&model)[0], "Other!$A$1");
}

/// A formula that was typed over stays in the list of its sheet, and a step can bring it back.
#[test]
fn a_formula_that_no_cell_holds() {
    let mut model = book();
    step(&mut model, |m| m.delete_sheet(0).unwrap());
    let (typed, _) = step(&mut model, |m| m.set_user_input(1, 1, 1, "typed").unwrap());
    let (renamed, given) = step(&mut model, |m| m.rename_sheet(0, "Report").unwrap());
    let first = &given[0].formulas[0];
    assert_eq!((first.formula, first.cells.len()), (0, 0));
    model
        .replay_step(&renamed, true, &[Along::But(&given[0])])
        .unwrap();
    model.replay_step(&typed, true, &[]).unwrap();
    assert_eq!(front(&model), as_typed());
}

/// Cells share a formula when it says the same. Typed after the sheet got the name, it means that sheet.
#[test]
fn cells_that_share_a_formula_part() {
    let (mut model, renamed, given) = taken();
    step(&mut model, |m| {
        m.set_user_input(1, 3, 2, "=Report!A3+1").unwrap();
    });
    assert_eq!(model.model.workbook.worksheets[1].shared_formulas.len(), 4);
    model
        .replay_step(&renamed, true, &[Along::But(&given)])
        .unwrap();
    assert_eq!(front(&model), as_typed());
    assert_eq!(model.get_cell_content(1, 3, 2).unwrap(), "=Other!A3+1");
}

/// The host puts a reference of its own in the place of a formula that reads one of its Tables, and no step
/// says so. The formula comes back, also one that fills cells below it.
#[test]
fn a_formula_that_the_host_replaced() {
    let mut model = book();
    let two = "=Report!A1:A2*2";
    step(&mut model, |m| m.set_user_input(2, 1, 4, two).unwrap());
    step(&mut model, |m| m.delete_sheet(0).unwrap());
    let (renamed, given) = step(&mut model, |m| m.rename_sheet(0, "Report").unwrap());
    let host = model.ensure_unrecorded_sheet("_rf_links").unwrap();
    model.set_unrecorded_input(host, 1, 1, "5").unwrap();
    model.set_unrecorded_input(host, 2, 1, "6").unwrap();
    for (row, column) in [(1, 1), (3, 1), (2, 2)] {
        model.set_unrecorded_input(1, row, column, "=_rf_links!$A$1").unwrap();
    }
    model.set_unrecorded_input(1, 1, 4, "=_rf_links!$A$1:$A$2").unwrap();
    assert_eq!(model.get_formatted_cell_value(1, 2, 4).unwrap(), "6");

    let along = [Along::But(&given[0])];
    model.replay_step(&renamed, true, &along).unwrap();
    assert_eq!(front(&model), as_typed());
    assert_eq!(model.get_cell_content(1, 1, 4).unwrap(), two);
    assert_eq!(model.get_formatted_cell_value(1, 2, 2).unwrap(), "#REF!");
    assert_eq!(model.get_formatted_cell_value(1, 2, 4).unwrap(), "");
}

/// The host looks at its own steps first. Something that it missed is an error, and no wrong formula.
#[test]
fn what_was_changed_since_is_an_error() {
    let changes: [fn(&mut UserModel) -> Result<(), String>; 3] = [
        |m| m.set_user_input(1, 1, 2, "5"),
        |m| m.insert_rows(1, 1, 1),
        |m| m.delete_defined_name("factor", None),
    ];
    for change in changes {
        let (mut model, renamed, given) = taken();
        step(&mut model, |m| change(m).unwrap());
        assert_eq!(
            model.replay_step(&renamed, true, &[Along::But(&given)]),
            Err("formulas that read “Report” were changed since".to_string())
        );
    }
}

/// A span of sheets has two names, and each of them can have waited. When both are the same now, the
/// engine reads one sheet, and the way back still knows them apart.
#[test]
fn either_end_of_a_span() {
    let mut model = book();
    step(&mut model, |m| {
        m.set_user_input(2, 5, 1, "=SUM(Away:Other!A1)").unwrap();
        m.new_defined_name("span", None, "LAMBDA(n,n*SUM(Report:Other!$A$1))")
            .unwrap();
    });
    let (renamed, given) = step(&mut model, |m| m.rename_sheet(1, "Away").unwrap());
    let waits = WaitingFormula {
        sheet: FRONT,
        formula: 4,
        at: vec![0],
        of: 2,
        cells: vec![(5, 1, 1)],
    };
    assert_eq!(given[0].formulas, [waits]);
    assert!(given[0].names.is_empty());
    assert_eq!(model.get_formatted_cell_value(2, 5, 1).unwrap(), "500");
    assert_eq!(names(&model)[2], "LAMBDA(n,n*SUM(Report:Away!$A$1))");

    model
        .replay_step(&renamed, true, &[Along::But(&given[0])])
        .unwrap();
    assert_eq!(
        model.get_cell_content(2, 5, 1).unwrap(),
        "=SUM(Away:Other!A1)"
    );
    assert_eq!(names(&model)[2], "LAMBDA(n,n*SUM(Report:Other!$A$1))");
}

/// A step adds a sheet and renames it. Undo takes it away, and what read it waits for the next sheet of
/// that name.
#[test]
fn nothing_goes_along_with_a_sheet_that_goes() {
    let mut model = book();
    step(&mut model, |m| m.delete_sheet(0).unwrap());
    let (added, given) = step(&mut model, |m| {
        m.new_sheet_called("First").unwrap();
        m.rename_sheet(2, "Report").unwrap();
    });
    for _ in 0..2 {
        assert_eq!(front(&model), as_typed());
        assert_eq!(model.get_formatted_cell_value(1, 1, 1).unwrap(), "0");
        model.replay_step(&added, true, &[Along::Nothing]).unwrap();
        assert_eq!(front(&model), as_typed());
        assert_eq!(model.get_formatted_cell_value(1, 1, 1).unwrap(), "#REF!");
        let again = model.replay_step(&added, false, &[Along::Nothing]);
        assert_eq!(again.as_ref(), Ok(&given));
    }
    model.replay_step(&added, true, &[]).unwrap();
    assert_eq!(front(&model)[0], "=First!A1*2");
}

/// The names of a deleted sheet wait with it. Before it comes back, the host says what the sheets that
/// they name are called now.
#[test]
fn the_names_of_a_deleted_sheet() {
    let mut model = book();
    step(&mut model, |m| {
        m.new_sheet_called("Calc").unwrap();
        m.new_defined_name("mine", Some(3), "LAMBDA(n,n*Report!$A$1+Other!$A$1)")
            .unwrap();
        m.set_user_input(3, 1, 1, "=mine(2)").unwrap();
    });
    let calc = model.sheet_ids()[3];
    let (gone, _) = step(&mut model, |m| m.delete_sheet(3).unwrap());
    // `Report` and `Other` change names.
    for (sheet, name) in [(0, "Between"), (1, "Report"), (0, "Other")] {
        let (_, given) = step(&mut model, |m| m.rename_sheet(sheet, name).unwrap());
        assert_eq!(given, [NameGiven::default()]);
    }
    assert_eq!(names(&model)[1], "LAMBDA(n,n*Other!$A$1+Report!$A$1)");
    assert_eq!(names(&model)[2], "LAMBDA(n,n*Report!$A$1+Other!$A$1)");
    let called = [("Report", "Other"), ("Other", "Report")];
    model.names_say(
        calc,
        &called.map(|(was, now)| (was.to_string(), now.to_string())),
    );
    model.replay_step(&gone, true, &[]).unwrap();
    assert_eq!(names(&model)[2], "LAMBDA(n,n*Other!$A$1+Report!$A$1)");
    assert_eq!(model.get_formatted_cell_value(3, 1, 1).unwrap(), "514");
}

/// The host adds a sheet for itself when it needs one, and no step says so. It is no reason to refuse
/// that a sheet goes back to its place.
#[test]
fn a_moved_sheet_beside_one_of_the_host() {
    let mut model = book();
    let (moved, _) = step(&mut model, |m| m.move_sheet(0, 2).unwrap());
    step(&mut model, |m| m.new_sheet_called("_rf_links").unwrap());
    model.replay_step(&moved, true, &[]).unwrap();
    assert_eq!(tabs(&model), ["Report", "Other", "Front", "_rf_links"]);
    model.replay_step(&moved, false, &[]).unwrap();
    assert_eq!(tabs(&model), ["Other", "Front", "Report", "_rf_links"]);

    step(&mut model, |m| m.new_sheet_called("More").unwrap());
    let error = model.replay_step(&moved, true, &[]).unwrap_err();
    assert_eq!(error, "sheets were added, removed or moved since");
}

/// The step of a copy tells from which sheet it was made. What the copy was called follows from the names
/// that the sheets had.
#[test]
fn the_name_of_a_copy() {
    let mut model = book();
    let (copied, _) = step(&mut model, |m| m.duplicate_sheet(0).unwrap());
    let changes = copied.sheet_changes();
    assert_eq!(
        changes,
        [StepSheet::Copied {
            sheet: 4,
            of: REPORT
        }]
    );
    assert_eq!(tabs(&model)[1], copy_name("Report", |_| false));

    assert_eq!(copy_name("Plan", |_| false), "Plan (1)");
    assert_eq!(copy_name("Plan", |name| name != "Plan (3)"), "Plan (3)");
    // 31 characters, and none that a sheet name cannot have.
    let long = "1234567890123456789012345678901";
    assert_eq!(
        copy_name(long, |_| false),
        "123456789012345678901234567 (1)"
    );
    assert_eq!(copy_name("a/b:c", |_| false), "abc (1)");
}

#[test]
fn the_formulas_that_undo_puts_back() {
    let mut model = book();
    let (typed, _) = step(&mut model, |m| m.set_user_input(2, 1, 1, "typed").unwrap());
    assert_eq!(typed.puts_back(), BTreeSet::from([(FRONT, 0)]));
    let (row, _) = step(&mut model, |m| m.delete_rows(2, 1, 1).unwrap());
    assert_eq!(row.puts_back(), BTreeSet::from([(FRONT, 3)]));
}
