//! Reads and changes across a Table's edge. The reads are compared with a plain grid of
//! strings built here from what was written, never with another read of the engine.

use super::*;
use crate::sheets::{MAX_COLUMNS, MAX_ROWS};
use proptest::prelude::*;
use serde_json::json;

/// `n` is a whole number, `s` text; both are empty where `None`.
type Rec = (Option<i32>, Option<String>);

/// A sheet with table `t` (columns `n` and `s`) at column `at`.
fn with_table(records: &[Rec], at: u32) -> (TempWb, u32) {
    let mut t = TempWb::new();
    let rows: Vec<String> = records
        .iter()
        .map(|(n, s)| format!("({}, {})", n.map_or("NULL".into(), |n| n.to_string()), s.as_ref().map_or("NULL".into(), |s| format!("'{s}'"))))
        .collect();
    let sql = format!("SELECT n::INTEGER AS n, s::VARCHAR AS s FROM (VALUES {}) v(n, s)", rows.join(", "));
    t.wb.create_table_from_query("t", &sql).unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    if at > 0 {
        t.wb.change_sheet_columns(sheet, 0, at as i64).unwrap();
    }
    (t, sheet)
}

fn few() -> Vec<Rec> {
    vec![(Some(3), Some("c".into())), (Some(1), Some("a".into())), (Some(2), None)]
}

fn shared(wb: &Workbook) -> u64 {
    wb.shared.table_view("t").id
}

fn range(row: u64, column: u32, rows: u64, columns: u32) -> GridRange {
    GridRange { row, column, rows, columns }
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// An area as the texts of its cells; past the rows and columns it holds, empty.
fn grid(a: &AreaRead, asked: GridRange) -> Vec<Vec<String>> {
    let mut out = vec![vec![String::new(); asked.columns as usize]; asked.rows as usize];
    for (i, row) in a.cells.rows.iter().enumerate() {
        for (j, cell) in row.iter().enumerate() {
            if let Some(cell) = cell {
                out[(a.cells.row_start as u64 - asked.row) as usize + i][(a.cells.column_start - asked.column) as usize + j] = cell.0.clone();
            }
        }
    }
    for t in &a.tables {
        let c = (t.column_start - asked.column) as usize;
        for (j, name) in t.header.iter().flatten().enumerate() {
            out[0][c + j] = name.clone();
        }
        for (i, row) in t.records.rows.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                out[(t.row_start - asked.row) as usize + i][c + j] = text(v);
            }
        }
    }
    out
}

fn records(wb: &Workbook) -> Vec<Vec<Value>> {
    all_rows(wb, shared(wb))
}

fn column_of(wb: &Workbook) -> u32 {
    wb.sheet_table("t").unwrap().unwrap().column
}

fn input(row: u32, column: u32, value: &str) -> SheetInput {
    sheet_input(row, column, value)
}

fn record_edit(id: i64, column: &str, value: &str) -> CellEdit {
    CellEdit { record: Some(id), ..edit(0, column, value) }
}

