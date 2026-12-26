//! 1.02 full sheet export, 1.04 atomic sheet mutations and grouped undo.

use super::*;
use serde_json::json;

/// A header plus `n` data rows: A = i, B = "s<i>", C = A*2 (formula).
fn numbered_sheet(wb: &mut Workbook, n: u32) -> u32 {
    let sheet = wb.with_sheets(|s| s.create("Numbers")).unwrap().index;
    let mut inputs = vec![sheet_input(0, 0, "i"), sheet_input(0, 1, "label"), sheet_input(0, 2, "double")];
    for i in 0..n {
        let r = i + 1;
        inputs.push(sheet_input(r, 0, &i.to_string()));
        inputs.push(sheet_input(r, 1, &format!("s{i}")));
        inputs.push(sheet_input(r, 2, &format!("=A{}*2", r + 1)));
    }
    wb.with_sheets(|s| s.set(sheet, &inputs)).unwrap();
    sheet
}

#[test]
fn sheet_to_table_keeps_every_row_around_the_fetch_cap() {
    for n in [1u32, 4_999, 5_000, 5_001, 20_000] {
        let mut t = TempWb::new();
        let sheet = numbered_sheet(&mut t.wb, n);
        assert_eq!(t.wb.sheets().info(sheet).unwrap().rows, n + 1);
        let table = t.wb.sheet_to_table(sheet, "numbers").unwrap();
        assert_eq!(table.row_count, n as u64, "n = {n}");
        assert_eq!(table.column_count, 3);
        // Independent oracle: closed-form sums over 0..n.
        let n64 = n as i64;
        let expected_sum = n64 * (n64 - 1) / 2;
        assert_eq!(scalar(&t.wb, "SELECT sum(i) FROM numbers"), json!(expected_sum), "n = {n}");
        assert_eq!(scalar(&t.wb, "SELECT sum(double) FROM numbers"), json!(2 * expected_sum));
        assert_eq!(scalar(&t.wb, "SELECT count(DISTINCT label) FROM numbers"), json!(n64));
        let last = format!("SELECT label FROM numbers WHERE i = {}", n - 1);
        assert_eq!(scalar(&t.wb, &last), json!(format!("s{}", n - 1)));
        // Row order follows the sheet.
        let v = t.wb.open_view(spec("numbers")).unwrap().view_id;
        let rows = all_rows(&t.wb, v);
        assert!(rows.iter().enumerate().all(|(k, r)| r[0] == json!(k)), "n = {n}");
    }
}

#[test]
fn sheet_to_table_infers_types_from_cell_values() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("Mixed")).unwrap().index;
    let rows = [
        ["int", "float", "flag", "text", "mixed", "zip", "", "int"],
        ["1", "1.5", "TRUE", "a", "1", "'00123", "x", "7"],
        ["2", "0.1", "FALSE", "b", "two", "'04500", "y", "8"],
        ["", "", "", "", "", "", "", ""],
        ["4", "1e20", "TRUE", "", "4", "'1", "z", "9"],
    ];
    let mut inputs = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            if !v.is_empty() {
                inputs.push(sheet_input(r as u32, c as u32, v));
            }
        }
    }
    t.wb.with_sheets(|sh| sh.set(s, &inputs)).unwrap();
    t.wb.sheet_to_table(s, "mixed").unwrap();
    let cols = t.wb.columns("mixed").unwrap();
    let names: Vec<_> = cols.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["int", "float", "flag", "text", "mixed", "zip", "column_7", "int_2"]);
    let types: Vec<_> = cols.iter().map(|c| c.sql_type.as_str()).collect();
    assert_eq!(types, ["BIGINT", "DOUBLE", "BOOLEAN", "VARCHAR", "VARCHAR", "VARCHAR", "VARCHAR", "BIGINT"]);
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM mixed"), json!(4), "blank rows inside the range are kept");
    // Leading zeros of text cells survive (a CSV round trip would sniff them as integers).
    assert_eq!(scalar(&t.wb, "SELECT string_agg(zip, ',' ORDER BY _rf_id) FROM mixed"), json!("00123,04500,1"));
    assert_eq!(scalar(&t.wb, "SELECT sum(float) FROM mixed"), json!(1e20 + 1.6));
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM mixed WHERE int IS NULL"), json!(1));
}

