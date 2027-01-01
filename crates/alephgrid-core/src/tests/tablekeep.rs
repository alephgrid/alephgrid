//! *Format as table* and *Convert to range* are one undo step each (`tablekeep.rs`).

use super::*;
use crate::sheets::CellArea;

const AREA: CellArea = CellArea { row: 0, column: 1, rows: 4, columns: 3 };

/// `item`, `price` and a formula in B1:D4, a total beside them, and something in A1.
fn things() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("Data")).unwrap();
    let mut cells = vec![sheet_input(0, 0, "note"), sheet_input(0, 6, "=SUM(C2:C4)")];
    for (r, line) in [["item", "price", "twice"], ["pen", "$1.50", "=C2*2"], ["ink", "$4.00", "=C3*2"], ["cap", "$2.00", "=C4*2"]].iter().enumerate() {
        cells.extend(line.iter().enumerate().map(|(c, v)| sheet_input(r as u32, 1 + c as u32, v)));
    }
    t.wb.set_sheet_cells(0, &cells).unwrap();
    t
}

fn undo(t: &mut TempWb) -> crate::StepOutcome {
    t.wb.undo_step(None, false).unwrap().unwrap()
}

fn redo(t: &mut TempWb) -> crate::StepOutcome {
    t.wb.undo_step(None, true).unwrap().unwrap()
}

/// Everything a person sees: the cells with their formulas, and each Table with its rows.
fn all(t: &TempWb) -> Vec<String> {
    let mut out = Vec::new();
    let sheets = t.wb.sheets().list();
    for info in sheets {
        let block = t.wb.sheets().fetch(info.index, 0, 12, 12).unwrap();
        for (r, row) in block.rows.iter().enumerate() {
            out.extend(row.iter().enumerate().filter_map(|(c, x)| x.as_ref().map(|x| format!("{}!{r},{c} {} {:?}", info.name, x.0, x.2))));
        }
        for h in t.wb.sheet_tables(Some(info.index)).unwrap() {
            let rows = t.wb.reader().unwrap().run_query(&format!("SELECT * FROM \"{}\"", h.table), &[], 100).unwrap().rows;
            out.push(format!("{} at {}!{} {:?} {:?} {:?} {rows:?}", h.table, info.name, h.column, h.columns, h.view, serde_json::to_string(&t.wb.presentation(&h.table).unwrap()).unwrap()));
        }
    }
    out
}

/// Undo gives `before` and redo gives `after`, again and again, also after a restart.
fn there_and_back(t: &mut TempWb, before: &[String], after: &[String]) {
    for i in 0..3 {
        undo(t);
        assert_eq!(all(t), before, "undo {i}");
        if i == 1 {
            t.reopen();
        }
        redo(t);
        assert_eq!(all(t), after, "redo {i}");
    }
}

#[test]
fn format_as_table_is_one_undo_step() {
    // In place, and on a sheet of its own.
    for below in [false, true] {
        let mut t = things();
        if below {
            t.wb.set_sheet_cells(0, &[sheet_input(8, 1, "below")]).unwrap();
        }
        let before = all(&t);
        let made = t.wb.range_to_table(0, AREA, "Things", true).unwrap();
        assert_eq!(made.in_place, !below);
        let after = all(&t);
        there_and_back(&mut t, &before, &after);
        undo(&mut t);
        assert!(t.wb.list_tables().unwrap().is_empty());
        assert_eq!(t.wb.sheets().list().len(), 1);
    }
}

#[test]
fn convert_to_range_is_one_undo_step_and_the_table_comes_back_whole() {
    let mut t = things();
    let name = t.wb.range_to_table(0, AREA, "Things", true).unwrap().table.name;
    t.wb.add_formula_column(&name, "gross", "price * 1.2").unwrap();
    t.wb.set_table_view(&name, ViewSpec { sort: vec![SortKey { column: "price".into(), desc: true }], ..spec(&name) }).unwrap();
    let view = t.wb.open_view(spec(&name)).unwrap().view_id;
    t.wb.edit(view, &[edit(0, "item", "marker")]).unwrap();
    let before = all(&t);
    t.wb.table_to_range(&name).unwrap();
    let after = all(&t);
    assert!(t.wb.list_tables().unwrap().is_empty());
    there_and_back(&mut t, &before, &after);
    // Back again, the Table's own earlier steps work, down to the cells it was made from.
    undo(&mut t);
    let first = all(&t);
    let mut n = 0;
    while !t.wb.list_tables().unwrap().is_empty() {
        undo(&mut t);
        n += 1;
    }
    assert_eq!(n, 4);
    for _ in 0..n {
        redo(&mut t);
    }
    assert_eq!(all(&t), first);
    redo(&mut t);
    assert_eq!(all(&t), after);
}

