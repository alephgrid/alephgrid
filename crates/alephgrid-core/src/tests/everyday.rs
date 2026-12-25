//! Cells inserted and deleted, lists to sort by, rows found by colour, text of several lines.

use super::*;
use crate::sheets::{CellArea, SheetInput, SortBy, SortOn, StylePatch};
use crate::{CellShift, ColorFilter, ColorOf, LockedCells, SheetLocks, SortList};

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

fn text(t: &TempWb, row: u32, column: u32) -> String {
    let b = t.wb.sheets().fetch(0, row, 1, column + 1).unwrap();
    b.rows.first().and_then(|r| r.get(column as usize)).and_then(|c| c.as_ref()).map(|c| c.0.clone()).unwrap_or_default()
}

fn sheet(cells: &[(u32, u32, &str)]) -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S")).unwrap();
    let inputs: Vec<_> = cells.iter().map(|(row, column, v)| SheetInput { row: *row, column: *column, value: (*v).into(), base: None }).collect();
    t.wb.set_sheet_cells(0, &inputs).unwrap();
    t
}

#[test]
fn locks_and_comments_follow_inserted_cells_and_one_undo_brings_all_back() {
    let mut t = sheet(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "3"), (1, 1, "beside"), (0, 3, "=SUM(A1:A3)")]);
    t.wb.add_comment(0, 2, 0, "look", None).unwrap();
    t.wb.set_sheet_locks(0, SheetLocks { ranges: vec![LockedCells { area: area(2, 0, 1, 1), note: None }], ..Default::default() }).unwrap();
    t.wb.shift_sheet_cells(0, area(1, 0, 2, 1), CellShift::Down).unwrap();
    assert_eq!((text(&t, 3, 0), text(&t, 4, 0), text(&t, 1, 1), text(&t, 0, 3)), ("2".into(), "3".into(), "beside".into(), "6".into()));
    assert_eq!(t.wb.comments(0).unwrap()[0].row, 4);
    assert_eq!(t.wb.sheet_locks(0).unwrap().ranges[0].area, area(4, 0, 1, 1));
    // The locked cell itself is not deleted.
    let e = t.wb.shift_sheet_cells(0, area(4, 0, 1, 1), CellShift::Up).unwrap_err().to_string();
    assert!(e.contains("locked"), "{e}");
    t.wb.undo_step(None, false).unwrap();
    assert_eq!((text(&t, 1, 0), text(&t, 2, 0), text(&t, 0, 3)), ("2".into(), "3".into(), "6".into()));
    assert_eq!(t.wb.comments(0).unwrap()[0].row, 2);
    assert_eq!(t.wb.sheet_locks(0).unwrap().ranges[0].area, area(2, 0, 1, 1));
}

fn lock(t: &mut TempWb, areas: &[CellArea]) {
    let ranges = areas.iter().map(|a| LockedCells { area: *a, note: None }).collect();
    t.wb.set_sheet_locks(0, SheetLocks { ranges, ..Default::default() }).unwrap();
}

fn locked(t: &TempWb) -> Vec<CellArea> {
    t.wb.sheet_locks(0).unwrap().ranges.iter().map(|r| r.area).collect()
}

/// Undo or redo the shift, which a lock must stop with everything left as it was.
fn refused(t: &mut TempWb, step: u64, redo: bool) {
    let see = |t: &TempWb| ((0..6).map(|r| text(t, r, 0)).collect::<Vec<_>>(), t.wb.sheet_locks(0).unwrap(), t.wb.revision().unwrap());
    let was = see(t);
    let e = format!("{:#}", t.wb.undo_step(Some(step), redo).unwrap_err());
    assert!(e.contains("locked") && e.contains("nothing was changed"), "{e}");
    assert_eq!(see(t), was);
}

fn last_step(t: &TempWb) -> u64 {
    t.wb.conn.query_row("SELECT max(step) FROM _rf_steps", [], |r| r.get::<_, i64>(0)).unwrap() as u64
}

#[test]
fn a_lock_set_after_cells_moved_stops_undo_and_redo_as_it_stops_the_edit() {
    let mut t = sheet(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "3"), (0, 3, "=SUM(A1:A3)")]);
    t.wb.shift_sheet_cells(0, area(1, 0, 1, 1), CellShift::Down).unwrap();
    let step = last_step(&t);
    // The inserted cell, cells across the edge of the gap, and the whole sheet.
    for a in [area(1, 0, 1, 1), area(0, 0, 3, 1), area(2, 0, 1, 2)] {
        lock(&mut t, &[a]);
        assert!(t.wb.shift_sheet_cells(0, area(1, 0, 1, 1), CellShift::Up).is_err(), "{a:?}");
        refused(&mut t, step, false);
    }
    t.wb.set_sheet_locks(0, SheetLocks { sheet: true, ..Default::default() }).unwrap();
    refused(&mut t, step, false);
    // A lock on a cell that moved goes back with it, and the formula beside stays right.
    lock(&mut t, &[area(3, 0, 1, 1)]);
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!((text(&t, 1, 0), text(&t, 2, 0), text(&t, 0, 3)), ("2".into(), "3".into(), "6".into()));
    assert_eq!(locked(&t), [area(2, 0, 1, 1)]);
    // Redo: refused across the place of the gap, and else the lock moves along again.
    lock(&mut t, &[area(0, 0, 3, 1)]);
    refused(&mut t, step, true);
    lock(&mut t, &[area(2, 0, 1, 1)]);
    t.wb.undo_step(Some(step), true).unwrap();
    assert_eq!((text(&t, 3, 0), locked(&t)), ("3".into(), vec![area(3, 0, 1, 1)]));
}