const COLUMNS: u32 = 8;
const ROWS: u64 = 14;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(24)))]

    /// Any rectangle, under any sort, holds what a plain grid of the same cells holds, and its
    /// totals are those of that grid.
    #[test]
    fn an_area_is_the_same_rectangle_of_a_plain_grid(
        recs in prop::collection::vec((prop::option::of(-50i32..50), prop::option::of("[a-z]{1,3}")), 1..9),
        at in 0u32..4,
        cells in prop::collection::vec((0u32..12, 0u32..COLUMNS, -50i32..50), 0..12),
        sorted in any::<bool>(),
        (row, column) in (0u64..ROWS, 0u32..COLUMNS),
        (rows, columns) in (1u64..10, 1u32..8),
    ) {
        let (mut t, sheet) = with_table(&recs, at);
        let mut plain = vec![vec![String::new(); COLUMNS as usize * 2]; ROWS as usize * 2];
        for (r, c, v) in cells {
            if c < at || c >= at + 2 {
                t.wb.set_sheet_cells(sheet, &[input(r, c, &v.to_string())]).unwrap();
                plain[r as usize][c as usize] = v.to_string();
            }
        }
        let mut shown = recs;
        if sorted {
            t.wb.set_table_view("t", ViewSpec { sort: vec![SortKey { column: "n".into(), desc: false }], ..spec("t") }).unwrap();
            // Empty values last; equal ones keep their order.
            shown.sort_by_key(|r| (r.0.is_none(), r.0));
        }
        let at = at as usize;
        (plain[0][at], plain[0][at + 1]) = ("n".into(), "s".into());
        for (i, (n, s)) in shown.iter().enumerate() {
            plain[i + 1][at] = n.map(|n| n.to_string()).unwrap_or_default();
            plain[i + 1][at + 1] = s.clone().unwrap_or_default();
        }

        let asked = range(row, column, rows, columns);
        let want: Vec<Vec<String>> = (row..row + rows).map(|r| plain[r as usize][column as usize..(column + columns) as usize].to_vec()).collect();
        let reader = t.wb.reader().unwrap();
        let area = reader.area_read(sheet, asked).unwrap();
        prop_assert_eq!(grid(&area, asked), want.clone());
        prop_assert_eq!(area.numbers.len(), area.cells.rows.len());

        let filled: Vec<&String> = want.iter().flatten().filter(|c| !c.is_empty()).collect();
        let numbers: Vec<i64> = filled.iter().filter_map(|c| c.parse().ok()).collect();
        let s = reader.area_stats(sheet, asked).unwrap();
        prop_assert_eq!((s.count, s.numbers), (filled.len() as u64, numbers.len() as u64));
        prop_assert_eq!(s.sum, (!numbers.is_empty()).then(|| json!(numbers.iter().sum::<i64>())));
        prop_assert_eq!(s.min, numbers.iter().min().map(|n| json!(n)));
        prop_assert_eq!(s.max, numbers.iter().max().map(|n| json!(n)));
    }
}

#[test]
fn an_area_too_large_to_copy_is_refused_and_its_totals_are_not() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i AS n, i * 0.5 AS half FROM range(150000) r(i)").unwrap();
    let sheet = t.wb.sheet_table("t").unwrap().unwrap().sheet;
    t.wb.set_sheet_cells(sheet, &[input(2, 3, "10")]).unwrap();
    let reader = t.wb.reader().unwrap();
    let err = reader.area_read(sheet, range(0, 0, MAX_ROWS as u64, 1)).unwrap_err().to_string();
    assert!(err.contains("export"), "{err}");
    // Two columns of 50,000 fit; the same rows with the column beside them do not.
    assert_eq!(reader.area_read(sheet, range(1, 0, 50_000, 2)).unwrap().tables[0].records.rows.len(), 50_000);
    assert!(reader.area_read(sheet, range(1, 0, 50_000, 4)).is_err());
    let s = reader.area_stats(sheet, range(0, 0, MAX_ROWS as u64, MAX_COLUMNS)).unwrap();
    let sum = 150_000i64 * 149_999 / 2;
    assert_eq!((s.count, s.numbers), (300_003, 300_001));
    assert_eq!(s.sum, Some(json!(sum * 3 / 2 + 10)));
}