#[test]
fn later_work_stops_the_undo_of_a_conversion() {
    let mut t = things();
    let step = {
        t.wb.range_to_table(0, AREA, "Things", true).unwrap();
        t.wb.revision().unwrap()
    };
    let view = t.wb.open_view(spec("Things")).unwrap().view_id;
    t.wb.edit(view, &[edit(0, "item", "marker")]).unwrap();
    let kept = all(&t);
    let e = t.wb.undo_step(Some(step), false).unwrap_err();
    assert!(format!("{e:#}").contains("changed since"), "{e:#}");
    assert_eq!(all(&t), kept);
    undo(&mut t);
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    redo(&mut t);

    // Its name is taken, or its cells changed.
    t.wb.table_to_range("Things").unwrap();
    let step = t.wb.revision().unwrap();
    let made = t.wb.with_sheets(|s| s.create("Other")).unwrap();
    let other = made.index;
    t.wb.set_sheet_cells(other, &[sheet_input(0, 0, "x"), sheet_input(1, 0, "1")]).unwrap();
    t.wb.range_to_table(other, CellArea { row: 0, column: 0, rows: 2, columns: 1 }, "Things", true).unwrap();
    // The steps of the Table that is away do not follow the other one's name.
    t.wb.rename_table("Things", "Mine").unwrap();
    t.wb.rename_table("Mine", "things").unwrap();
    let kept = all(&t);
    let e = t.wb.undo_step(Some(step), false).unwrap_err();
    assert!(format!("{e:#}").contains("another table"), "{e:#}");
    assert_eq!(all(&t), kept);
    t.wb.rename_table("things", "Mine").unwrap();
    t.wb.set_sheet_cells(0, &[sheet_input(1, 1, "typed")]).unwrap();
    assert!(t.wb.undo_step(Some(step), false).is_err());
    undo(&mut t);
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    assert_eq!(t.wb.list_tables().unwrap().len(), 2);
}

#[test]
fn locks_stop_the_undo_and_redo_of_a_conversion() {
    let lock = |t: &mut TempWb, on: bool| t.wb.set_sheet_locks(0, crate::SheetLocks { sheet: on, ..Default::default() }).unwrap();
    let mut t = things();
    lock(&mut t, true);
    assert!(t.wb.range_to_table(0, AREA, "Things", true).is_err());
    lock(&mut t, false);
    t.wb.range_to_table(0, AREA, "Things", true).unwrap();
    let step = t.wb.revision().unwrap();
    lock(&mut t, true);
    assert!(t.wb.undo_step(Some(step), false).is_err());
    assert!(t.wb.table_to_range("Things").is_err());
    lock(&mut t, false);
    t.wb.undo_step(Some(step), false).unwrap().unwrap();
    lock(&mut t, true);
    assert!(t.wb.undo_step(Some(step), true).is_err());
    lock(&mut t, false);
    t.wb.undo_step(Some(step), true).unwrap().unwrap();
    t.wb.table_to_range("Things").unwrap();
    let step = t.wb.revision().unwrap();
    lock(&mut t, true);
    assert!(t.wb.undo_step(Some(step), false).is_err());
    assert!(t.wb.list_tables().unwrap().is_empty());
}