#[test]
fn sheet_to_table_keeps_dates_as_dates() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("Dates")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "day"), sheet_input(1, 0, "2024-02-29"), sheet_input(2, 0, "1999-12-31")]))
        .unwrap();
    t.wb.sheet_to_table(s, "days").unwrap();
    assert_eq!(t.wb.columns("days").unwrap()[0].sql_type, "DATE");
    assert_eq!(scalar(&t.wb, "SELECT min(day)::VARCHAR FROM days"), json!("1999-12-31"));
    assert_eq!(scalar(&t.wb, "SELECT max(day)::VARCHAR FROM days"), json!("2024-02-29"));
}

#[test]
fn sheet_to_table_requires_header_and_data() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("Empty")).unwrap().index;
    assert!(t.wb.sheet_to_table(s, "x").is_err());
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "only header")])).unwrap();
    assert!(t.wb.sheet_to_table(s, "x").is_err());
    assert!(t.wb.list_tables().unwrap().is_empty());
}

#[test]
fn invalid_cell_in_a_batch_changes_nothing() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "keep")])).unwrap();
    let err = t
        .wb
        .with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "overwritten"), sheet_input(1, 0, "x"), sheet_input(2_000_000, 0, "bad")]))
        .unwrap_err();
    assert!(err.to_string().contains("row"), "{err}");
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("keep"));
    assert_eq!(cell_text(&t.wb, s, 1, 0), None);
    assert!(t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 20_000, "bad column")])).is_err());
    assert!(t.wb.with_sheets(|sh| sh.set(9, &[sheet_input(0, 0, "bad sheet")])).is_err());
    // A batch rejected up front keeps the undo history of earlier edits.
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    t.wb.undo_sheet_step(true).unwrap();
    t.reopen();
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("keep"));
}

/// A cell outside the grid is refused before the sheet model is touched, with a message that
/// names the cell and the limits. Without the check the sheet engine refuses part-way through
/// the batch, or the address overflows.
#[test]
fn cells_outside_the_grid_are_refused_before_anything_is_written() {
    use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    // The last cell of the grid is inside it.
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(MAX_ROWS - 1, MAX_COLUMNS - 1, "corner")])).unwrap();
    let revision = t.wb.revision().unwrap();
    for (row, column) in [(MAX_ROWS, 0), (0, MAX_COLUMNS), (i32::MAX as u32, 0), (0, i32::MAX as u32), (u32::MAX - 1, 0), (0, u32::MAX - 1)] {
        let before = t.wb.sheets().changes();
        let err = t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "x"), sheet_input(row, column, "bad")])).unwrap_err().to_string();
        assert!(err.contains(&format!("cell row {} column {} is outside the sheet", row + 1, column + 1)), "{err}");
        assert_eq!(t.wb.sheets().changes(), before, "row {row} column {column} reached the sheet model");
        assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    }
    assert_eq!(t.wb.revision().unwrap(), revision);
}

#[test]
fn failed_save_rolls_memory_back_to_disk() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "1")])).unwrap();
    crate::faults::fail_next("save_sheets");
    assert!(t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "2")])).is_err());
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("1"), "memory must match the last durable state");
    t.reopen();
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("1"));
    // The workbook keeps working after the failure.
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "3")])).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("3"));
}

#[test]
fn undo_reverts_a_whole_batch_and_redo_reapplies_it() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "1"), sheet_input(1, 0, "2")])).unwrap();
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(2, 0, "=A1+A2"), sheet_input(0, 0, "10"), sheet_input(0, 1, "x")])).unwrap();
    assert_eq!(cell_text(&t.wb, s, 2, 0).as_deref(), Some("12"));
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("1"));
    assert_eq!(cell_text(&t.wb, s, 0, 1), None);
    assert_eq!(cell_text(&t.wb, s, 2, 0), None, "the whole paste is one undo step");
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    assert_eq!(cell_text(&t.wb, s, 2, 0).as_deref(), Some("12"));
    // Two undos go back past both batches; creating the sheet is a separate step.
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    // Undone state is persisted: reopening shows the same thing.
    t.reopen();
    assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    // The log survives a restart; making the first sheet of a workbook is not a step.
    assert!(!t.wb.undo_sheet_step(false).unwrap().changed);
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    assert_eq!(cell_text(&t.wb, s, 1, 0).as_deref(), Some("2"));
}

