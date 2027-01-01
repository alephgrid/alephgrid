//! The undo log: one stack for tables, ordinary cells, views and columns. States are read
//! back with plain SQL and cell reads and compared with what they were, never with another
//! undo.

use super::*;
use crate::model::{Filter, FilterOp, SortKey};
use serde_json::json;

/// Table `t` (n, s, d) on a sheet, with two ordinary columns left of it.
pub(super) fn workbook() -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i::INTEGER AS n, 'r' || i AS s, i * 1.5::DOUBLE AS d FROM range(8) r(i)").unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    t.wb.change_sheet_columns(sheet, 0, 2).unwrap();
    (t, sheet)
}

fn shared(wb: &Workbook) -> u64 {
    wb.shared.table_view("t").id
}

/// Everything a person sees: the records in order, the columns, the view, where the table is
/// and the cells around it.
fn state(wb: &Workbook, sheet: u32) -> String {
    let home = wb.sheet_table("t").unwrap().unwrap();
    let mut out = vec![format!("{:?} at {} sorted {:?} filtered {:?}", home.columns, home.column, home.view.sort, home.view.filters)];
    let mut columns: Vec<String> = wb.columns("t").unwrap().iter().map(|c| format!("{} {} {:?}", c.name, c.sql_type, c.formula)).collect();
    columns.sort();
    out.push(columns.join(", "));
    // A calculated column is not stored: its formula is in the list above.
    let calculated: Vec<String> = wb.columns("t").unwrap().into_iter().filter(|c| c.formula.is_some()).map(|c| c.name).collect();
    let names: Vec<String> = home.columns.iter().filter(|c| !calculated.contains(c)).map(|c| crate::sql::ident(c)).collect();
    let stored = wb.raw_query(&format!("SELECT _rf_id, _rf_ord, {} FROM t ORDER BY _rf_ord", names.join(", "))).unwrap();
    out.extend(stored.iter().map(|r| format!("{r:?}")));
    let info = wb.sheets().info(sheet).unwrap();
    let cells = wb.sheets().fetch(sheet, 0, 40, 30).unwrap();
    for (r, row) in cells.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if let Some(cell) = cell.as_ref().filter(|c| !c.0.is_empty()) {
                out.push(format!("{r},{c} {} {:?}", cell.0, cell.2));
            }
        }
    }
    out.push(info.name);
    out.join("\n")
}

