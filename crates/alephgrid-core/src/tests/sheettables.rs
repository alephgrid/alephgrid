//! Tables inside sheets: the format 13 migration, the link between a table and its sheet, and
//! the saved view.

use super::*;
use crate::sheettables::TableSourceKind;
use crate::storage;
use std::path::{Path, PathBuf};

const ORDERS: &str = "SELECT * FROM (VALUES (1, 'north', 10.0), (2, 'south', 20.0), (3, 'north', 30.0)) v(id, region, amount)";

fn with_orders() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", ORDERS).unwrap();
    t
}

fn home(wb: &Workbook, table: &str) -> SheetTable {
    wb.sheet_table(table).unwrap().unwrap_or_else(|| panic!("{table} has no sheet"))
}

fn sheet_names(wb: &Workbook) -> Vec<String> {
    wb.sheets().list().into_iter().map(|s| s.name).collect()
}

fn index_of(wb: &Workbook, name: &str) -> u32 {
    wb.sheets().list().into_iter().find(|s| s.name == name).unwrap().index
}

fn north_by_amount() -> ViewSpec {
    ViewSpec {
        table: "orders".into(),
        sort: vec![SortKey { column: "amount".into(), desc: true }],
        filters: vec![Filter { column: "region".into(), op: FilterOp::Eq, value: "north".into() }],
        hidden: vec!["id".into()],
    }
}

/// A closed format-12 file: a sheet "Orders" (A1 = 5, B1 = A1*2), and the tables `orders` and
/// `totals` that no sheet holds.
fn format_12_file(dir: &Path) -> PathBuf {
    let path = dir.join("old.duckdb");
    let mut wb = Workbook::open(&path).unwrap();
    wb.with_sheets(|s| {
        s.create("Orders")?;
        s.set(0, &[sheet_input(0, 0, "5"), sheet_input(0, 1, "=A1*2")])
    })
    .unwrap();
    wb.create_table_from_query("orders", ORDERS).unwrap();
    wb.create_table_from_query("totals", "SELECT 60.0 AS total").unwrap();
    let mut sheets = crate::workbook::stored_sheets(&wb.conn).unwrap();
    sheets.begin(wb.revision().unwrap());
    for _ in 0..2 {
        sheets.delete(1).unwrap();
    }
    sheets.finish();
    crate::workbook::store_sheets(&wb.conn, &sheets).unwrap();
    wb.conn.execute_batch("DROP TABLE _rf_sheet_tables; UPDATE _rf_meta SET value = '12' WHERE key = 'format'; CHECKPOINT;").unwrap();
    path
}

#[test]
fn every_table_of_an_older_workbook_gets_a_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let path = format_12_file(dir.path());
    let original = std::fs::read(&path).unwrap();
    let wb = Workbook::open(&path).unwrap();
    let report = wb.open_report().clone();
    assert_eq!(report.migrated_from, Some(12));
    assert_eq!(std::fs::read(report.backup.unwrap()).unwrap(), original, "the copy is the untouched file");

    // The existing sheet keeps its name, place and cells; the clash is settled on the new one.
    assert_eq!(sheet_names(&wb), ["Orders", "orders (2)", "totals"]);
    assert_eq!(cell_text(&wb, 0, 0, 1).as_deref(), Some("10"));
    let orders = home(&wb, "orders");
    assert_eq!((orders.sheet, orders.column, orders.header_row, orders.view_rev), (1, 0, 0, 0));
    assert_eq!(orders.columns, ["id", "region", "amount"]);
    assert_eq!(orders.view, spec("orders"));
    assert_eq!(orders.source.kind, TableSourceKind::Query, "it was recorded as made from a query");
    assert_eq!(home(&wb, "totals").sheet, 2);
    assert_eq!(scalar(&wb, "SELECT sum(amount)::VARCHAR FROM orders"), "60.0");

    drop(wb);
    let wb = Workbook::open(&path).unwrap();
    assert_eq!(wb.open_report().migrated_from, None);
    assert_eq!(wb.sheet_tables(None).unwrap().len(), 2);
}

