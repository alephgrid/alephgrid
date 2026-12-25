//! Labels of sheet ranges go along with their cells: what an agent may not see stays hidden
//! through every edit that moves or copies it, and through undo and redo.

use super::*;
use crate::sheets::{CellArea, FillDirection, SortBy};
use crate::{CellShift, DataTable, Label, Mask};

const SALT: &str = "0123456789abcdef0123456789abcdef";

fn area(row: u32, column: u32, rows: u32, columns: u32) -> CellArea {
    CellArea { row, column, rows, columns }
}

/// A sheet with `secret 1` to `secret 3` in B2:B4 beside numbers, and a second sheet.
fn secrets() -> TempWb {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S")).unwrap();
    t.wb.with_sheets(|s| s.create("Other")).unwrap();
    let mut cells = vec![sheet_input(0, 0, "n"), sheet_input(0, 1, "text")];
    for i in 1..=3 {
        cells.push(sheet_input(i, 0, &format!("{}", 10 - i)));
        cells.push(sheet_input(i, 1, &format!("secret {i}")));
    }
    for i in 4..=8 {
        cells.push(sheet_input(i, 0, &format!("{}", 10 - i)));
        cells.push(sheet_input(i, 1, &format!("open {i}")));
    }
    t.wb.set_sheet_cells(0, &cells).unwrap();
    t
}