#[test]
fn a_jump_treats_the_table_as_plain_cells() {
    // n: 3, 1, 2 in rows 1 to 3; s: c, a, empty. Columns 1 and 2; D2 (row 1, column 3) is filled.
    let (mut t, sheet) = with_table(&few(), 1);
    t.wb.set_sheet_cells(sheet, &[input(1, 3, "x"), input(5, 3, "y"), input(1, 6, "z")]).unwrap();
    let reader = t.wb.reader().unwrap();
    let jump = |row, column, d| {
        let e = reader.area_edge(sheet, row, column, d).unwrap();
        (e.row, e.column, e.end)
    };
    assert_eq!(jump(0, 1, EdgeDirection::Down), (3, 1, false), "the last record");
    assert_eq!(jump(0, 2, EdgeDirection::Down), (2, 2, false), "the last value before an empty one");
    assert_eq!(jump(3, 1, EdgeDirection::Up), (0, 1, false), "the header");
    assert_eq!(jump(3, 1, EdgeDirection::Down), (MAX_ROWS as u64 - 1, 1, true));
    assert_eq!(jump(1, 1, EdgeDirection::Right), (1, 3, false), "over the edge while cells are filled");
    assert_eq!(jump(1, 3, EdgeDirection::Right), (1, 6, false), "to the next filled cell");
    assert_eq!(jump(1, 6, EdgeDirection::Left), (1, 3, false));
    assert_eq!(jump(1, 3, EdgeDirection::Left), (1, 1, false), "into the table");
    assert_eq!(jump(1, 3, EdgeDirection::Down), (5, 3, false));
}

#[test]
fn a_write_across_the_edge_is_one_step_or_nothing() {
    let (mut t, sheet) = with_table(&few(), 0);
    let view = shared(&t.wb);
    let ids = t.wb.reader().unwrap().view_records(view, 0, 3).unwrap().ids;
    let before = records(&t.wb);

    // A value that does not fit its column, or a cell under the table: neither half is written.
    let refused = fingerprint(&t.wb);
    assert!(t.wb.area_write(sheet, view, &[record_edit(ids[0], "n", "many")], &[input(1, 2, "9")]).is_err());
    assert!(t.wb.area_write(sheet, view, &[record_edit(ids[0], "n", "9")], &[input(1, 1, "9")]).is_err());
    assert_eq!(fingerprint(&t.wb), refused);

    let out = t.wb.area_write(sheet, view, &[record_edit(ids[1], "n", "9")], &[input(2, 2, "=2*5")]).unwrap();
    assert_eq!(out.edit.cells_changed, 1);
    let after = records(&t.wb);
    assert_eq!((&after[1][0], cell_text(&t.wb, sheet, 2, 2).as_deref()), (&json!(9), Some("10")));

    // Undo and redo take both halves along, as often as wanted.
    for _ in 0..2 {
        let step = t.wb.undo_sheet_step(false).unwrap();
        assert_eq!((step.changed, step.table.as_deref()), (true, Some("t")));
        assert_eq!((records(&t.wb), cell_text(&t.wb, sheet, 2, 2)), (before.clone(), None));
        assert!(t.wb.undo_sheet_step(true).unwrap().changed);
        assert_eq!((records(&t.wb), cell_text(&t.wb, sheet, 2, 2).as_deref()), (after.clone(), Some("10")));
    }
}

#[test]
fn ordinary_columns_left_of_a_table_move_it() {
    let (mut t, sheet) = with_table(&few(), 2);
    // Text that reads as a formula or a number stays text, moved or brought back.
    let texts = |wb: &Workbook, c| [cell_text(wb, sheet, 2, c), cell_text(wb, sheet, 3, c)];
    let text = [Some("=1+1".to_string()), Some("007".to_string())];
    t.wb.set_sheet_cells(sheet, &[input(1, 0, "7"), input(1, 5, "=A2*2"), input(2, 5, "'=1+1"), input(3, 5, "'007")]).unwrap();
    t.wb.change_sheet_columns(sheet, 1, 2).unwrap();
    assert_eq!((column_of(&t.wb), cell_text(&t.wb, sheet, 1, 7).as_deref()), (4, Some("14")));
    assert_eq!(texts(&t.wb, 7), text);
    t.wb.change_sheet_columns(sheet, 1, -1).unwrap();
    assert_eq!(column_of(&t.wb), 3);
    t.wb.undo_sheet_step(false).unwrap();
    t.wb.undo_sheet_step(false).unwrap();
    assert_eq!((column_of(&t.wb), cell_text(&t.wb, sheet, 1, 5).as_deref()), (2, Some("14")));
    assert_eq!(texts(&t.wb, 5), text);
    t.wb.undo_sheet_step(true).unwrap();
    assert_eq!(column_of(&t.wb), 4);
    t.reopen();
    assert_eq!(column_of(&t.wb), 4);

    // Inside the table, over its edge, and past the last column.
    let before = fingerprint(&t.wb);
    for (at, count) in [(5, 1), (3, -2), (5, -3), (0, MAX_COLUMNS as i64 - 5)] {
        assert!(t.wb.change_sheet_columns(sheet, at, count).is_err(), "{count} at {at}");
    }
    assert_eq!(fingerprint(&t.wb), before);
    // Right after its last column is beside it.
    t.wb.change_sheet_columns(sheet, 6, 1).unwrap();
    assert_eq!(column_of(&t.wb), 4);
}