/// A small generator, so a failure names its seed.
pub(super) struct Dice(pub(super) u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// One change of any kind; false when this one does not apply now.
pub(super) fn change(wb: &mut Workbook, sheet: u32, dice: &mut Dice, k: usize) -> bool {
    let view = shared(wb);
    let rows = wb.view_info(view).unwrap().row_count;
    let home = wb.sheet_table("t").unwrap().unwrap();
    let plain: Vec<String> = wb.columns("t").unwrap().into_iter().filter(|c| c.formula.is_none()).map(|c| c.name).collect();
    let column = plain[dice.roll(plain.len() as u64) as usize].clone();
    let value = dice.roll(100).to_string();
    let beside = home.column + home.shown_columns().len() as u32 + 3;
    let filtered = !home.view.filters.is_empty() || !home.view.sort.is_empty();
    let before = wb.revision().unwrap();
    let ran = match dice.roll(15) {
        0 | 1 if rows > 0 => wb.edit(view, &[edit(dice.roll(rows), &column, &value)]).map(|_| ()),
        2 if !filtered => wb.insert_rows(view, dice.roll(rows + 1), 1 + dice.roll(3)).map(|_| ()),
        3 if !filtered && rows > 3 => wb.delete_rows(view, dice.roll(rows - 2), 2).map(|_| ()),
        4 | 5 => wb.set_sheet_cells(sheet, &[sheet_input(dice.roll(20) as u32, dice.roll(2) as u32, &value), sheet_input(dice.roll(20) as u32, beside, "=A1+1")]),
        6 if rows > 0 => {
            let id = wb.reader().unwrap().view_records(view, 0, 1).unwrap().ids[0];
            let edits = [CellEdit { record: Some(id), ..edit(0, &column, &value) }];
            wb.area_write(sheet, view, &edits, &[sheet_input(3, beside, &value)]).map(|_| ())
        }
        7 => wb.set_table_view("t", ViewSpec { sort: vec![SortKey { column, desc: dice.roll(2) == 0 }], ..home.view }).map(|_| ()),
        8 => wb.set_table_view("t", ViewSpec { filters: vec![Filter { column, op: FilterOp::NotEmpty, value: Value::Null }], ..home.view }).map(|_| ()),
        9 => wb.add_column("t", &format!("c{k}"), "VARCHAR"),
        10 => wb.rename_column("t", &column, &format!("x{k}")),
        11 if plain.len() > 2 => wb.drop_column("t", &column),
        12 => wb.change_sheet_columns(sheet, 0, 1),
        14 => wb.add_formula_column_as("t", &format!("f{k}"), &format!("=[@{column}]&\"!\""), FormulaLanguage::Sheet),
        13 => wb.with_sheets(|s| s.insert_rows(sheet, dice.roll(5) as u32, 1)),
        _ => return false,
    };
    // A refused change must not have made a revision.
    assert!(ran.is_ok() || wb.revision().unwrap() == before);
    ran.is_ok() && wb.revision().unwrap() > before
}

#[test]
fn random_changes_undo_to_the_start_and_redo_to_the_end() {
    for seed in 1..=12 {
        let (mut t, sheet) = workbook();
        let mut dice = Dice(seed);
        let mut states = vec![state(&t.wb, sheet)];
        let floor = t.wb.steps(500).unwrap().steps.len();
        for k in 0..40 {
            let steps = t.wb.steps(500).unwrap().steps.len();
            if change(&mut t.wb, sheet, &mut dice, k) && t.wb.steps(500).unwrap().steps.len() > steps {
                states.push(state(&t.wb, sheet));
            }
        }
        assert_eq!(t.wb.steps(500).unwrap().steps.len() - floor, states.len() - 1);
        for (i, want) in states.iter().enumerate().rev().skip(1) {
            let out = t.wb.undo_step(None, false).unwrap_or_else(|e| panic!("seed {seed}, undo to {i}: {e:#}"));
            assert!(out.is_some(), "seed {seed}: a step is missing at {i}");
            assert_eq!(&state(&t.wb, sheet), want, "seed {seed}, undo to {i}: {out:?}");
            if i == states.len() / 2 {
                t.reopen();
            }
        }
        for (i, want) in states.iter().enumerate().skip(1) {
            let out = t.wb.undo_step(None, true).unwrap_or_else(|e| panic!("seed {seed}, redo to {i}: {e:#}"));
            assert_eq!(&state(&t.wb, sheet), want, "seed {seed}, redo to {i}: {out:?}");
        }
        assert!(t.wb.undo_step(None, true).unwrap().is_none());
    }
}

#[test]
fn an_added_or_renamed_column_does_not_block_earlier_edits() {
    let (mut t, _) = workbook();
    let view = shared(&t.wb);
    t.wb.edit(view, &[edit(0, "n", "50"), edit(1, "s", "x")]).unwrap();
    let edited = t.wb.revision().unwrap();
    t.wb.insert_rows(view, 2, 1).unwrap();
    let inserted = t.wb.revision().unwrap();
    t.wb.add_column("t", "extra", "VARCHAR").unwrap();
    t.wb.rename_column("t", "n", "number").unwrap();
    // Each on its own, out of order, by the history.
    t.wb.undo_step(Some(edited), false).unwrap().unwrap();
    assert_eq!(scalar(&t.wb, "SELECT number FROM t WHERE s = 'r0'"), json!(0));
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM t WHERE s = 'x'"), json!(0));
    t.wb.undo_step(Some(edited), true).unwrap().unwrap();
    assert_eq!(scalar(&t.wb, "SELECT number FROM t WHERE s = 'r0'"), json!(50));
    // A row it added that now holds something in the new column is someone's work.
    t.wb.edit(view, &[edit(2, "extra", "mine")]).unwrap();
    let e = t.wb.undo_step(Some(inserted), false).unwrap_err();
    assert!(e.downcast_ref::<Conflict>().is_some(), "{e:#}");
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM t"), json!(9));
    // A deleted column stops the step that set its cells, until it is back.
    t.wb.drop_column("t", "s").unwrap();
    let e = t.wb.undo_step(Some(edited), false).unwrap_err().to_string();
    assert!(e.contains("\"s\"") && e.contains("deleted since"), "{e}");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM t WHERE s = 'x'"), json!(1), "its values are back");
    t.wb.undo_step(Some(edited), false).unwrap().unwrap();
}

#[test]
fn sort_and_filter_are_steps_and_move_the_view_on() {
    let (mut t, _) = workbook();
    let view = |wb: &Workbook| wb.sheet_table("t").unwrap().unwrap();
    let start = view(&t.wb);
    let sort = vec![SortKey { column: "n".into(), desc: true }];
    t.wb.set_table_view("t", ViewSpec { sort: sort.clone(), ..start.view.clone() }).unwrap();
    let sorted = view(&t.wb);
    let steps = t.wb.steps(5).unwrap();
    assert_eq!(steps.undo.unwrap().label, "sort");
    let out = t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!((out.label.as_str(), out.views.as_slice()), ("sort", &["t".to_string()][..]));
    let back = view(&t.wb);
    assert_eq!(back.view, start.view);
    assert!(back.view_rev > sorted.view_rev, "positions read under the sort are out of date");
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(view(&t.wb).view.sort, sort);
    // Someone else's sort since is not taken away.
    let step = t.wb.steps(1).unwrap().undo.unwrap().step;
    let other = vec![SortKey { column: "s".into(), desc: false }];
    t.wb.acting_as("user:b", |wb| wb.set_table_view("t", ViewSpec { sort: other.clone(), ..start.view.clone() })).unwrap();
    let e = t.wb.undo_step(Some(step), false).unwrap_err();
    assert!(e.downcast_ref::<Conflict>().is_some(), "{e:#}");
    assert_eq!(view(&t.wb).view.sort, other);
}

#[test]
fn each_person_undoes_their_own_steps_in_both_engines() {
    let (mut t, sheet) = workbook();
    let view = shared(&t.wb);
    let mut by = |who: &str, f: &mut dyn FnMut(&mut Workbook)| t.wb.acting_as(who, |wb| { f(wb); Ok(()) }).unwrap();
    by("a", &mut |wb| wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "a's")]).unwrap());
    by("b", &mut |wb| wb.set_sheet_cells(sheet, &[sheet_input(1, 0, "b's")]).unwrap());
    by("b", &mut |wb| { wb.edit(view, &[edit(0, "s", "b's")]).unwrap(); });
    by("a", &mut |wb| {
        let out = wb.undo_step(None, false).unwrap().unwrap();
        assert!(out.sheets && out.tables.is_empty());
        assert!(wb.undo_step(None, false).unwrap().is_none(), "nothing else is theirs");
    });
    assert_eq!((cell_text(&t.wb, sheet, 0, 0), cell_text(&t.wb, sheet, 1, 0).as_deref()), (None, Some("b's")));
    // A's cell was written by B since: A's step is refused, and nothing changes.
    t.wb.acting_as("a", |wb| wb.undo_step(None, true)).unwrap().unwrap();
    t.wb.acting_as("b", |wb| wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "b's too")])).unwrap();
    let before = fingerprint(&t.wb);
    let e = t.wb.acting_as("a", |wb| wb.undo_step(None, false)).unwrap_err();
    assert!(e.downcast_ref::<Conflict>().is_some() && e.to_string().contains("A1"), "{e:#}");
    assert_eq!(fingerprint(&t.wb), before);
}