fn label(t: &mut TempWb, a: (u32, u32, u32, u32)) {
    t.wb.label_sheet_range("S", a, Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
}

/// How many cells hold a secret, and those an agent would see.
fn seen(t: &TempWb) -> (usize, Vec<String>) {
    let r = t.wb.reader().unwrap();
    let (mut held, mut out) = (0, Vec::new());
    let sheets = t.wb.sheets().list();
    for info in sheets {
        let block = t.wb.sheets().fetch(info.index, 0, 40, 20).unwrap();
        let mut rows: Vec<Vec<Value>> = block.rows.iter().map(|r| r.iter().map(|c| c.as_ref().map_or(Value::Null, |c| Value::String(c.0.clone()))).collect()).collect();
        let secret = |rows: &[Vec<Value>]| rows.iter().flatten().filter_map(|v| v.as_str()).filter(|s| s.contains("secret")).map(|s| format!("{}: {s}", info.name)).collect::<Vec<_>>();
        held += secret(&rows).len();
        r.mask_sheet_block(Label::Internal, &info.name, 0, 0, &mut rows).unwrap();
        out.extend(secret(&rows));
    }
    (held, out)
}

fn hidden(t: &TempWb, what: &str) {
    let (held, seen) = seen(t);
    assert!(held >= 3 && seen.is_empty(), "{what}: {held} secrets, shown: {seen:?}; labels {:?}", ranges(t));
}

fn ranges(t: &TempWb) -> Vec<String> {
    t.wb.sheet_labels().unwrap().iter().map(|l| format!("{}!{}", l.sheet, l.range)).collect()
}

#[allow(clippy::type_complexity)]
fn edits() -> Vec<(&'static str, Box<dyn Fn(&mut Workbook)>)> {
    let sort = |header| move |wb: &mut Workbook| wb.with_sheets(|s| s.sort_range(0, area(0, 0, 9, 2), &[SortBy { column: 0, ..Default::default() }], header)).unwrap();
    vec![
        ("insert rows above", Box::new(|wb| wb.with_sheets(|s| s.insert_rows(0, 0, 2)).unwrap())),
        ("insert rows inside", Box::new(|wb| wb.with_sheets(|s| s.insert_rows(0, 2, 3)).unwrap())),
        ("delete a row above", Box::new(|wb| wb.with_sheets(|s| s.delete_rows(0, 0, 1)).unwrap())),
        ("insert columns", Box::new(|wb| wb.change_sheet_columns(0, 0, 2).unwrap())),
        ("delete a column", Box::new(|wb| wb.change_sheet_columns(0, 0, -1).unwrap())),
        ("sort", Box::new(sort(true))),
        ("sort without a header", Box::new(sort(false))),
        ("cut and paste", Box::new(|wb| { wb.with_sheets(|s| s.move_cells(0, area(1, 0, 3, 2), 0, (12, 5))).unwrap(); })),
        ("cut one of them", Box::new(|wb| { wb.with_sheets(|s| s.move_cells(0, area(2, 1, 1, 1), 0, (20, 1))).unwrap(); })),
        ("cut to another sheet", Box::new(|wb| { wb.with_sheets(|s| s.move_cells(0, area(1, 1, 3, 1), 1, (4, 4))).unwrap(); })),
        ("fill down", Box::new(|wb| wb.with_sheets(|s| s.fill(0, area(3, 1, 4, 1), FillDirection::Down)).unwrap())),
        ("fill right", Box::new(|wb| wb.with_sheets(|s| s.fill(0, area(1, 1, 3, 3), FillDirection::Right)).unwrap())),
        ("drag", Box::new(|wb| wb.with_sheets(|s| s.drag_fill(0, area(1, 1, 3, 1), area(1, 1, 9, 1))).unwrap())),
        ("shift down", Box::new(|wb| wb.shift_sheet_cells(0, area(1, 1, 2, 1), CellShift::Down).unwrap())),
        ("shift right", Box::new(|wb| wb.shift_sheet_cells(0, area(2, 0, 1, 1), CellShift::Right).unwrap())),
        ("shift up", Box::new(|wb| wb.shift_sheet_cells(0, area(0, 1, 1, 1), CellShift::Up).unwrap())),
        ("copy the sheet", Box::new(|wb| { wb.with_sheets(|s| s.duplicate(0)).unwrap(); })),
        ("rename the sheet", Box::new(|wb| { wb.with_sheets(|s| s.rename(0, "New name")).unwrap(); })),
        ("move the tab", Box::new(|wb| { wb.with_sheets(|s| s.move_tab(0, 1)).unwrap(); })),
        ("delete the other sheet", Box::new(|wb| wb.delete_sheet(1).unwrap())),
    ]
}

#[test]
fn labels_go_along_with_every_edit_that_moves_or_copies_cells() {
    for (what, edit) in edits() {
        let mut t = secrets();
        label(&mut t, (1, 1, 3, 1));
        hidden(&t, "at first");
        let before = ranges(&t);
        edit(&mut t.wb);
        hidden(&t, what);
        let after = ranges(&t);
        for _ in 0..2 {
            t.wb.undo_step(None, false).unwrap().unwrap();
            hidden(&t, &format!("undo: {what}"));
            assert_eq!(ranges(&t), before, "undo: {what}");
            t.wb.undo_step(None, true).unwrap().unwrap();
            hidden(&t, &format!("redo: {what}"));
            assert_eq!(ranges(&t), after, "redo: {what}");
        }
    }
}

#[test]
fn labels_set_after_an_edit_go_along_when_it_is_undone() {
    for (what, edit) in edits() {
        let mut t = secrets();
        edit(&mut t.wb);
        // Every secret where it is now.
        let sheets: Vec<(u32, String)> = t.wb.sheets().list().into_iter().map(|i| (i.index, i.name)).collect();
        for (index, name) in sheets {
            let block = t.wb.sheets().fetch(index, 0, 40, 20).unwrap();
            for (r, row) in block.rows.iter().enumerate() {
                for (c, _) in row.iter().enumerate().filter(|(_, x)| x.as_ref().is_some_and(|x| x.0.contains("secret"))) {
                    let at = (r as u32, c as u32, r as u32, c as u32);
                    t.wb.label_sheet_range(&name, at, Label::Restricted, Mask::Null, "test", "user:test", SALT).unwrap();
                }
            }
        }
        hidden(&t, what);
        t.wb.undo_step(None, false).unwrap().unwrap();
        hidden(&t, &format!("undo: {what}"));
        t.wb.undo_step(None, true).unwrap().unwrap();
        hidden(&t, &format!("redo: {what}"));
    }
}

/// The label moves; it does not only grow.
#[test]
fn a_label_leaves_the_cells_it_moved_away_from() {
    let mut t = secrets();
    label(&mut t, (1, 1, 3, 1));
    t.wb.with_sheets(|s| s.insert_rows(0, 0, 1)).unwrap();
    assert_eq!(ranges(&t), ["S!B3:B5"]);
    t.wb.with_sheets(|s| s.move_cells(0, area(2, 1, 3, 1), 1, (0, 0))).unwrap();
    assert_eq!(ranges(&t), ["Other!A1:A3"]);
    t.wb.with_sheets(|s| s.delete_rows(1, 0, 3)).unwrap();
    assert!(ranges(&t).is_empty());
    for _ in 0..3 {
        t.wb.undo_step(None, false).unwrap().unwrap();
    }
    assert_eq!(ranges(&t), ["S!B2:B4"]);
    hidden(&t, "all undone");
}

/// A paste over a labelled range replaces its label with that of what was pasted. Undo brings
/// the cells back, so it brings their label back.
#[test]
fn an_undone_paste_brings_back_the_label_it_replaced() {
    let mut t = secrets();
    label(&mut t, (1, 1, 3, 1));
    t.wb.mutating("paste", None, |wb| {
        wb.set_sheet_cells(0, &[sheet_input(1, 1, "a"), sheet_input(2, 1, "b"), sheet_input(3, 1, "c")])?;
        wb.label_sheet_range("S", (1, 1, 3, 1), Label::Public, Mask::Null, "pasted", "user:test", SALT)
    })
    .unwrap();
    t.wb.undo_step(None, false).unwrap().unwrap();
    hidden(&t, "undone");
}

/// Cells a formula fills beside its own, and the results of a data table, are worked out too.
#[test]
fn filled_cells_are_known() {
    let mut t = secrets();
    t.wb.set_sheet_cells(1, &[sheet_input(0, 0, "=S!B2:B4"), sheet_input(0, 4, "typed"), sheet_input(5, 1, "=H1*2"), sheet_input(0, 7, "1"), sheet_input(6, 0, "3"), sheet_input(7, 0, "4")]).unwrap();
    assert_eq!(cell_text(&t.wb, 1, 1, 0).as_deref(), Some("secret 2"));
    let spec: DataTable = serde_json::from_value(serde_json::json!({ "area": { "row": 5, "column": 0, "rows": 3, "columns": 2 }, "column_input": { "row": 0, "column": 7 } })).unwrap();
    t.wb.set_data_table(1, spec).unwrap();
    assert_eq!(cell_text(&t.wb, 1, 7, 1).as_deref(), Some("8"));
    let mut found: Vec<_> = t.wb.reader().unwrap().filled_cells(1, 0, 0, 10, 10).unwrap().into_iter().collect();
    found.sort();
    assert_eq!(found, [(1, 0), (2, 0), (6, 1), (7, 1)]);
}

/// A pivot over labelled cells hides its cells, wherever it stands.
#[test]
fn a_pivot_over_labelled_cells_is_masked() {
    let mut t = secrets();
    let sheet_id = t.wb.sheets().sheet_id(0).unwrap();
    let spec: crate::PivotSpec = serde_json::from_value(serde_json::json!({
        "source": { "from": "cells", "sheet_id": sheet_id, "area": { "row": 0, "column": 0, "rows": 9, "columns": 2 } },
        "rows": [{ "column": "text" }], "values": [{ "aggregate": "sum", "column": "n" }] }))
    .unwrap();
    t.wb.create_pivot(Some(1), (0, 0), spec).unwrap();
    assert!(seen(&t).1.iter().any(|s| s.starts_with("Other")), "the pivot shows them");
    label(&mut t, (1, 1, 3, 1));
    hidden(&t, "a pivot");
}