#[test]
fn recalculation_after_undo_redo_and_reopen() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "2"), sheet_input(0, 1, "=A1*A1")])).unwrap();
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "5")])).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 1).as_deref(), Some("25"));
    t.wb.undo_sheet_step(false).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 1).as_deref(), Some("4"));
    t.wb.undo_sheet_step(true).unwrap();
    t.reopen();
    assert_eq!(cell_text(&t.wb, s, 0, 1).as_deref(), Some("25"));
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "-3")])).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 1).as_deref(), Some("9"));
}

#[test]
fn structural_edits_are_single_undo_steps() {
    let mut t = TempWb::new();
    let s = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    t.wb.with_sheets(|sh| sh.set(s, &[sheet_input(0, 0, "1"), sheet_input(1, 0, "2"), sheet_input(2, 0, "=SUM(A1:A2)")])).unwrap();
    t.wb.with_sheets(|sh| sh.insert_rows(s, 1, 2)).unwrap();
    assert_eq!(cell_text(&t.wb, s, 4, 0).as_deref(), Some("3"));
    assert_eq!(t.wb.sheets().fetch(s, 4, 1, 1).unwrap().rows[0][0].as_ref().unwrap().2.as_deref(), Some("=SUM(A1:A4)"));
    t.wb.undo_sheet_step(false).unwrap();
    assert_eq!(cell_text(&t.wb, s, 2, 0).as_deref(), Some("3"));
    t.wb.with_sheets(|sh| sh.delete_columns(s, 0, 1)).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 0), None);
    t.wb.undo_sheet_step(false).unwrap();
    assert_eq!(cell_text(&t.wb, s, 0, 0).as_deref(), Some("1"));
}

#[test]
fn query_to_sheet_is_bounded_and_keeps_text_exact() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i, '=1+1' AS f, 9007199254740993::BIGINT AS big FROM range(30) r(i)").unwrap();
    let info = t.wb.create_sheet_from_query("Q", "SELECT * FROM t ORDER BY i", 10).unwrap().sheet;
    assert_eq!((info.rows, info.columns), (11, 3), "header + 10 rows");
    assert_eq!(cell_text(&t.wb, info.index, 1, 1).as_deref(), Some("=1+1"), "formula-looking text stays text");
    assert_eq!(cell_text(&t.wb, info.index, 1, 2).as_deref(), Some("9007199254740993"), "beyond 2^53 stays exact text");
}

#[test]
fn copies_into_sheets_are_bounded_and_say_so() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i, i * 2 AS d, 'r' || i AS s FROM range(250) r(i)").unwrap();
    // Query → sheet within the limit, then over it.
    let all = t.wb.create_sheet_from_query("All", "SELECT * FROM t ORDER BY i", 1000).unwrap();
    assert_eq!((all.rows_copied, all.truncated, all.total_rows), (250, false, None));
    let some = t.wb.create_sheet_from_query("Some", "SELECT * FROM t ORDER BY i", 100).unwrap();
    assert_eq!((some.rows_copied, some.truncated, some.row_limit), (100, true, 100));
    assert_eq!((some.sheet.rows, some.sheet.columns), (101, 3), "header + 100 rows");
    // The cell budget caps wide results below the row limit.
    assert_eq!(Workbook::sheet_copy_limit(3, 100_000), 100_000);
    assert_eq!(Workbook::sheet_copy_limit(100, 100_000), 9_999);
    assert_eq!(Workbook::sheet_copy_limit(2_000_000, 100_000), 1);
    // View → sheet follows the view's sort and filter, and reports the view's size.
    let mut s = spec("t");
    s.sort.push(SortKey { column: "i".into(), desc: true });
    s.filters.push(Filter { column: "i".into(), op: FilterOp::Gte, value: json!("200") });
    let v = t.wb.open_view(s).unwrap().view_id;
    let copy = t.wb.sheet_from_view(v, "Top", 10).unwrap();
    assert_eq!((copy.rows_copied, copy.total_rows, copy.truncated), (10, Some(50), true));
    assert_eq!(cell_text(&t.wb, copy.sheet.index, 1, 0).as_deref(), Some("249"));
    assert_eq!(cell_text(&t.wb, copy.sheet.index, 10, 2).as_deref(), Some("r240"));
    let id = t.wb.open_view(spec("t")).unwrap().view_id;
    let whole = t.wb.sheet_from_view(id, "Whole", 1000).unwrap();
    assert_eq!((whole.rows_copied, whole.total_rows, whole.truncated), (250, Some(250), false));
    assert_eq!(cell_text(&t.wb, whole.sheet.index, 250, 0).as_deref(), Some("249"));
}

