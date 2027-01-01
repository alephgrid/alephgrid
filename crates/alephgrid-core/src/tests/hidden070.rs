//! Workbooks that 0.7.0 wrote, opened by a version that calculates hidden sheets (#393). 0.7.0 neither
//! hid a sheet that formulas over Tables need nor showed one that 0.6.0 had damaged: that one stayed
//! hidden and its numbers stood still. See `tests/fixtures/hidden070/README.md`.
use super::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

const TABLE: u32 = 0;
const CALC: u32 = 1;
const REPORT: u32 = 2;
/// The engine's own sheet stands before it.
const NOTES: u32 = 4;

/// A cell and what is right there: in the file, and after `change_table`. `17|#REF!` allows both.
type Right = (u32, u32, u32, &'static str, &'static str);

/// What an undo leaves: what the first visible cell of the case shows then (`at` when the cell was
/// elsewhere before), and whether the sheet of the case is hidden.
type Undone = (Option<(u32, u32)>, &'static str, bool);

struct Case {
    state: &'static str,
    /// The sheet that is hidden in the file, and the one that 0.6.0 had hidden.
    hidden: Option<&'static str>,
    was_hidden: &'static str,
    visible: &'static [Right],
    /// Cells of the hidden sheet, to be looked at once it is shown.
    behind: &'static [Right],
    undone: &'static [Undone],
}

const ALL: [&str; 10] = ["H1", "H2", "U_B2", "U_E2", "U_B", "U_C", "U_A", "U_E1", "U_E3", "U_F_small"];
/// The sheet is still hidden, and the file holds numbers that are out of date.
const STALE: [&str; 4] = ["U_B2", "U_E2", "U_B", "U_C"];

fn case(name: &str) -> Case {
    let healthy: &[Right] = &[(REPORT, 0, 0, "5005700", "5006700"), (REPORT, 1, 0, "10011400", "10013400"), (CALC, 0, 0, "5005700", "5006700"), (CALC, 0, 1, "2", "2"), (CALC, 0, 2, "10011400", "10013400")];
    match name {
        "H1" => Case { state: include_str!("../../tests/fixtures/hidden070/H1.sql"), hidden: None, was_hidden: "", visible: healthy, behind: &[], undone: &[(None, "5005500", false), (None, "5005000", false)] },
        "H2" => Case {
            state: include_str!("../../tests/fixtures/hidden070/H2.sql"),
            hidden: Some("Notes"),
            was_hidden: "Notes",
            visible: healthy,
            behind: &[(NOTES, 0, 0, "7", "7"), (NOTES, 0, 1, "21", "21")],
            undone: &[(None, "5005500", true), (None, "5005500", false), (None, "5005000", false)],
        },
        // The inserted row, `=1+1`, and the change of the Table.
        "U_B2" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_B2.sql"),
            hidden: Some("Calc"),
            was_hidden: "Calc",
            visible: &[(REPORT, 2, 1, "26500", "28500"), (REPORT, 10, 3, "2", "2")],
            behind: &[(CALC, 0, 0, "2", "2"), (CALC, 0, 1, "26500", "28500")],
            undone: &[(Some((1, 1)), "26500", true), (Some((1, 1)), "26500", true), (Some((1, 1)), "25500", true)],
        },
        "U_E2" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_E2.sql"),
            hidden: Some("Calc"),
            was_hidden: "Calc",
            visible: &[(REPORT, 1, 0, "27500", "29500"), (REPORT, 2, 0, "18", "18"), (REPORT, 1, 1, "9", "9"), (REPORT, 10, 3, "2", "2")],
            behind: &[(CALC, 0, 3, "13750", "14750"), (CALC, 2, 3, "27500", "29500"), (CALC, 2, 6, "18", "18")],
            undone: &[(Some((0, 0)), "27500", true), (Some((0, 0)), "27500", true), (Some((0, 0)), "26500", true)],
        },
        // The file does not say which cell these two counted by.
        "U_B" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_B.sql"),
            hidden: Some("Calc"),
            was_hidden: "Calc",
            visible: &[(REPORT, 2, 1, "17|#REF!", "18|#REF!"), (REPORT, 10, 3, "2", "2")],
            behind: &[(CALC, 0, 0, "north", "north"), (CALC, 0, 1, "17|#REF!", "18|#REF!")],
            undone: &[(Some((1, 1)), "17|#REF!", true), (Some((1, 1)), "17|#REF!", true), (Some((1, 1)), "16|#REF!", true)],
        },
        // Its text says `Report!B1`, without an error. The cell it means is `B3` by now.
        "U_C" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_C.sql"),
            hidden: Some("Calc"),
            was_hidden: "Calc",
            visible: &[(REPORT, 4, 1, "17|#REF!", "18|#REF!"), (REPORT, 2, 1, "north", "north"), (REPORT, 10, 3, "2", "2")],
            behind: &[(CALC, 0, 2, "17|#REF!", "18|#REF!")],
            undone: &[(Some((3, 1)), "17|#REF!", true), (Some((3, 1)), "17|#REF!", true), (Some((3, 1)), "16|#REF!", true)],
        },
        // The typed formula, the 2 it reads, the change of the Table, and the showing.
        "U_A" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_A.sql"),
            hidden: None,
            was_hidden: "Calc",
            visible: &[(REPORT, 6, 5, "13750", "14750"), (CALC, 0, 0, "13750", "14750"), (CALC, 0, 1, "2", "2"), (CALC, 0, 2, "27500", "29500")],
            behind: &[],
            undone: &[(None, "13750", false), (None, "13750", false), (None, "13250", false), (None, "13250", true)],
        },
        "U_E1" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_E1.sql"),
            hidden: None,
            was_hidden: "sales",
            // There is no `Calc` before `Report` in this one.
            visible: &[(1, 0, 0, "5006000", "5007000"), (TABLE, 0, 4, "2", "2"), (TABLE, 0, 5, "10012000", "10014000")],
            behind: &[],
            undone: &[(None, "5006000", false), (None, "5006000", false), (None, "5005500", false), (None, "5005500", true)],
        },
        "U_E3" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_E3.sql"),
            hidden: None,
            was_hidden: "Calc",
            visible: &[(REPORT, 1, 0, "18", "18"), (CALC, 0, 6, "9", "9"), (CALC, 2, 6, "18", "18"), (CALC, 7, 1, "13250", "14250")],
            behind: &[],
            undone: &[(None, "18", false), (None, "18", false), (None, "18", true)],
        },
        "U_F_small" => Case {
            state: include_str!("../../tests/fixtures/hidden070/U_F_small.sql"),
            hidden: None,
            was_hidden: "Calc",
            visible: &[(REPORT, 0, 0, "15450", "16450"), (CALC, 0, 0, "501", "501"), (CALC, 1, 0, "102", "102"), (CALC, 4, 0, "5", "1005"), (CALC, 299, 0, "0", "0")],
            behind: &[],
            undone: &[(None, "15350", false), (None, "15350", true)],
        },
        _ => panic!("no case {name}"),
    }
}