#[test]
fn moved_cells_stop_older_steps_until_they_are_back() {
    let (mut t, sheet) = workbook();
    t.wb.acting_as("a", |wb| wb.set_sheet_cells(sheet, &[sheet_input(4, 0, "x")])).unwrap();
    t.wb.acting_as("b", |wb| wb.with_sheets(|s| s.insert_rows(sheet, 1, 1))).unwrap();
    let e = t.wb.acting_as("a", |wb| wb.undo_step(None, false)).unwrap_err();
    assert!(e.downcast_ref::<Conflict>().is_some_and(|c| c.moved), "{e:#}");
    assert_eq!(cell_text(&t.wb, sheet, 5, 0).as_deref(), Some("x"));
    t.wb.acting_as("b", |wb| wb.undo_step(None, false)).unwrap().unwrap();
    t.wb.acting_as("a", |wb| wb.undo_step(None, false)).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 4, 0), None);
}

#[test]
fn a_new_or_deleted_table_leaves_the_other_steps() {
    let (mut t, sheet) = workbook();
    t.wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "kept")]).unwrap();
    t.wb.create_table_from_query("u", "SELECT 1 AS a").unwrap();
    let made = t.wb.steps(1).unwrap().steps.remove(0);
    assert!(made.blocked.is_some());
    assert!(t.wb.undo_step(Some(made.step), false).unwrap_err().to_string().contains("cannot be undone"));
    // Undo says so too, and does not take back the cell before it.
    let e = t.wb.undo_step(None, false).unwrap_err().to_string();
    assert!(e.contains("cannot be undone: it made a table; delete the table instead"), "{e}");
    assert_eq!(cell_text(&t.wb, sheet, 0, 0).as_deref(), Some("kept"));
    // The new table's sheet did not clear the history of the others.
    let kept = t.wb.steps(2).unwrap().steps[1].step;
    t.wb.undo_step(Some(kept), false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 0, 0), None);
    t.wb.undo_step(None, true).unwrap().unwrap();
    // Nor does removing it; steps of the deleted table itself are over.
    let view = t.wb.shared.table_view("u").id;
    t.wb.edit(view, &[edit(0, "a", "2")]).unwrap();
    let edited = t.wb.revision().unwrap();
    t.wb.drop_table("u").unwrap();
    let e = t.wb.undo_step(Some(edited), false).unwrap_err().to_string();
    assert!(e.contains("was deleted"), "{e}");
    let e = t.wb.undo_step(None, false).unwrap_err().to_string();
    assert_eq!(e, "“delete table” cannot be undone: a deleted table cannot be brought back");
    t.wb.undo_step(Some(kept), false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 0, 0), None);
}