#[test]
fn committed_fixtures_migrate_with_their_sheets_first() {
    for (version, tables) in [("v1", 2), ("v2", 1)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.duckdb");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{version}/data.duckdb")), &path).unwrap();
        let wb = Workbook::open(&path).unwrap();
        assert_eq!(cell_text(&wb, 0, 0, 1).as_deref(), Some("42"), "{version}: the first sheet is still first");
        let placed: Vec<String> = wb.sheet_tables(None).unwrap().into_iter().map(|t| t.table).collect();
        assert_eq!(placed, storage::user_tables(&wb.conn).unwrap(), "{version}");
        assert_eq!(placed.len(), tables, "{version}");
    }
}

#[test]
fn migrating_twice_adds_nothing() {
    let t = with_orders();
    let before = fingerprint(&t.wb);
    crate::sheettables::migrate(&t.wb.conn).unwrap();
    assert_eq!(fingerprint(&t.wb), before);
}

#[test]
fn a_failed_migration_leaves_neither_sheets_nor_records() {
    // `save_sheets` fails after the records are written and before the sheets are.
    for point in ["save_sheets", "migrate"] {
        let dir = tempfile::tempdir().unwrap();
        let path = format_12_file(dir.path());
        faults::fail_next(point);
        let err = Workbook::open(&path).err().expect("migration should fail");
        assert!(format!("{err:#}").contains("storage format 12"), "{err:#}");
        {
            let conn = duckdb::Connection::open(&path).unwrap();
            assert_eq!(storage::format_of(&conn).unwrap(), 12, "{point}");
            assert!(!storage::table_exists(&conn, "_rf_sheet_tables").unwrap(), "{point}");
            assert_eq!(crate::workbook::stored_sheets(&conn).unwrap().list().len(), 1, "{point}");
        }
        let wb = Workbook::open(&path).unwrap();
        assert_eq!(sheet_names(&wb), ["Orders", "orders (2)", "totals"], "{point}: the next open migrates");
    }
}

#[test]
fn a_new_table_and_its_sheet_are_one_change() {
    let mut t = TempWb::new();
    let csv = t.dir.path().join("people.csv");
    std::fs::write(&csv, "name,age\nAda,36\n").unwrap();
    t.wb.import_file(&csv, None).unwrap();
    assert_eq!(t.wb.revision().unwrap(), 1);
    assert!(t.wb.changed_table_cells(), "clients are told the sheets changed");
    let people = home(&t.wb, "people");
    assert_eq!((people.sheet, people.source.kind, people.source.label.as_str()), (0, TableSourceKind::File, "people.csv"));
    assert!(!t.wb.undo_sheet_step(false).unwrap().changed, "sheet undo cannot take a table's sheet away");
    let e = t.wb.undo_step(None, false).unwrap_err().to_string();
    assert_eq!(e, "“import” cannot be undone: it made a table; delete the table instead");

    let before = fingerprint(&t.wb);
    faults::fail_next("commit");
    assert!(t.wb.create_table_from_query("orders", ORDERS).is_err());
    assert_eq!(fingerprint(&t.wb), before);

    // Every other way to make a table.
    let v = t.wb.open_view(spec("people")).unwrap().view_id;
    t.wb.table_from_view(v, "copy").unwrap();
    t.wb.create_demo_table(10).unwrap();
    let s = t.wb.with_sheets(|s| { let i = s.create("Typed")?.index; s.set(i, &[sheet_input(0, 0, "n"), sheet_input(1, 0, "1")])?; Ok(i) }).unwrap();
    t.wb.sheet_to_table(s, "typed").unwrap();
    assert_eq!(sheet_names(&t.wb), ["people", "copy", "flights", "Typed", "typed (2)"]);
    assert_eq!(home(&t.wb, "typed").sheet, 4);
}

#[test]
fn a_table_stays_with_its_sheet_when_sheets_are_deleted_moved_and_renamed() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("First")).unwrap();
    t.wb.create_table_from_query("orders", ORDERS).unwrap();
    t.wb.with_sheets(|s| s.create("Last")).unwrap();
    let id = home(&t.wb, "orders").sheet_id;

    t.wb.delete_sheet(0).unwrap();
    assert_eq!(home(&t.wb, "orders").sheet, 0);
    t.wb.with_sheets(|s| s.move_tab(0, 1)).unwrap();
    t.wb.with_sheets(|s| s.rename(1, "Order book")).unwrap();
    for reopened in [false, true] {
        if reopened {
            t.reopen();
        }
        let h = home(&t.wb, "orders");
        assert_eq!((h.sheet, h.sheet_id), (1, id), "reopened: {reopened}");
        assert_eq!(sheet_names(&t.wb), ["Last", "Order book"]);
        assert!(t.wb.sheet_tables(Some(0)).unwrap().is_empty());
        assert_eq!(t.wb.sheet_tables(Some(1)).unwrap(), [h]);
    }
    let reader = t.wb.reader().unwrap();
    assert_eq!(reader.sheet_table_at(1, 2).unwrap().unwrap().table, "orders");
    assert!(reader.sheet_table_at(1, 3).unwrap().is_none(), "beside the table");
}