#[test]
fn a_locked_cell_in_the_block_stays_on_its_cell_through_undo_and_redo() {
    let mut t = sheet(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "3"), (3, 0, "4")]);
    lock(&mut t, &[area(2, 0, 1, 1)]);
    t.wb.with_sheets(|s| s.create("Other")).unwrap();
    t.wb.shift_sheet_cells(0, area(1, 0, 1, 1), CellShift::Up).unwrap();
    let step = last_step(&t);
    assert_eq!((text(&t, 1, 0), locked(&t)), ("3".into(), vec![area(1, 0, 1, 1)]));
    // A lock elsewhere has no say in it.
    t.wb.set_sheet_locks(1, SheetLocks { sheet: true, ..Default::default() }).unwrap();
    t.wb.undo_step(Some(step), false).unwrap();
    assert_eq!((text(&t, 1, 0), text(&t, 2, 0), locked(&t)), ("2".into(), "3".into(), vec![area(2, 0, 1, 1)]));
    t.wb.undo_step(Some(step), true).unwrap();
    assert_eq!((text(&t, 1, 0), locked(&t)), ("3".into(), vec![area(1, 0, 1, 1)]));
}

#[test]
fn cells_do_not_move_through_a_table_or_off_the_sheet() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n FROM range(3) r(i)").unwrap();
    let at = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    assert!(t.wb.shift_sheet_cells(at, area(1, 0, 1, 1), CellShift::Down).is_err());
    assert!(t.wb.shift_sheet_cells(at, area(0, 0, 0, 1), CellShift::Down).is_err());
    assert!(t.wb.shift_sheet_cells(at, area(0, u32::MAX, 1, 2), CellShift::Left).is_err());
}

#[test]
fn sort_lists_are_kept_with_the_workbook() {
    let mut t = sheet(&[(0, 0, "High"), (1, 0, "Low"), (2, 0, "Medium")]);
    assert!(t.wb.reader().unwrap().sort_lists().unwrap().is_empty());
    let list = SortList { values: ["Low", "Medium", "High"].map(String::from).to_vec() };
    t.wb.set_sort_lists(vec![list.clone()]).unwrap();
    assert_eq!(t.wb.reader().unwrap().sort_lists().unwrap(), vec![list.clone()]);
    assert!(t.wb.set_sort_lists(vec![SortList { values: vec!["one".into()] }]).is_err());
    t.wb.with_sheets(|s| s.sort_range(0, area(0, 0, 3, 1), &[SortBy { list: Some(list.values), ..Default::default() }], false)).unwrap();
    assert_eq!([0, 1, 2].map(|r| text(&t, r, 0)), ["Low", "Medium", "High"]);
}

#[test]
fn rows_are_found_and_sorted_by_the_colour_of_a_cell() {
    let mut t = sheet(&[(0, 0, "Name"), (1, 0, "a"), (2, 0, "b"), (3, 0, "c")]);
    let red = StylePatch { fill: Some("#FF0000".into()), ..Default::default() };
    t.wb.with_sheets(|s| s.set_style(0, area(2, 0, 1, 1), &red)).unwrap();
    let all = area(0, 0, 4, 1);
    let found = t.wb.sheets().range_colors(0, &all, true, 0).unwrap();
    assert!(found.fill.iter().flatten().any(|c| c.eq_ignore_ascii_case("#FF0000")), "{found:?}");
    let by = ColorFilter { on: ColorOf::Fill, color: Some("#ff0000".into()) };
    assert_eq!(t.wb.with_sheets(|s| s.filter_range_by_color(0, &all, true, 0, &by)).unwrap(), 2);
    t.wb.undo_step(None, false).unwrap();
    let key = SortBy { on: SortOn::Fill, color: Some("#FF0000".into()), ..Default::default() };
    t.wb.with_sheets(|s| s.sort_range(0, all, &[key], true)).unwrap();
    assert_eq!([0, 1, 2, 3].map(|r| text(&t, r, 0)), ["Name", "b", "a", "c"]);
}