/// The file as 0.7.0 left it, not opened yet.
fn written_by_070(name: &str) -> TempWb {
    let mut t = TempWb::new();
    let rows = if ["H1", "H2", "U_E1"].contains(&name) { 1000 } else { 50 };
    let (table, sql) = match name {
        "U_F_small" => ("big", "SELECT i AS key, (i%100)::DOUBLE AS amount FROM range(1,1001) t(i)".to_string()),
        _ => ("sales", format!("SELECT i AS id, CASE i%3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE 'east' END AS region, (i*10)::DOUBLE AS amount FROM range(1,{}) t(i)", rows + 1)),
    };
    t.wb.create_table_from_query(table, &sql).unwrap();
    t.wb.conn.execute_batch(case(name).state).unwrap();
    t
}

/// Record 5: 1,000 more, or for the two that count regions one more `north`.
fn change_table(wb: &mut Workbook, name: &str) {
    let (table, column, value) = match name {
        "U_B" | "U_C" => ("sales", "region", "north"),
        "U_F_small" => ("big", "amount", "1005"),
        _ => ("sales", "amount", "1050"),
    };
    let view = wb.shared.table_view(table).id;
    wb.edit(view, &[edit(4, column, value)]).unwrap_or_else(|e| panic!("the change of the Table was refused: {e:#}"));
}