#[test]
fn a_sheet_that_holds_a_table_is_not_deleted() {
    let mut t = with_orders();
    t.wb.with_sheets(|s| s.create("Notes")).unwrap();
    let before = fingerprint(&t.wb);
    let err = t.wb.delete_sheet(0).unwrap_err().to_string();
    assert!(err.contains("holds the table \"orders\""), "{err}");
    // Around that check, too: the change is taken back whole.
    assert!(t.wb.with_sheets(|s| s.delete(0)).is_err());
    assert_eq!(fingerprint(&t.wb), before);
    // Deleting the only visible sheet would drop the hidden one as well.
    t.wb.with_sheets(|s| s.hide_sheet(0)).unwrap();
    let err = t.wb.delete_sheet(1).unwrap_err().to_string();
    assert!(err.contains("hidden sheets hold tables"), "{err}");
}

#[test]
fn the_last_sheet_shown_is_not_deleted_while_others_are_hidden() {
    let mut t = TempWb::new();
    for name in ["Shown", "Plan"] {
        t.wb.with_sheets(|s| s.create(name)).unwrap();
    }
    t.wb.set_sheet_cells(1, &[sheet_input(0, 0, "kept")]).unwrap();
    t.wb.with_sheets(|s| s.hide_sheet(1)).unwrap();
    let err = t.wb.delete_sheet(0).unwrap_err().to_string();
    assert!(err.contains("a hidden sheet") && err.contains("show one of them first"), "{err}");
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Plan"]);
    t.wb.with_sheets(|s| s.unhide_sheet("Plan")).unwrap();
    assert_eq!(cell_text(&t.wb, 1, 0, 0).as_deref(), Some("kept"));
    t.wb.delete_sheet(0).unwrap();
}

#[test]
fn deleting_the_table_on_the_last_sheet_shown_keeps_hidden_sheets() {
    let mut t = with_orders();
    t.wb.with_sheets(|s| s.create("Plan")).unwrap();
    t.wb.set_sheet_cells(1, &[sheet_input(0, 0, "kept")]).unwrap();
    t.wb.with_sheets(|s| s.hide_sheet(1)).unwrap();
    t.wb.drop_table("orders").unwrap();
    assert_eq!(t.wb.sheets().hidden_sheets(), ["Plan"]);
    assert_eq!(t.wb.sheets().list().len(), 1, "the empty sheet stays: a workbook shows at least one");
}

#[test]
fn dropping_a_table_deletes_its_sheet_unless_something_else_is_on_it() {
    let mut t = with_orders();
    t.wb.create_table_from_query("kept", "SELECT 1 AS n").unwrap();
    let kept = index_of(&t.wb, "kept");
    t.wb.set_sheet_cells(kept, &[sheet_input(0, 3, "a note")]).unwrap();
    t.wb.drop_table("orders").unwrap();
    t.wb.drop_table("kept").unwrap();
    assert_eq!(sheet_names(&t.wb), ["kept"]);
    assert_eq!(cell_text(&t.wb, 0, 0, 3).as_deref(), Some("a note"));
    assert!(t.wb.sheet_tables(None).unwrap().is_empty());
    // A new table must not pick up the dropped one's record through a reused sheet id.
    t.wb.create_table_from_query("orders", ORDERS).unwrap();
    assert_eq!(t.wb.sheet_tables(None).unwrap().len(), 1);
}

#[test]
fn cells_are_not_typed_under_a_table() {
    let mut t = with_orders();
    let err = t.wb.set_sheet_cells(0, &[sheet_input(4, 2, "x")]).unwrap_err().to_string();
    assert!(err.contains("C5") && err.contains("\"orders\""), "{err}");
    t.wb.set_sheet_cells(0, &[sheet_input(4, 3, "=SUM(orders[amount])")]).unwrap();
    assert_eq!(cell_text(&t.wb, 0, 4, 3).as_deref(), Some("60"));
}