/// 3.02: requested dimensions are clamped before anything is allocated. Before the fix,
/// `row_count = u32::MAX` reserved room for 4 billion rows (about 100 GB of address space,
/// an abort where the OS does not overcommit), and every non-empty row was materialized
/// at the requested width: 300 rows × 16,384 columns kept 4.9 million cells.
#[test]
fn oversized_sheet_fetches_are_clamped_before_allocation() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("S")).unwrap();
    let inputs: Vec<SheetInput> = (0..300).map(|r| sheet_input(r, 0, &r.to_string())).chain([sheet_input(3, 2, "x")]).collect();
    t.wb.with_sheets(|s| s.set(0, &inputs)).unwrap();
    let b = t.wb.sheets().fetch(0, 0, u32::MAX, u32::MAX).unwrap();
    assert!(b.rows.capacity() <= crate::limits::MAX_FETCH_ROWS as usize, "reserved {} rows", b.rows.capacity());
    let cells: usize = b.rows.iter().map(|r| r.len()).sum();
    assert!(cells as u64 <= crate::limits::MAX_FETCH_CELLS, "{cells} cells");
    assert_eq!(b.rows[0][0].as_ref().map(|c| c.0.as_str()), Some("0"));
    let b = t.wb.sheets().fetch(0, u32::MAX - 1, u32::MAX, 3).unwrap();
    assert!(b.rows.len() <= 1, "start + count saturates at the grid edge");
    let b = t.wb.sheets().fetch(0, 0, 10, 3).unwrap();
    assert_eq!(b.rows.len(), 10);
    assert_eq!(b.rows[3][2].as_ref().map(|c| c.0.as_str()), Some("x"));
}

/// Undo and redo move addresses (bump the sheet's layout) only when the step they take back
/// moved rows, columns, cells or sheets. Otherwise a fill or paste right after Ctrl+Z was
/// refused as "moved" until the client caught up (found on CircleCI, commands.spec.ts).
#[test]
fn undo_moves_addresses_only_when_the_step_moved_them() {
    let mut t = TempWb::new();
    let sheet = numbered_sheet(&mut t.wb, 3);
    let layout = |wb: &Workbook| wb.sheets().info(sheet).unwrap().layout;
    // A value change: layout stays, and so it does through undo and redo.
    let before = layout(&t.wb);
    t.wb.with_sheets(|s| s.set(sheet, &[sheet_input(1, 0, "42")])).unwrap();
    assert_eq!(layout(&t.wb), before, "editing a value moves nothing");
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(layout(&t.wb), before, "taking back a value change moves nothing");
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    assert_eq!(layout(&t.wb), before, "redoing it moves nothing");
    // Inserting rows moves addresses; taking it back and redoing it moves them again.
    t.wb.with_sheets(|s| s.insert_rows(sheet, 1, 2)).unwrap();
    let inserted = layout(&t.wb);
    assert_ne!(inserted, before, "inserting rows moves addresses");
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    let undone = layout(&t.wb);
    assert_ne!(undone, inserted, "taking back an insert moves addresses");
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    assert_ne!(layout(&t.wb), undone, "redoing an insert moves addresses");
    // And a value step taken back after the insert still moves nothing.
    let now = layout(&t.wb);
    t.wb.with_sheets(|s| s.set(sheet, &[sheet_input(2, 1, "x")])).unwrap();
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    assert_eq!(layout(&t.wb), now);
}

