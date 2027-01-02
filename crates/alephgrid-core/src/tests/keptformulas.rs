//! The texts of formulas over Tables that a step keeps (`comesback.rs`): those that moving the cells back does not
//! give again. Undo brings each back as it was, and Redo as it was after the change, also in the workbook opened
//! again and when the Table got another name in between.
use super::hiddenundo::{area, at, columns, cut, flip, latest, put, rows, Change, Made};
use super::sheetcomesback::{all, differ, sales, small, sound, there_and_back};
use super::*;
use crate::steps::Footprint;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The sheets of [`book`] by index. `sales` and `goods` come first.
const PLAN: u32 = 2;
const FRONT: u32 = 3;

/// `Plan` has numbers that formulas over Tables read: on `Front`, on `Plan` itself, and in a calculated column.
fn book() -> TempWb {
    static BOOK: Made = Made::by(make_book);
    BOOK.copy()
}

fn make_book() -> TempWb {
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    sales(wb);
    small(wb, "goods");
    wb.with_sheets(|s| ["Plan", "Front"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    put(wb, PLAN, &[
        ("A1", "1"), ("A2", "2"), ("A3", "3"), ("A4", "4"), ("A5", "5"), ("A6", "6"),
        ("C1", "r1"), ("C2", "x"), ("C3", "r2"), ("C6", "r3"),
        // Beside the cells, and in a row that no test takes away.
        ("E6", "=SUM(sales[amount],A2:A5)"),
    ]).unwrap();
    put(wb, FRONT, &[
        // A cell, a range that gets shorter, one that loses its edge, and one of which nothing is left.
        ("A1", "=SUM(sales[amount],Plan!A3)"),
        ("A2", "=SUM(sales[amount],Plan!A1:A6)"),
        ("A3", "=SUM(sales[amount],Plan!$A$3:$A$5)"),
        ("A4", "=SUM(sales[amount],Plan!A2:A3)"),
        ("B1", "=COUNTIFS(sales[region],Plan!C1)"),
        ("B2", "=COUNTIFS(sales[region],Plan!C3)"),
        ("B3", "=COUNTIFS(sales[region],C9)"),
        ("C9", "r3"),
    ]).unwrap();
    wb.add_formula_column_as("goods", "x", "=[@n]*Plan!$A$3+Plan!$A$6", FormulaLanguage::Sheet).unwrap();
    t
}

/// An agent does all of this in one change, and for Ana: it is in her undo.
fn agent(wb: &mut Workbook, ops: &[SheetOp]) -> anyhow::Result<()> {
    let change = AgentChange { ops, id: None, actor: "ana", writer: "agent:1", agent: "bot", run: None, label: "tidy up", summary: "tidy up".into(), taint: &[] };
    let (_, done) = wb.change_by_agent(change, |_, _, _| Ok(true))?;
    assert!(done.is_some(), "the change was not made");
    Ok(())
}

fn row_out(row: u32) -> SheetOp {
    SheetOp::DeleteRows { sheet: "Plan".into(), row, count: 1 }
}

fn column(name: &str, formula: &str) -> SheetOp {
    SheetOp::AddColumn { table: "goods".into(), name: name.into(), sql_type: None, formula: Some(formula.into()) }
}

fn column_out(name: &str) -> SheetOp {
    SheetOp::DeleteColumn { table: "goods".into(), column: name.into() }
}

fn none_wrong(wrong: Vec<String>) {
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// Whatever takes the cells away, or puts others in their place: one person does it, undoes it, redoes it and undoes
/// it once more.
#[test]
fn formulas_read_the_cells_again_whatever_took_them_away() {
    let changes = [
        ("rows deleted", Change("sheet_delete_rows", |wb| rows(wb, PLAN, 1, -2))),
        ("the first row deleted", Change("sheet_delete_rows", |wb| rows(wb, PLAN, 0, -1))),
        ("a column deleted", Change("sheet_delete_columns", |wb| columns(wb, PLAN, 0, -1))),
        ("cells taken out", Change("", |wb| wb.shift_sheet_cells(PLAN, area("A3:C3"), CellShift::Up))),
        ("cells taken out, those on the right move", Change("", |wb| wb.shift_sheet_cells(PLAN, area("A3:A4"), CellShift::Left))),
        ("a cell pasted over another", Change("sheet_move", |wb| cut(wb, PLAN, "C1", "C3"))),
        ("a cell pasted over one of another sheet", Change("sheet_move", |wb| wb.with_sheets(|s| s.move_cells(PLAN, area("C1"), FRONT, at("C9"))).map(|_| ()))),
        // The range that loses its last row gets one in the middle then: it looks as it did before.
        ("a row deleted and one put in", Change("sheet_delete_rows", |wb| {
            rows(wb, PLAN, 4, -1)?;
            rows(wb, PLAN, 3, 1)
        })),
        ("rows deleted by an agent", Change("", |wb| agent(wb, &[row_out(2), row_out(0)]))),
    ];
    none_wrong(changes.into_iter().flat_map(|(way, change)| there_and_back(way, book, change)).collect());
}

/// An agent's change can delete rows, and add or delete a calculated column that reads the others, in any order.
#[test]
fn a_calculated_column_and_deleted_rows_in_one_change() {
    let changes = [
        ("a column added, then a row deleted", Change("", |wb| agent(wb, &[column("y", "=[@n]*Plan!$A$4"), row_out(0)]))),
        ("a row deleted, then a column added", Change("", |wb| agent(wb, &[row_out(0), column("y", "=[@n]*Plan!$A$3")]))),
        ("a column added, and the row that it reads deleted", Change("", |wb| agent(wb, &[column("y", "=[@n]*Plan!$A$4"), row_out(3)]))),
        ("a column deleted, then a row", Change("", |wb| agent(wb, &[column_out("x"), row_out(0)]))),
        ("a row deleted, then a column", Change("", |wb| agent(wb, &[row_out(0), column_out("x")]))),
        ("the row that a column reads deleted, then the column", Change("", |wb| agent(wb, &[row_out(2), column_out("x")]))),
        ("a row deleted, a column deleted, and another row", Change("", |wb| agent(wb, &[row_out(0), column_out("x"), row_out(0)]))),
    ];
    none_wrong(changes.into_iter().flat_map(|(way, change)| there_and_back(way, book, change)).collect());
}

/// Ben writes formulas that read rows which Ana put in. When she undoes that, they lose these cells. Redo brings the
/// rows again, and the formulas read them as Ben wrote it.
#[test]
fn formulas_written_since_read_the_rows_again_that_redo_puts_in() {
    let mut t = book();
    Change("sheet_insert_rows", |wb| rows(wb, PLAN, 1, 2)).run(&mut t.wb, "ana").unwrap();
    Change("sheet_set", |wb| {
        put(wb, FRONT, &[("D1", "=SUM(sales[amount],Plan!A2)"), ("D2", "=SUM(sales[amount],Plan!A2:A3)"), ("D3", "=SUM(sales[amount],Plan!A1:A3)"), ("D4", "=SUM(sales[amount],Plan!A2:A4)")])
    }).run(&mut t.wb, "ben").unwrap();
    let with = sound(all(&mut t.wb));
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    let without = all(&mut t.wb);
    assert!(without["Front!D1"].0.contains("#REF!"), "{:?}", without["Front!D1"]);
    let mut wrong = Vec::new();
    for (when, redo, right) in [("redone", true, &with), ("undone once more", false, &without), ("redone once more", true, &with)] {
        if when.ends_with("more") {
            t.reopen();
        }
        flip(&mut t.wb, "ana", None, redo).unwrap_or_else(|e| panic!("not {when}: {e:#}")).unwrap();
        wrong.extend(differ(right, &all(&mut t.wb), &[""]).iter().map(|d| format!("{when}: {d}")));
    }
    none_wrong(wrong);
}

/// The Tables and their columns get other names between the change and Undo. What comes back says the new names, as
/// in a workbook in which no row was deleted.
#[test]
fn the_texts_follow_a_table_and_its_columns_to_their_new_names() {
    const DELETED: Change = Change("", |wb| agent(wb, &[row_out(2), column_out("x")]));
    const RENAMED: Change = Change("", |wb| {
        wb.rename_column("sales", "region", "place")?;
        wb.rename_table("sales", "orders")?;
        wb.rename_column("goods", "n", "number")?;
        wb.rename_table("goods", "things").map(|_| ())
    });
    let mut other = book();
    RENAMED.run(&mut other.wb, "ben").unwrap();
    let before = sound(all(&mut other.wb));
    let mut t = book();
    DELETED.run(&mut t.wb, "ana").unwrap();
    let step = latest(&t.wb, "ana");
    RENAMED.run(&mut t.wb, "ben").unwrap();
    let after = all(&mut t.wb);
    let mut wrong = Vec::new();
    for (when, redo, right) in [("undone", false, &before), ("redone", true, &after), ("undone once more", false, &before)] {
        flip(&mut t.wb, "ana", Some(step), redo).unwrap_or_else(|e| panic!("not {when}: {e:#}")).unwrap();
        wrong.extend(differ(right, &all(&mut t.wb), &[""]).iter().map(|d| format!("{when}: {d}")));
        t.reopen();
    }
    none_wrong(wrong);
}

/// A formula that somebody wrote in place of one that the step keeps is not written over, and Undo goes through. It
/// follows the cells like any other.
#[test]
fn a_formula_that_was_replaced_since_stays_as_it_is() {
    let mut t = book();
    Change("sheet_delete_rows", |wb| rows(wb, PLAN, 2, -1)).run(&mut t.wb, "ana").unwrap();
    Change("sheet_set", |wb| {
        put(wb, FRONT, &[("A1", "=SUM(sales[amount],Plan!A5)")])?;
        wb.update_formula("goods", "x", "=[@n]*Plan!$A$5")
    }).run(&mut t.wb, "ben").unwrap();
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    let now = all(&mut t.wb);
    assert_eq!(now["Front!A1"], ("=SUM(sales[amount],Plan!A6)".into(), "4956".into()));
    assert_eq!(now["goods[x]"].0, "=[@n]*Plan!$A$6");
    // The others are as they were before the row went.
    assert_eq!(now["Front!A3"], ("=SUM(sales[amount],Plan!$A$3:$A$5)".into(), "4962".into()));
}

/// Two sheets are deleted, one of them with the name that a new sheet gets by itself, and a new one is called like the
/// other. Undone one after the other, the formulas and names that read the deleted ones read them again.
#[test]
fn a_new_sheet_takes_no_formula_of_a_deleted_one_with_it() {
    const REPORT: u32 = 1;
    const FIRST: u32 = 3;
    let mut t = TempWb::new();
    let wb = &mut t.wb;
    sales(wb);
    wb.with_sheets(|s| ["Report", "Front", "Sheet1"].iter().try_for_each(|name| s.create(name).map(|_| ()))).unwrap();
    wb.with_sheets(|s| s.define_name("factor", None, "=Report!$A$1")).unwrap();
    put(wb, REPORT, &[("A1", "7"), ("B1", "=SUM(sales[amount],A1)")]).unwrap();
    put(wb, FIRST, &[("A1", "11")]).unwrap();
    put(wb, 2, &[("A1", "=Report!A1*2"), ("A2", "=SUM(Report!A1:A2)"), ("A3", "=factor*3"), ("A4", "=SUM(sales[amount])*factor"), ("A5", "=Sheet1!A1*5")]).unwrap();
    let steps = [
        ("the first deletion", Change("sheet_delete", |wb| wb.delete_sheet(FIRST))),
        ("the second deletion", Change("sheet_delete", |wb| wb.delete_sheet(REPORT))),
        ("the new sheet", Change("sheet_create", |wb| wb.with_sheets(|s| s.create("Report")).map(|_| ()))),
    ];
    let mut states = vec![sound(all(&mut t.wb))];
    for (_, change) in steps {
        change.run(&mut t.wb, "ana").unwrap();
        states.push(all(&mut t.wb));
    }
    assert_eq!(states[3]["Front!A5"].0, "=Sheet1!A1*5", "it does not go over to the new sheet");
    let mut wrong = Vec::new();
    for round in ["", "once more, ", "opened again, "] {
        for (at, redo) in [(2, false), (1, false), (0, false), (1, true), (2, true), (3, true)] {
            let (step, how) = if redo { (steps[at - 1].0, "redone") } else { (steps[at].0, "undone") };
            flip(&mut t.wb, "ana", None, redo).unwrap_or_else(|e| panic!("{round}{step} not {how}: {e:#}")).unwrap();
            wrong.extend(differ(&states[at], &all(&mut t.wb), &[""]).iter().map(|d| format!("{round}{step} {how}: {d}")));
        }
        t.reopen();
    }
    none_wrong(wrong);
}

/// Ben added a sheet, which is called `Sheet1` by itself. Ana's sheet never was, so it goes and comes back.
#[test]
fn a_new_sheet_with_a_name_never_had_another() {
    let mut t = book();
    Change("sheet_create", |wb| wb.with_sheets(|s| s.create("Extra")).map(|_| ())).run(&mut t.wb, "ana").unwrap();
    Change("sheet_create", |wb| wb.with_sheets(|s| s.create("")).map(|_| ())).run(&mut t.wb, "ben").unwrap();
    let tabs = |t: &TempWb| t.wb.sheets().list().into_iter().map(|s| s.name).collect::<Vec<_>>();
    assert_eq!(tabs(&t)[4..], ["Extra", "Sheet1"]);
    flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
    assert_eq!(tabs(&t)[4..], ["Sheet1"]);
    flip(&mut t.wb, "ana", None, true).unwrap().unwrap();
    assert_eq!(tabs(&t)[4..], ["Extra", "Sheet1"]);
}

// ---- The log ----

/// What 0.7.0 reads of a step in the log. It passes over what it does not know.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Earlier {
    touched: BTreeSet<u32>,
    moved: BTreeSet<u32>,
    tabs: BTreeSet<u32>,
    settings: BTreeSet<u32>,
    lines: bool,
    reordered: bool,
    formulas: bool,
    names: bool,
}

pub(super) fn logged(wb: &Workbook, step: u64) -> String {
    wb.conn.query_row("SELECT sheets FROM _rf_steps WHERE step = ?", [step as i64], |r| r.get(0)).unwrap()
}

pub(super) fn log_as(wb: &Workbook, step: u64, sheets: &str) {
    wb.conn.execute("UPDATE _rf_steps SET sheets = ? WHERE step = ?", duckdb::params![sheets, step as i64]).unwrap();
}

/// A step of now as 0.7.0 would have written it.
pub(super) fn as_earlier(sheets: &str) -> String {
    serde_json::to_string(&serde_json::from_str::<Earlier>(sheets).unwrap()).unwrap()
}

/// The log stays readable both ways: 0.7.0 finds what it looks for in a step of now, and a step of 0.7.0 is read. One
/// that has nothing more to keep is written as 0.7.0 wrote it, and says at its end that this version made it.
#[test]
fn a_step_in_the_log_is_read_by_this_version_and_the_one_before() {
    let mut t = book();
    Change("sheet_delete_rows", |wb| rows(wb, PLAN, 1, -2)).run(&mut t.wb, "ana").unwrap();
    let new = logged(&t.wb, latest(&t.wb, "ana"));
    assert!(new.contains("\"texts\":["), "{new}");
    let plan = t.wb.sheets().tabs()[PLAN as usize].0;
    let seen: Earlier = serde_json::from_str(&new).unwrap();
    assert!(seen.moved == BTreeSet::from([plan]) && seen.lines, "{new}");
    // What is new comes last: `sheet_ids_used` looks for the first `tabs`.
    assert!(new.starts_with(as_earlier(&new).strip_suffix('}').unwrap()), "{new}");

    let old = r#"{"touched":[3],"moved":[3],"tabs":[],"settings":[],"lines":true,"reordered":false,"formulas":false,"names":false}"#;
    let read: Footprint = serde_json::from_str(old).unwrap();
    assert!(read.texts.is_empty() && read.moved.contains(&3) && read.lines);
    assert_eq!(serde_json::to_string(&read).unwrap(), old);
    // Nothing reads the rows below.
    Change("sheet_delete_rows", |wb| rows(wb, PLAN, 20, -2)).run(&mut t.wb, "ana").unwrap();
    let step = latest(&t.wb, "ana");
    let plain = logged(&t.wb, step);
    assert_eq!(plain, format!("{},\"known\":[{step},{step}]}}", as_earlier(&plain).strip_suffix('}').unwrap()));
}

/// 0.7.0 undoes a step of now as it does its own: the cells come back, and the formulas that lost them do not. It
/// leaves the kept texts alone. Here it is this version that undoes it without them. Then the step is redone and
/// undone with them: right, or refused and nothing changed.
#[test]
fn a_step_that_an_earlier_version_undid_in_between() {
    for change in [Change("sheet_delete_rows", |wb| rows(wb, PLAN, 2, -1)), Change("sheet_move", |wb| cut(wb, PLAN, "C1", "C3"))] {
        let mut t = book();
        let before = sound(all(&mut t.wb));
        change.run(&mut t.wb, "ana").unwrap();
        let step = latest(&t.wb, "ana");
        let kept = logged(&t.wb, step);
        assert!(kept.contains("\"texts\":["), "{kept}");
        log_as(&t.wb, step, &as_earlier(&kept));
        let was = fingerprint(&t.wb);
        let undone = flip(&mut t.wb, "ana", None, false);
        if change.0 == "sheet_move" {
            // Nothing in the log of an earlier version tells which formula read the cell that was pasted over.
            let e = undone.unwrap_err();
            assert!(format!("{e:#}").contains("a cell was pasted over Plan!C3, and nothing tells which formulas over Tables read the one that was there before"), "{e:#}");
            assert_eq!(fingerprint(&t.wb), was);
            continue;
        }
        undone.unwrap().unwrap();
        log_as(&t.wb, step, &kept);
        t.reopen();
        let was = fingerprint(&t.wb);
        match flip(&mut t.wb, "ana", None, true) {
            Ok(done) => {
                done.unwrap();
                flip(&mut t.wb, "ana", None, false).unwrap().unwrap();
                none_wrong(differ(&before, &all(&mut t.wb), &[""]));
            }
            Err(e) => {
                assert!(format!("{e:#}").ends_with("cells that formulas over Tables read were moved since; nothing was changed"), "{e:#}");
                assert_eq!(fingerprint(&t.wb), was);
            }
        }
    }
}

/// Before 0.8.0 a step that moved cells and deleted a calculated column kept one text of its formula, and nothing says
/// whether that is from before or after the cells moved. Undo is refused then.
#[test]
fn an_earlier_step_that_moved_cells_and_took_a_column_is_refused() {
    let mut t = book();
    Change("", |wb| agent(wb, &[row_out(0), column_out("x")])).run(&mut t.wb, "ana").unwrap();
    let step = latest(&t.wb, "ana");
    log_as(&t.wb, step, &as_earlier(&logged(&t.wb, step)));
    t.reopen();
    let was = fingerprint(&t.wb);
    let e = flip(&mut t.wb, "ana", Some(step), false).unwrap_err();
    assert_eq!(format!("{e:#}"), "“tidy up” cannot be undone: cells that the formula of \"x\" in \"goods\" reads were moved by the same change; nothing was changed");
    assert_eq!(fingerprint(&t.wb), was);
}