#[test]
fn the_view_round_trips_and_follows_names() {
    let mut t = with_orders();
    let set = t.wb.set_table_view("orders", north_by_amount()).unwrap();
    assert_eq!((set.view.clone(), set.view_rev), (north_by_amount(), 1));
    assert_eq!(set.shown_columns(), ["region", "amount"]);
    let revision = t.wb.revision().unwrap();
    assert_eq!(t.wb.set_table_view("orders", north_by_amount()).unwrap().view_rev, 1);
    assert_eq!(t.wb.revision().unwrap(), revision, "the same view is no change");
    t.reopen();
    assert_eq!(home(&t.wb, "orders"), set);

    // Refused, and nothing kept.
    let mut unknown = north_by_amount();
    unknown.sort[0].column = "nope".into();
    assert!(t.wb.set_table_view("orders", unknown).is_err());
    assert!(t.wb.set_table_view("orders", spec("other")).is_err());
    assert_eq!(home(&t.wb, "orders"), set);

    t.wb.rename_column("orders", "amount", "net").unwrap();
    t.wb.rename_table("orders", "sales").unwrap();
    let h = home(&t.wb, "sales");
    assert_eq!((h.view.table.as_str(), h.view.sort[0].column.as_str()), ("sales", "net"));
    assert!(t.wb.sheet_table("orders").unwrap().is_none());
    // The sort goes with its column; the filter on another column stays.
    t.wb.drop_column("sales", "net").unwrap();
    let after = home(&t.wb, "sales");
    assert!(after.view.sort.is_empty() && after.view.filters.len() == 1);
    assert!(after.view_rev > h.view_rev);
    t.wb.open_view(after.view).unwrap();
}

#[test]
fn column_order_is_kept_and_new_columns_go_last() {
    let mut t = with_orders();
    let order = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let h = t.wb.set_table_column_order("orders", &order(&["amount"])).unwrap();
    assert_eq!((h.columns, h.view_rev), (order(&["amount", "id", "region"]), 0));
    t.wb.add_column("orders", "note", "VARCHAR").unwrap();
    t.wb.rename_column("orders", "id", "number").unwrap();
    t.wb.drop_column("orders", "region").unwrap();
    t.reopen();
    assert_eq!(home(&t.wb, "orders").columns, order(&["amount", "number", "note"]));
    assert!(t.wb.set_table_column_order("orders", &order(&["amount", "amount"])).is_err());
    assert!(t.wb.set_table_column_order("orders", &order(&["region"])).is_err());
}

#[test]
fn an_xlsx_with_tables_does_not_double_their_sheets() {
    let t = with_orders();
    let path = t.dir.path().join("out.xlsx");
    t.wb.reader().unwrap().export_xlsx_round_trip(&path, &[], true).unwrap();
    let mut other = Workbook::open_in_memory().unwrap();
    other.with_sheets(|s| s.create("Notes")).unwrap();
    other.import_any(&path, None).unwrap();
    assert_eq!(home(&other, "orders").sheet, 1);
    assert_eq!(sheet_names(&other), ["Notes", "orders"]);
}

/// A table and the sheet that carries its name are renamed as one step, and undone as one.
#[test]
fn a_table_and_its_sheet_are_renamed_as_one_step() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("orders", "SELECT i AS id FROM range(3) r(i)").unwrap();
    t.wb.create_table_from_query("stock", "SELECT i AS id FROM range(3) r(i)").unwrap();
    let names = |wb: &Workbook| (wb.sheets().list().into_iter().map(|s| s.name).collect::<Vec<_>>(), wb.list_tables().unwrap().into_iter().map(|t| t.name).collect::<Vec<_>>());
    let before = names(&t.wb);
    assert_eq!(t.wb.rename_table_and_sheet("orders", "sales").unwrap(), "sales");
    let after = names(&t.wb);
    assert!(after.0.contains(&"sales".into()) && after.1.contains(&"sales".into()) && !after.0.contains(&"orders".into()), "{after:?}");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(names(&t.wb), before);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(names(&t.wb), after);
    // A sheet that cannot have the name keeps the table's too.
    t.wb.with_sheets(|s| s.create("taken")).unwrap();
    let before = names(&t.wb);
    assert!(t.wb.rename_table_and_sheet("sales", "taken").unwrap_err().to_string().contains("already a sheet"));
    assert_eq!(names(&t.wb), before);
}