/// Sheets Calc, Other and Third, and the layouts a page read of them.
fn three_sheets() -> (TempWb, Vec<u64>) {
    let mut t = TempWb::new();
    for name in ["Calc", "Other", "Third"] {
        t.wb.with_sheets(|s| s.create(name)).unwrap();
    }
    let read = t.wb.sheets().layouts().to_vec();
    (t, read)
}

/// The names of the sheets that would take a write addressed by position with the layouts `read`
/// of the sheets `names`: each must be the sheet the write was meant for.
fn taken(wb: &Workbook, names: &[&str], read: &[u64]) -> Vec<String> {
    let sheets = wb.sheets();
    let mut out = Vec::new();
    for (i, (name, layout)) in names.iter().zip(read).enumerate() {
        match sheets.expect_layout(i as u32, *layout) {
            Ok(()) => {
                assert_eq!(sheets.name_of(i as u32).unwrap(), *name, "a write for {name} at position {i} would land in another sheet");
                out.push(name.to_string());
            }
            Err(e) => {
                let gone = i >= sheets.list().len();
                assert!(gone || e.downcast_ref::<crate::Conflict>().is_some(), "{e}");
            }
        }
    }
    out
}

/// A copy goes in after its sheet: a write sent before that for a sheet further right names the
/// position of another sheet now, and is refused. One for a sheet that kept its place is taken.
#[test]
fn a_duplicated_sheet_refuses_writes_for_the_places_that_shifted() {
    let (mut t, read) = three_sheets();
    let names = ["Calc", "Other", "Third"];
    t.wb.with_sheets(|s| s.duplicate(0)).unwrap();
    let copied = t.wb.sheets().layouts().to_vec();
    assert_eq!(taken(&t.wb, &names, &read), ["Calc"], "duplicated left of Other");
    let with_copy = ["Calc", "Calc (1)", "Other", "Third"];
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    let undone = t.wb.sheets().layouts().to_vec();
    taken(&t.wb, &with_copy, &copied);
    taken(&t.wb, &names, &read);
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    taken(&t.wb, &names, &undone);
    taken(&t.wb, &names, &read);

    // Right of Calc and Other: writes for them still name the right sheet.
    let (mut t, read) = three_sheets();
    t.wb.with_sheets(|s| s.duplicate(1)).unwrap();
    assert_eq!(taken(&t.wb, &names, &read), ["Calc", "Other"], "duplicated Other itself");
    let (mut t, read) = three_sheets();
    let copy = t.wb.with_sheets(|s| s.duplicate(2)).unwrap();
    assert_eq!(taken(&t.wb, &names, &read), names, "a copy at the end shifts nothing");
    assert_eq!(copy.layout, t.wb.sheets().layouts()[3], "the reply tells the layout of the copy");
}

/// The sheets right of a deleted one move a place to the left; those left of it stay.
#[test]
fn a_deleted_sheet_refuses_writes_for_the_places_that_shifted() {
    let (mut t, read) = three_sheets();
    let names = ["Calc", "Other", "Third"];
    t.wb.delete_sheet(0).unwrap();
    let deleted = t.wb.sheets().layouts().to_vec();
    assert!(taken(&t.wb, &names, &read).is_empty(), "deleted left of the others");
    assert!(t.wb.undo_sheet_step(false).unwrap().changed);
    let undone = t.wb.sheets().layouts().to_vec();
    taken(&t.wb, &["Other", "Third"], &deleted);
    assert!(t.wb.undo_sheet_step(true).unwrap().changed);
    taken(&t.wb, &names, &undone);

    let (mut t, read) = three_sheets();
    t.wb.delete_sheet(2).unwrap();
    assert_eq!(taken(&t.wb, &names, &read), ["Calc", "Other"], "deleted right of them");
}