fn work_out(wb: &mut Workbook) {
    for _ in 0..10 {
        let Some(results) = wb.reader().unwrap().waiting_results().unwrap() else { return };
        wb.store_results(results).unwrap();
    }
    panic!("something still waits");
}

fn each(names: &[&'static str], check: fn(&'static str)) {
    let mut wrong = Vec::new();
    for name in names {
        crate::faults::reset();
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| check(name))) {
            let why = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            wrong.push(format!("{name}: {why}"));
        }
    }
    crate::faults::reset();
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), names.len(), wrong.join("\n"));
}

fn seen(wb: &Workbook, sheet: u32, row: u32, column: u32) -> (String, bool) {
    let waits = wb.sheets().fetch(sheet, row, 1, column + 1).unwrap().stale.contains(&(row, column));
    (cell_text(wb, sheet, row, column).unwrap_or_default(), waits)
}

/// A cell shows what is right, or is marked; when it was `worked` out, it is right and not marked.
#[track_caller]
fn shows(wb: &Workbook, (sheet, row, column): (u32, u32, u32), right: &str, worked: bool, when: &str) {
    let (text, waits) = seen(wb, sheet, row, column);
    let ok = right.split('|').any(|r| r == text);
    let fine = if worked { ok && !waits } else { ok || waits };
    assert!(fine, "{when}: sheet {sheet} row {row} column {column} shows {text:?}, marked {waits}; right is {right}");
}

/// All `cells` at once, and again when nothing waits any more.
#[track_caller]
fn all_right(wb: &mut Workbook, cells: &[&[Right]], changed: bool, when: &str) {
    for worked in [false, true] {
        if worked {
            work_out(wb);
        }
        for (sheet, row, column, now, then) in cells.iter().copied().flatten() {
            shows(wb, (*sheet, *row, *column), if changed { then } else { now }, worked, when);
        }
    }
}

/// Everything the program stores for itself, table by table.
fn stored(wb: &Workbook) -> Vec<(String, Vec<String>)> {
    let list = |sql: &str| -> Vec<String> {
        let mut q = wb.conn.prepare(sql).unwrap();
        let rows = q.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect();
        rows
    };
    let tables = list("SELECT table_name FROM duckdb_tables() WHERE schema_name = 'main' AND database_name = current_database() ORDER BY 1");
    tables.into_iter().map(|t| (t.clone(), list(&format!("SELECT CAST(t AS VARCHAR) FROM main.{t} t ORDER BY 1")))).filter(|(_, rows)| !rows.is_empty()).collect()
}

#[track_caller]
fn same(before: &[(String, Vec<String>)], after: &[(String, Vec<String>)], when: &str) {
    let names = |s: &[(String, Vec<String>)]| s.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
    assert_eq!(names(before), names(after), "{when}");
    for ((t, b), (_, a)) in before.iter().zip(after) {
        let cut = |rows: &[String], other: &[String]| rows.iter().filter(|r| !other.contains(r)).map(|r| r.chars().take(200).collect::<String>()).collect::<Vec<_>>();
        assert!(b == a, "{when}, {t} changed from {:?} to {:?}", cut(b, a), cut(a, b));
    }
}

fn hidden(wb: &Workbook) -> Vec<String> {
    wb.sheets().hidden_sheets()
}

/// What only 0.7.0 worked on, and what it had already put right, stays as it is. Its numbers are checked once
/// more, for the file does not say that this is not needed: until then they are marked. Nothing is written
/// but the note of that, and no revision is made.
#[test]
fn opening_a_healthy_workbook_of_070_changes_nothing() {
    each(&["H1", "H2", "U_A", "U_E1", "U_E3", "U_F_small"], |name| {
        let mut t = written_by_070(name);
        let notes = |s: Vec<(String, Vec<String>)>| -> Vec<(String, Vec<String>)> { s.into_iter().map(|(t, rows)| (t, rows.into_iter().filter(|r| !r.contains("'key': waiting_cells") && !r.contains("'key': shown_rows")).collect())).collect() };
        let before = notes(stored(&t.wb));
        t.reopen();
        for (sheet, row, column, right, _) in case(name).visible {
            assert_eq!(seen(&t.wb, *sheet, *row, *column).0, *right, "opened: row {row} column {column}");
        }
        all_right(&mut t.wb, &[case(name).visible], false, "opened");
        let after = stored(&t.wb);
        same(&before, &notes(after.clone()), "opened and worked out");
        t.reopen();
        for (sheet, row, column, right, _) in case(name).visible {
            shows(&t.wb, (*sheet, *row, *column), right, true, "opened a second time, with nothing worked out");
        }
        same(&after, &stored(&t.wb), "opened a second time");
    });
}