/// A change too large to keep is what Undo is about until something newer is done: Undo says why
/// it cannot go, and never takes back an older change in its place.
#[test]
fn undo_stops_at_a_change_that_cannot_be_undone() {
    let (mut t, sheet) = workbook();
    t.wb.create_table_from_query("big", "SELECT i FROM range(1000002) r(i)").unwrap();
    let small = shared(&t.wb);
    t.wb.edit(small, &[edit(0, "n", "77")]).unwrap();
    let edited = t.wb.revision().unwrap();
    t.wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "older")]).unwrap();
    let older = t.wb.revision().unwrap();
    let view = t.wb.shared.table_view("big").id;
    t.wb.delete_rows(view, 0, 1_000_001).unwrap();
    let deleted = t.wb.revision().unwrap();
    let said = "“delete rows” cannot be undone: it changed more than 1,000,000 rows of \"big\"";
    let before = fingerprint(&t.wb);
    let next = t.wb.steps(1).unwrap().undo.unwrap();
    assert_eq!((next.step, next.blocked.is_some()), (deleted, true), "the list names what Undo is about");
    for _ in 0..2 {
        assert_eq!(t.wb.undo_step(None, false).unwrap_err().to_string(), said);
        assert_eq!(t.wb.undo_change(None, false).unwrap_err().to_string(), said, "the undo of table changes");
        assert_eq!(fingerprint(&t.wb), before);
    }
    assert!(t.wb.undo_step(None, true).unwrap().is_none(), "nothing was undone, so nothing is redone");
    // Older steps go by name, and Redo puts back what was undone.
    t.wb.undo_step(Some(edited), false).unwrap().unwrap();
    assert_eq!(scalar(&t.wb, "SELECT min(n) FROM t"), json!(0));
    t.wb.undo_step(Some(older), false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 0, 0), None);
    assert_eq!(t.wb.undo_step(None, false).unwrap_err().to_string(), said);
    assert_eq!(t.wb.undo_step(None, true).unwrap().unwrap().step, older);
    assert_eq!(t.wb.undo_step(None, true).unwrap().unwrap().step, edited);
    // What is done after it can be undone, and then it is its turn again.
    t.wb.set_sheet_cells(sheet, &[sheet_input(1, 0, "newer")]).unwrap();
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 1, 0), None);
    // The two redone steps are later than the delete; past them it stands.
    assert_eq!(t.wb.undo_step(None, false).unwrap().unwrap().step, edited);
    assert_eq!(t.wb.undo_step(None, false).unwrap().unwrap().step, older);
    assert_eq!(t.wb.undo_step(None, false).unwrap_err().to_string(), said);
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM big"), json!(1));
}

/// The same when an agent made the change for the person, and for a change that was written to a
/// source. Somebody else's stays out of it, and so does a calculation, which changes nothing.
#[test]
fn undo_stops_only_at_the_callers_own_changes() {
    let (mut t, sheet) = workbook();
    let set = |t: &mut TempWb, who: &str, row: u32| {
        t.wb.acting_as(who, |wb| wb.set_sheet_cells(sheet, &[sheet_input(row, 0, "x")])).unwrap();
        t.wb.revision().unwrap()
    };
    let undo = |t: &mut TempWb, who: &str| t.wb.acting_as(who, |wb| wb.undo_step(None, false));
    set(&mut t, "user:a", 0);
    set(&mut t, "user:b", 1);
    t.wb.acting_as("user:a", |wb| wb.by_agent("agent:bot", None, |wb| wb.create_table_from_query("made", "SELECT 1 AS a"))).unwrap();
    let e = undo(&mut t, "user:a").unwrap_err().to_string();
    assert!(e.contains("it made a table"), "{e}");
    assert_eq!(cell_text(&t.wb, sheet, 0, 0).as_deref(), Some("x"));
    undo(&mut t, "user:b").unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 1, 0), None);

    let last = set(&mut t, "user:a", 2);
    t.wb.acting_as("user:a", |wb| wb.calculate(None)).unwrap();
    assert_eq!(undo(&mut t, "user:a").unwrap().unwrap().step, last);

    let sent = set(&mut t, "user:a", 3);
    t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET actor = 'sent:' || actor WHERE step = {sent}")).unwrap();
    let e = undo(&mut t, "user:a").unwrap_err().to_string();
    assert_eq!(e, "“edit” cannot be undone: it was written to the table's source; revert it in Review instead");
    assert_eq!(cell_text(&t.wb, sheet, 3, 0).as_deref(), Some("x"));
}

#[test]
fn an_expired_step_does_not_block_the_others() {
    let (mut t, sheet) = workbook();
    let view = shared(&t.wb);
    t.wb.edit(view, &[edit(0, "n", "1000")]).unwrap();
    let first = t.wb.revision().unwrap();
    for i in 0..crate::limits::UNDO_STEPS {
        t.wb.set_sheet_cells(sheet, &[sheet_input(0, 0, &format!("v{i}"))]).unwrap();
    }
    assert!(t.wb.undo_step(Some(first), false).unwrap_err().to_string().contains("no longer be undone"));
    let left = t.wb.raw_query("SELECT count(*) FROM duckdb_tables() WHERE table_name LIKE '_rf_undo_%'").unwrap();
    assert_eq!(left[0][0], duckdb::types::Value::BigInt(0), "its row copies went with it");
    for _ in 0..3 {
        t.wb.undo_step(None, false).unwrap().unwrap();
    }
    assert_eq!(cell_text(&t.wb, sheet, 0, 0), Some(format!("v{}", crate::limits::UNDO_STEPS - 4)));
}

#[test]
fn an_agents_step_is_its_persons_and_names_the_agent() {
    let (mut t, sheet) = workbook();
    t.wb.acting_as("user:a", |wb| wb.by_agent("agent:bot", Some("run-1"), |wb| wb.set_sheet_cells(sheet, &[sheet_input(0, 0, "bot")]))).unwrap();
    let step = t.wb.steps(1).unwrap().steps.remove(0);
    assert_eq!((step.actor.as_deref(), step.agent.as_deref(), step.run.as_deref()), (Some("user:a"), Some("agent:bot"), Some("run-1")));
    t.wb.acting_as("user:a", |wb| wb.undo_step(None, false)).unwrap().unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 0, 0), None);
}