/// Hiding, showing and renaming a sheet, and adding one, leave every sheet at its place.
#[test]
fn a_hidden_renamed_or_added_sheet_shifts_no_place() {
    let (mut t, read) = three_sheets();
    let ids = |wb: &Workbook| wb.sheets().every_sheet().into_iter().map(|(id, _)| id).take(3).collect::<Vec<_>>();
    let before = ids(&t.wb);
    let same = |wb: &Workbook, what: &str| {
        assert_eq!(ids(wb), before, "{what}");
        assert_eq!(wb.sheets().layouts()[..3], read[..], "{what}");
    };
    t.wb.with_sheets(|s| s.hide_sheet(0)).unwrap();
    same(&t.wb, "hidden");
    t.wb.with_sheets(|s| s.unhide_sheet("Calc")).unwrap();
    same(&t.wb, "shown");
    t.wb.with_sheets(|s| s.rename(0, "Sums")).unwrap();
    same(&t.wb, "renamed");
    t.wb.with_sheets(|s| s.create("Last")).unwrap();
    same(&t.wb, "added");
}

/// Restoring a version puts other sheets at the positions, also when there are as many as before.
#[test]
fn a_restored_version_refuses_writes_sent_before_it() {
    let (mut t, _) = three_sheets();
    let file = t.dir.path().join("version.duckdb");
    t.wb.backup_to(&file).unwrap();
    t.wb.with_sheets(|s| s.move_tab(0, 2)).unwrap();
    let names = ["Other", "Third", "Calc"];
    let read = t.wb.sheets().layouts().to_vec();
    t.wb.restore_version(&file, crate::Mutation { id: None, op: "restore_version", actor: None, summary: "restore".into() }).unwrap();
    assert!(taken(&t.wb, &names, &read).is_empty());
    let restored = t.wb.sheets().layouts().to_vec();
    assert!(t.wb.undo_step(None, false).unwrap().is_some());
    assert!(taken(&t.wb, &["Calc", "Other", "Third"], &restored).is_empty());
}

/// Entering formulas measures the sheet (walks its cells) a fixed number of times, however many
/// formulas there are: once for each made a large paste slower the fuller the sheet was.
#[test]
fn entering_formulas_does_not_walk_the_sheet_for_each_of_them() {
    let mut t = TempWb::new();
    let sheet = numbered_sheet(&mut t.wb, 50);
    t.wb.with_sheets(|s| s.create("Other")).unwrap();
    let mut walks = |rows: u32, column: u32| {
        let inputs: Vec<_> = (0..rows).map(|r| sheet_input(r, column, &format!("=A{}+1", r + 2))).collect();
        let before = crate::sheets::MEASURED.with(|n| n.get());
        t.wb.set_sheet_cells(sheet, &inputs).unwrap();
        crate::sheets::MEASURED.with(|n| n.get()) - before
    };
    let (few, many) = (walks(2, 5), walks(400, 6));
    assert_eq!(few, many, "sheets measured for 2 formulas and for 400");
    assert_eq!(t.wb.sheets().fetch(sheet, 0, 1, 7).unwrap().rows[0][6].as_ref().unwrap().0, "1");
}

/// Every formula over a range asks how far the sheet goes. The engine answers from what it keeps:
/// the number of walks over the sheet does not grow with the number of formulas.
#[cfg(debug_assertions)]
#[test]
fn range_formulas_do_not_walk_the_sheet_each() {
    use ironcalc::base::sheet_data::bounds_walks;
    let mut t = TempWb::new();
    let sheet = t.wb.with_sheets(|s| s.create("S")).unwrap().index;
    let rows = 300u32;
    let inputs: Vec<_> = (0..rows).flat_map(|r| [sheet_input(r, 0, &r.to_string()), sheet_input(r, 1, "1"), sheet_input(r, 2, &format!("=SUM(A{0}:B{0})", r + 1))]).collect();
    t.wb.with_sheets(|s| s.set(sheet, &inputs)).unwrap();
    let before = bounds_walks();
    t.wb.with_sheets(|s| s.set(sheet, &[sheet_input(9, 0, "1000")])).unwrap();
    let walks = bounds_walks() - before;
    assert!(walks < 20, "one edit over {rows} formulas walked the sheet {walks} times");
    assert_eq!(t.wb.sheets().fetch(sheet, 9, 1, 3).unwrap().rows[0][2].as_ref().unwrap().0, "1001");
}