/// What is done with a Table one after the other, for the tests of locks below.
type Act = (&'static str, fn(&mut Workbook) -> anyhow::Result<()>);

const ACTS: [Act; 5] = [
    ("format as table", |wb| wb.range_to_table(0, AREA, "Things", true).map(|_| ())),
    ("a value", |wb| {
        let view = wb.open_view(spec("Things"))?.view_id;
        wb.edit(view, &[edit(0, "item", "marker")]).map(|_| ())
    }),
    ("a sort", |wb| wb.set_table_view("Things", ViewSpec { sort: vec![SortKey { column: "price".into(), desc: true }], ..spec("Things") }).map(|_| ())),
    ("a column", |wb| wb.add_formula_column("Things", "gross", "price * 1.2")),
    ("convert to range", |wb| wb.table_to_range("Things").map(|_| ())),
];

/// A lock holds as well when the sheet of the Table is hidden: everybody who edits may hide it. Undo and redo of all
/// that was done with the Table are refused in the same words as on a shown sheet, and change nothing. Once the lock
/// is off they go through.
#[test]
fn locks_stop_undo_and_redo_alike_when_the_sheet_of_the_table_is_hidden() {
    fn answers(hides: bool) -> Vec<String> {
        let everything = |t: &TempWb| {
            let _hidden = crate::sheets::HiddenToo::new();
            (all(t), fingerprint(&t.wb))
        };
        let mut t = things();
        t.wb.with_sheets(|s| s.create("Front")).unwrap();
        let mut said = Vec::new();
        for (what, act) in ACTS {
            act(&mut t.wb).unwrap_or_else(|e| panic!("{what}: {e:#}"));
            let step = t.wb.revision().unwrap();
            for redo in [false, true] {
                let allow = crate::SheetAllowed { sort: false, ..Default::default() };
                t.wb.set_sheet_locks(0, crate::SheetLocks { sheet: true, allow, ..Default::default() }).unwrap();
                if hides {
                    t.wb.with_sheets(|s| s.hide_sheet(0)).unwrap();
                }
                let before = everything(&t);
                let answer = t.wb.undo_step(Some(step), redo).map_or_else(|e| format!("{e:#}"), |done| format!("it is done: {done:?}"));
                assert!(everything(&t) == before, "{what}, hidden {hides}, redo {redo}: something changed: {answer}");
                said.push(format!("{what}, redo {redo}: {answer}"));
                if hides {
                    t.wb.with_sheets(|s| s.unhide_sheet("Data")).unwrap();
                }
                t.wb.set_sheet_locks(0, crate::SheetLocks::default()).unwrap();
                t.wb.undo_step(Some(step), redo).unwrap_or_else(|e| panic!("{what}, hidden {hides}, redo {redo}, without the lock: {e:#}")).unwrap();
            }
        }
        said
    }
    let shown = answers(false);
    assert_eq!(shown.len(), 2 * ACTS.len());
    assert!(shown.iter().all(|s| s.contains("lock") && s.contains("nothing was changed")), "{shown:#?}");
    assert_eq!(answers(true), shown);
}

/// When a workbook has locks and the sheet of a Table cannot be found in it, nobody knows whether they stand in the
/// way. Undo is refused then, and does not pass for want of a lock.
#[test]
fn undo_is_refused_when_the_sheet_of_the_table_is_not_found() {
    let mut t = things();
    let front = t.wb.with_sheets(|s| s.create("Front")).unwrap().index;
    let mut steps = Vec::new();
    ACTS[0].1(&mut t.wb).unwrap();
    for (what, act) in &ACTS[1..4] {
        act(&mut t.wb).unwrap();
        steps.push((what, t.wb.revision().unwrap()));
    }
    t.wb.set_sheet_locks(front, crate::SheetLocks { sheet: true, ..Default::default() }).unwrap();
    let home: i64 = t.wb.conn.query_row("SELECT sheet_id FROM _rf_sheet_tables", [], |r| r.get(0)).unwrap();
    t.wb.conn.execute("UPDATE _rf_sheet_tables SET sheet_id = 4711", []).unwrap();
    let before = fingerprint(&t.wb);
    for (what, step) in steps.iter().rev() {
        let e = t.wb.undo_step(Some(*step), false).expect_err(what);
        assert!(format!("{e:#}").contains("was not found, so its locks are not known; nothing was changed"), "{what}: {e:#}");
        assert_eq!(fingerprint(&t.wb), before, "{what}");
    }
    t.wb.conn.execute("UPDATE _rf_sheet_tables SET sheet_id = ?", [home]).unwrap();
    for (what, step) in steps.iter().rev() {
        t.wb.undo_step(Some(*step), false).unwrap_or_else(|e| panic!("{what}: {e:#}")).unwrap();
    }
}

/// Nothing hidden stays behind once no step needs it.
#[test]
fn a_kept_table_goes_with_its_step() {
    let mut t = things();
    t.wb.range_to_table(0, AREA, "Things", true).unwrap();
    t.wb.table_to_range("Things").unwrap();
    let kept = |t: &TempWb| t.wb.reader().unwrap().connection().query_row("SELECT count(*) FROM duckdb_tables() WHERE starts_with(table_name, '_rf_undo_') AND contains(table_name, '_t')", [], |r| r.get::<_, i64>(0)).unwrap();
    assert!(kept(&t) > 0);
    for i in 0..=crate::limits::UNDO_STEPS as u32 {
        t.wb.set_sheet_cells(0, &[sheet_input(20, 10, &i.to_string())]).unwrap();
    }
    assert_eq!(kept(&t), 0);
}