/// The numbers that stood still are right after the first opening, or marked until they are.
#[test]
fn numbers_070_left_out_of_date_are_marked_or_right_at_the_first_opening() {
    each(&STALE, |name| {
        let mut t = written_by_070(name);
        t.reopen();
        all_right(&mut t.wb, &[case(name).visible], false, "opened");
        assert_eq!(hidden(&t.wb), ["Calc"], "nobody asked to show it");
        let after = stored(&t.wb);
        t.reopen();
        work_out(&mut t.wb);
        same(&after, &stored(&t.wb), "opened a second time");
        all_right(&mut t.wb, &[case(name).visible], false, "opened a second time");
    });
}

/// The same when the check at opening fails, and the Table is changed all the same.
#[test]
fn numbers_070_left_out_of_date_are_never_told_as_right_when_the_check_fails() {
    each(&STALE, |name| {
        let mut t = written_by_070(name);
        crate::faults::fail_times("mend", 1000);
        t.reopen();
        let visible = case(name).visible;
        let marked = |wb: &Workbook, changed: bool, when: &str| {
            for (sheet, row, column, now, then) in visible {
                let (text, waits) = seen(wb, *sheet, *row, *column);
                let right = if changed { then } else { now };
                assert!(waits || text.starts_with('#') || right.split('|').any(|r| r == text), "{when}: row {row} column {column} shows {text} without a mark; right is {right}");
            }
        };
        marked(&t.wb, false, "opened");
        change_table(&mut t.wb, name);
        marked(&t.wb, true, "after a change of the Table");
        crate::faults::reset();
        t.reopen();
        all_right(&mut t.wb, &[visible], true, "opened again");
        if ["U_B2", "U_E2"].contains(&name) {
            assert!(!seen(&t.wb, visible[0].0, visible[0].1, visible[0].2).0.starts_with('#'));
        }
    });
}

/// A sheet that 0.7.0 kept hidden is shown on request, and all of it is right.
#[test]
fn a_sheet_070_kept_hidden_can_be_shown() {
    each(&["H2", "U_B2", "U_E2", "U_B", "U_C"], |name| {
        let mut t = written_by_070(name);
        let case = case(name);
        t.reopen();
        t.wb.with_sheets(|s| s.unhide_sheet(case.hidden.unwrap())).unwrap_or_else(|e| panic!("refused: {e:#}"));
        assert!(hidden(&t.wb).is_empty());
        all_right(&mut t.wb, &[case.visible, case.behind], false, "shown");
        change_table(&mut t.wb, name);
        all_right(&mut t.wb, &[case.visible, case.behind], true, "shown, and the Table changed");
        t.reopen();
        all_right(&mut t.wb, &[case.visible, case.behind], true, "opened again");
    });
}

#[test]
fn a_change_of_the_table_after_opening_a_workbook_of_070_gives_the_right_numbers() {
    each(&ALL, |name| {
        let mut t = written_by_070(name);
        let case = case(name);
        t.reopen();
        change_table(&mut t.wb, name);
        all_right(&mut t.wb, &[case.visible], true, "after the change");
        t.wb.calculate(None).unwrap();
        all_right(&mut t.wb, &[case.visible], true, "after Calculate now");
        t.reopen();
        all_right(&mut t.wb, &[case.visible], true, "opened again");
        assert_eq!(hidden(&t.wb), case.hidden.into_iter().collect::<Vec<_>>());
    });
}