#[test]
fn a_failed_undo_changes_nothing() {
    let (mut t, sheet) = workbook();
    let view = shared(&t.wb);
    let id = t.wb.reader().unwrap().view_records(view, 0, 1).unwrap().ids[0];
    t.wb.area_write(sheet, view, &[CellEdit { record: Some(id), ..edit(0, "n", "77") }], &[sheet_input(0, 0, "9")]).unwrap();
    let before = fingerprint(&t.wb);
    for point in ["undo", "save_sheets", "history", "commit"] {
        crate::faults::fail_next(point);
        assert!(t.wb.undo_step(None, false).is_err(), "{point}");
        assert_eq!(fingerprint(&t.wb), before, "{point}");
        assert_eq!(cell_text(&t.wb, sheet, 0, 0).as_deref(), Some("9"), "{point}");
    }
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!((cell_text(&t.wb, sheet, 0, 0), scalar(&t.wb, "SELECT min(n) FROM t")), (None, json!(0)));
}

#[test]
fn the_first_sheet_of_an_empty_workbook_can_be_undone() {
    let mut t = TempWb::new();
    let sheets = t.wb.sheets().list().len();
    for _ in 0..sheets {
        t.wb.with_sheets(|x| x.delete(0)).unwrap();
    }
    t.wb.mutating("sheet_create", None, |wb| wb.create_sheet_undoable("Notes")).unwrap();
    let made = t.wb.revision().unwrap();
    t.wb.undo_step(Some(made), false).unwrap().unwrap();
    assert!(t.wb.sheets().list().is_empty());
    t.wb.undo_step(Some(made), true).unwrap().unwrap();
    assert_eq!(t.wb.sheets().list()[0].name, "Notes");
    // Written in since: undoing the sheet would take that with it.
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "mine")]).unwrap();
    assert!(t.wb.undo_step(Some(made), false).is_err());
    assert_eq!(cell_text(&t.wb, 0, 0, 0).as_deref(), Some("mine"));
}

/// Agents have their own room in the log: however much they do, a person's undo stays, and an
/// agent's step past that room says that it is gone.
#[test]
fn an_agents_steps_never_push_out_a_persons() {
    let (mut t, sheet) = workbook();
    let view = shared(&t.wb);
    t.wb.acting_as("user:a", |wb| wb.edit(view, &[edit(0, "n", "1000")]).map(|_| ())).unwrap();
    let person = t.wb.steps(1).unwrap().steps[0].step;
    let agent = |t: &mut TempWb, row: u32| {
        t.wb.acting_as("user:a", |wb| wb.by_agent("agent:bot", Some("run"), |wb| wb.set_sheet_cells(sheet, &[sheet_input(row, 0, "bot")]))).unwrap();
        t.wb.steps(1).unwrap().steps[0].step
    };
    let first = agent(&mut t, 0);
    assert_eq!(t.wb.agent_steps_lost().unwrap(), 0);
    // As if each had changed all the cells there is room for.
    let huge = |t: &TempWb| t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET cells_kept = {} WHERE agent IS NOT NULL", crate::limits::UNDO_AGENT_CELLS)).unwrap();
    huge(&t);
    let second = agent(&mut t, 1);
    huge(&t);
    let third = agent(&mut t, 2);
    let gone = t.wb.undo_step(Some(first), false).unwrap_err().to_string();
    assert!(gone.contains("took its place in the undo log"), "{gone}");
    assert!(t.wb.undo_step(Some(second), false).is_err(), "only the newest fits");
    t.wb.undo_step(Some(third), false).unwrap().unwrap();
    t.wb.undo_step(Some(person), false).unwrap().unwrap();
    assert_eq!(scalar(&t.wb, "SELECT min(n) FROM t"), json!(0));
    // Cells a person typed where the agent wrote are still a conflict for a step that stays.
    let fourth = agent(&mut t, 3);
    t.wb.acting_as("user:a", |wb| wb.set_sheet_cells(sheet, &[sheet_input(3, 0, "mine")])).unwrap();
    assert!(t.wb.undo_step(Some(fourth), false).is_err());
}