#[test]
fn nothing_is_written_under_a_table() {
    let (mut t, sheet) = with_table(&few(), 1);
    t.wb.set_sheet_cells(sheet, &[input(0, 0, "1"), input(1, 0, "2")]).unwrap();
    let before = fingerprint(&t.wb);
    let area = |row, column, rows, columns| CellArea { row, column, rows, columns };
    assert!(t.wb.with_sheets(|s| s.drag_fill(sheet, area(0, 0, 2, 1), area(0, 0, 2, 3))).is_err());
    assert!(t.wb.with_sheets(|s| s.set(sheet, &[input(900, 2, "x")])).is_err(), "far below the last record too");
    assert_eq!(fingerprint(&t.wb), before);
    // A new table column moves a filled cell out of its way.
    t.wb.set_sheet_cells(sheet, &[input(4, 3, "x")]).unwrap();
    t.wb.add_column("t", "more", "INTEGER").unwrap();
    assert_eq!(cell_text(&t.wb, sheet, 4, 4).as_deref(), Some("x"));
    // One that comes back from hiding is refused there.
    t.wb.set_table_view("t", ViewSpec { hidden: vec!["more".into()], ..spec("t") }).unwrap();
    t.wb.set_sheet_cells(sheet, &[input(4, 3, "y")]).unwrap();
    let beside = fingerprint(&t.wb);
    assert!(t.wb.set_table_view("t", spec("t")).is_err());
    assert_eq!(fingerprint(&t.wb), beside);
}

#[test]
fn a_column_fills_by_record() {
    let (mut t, _) = with_table(&[(Some(10), Some("q1".into())), (Some(20), None), (None, None), (None, None)], 0);
    let view = shared(&t.wb);
    let ids = t.wb.reader().unwrap().view_records(view, 0, 4).unwrap().ids;
    let column = |wb: &Workbook, c: usize| records(wb).iter().map(|r| r[c].clone()).collect::<Vec<_>>();
    t.wb.table_fill(view, "n", &ids[..2], &ids[2..], false, true).unwrap();
    assert_eq!(column(&t.wb, 0), [10, 20, 30, 40].map(|n| json!(n)));
    t.wb.table_fill(view, "n", &ids[2..3], &ids[..2], true, false).unwrap();
    assert_eq!(column(&t.wb, 0), [30, 30, 30, 40].map(|n| json!(n)), "without a series the value repeats");
    t.wb.table_fill(view, "s", &ids[..1], &ids[1..], false, false).unwrap();
    assert_eq!(column(&t.wb, 1), ["q1"; 4].map(|s| json!(s)));
    t.wb.undo_change(None, false).unwrap().unwrap();
    assert_eq!(column(&t.wb, 1), [json!("q1"), Value::Null, Value::Null, Value::Null], "one step");
    t.wb.add_formula_column("t", "twice", "[n] * 2").unwrap();
    assert!(t.wb.table_fill(view, "twice", &ids[..1], &ids[1..], false, false).is_err());
}