/// It was entered in 0.7.0 after the sheet was shown, so its address is the one that was meant.
#[test]
fn a_formula_typed_in_070_on_a_sheet_shown_again_keeps_its_address() {
    for (name, sheet, row, column, text) in [("U_A", CALC, 0, 2, "=SUM(sales[amount])*B1"), ("U_E1", TABLE, 0, 5, "=SUM(sales[amount])*E1"), ("U_E3", CALC, 7, 1, "=SUM(sales[amount])*A1")] {
        let mut t = written_by_070(name);
        for opening in 1..=2 {
            t.reopen();
            work_out(&mut t.wb);
            assert_eq!(t.wb.sheets().cell_detail(sheet, row, column).unwrap().input, text, "{name}, opening {opening}");
        }
    }
}

/// The steps are those of the 0.7.0 session. After each the number is right and the sheet is hidden or
/// shown as it was at that time, also with an opening in the middle.
#[test]
fn undo_and_redo_reach_back_into_the_session_of_070() {
    use watch::step as note;
    let there_and_back = |name| {
        for reopened in [false, true] {
            note(format!("make the file, reopened {reopened}"));
            let mut t = written_by_070(name);
            let case = case(name);
            note("open it");
            t.reopen();
            let (sheet, row, column, right, _) = case.visible[0];
            let check = |wb: &mut Workbook, (at, right, is_hidden): Undone, when: &str| {
                let (row, column) = at.unwrap_or((row, column));
                assert_eq!(hidden(wb), if is_hidden { vec![case.was_hidden] } else { vec![] }, "{when}");
                shows(wb, (sheet, row, column), right, false, when);
                note(format!("{when}: work out what waits"));
                work_out(wb);
                shows(wb, (sheet, row, column), right, true, when);
            };
            let step = |wb: &mut Workbook, redo: bool, when: &str| {
                note(when);
                let done = wb.acting_as("local", |wb| wb.undo_step(None, redo)).unwrap_or_else(|e| panic!("{when} was refused: {e:#}"));
                assert!(done.is_some(), "{when}: there was nothing to take back");
            };
            let mut states = vec![(None, right, case.hidden.is_some())];
            states.extend(case.undone.iter().copied());
            for (i, state) in states.iter().enumerate().skip(1) {
                let when = format!("undo {i}, reopened {reopened}");
                step(&mut t.wb, false, &when);
                check(&mut t.wb, *state, &when);
            }
            if reopened {
                note("open it again");
                t.reopen();
            }
            for (i, state) in states.iter().enumerate().rev().skip(1) {
                let when = format!("redo to {i}, reopened {reopened}");
                step(&mut t.wb, true, &when);
                check(&mut t.wb, *state, &when);
            }
            note("look at all cells");
            all_right(&mut t.wb, &[case.visible], false, "all done again");
            note("change the Table");
            change_table(&mut t.wb, name);
            note("look at all cells");
            all_right(&mut t.wb, &[case.visible], true, "and the Table changed");
        }
    };
    // Most take 5 s. On a loaded laptop one of 100 took 42 s.
    let limit = std::time::Duration::from_secs(180);
    let wrong: Vec<String> = ALL.iter().filter_map(|name| watch::within(limit, *name, there_and_back).err().map(|why| format!("{name}: {why}"))).collect();
    assert!(wrong.is_empty(), "{} of {} went wrong\n{}", wrong.len(), ALL.len(), wrong.join("\n"));
}

/// A data table on a hidden sheet, after undoing steps that 0.7.0 made without working it out. A wrong
/// result does not stay in the file: not after another change, and not after opening it again.
#[test]
fn a_hidden_data_table_is_not_left_wrong_by_an_undo_into_070() {
    each(&["U_E2", "U_E3"], |name| {
        let mut shown = Vec::new();
        let (at, right, _) = case(name).undone[2];
        let (row, column) = at.unwrap_or((1, 0));
        for then in ["another change", "opening again"] {
            let mut t = written_by_070(name);
            t.reopen();
            for _ in 0..3 {
                t.wb.acting_as("local", |wb| wb.undo_step(None, false)).unwrap().unwrap();
            }
            match then {
                "another change" => {
                    t.wb.set_sheet_cells(REPORT, &[sheet_input(20, 0, "1")]).unwrap();
                }
                _ => t.reopen(),
            }
            work_out(&mut t.wb);
            shown.push((then, seen(&t.wb, REPORT, row, column)));
        }
        assert!(shown.iter().all(|(_, s)| *s == (right.to_string(), false)), "right is {right}: {shown:?}");
    });
}