/// Empty cells that undo clears get their previous format back, not the format of the input.
#[test]
fn undo_restores_the_format_of_empty_cells() {
    use crate::sheets::{CellArea, FillDirection, StylePatch};
    use crate::{SplitBy, SplitPlace};
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();

    // Plain typing: 15% makes an empty General cell a percent cell.
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "15%")]).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 0).as_deref(), Some("15%"));
    assert!(!t.wb.sheets().cell_style(0, 0, 0).unwrap().is_default());
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 0), None);
    assert!(t.wb.sheets().cell_style(0, 0, 0).unwrap().is_default(), "empty cell kept percent format");
    t.wb.undo_step(None, true).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 0).as_deref(), Some("15%"));

    // Split text to columns: undo of the new cells leaves them General, not percent/date.
    t.wb.with_sheets(|s| {
        s.set(0, &[sheet_input(1, 0, "x|15%"), sheet_input(2, 0, "x|1/4/2027")])
    }).unwrap();
    let place = SplitPlace::Cells { sheet: 0, area: CellArea { row: 1, column: 0, rows: 2, columns: 1 }, header: false };
    let by = SplitBy::Delimiter { text: "|".into(), merge: false };
    t.wb.split_column(&place, &by, true, None).unwrap();
    assert!(cell_text(&t.wb, 0, 1, 1).is_some() && cell_text(&t.wb, 0, 2, 1).is_some());
    assert!(!t.wb.sheets().cell_style(0, 1, 1).unwrap().is_default());
    assert!(!t.wb.sheets().cell_style(0, 2, 1).unwrap().is_default());
    t.wb.undo_step(None, false).unwrap();
    assert_eq!([cell_text(&t.wb, 0, 1, 1), cell_text(&t.wb, 0, 2, 1)], [None, None]);
    assert!(t.wb.sheets().cell_style(0, 1, 1).unwrap().is_default(), "split undo kept percent");
    assert!(t.wb.sheets().cell_style(0, 2, 1).unwrap().is_default(), "split undo kept date");
    t.wb.set_sheet_cells(0, &[sheet_input(1, 1, "7"), sheet_input(2, 1, "7")]).unwrap();
    assert_eq!([cell_text(&t.wb, 0, 1, 1), cell_text(&t.wb, 0, 2, 1)], [Some("7".into()), Some("7".into())]);

    // Fill right: E1 takes D1's [h]:mm format and formula; undo restores General.
    t.wb.with_sheets(|s| {
        s.set(0, &[sheet_input(0, 3, "=E1"), sheet_input(0, 5, "1.1")])?;
        let code = StylePatch { num_fmt: Some("[h]:mm".into()), ..Default::default() };
        s.set_style(0, CellArea { row: 0, column: 3, rows: 1, columns: 1 }, &code)?;
        s.set_style(0, CellArea { row: 0, column: 5, rows: 1, columns: 1 }, &code)
    }).unwrap();
    t.wb.with_sheets(|s| s.fill(0, CellArea { row: 0, column: 3, rows: 1, columns: 2 }, FillDirection::Right)).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 4).as_deref(), Some("26:24"));
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 4), None);
    assert!(t.wb.sheets().cell_style(0, 0, 4).unwrap().is_default(), "fill undo kept [h]:mm");
    t.wb.set_sheet_cells(0, &[sheet_input(0, 4, "7")]).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 0, 4).as_deref(), Some("7"));
}

/// What a cell shows and its number format.
fn seen(wb: &Workbook, row: u32, column: u32) -> (Option<String>, String) {
    (cell_text(wb, 0, row, column).filter(|t| !t.is_empty()), wb.sheets().number_format(0, row, column).unwrap())
}

fn cell_area(row: u32, column: u32, rows: u32, columns: u32) -> crate::sheets::CellArea {
    crate::sheets::CellArea { row, column, rows, columns }
}

/// Typed inputs that bring a format, one after another, in empty cells and in cells with a format:
/// undone to the start and redone to the end (#149).
#[test]
fn typed_formats_undo_to_the_start_and_redo_to_the_end() {
    use crate::sheets::StylePatch;
    let mut t = TempWb::new();
    let code = |code: &str| StylePatch { num_fmt: Some(code.into()), ..Default::default() };
    t.wb.with_sheets(|s| {
        s.create("S")?;
        s.set_style(0, cell_area(0, 2, 1, 1), &code("0.00"))?;
        s.set_style(0, cell_area(1, 2, 1, 1), &StylePatch { b: Some(true), ..Default::default() })
    })
    .unwrap();
    let inputs = [
        (0, 0, "15%"), (1, 0, "1/4/2027"), (2, 0, "$5.50"), (3, 0, "14:30"), (4, 0, "=A2+1"), (5, 0, "text"), (6, 0, "'007"),
        // Over what was typed before.
        (0, 0, "1/4/2027"), (0, 0, "7"), (1, 0, "14:30"),
        // Over a format that a person chose.
        (0, 2, "15%"), (0, 2, "1/4/2027"), (1, 2, "15%"),
        // A formula that fills three cells.
        (0, 6, "=A1:A3"),
    ];
    let all = |wb: &Workbook| -> Vec<_> { (0..8).flat_map(|r| (0..7).map(move |c| (r, c))).map(|(r, c)| (seen(wb, r, c), wb.sheets().cell_style(0, r, c).unwrap())).collect() };
    let mut states = vec![all(&t.wb)];
    for (row, column, value) in inputs {
        t.wb.set_sheet_cells(0, &[sheet_input(row, column, value)]).unwrap();
        states.push(all(&t.wb));
    }
    for round in 0..2 {
        for (i, want) in states.iter().enumerate().rev().skip(1) {
            assert!(t.wb.undo_step(None, false).unwrap().is_some());
            assert_eq!(&all(&t.wb), want, "round {round}, undo of {:?}", inputs[i]);
            if i == 8 {
                t.reopen();
            }
        }
        for (i, want) in states.iter().enumerate().skip(1) {
            assert!(t.wb.undo_step(None, true).unwrap().is_some());
            assert_eq!(&all(&t.wb), want, "round {round}, redo of {:?}", inputs[i - 1]);
        }
    }
}