#[test]
fn records_are_deleted_by_id_wherever_they_are() {
    let (mut t, _) = with_table(&few(), 0);
    let view = shared(&t.wb);
    t.wb.set_table_view("t", ViewSpec { sort: vec![SortKey { column: "n".into(), desc: false }], ..spec("t") }).unwrap();
    let ids = t.wb.reader().unwrap().view_records(view, 0, 2).unwrap().ids;
    // The order changes before the delete arrives: 1 and 2 were first, now 9 and 8 are last.
    t.wb.edit(view, &[record_edit(ids[0], "n", "9"), record_edit(ids[1], "n", "8")]).unwrap();
    assert!(t.wb.expect_fixed_positions(view).is_err(), "positions of a sorted view name no records");
    t.wb.delete_records(view, 0, &ids).unwrap();
    assert_eq!(records(&t.wb), [vec![json!(3), json!("c")]]);
    let before = fingerprint(&t.wb);
    let left = t.wb.reader().unwrap().view_records(view, 0, 1).unwrap().ids[0];
    assert!(t.wb.delete_records(view, 0, &[left, ids[0]]).is_err(), "one of them is gone: none is deleted");
    assert_eq!(fingerprint(&t.wb), before);
}

/// S4: whole numbers in a decimal column are offered without ".0", and filter as offered.
#[test]
fn filter_values_of_a_decimal_column_read_as_people_write_them() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT * FROM (VALUES (52.0::DOUBLE), (0.5), (52.0)) v(x)").unwrap();
    let values = t.wb.column_values(&spec("t"), "x", "", 10).unwrap();
    let texts: Vec<_> = values.values.iter().filter_map(|v| v.value.clone()).collect();
    assert!(texts.contains(&"52".to_string()) && texts.contains(&"0.5".to_string()), "{texts:?}");
    let filters = vec![Filter { column: "x".into(), op: FilterOp::In, value: json!(["52"]) }];
    let v = t.wb.open_view(ViewSpec { filters, ..spec("t") }).unwrap();
    assert_eq!(v.row_count, 2);
}

/// Dates are counted and not added up, in a Table as in ordinary cells; the first and the last
/// are day numbers: days since 1899-12-30.
#[test]
fn totals_count_dates_the_same_way_in_a_table_and_beside_it() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("d", "SELECT * FROM (VALUES (DATE '2026-01-05', TIMESTAMP '2026-01-05 12:00:00'), (DATE '2026-01-07', NULL), (NULL, NULL)) v(day, moment)").unwrap();
    let sheet = t.wb.sheet_table("d").unwrap().unwrap().sheet;
    t.wb.set_sheet_cells(sheet, &[input(1, 3, "2026-01-05"), input(2, 3, "2026-01-07")]).unwrap();
    let reader = t.wb.reader().unwrap();
    let stats = |column| reader.area_stats(sheet, range(1, column, 3, 1)).unwrap();
    let (table, cells) = (stats(0), stats(3));
    // 2026-01-05 is day 46,027.
    for s in [&table, &cells] {
        assert_eq!((s.count, s.numbers, s.dates), (2, 0, 2));
        assert_eq!((s.earliest, s.latest), (Some(46_027.0), Some(46_029.0)));
        assert_eq!((&s.sum, &s.min), (&None, &None));
    }
    assert_eq!(stats(1).latest, Some(46_027.5), "a time of day is a fraction");
}

#[test]
fn a_record_says_where_it_stands_in_the_tables_own_order() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT i::INTEGER AS n FROM range(6) r(i)").unwrap();
    let view = t.wb.shared.table_view("t").id;
    let ids = t.wb.reader().unwrap().view_records(view, 0, 6).unwrap().ids;
    assert_eq!(t.wb.reader().unwrap().record_places("t", &ids).unwrap(), (0..6).map(Some).collect::<Vec<_>>());
    t.wb.delete_rows(view, 1, 2).unwrap();
    t.wb.insert_rows(view, 0, 1).unwrap();
    let now = t.wb.reader().unwrap().record_places("t", &[ids[0], ids[1], ids[3], ids[5]]).unwrap();
    assert_eq!(now, [Some(1), None, Some(2), Some(4)]);
    assert!(t.wb.reader().unwrap().record_places("nope", &ids).is_err());
    assert!(t.wb.reader().unwrap().record_places("t", &[0; 201]).is_err());
}