/// An empty cell in a column or row with a format has that one again, and follows it when it changes.
/// Only a file that was imported has such columns, so this asks the engine itself.
#[test]
fn an_empty_cell_follows_its_column_again_after_undo() {
    use ironcalc::base::{expressions::types::Area, UserModel};
    let mut m = UserModel::new_empty("m", "en", "UTC", "en").unwrap();
    let column = Area { sheet: 0, row: 1, column: 5, width: 1, height: 1_048_576 };
    let row = Area { sheet: 0, row: 3, column: 1, width: 16_384, height: 1 };
    m.update_range_style(&column, "num_fmt", "0.000").unwrap();
    m.update_range_style(&row, "num_fmt", "0.0").unwrap();
    let code = |m: &UserModel, row: i32, column: i32| m.get_cell_style(0, row, column).unwrap().num_fmt;
    for (row, column, own) in [(1, 5, "0.000"), (3, 2, "0.0")] {
        m.set_user_input(0, row, column, "15%").unwrap();
        let typed = code(&m, row, column);
        assert_ne!(typed, own);
        m.undo().unwrap();
        assert_eq!(code(&m, row, column), own);
        m.redo().unwrap();
        assert_eq!(code(&m, row, column), typed);
        m.undo().unwrap();
    }
    m.update_range_style(&column, "num_fmt", "0").unwrap();
    assert_eq!(code(&m, 1, 5), "0");
}

/// `15%` typed in A1, with the bytes that the code of 0.6.0 stores for it. It can be read, and is still
/// written the same.
#[test]
fn a_step_stored_by_0_6_0_can_be_undone() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "15%")]).unwrap();
    let (stored, marks) = ("1500000000000000010100040004010401033135250001040101040100", "779C506A4AA97FB8");
    let kept = t.wb.raw_query("SELECT hex(cells), hex(marks) FROM _rf_steps ORDER BY step DESC LIMIT 1").unwrap().remove(0);
    assert_eq!(kept, [stored, marks].map(|h| duckdb::types::Value::Text(h.into())));
    t.reopen();
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(seen(&t.wb, 0, 0), (None, "general".into()));
    t.wb.undo_step(None, true).unwrap();
    assert_eq!(seen(&t.wb, 0, 0).0.as_deref(), Some("15%"));
}

/// A cell that a formula beside it fills can have a format of its own. Typing there and undoing
/// that keeps it, and the steps before can still be undone.
#[test]
fn undo_keeps_the_format_of_a_cell_that_a_formula_fills() {
    use crate::sheets::StylePatch;
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "=SEQUENCE(3)")]).unwrap();
    t.wb.with_sheets(|s| s.set_style(0, cell_area(1, 0, 1, 1), &StylePatch { num_fmt: Some("0.00".into()), b: Some(true), ..Default::default() })).unwrap();
    let (cell, style) = (seen(&t.wb, 1, 0), t.wb.sheets().cell_style(0, 1, 0).unwrap());
    assert_eq!(cell, (Some("2.00".into()), "0.00".into()));

    t.wb.set_sheet_cells(0, &[sheet_input(1, 0, "15%")]).unwrap();
    t.wb.undo_step(None, false).unwrap();
    assert_eq!((seen(&t.wb, 1, 0), t.wb.sheets().cell_style(0, 1, 0).unwrap()), (cell, style));
    assert_eq!(cell_text(&t.wb, 0, 2, 0).as_deref(), Some("3"));

    // The format goes, and then the formula.
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(seen(&t.wb, 1, 0), (Some("2".into()), "general".into()));
    t.wb.undo_step(None, false).unwrap();
    for row in 0..3 {
        assert_eq!(seen(&t.wb, row, 0), (None, "general".into()));
    }
}

/// A paste over several cells, some empty and one with a format.
#[test]
fn undo_of_a_paste_restores_each_format() {
    use crate::sheets::{PasteMode, PastedCell, StylePatch};
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| {
        s.create("S")?;
        s.set_style(0, cell_area(1, 1, 1, 1), &StylePatch { num_fmt: Some("0.00".into()), ..Default::default() })
    })
    .unwrap();
    let cell = |value: &str| PastedCell { value: value.into(), text: false, style: None, formula: None };
    let rows = [vec![cell("15%"), cell("1/4/2027")], vec![cell("$5"), cell("15%")]];
    let all = |wb: &Workbook| [(0, 0), (0, 1), (1, 0), (1, 1)].map(|(r, c)| seen(wb, r, c));
    // The first keeps the format each input brings, the second replaces the formats.
    for mode in [PasteMode::Values, PasteMode::All] {
        let before = all(&t.wb);
        t.wb.paste_cells(0, (0, 0), &rows, mode, &Default::default()).unwrap();
        let after = all(&t.wb);
        assert_eq!(after[0].1 == "general", mode == PasteMode::All, "{after:?}");
        for _ in 0..2 {
            t.wb.undo_step(None, false).unwrap();
            assert_eq!(all(&t.wb), before);
            t.wb.undo_step(None, true).unwrap();
            assert_eq!(all(&t.wb), after);
        }
        t.wb.undo_step(None, false).unwrap();
    }
}

/// `=SEQUENCE(3)` in A1 and a bold A2, which the formula fills.
fn with_a_bold_filled_cell() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S").map(|_| ())).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(0, 0, "=SEQUENCE(3)")]).unwrap();
    t.wb.with_sheets(|s| s.set_style(0, cell_area(1, 0, 1, 1), &crate::sheets::StylePatch { b: Some(true), ..Default::default() })).unwrap();
    t
}

/// What A2 shows, and whether it is bold.
fn a2(wb: &Workbook) -> (String, bool) {
    (cell_text(wb, 0, 1, 0).unwrap_or_default(), wb.sheets().cell_style(0, 1, 0).unwrap().b)
}

/// The diffs and the marks of the latest step, in hex.
fn last_step(wb: &Workbook) -> [String; 2] {
    let row = wb.raw_query("SELECT hex(cells), hex(marks) FROM _rf_steps ORDER BY step DESC LIMIT 1").unwrap().remove(0);
    [0, 1].map(|i| match &row[i] {
        duckdb::types::Value::Text(t) => t.clone(),
        other => panic!("{other:?}"),
    })
}

/// The step that the code of 0.6.0 stored for `hello` typed in A2: it says that there was no cell.
const HELLO_0_6_0: [&str; 2] = ["17000000000000000101000400040204010568656C6C6F0001040101040100", "29A98EA5E2A34500"];

#[test]
fn a_step_of_0_6_0_over_a_filled_cell_keeps_its_format_when_undone() {
    let mut t = with_a_bold_filled_cell();
    t.wb.set_sheet_cells(0, &[sheet_input(1, 0, "hello")]).unwrap();
    let [cells, marks] = HELLO_0_6_0;
    t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET cells = unhex('{cells}'), marks = unhex('{marks}') WHERE step = (SELECT max(step) FROM _rf_steps)")).unwrap();
    t.reopen();
    assert_eq!(a2(&t.wb), ("hello".into(), true));
    for _ in 0..2 {
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(a2(&t.wb), ("2".into(), true));
        // The steps before are not out of reach.
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(a2(&t.wb), ("2".into(), false));
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(a2(&t.wb), (String::new(), false));
        for after in [("2", false), ("2", true), ("hello", true)] {
            t.wb.undo_step(None, true).unwrap();
            assert_eq!(a2(&t.wb), (after.0.into(), after.1));
        }
    }
}

/// The same while formulas wait for the person: undo leaves `#SPILL!` in A1, and A2 is empty.
#[test]
fn a_step_of_0_6_0_over_a_filled_cell_keeps_its_format_when_formulas_wait() {
    let mut t = with_a_bold_filled_cell();
    t.wb.set_calculation(crate::CalculationOptions { manual: true, ..Default::default() }).unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(1, 0, "hello")]).unwrap();
    let [cells, marks] = HELLO_0_6_0;
    t.wb.conn.execute_batch(&format!("UPDATE _rf_steps SET cells = unhex('{cells}'), marks = unhex('{marks}') WHERE step = (SELECT max(step) FROM _rf_steps)")).unwrap();
    t.reopen();
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(a2(&t.wb), (String::new(), true));
    t.wb.undo_step(None, true).unwrap();
    assert_eq!(a2(&t.wb), ("hello".into(), true));
}

/// What this version stores for the same input: an empty cell with the format, not "no cell".
#[test]
fn a_step_over_a_filled_cell_stores_its_format() {
    let mut t = with_a_bold_filled_cell();
    t.wb.set_sheet_cells(0, &[sheet_input(1, 0, "hello")]).unwrap();
    assert_eq!(last_step(&t.wb), ["1A000000000000000101000400040204010568656C6C6F0100040101040101040100", HELLO_0_6_0[1]]);
}

/// A link with a text of its own types that text in the cell.
#[test]
fn undo_of_a_link_keeps_the_format_of_a_cell_that_a_formula_fills() {
    let mut t = with_a_bold_filled_cell();
    let before = t.wb.sheets().cell_style(0, 1, 0).unwrap();
    t.wb.with_sheets(|s| s.set_cell_link(0, 1, 0, "https://example.com", Some("site"))).unwrap();
    assert_eq!(last_step(&t.wb)[0], "880000000000000001032C000504000402040104736974650100040104000402040101000767656E6572616C0200000100040C0205496E7465720402000000000000000000000767656E6572616C0200010100040C01040A060005496E74657204020000000000000000000400040204010001001368747470733A2F2F6578616D706C652E636F6D0001040101040100");
    t.reopen();
    for _ in 0..2 {
        t.wb.undo_step(None, false).unwrap();
        assert_eq!((a2(&t.wb), t.wb.sheets().cell_style(0, 1, 0).unwrap()), (("2".into(), true), before.clone()));
        t.wb.undo_step(None, false).unwrap();
        assert_eq!(a2(&t.wb), ("2".into(), false));
        t.wb.undo_step(None, true).unwrap();
        t.wb.undo_step(None, true).unwrap();
        assert_eq!(a2(&t.wb).0, "site");
    }
}
