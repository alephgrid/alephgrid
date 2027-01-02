//! Which way an export takes: it leaves the sort out only when the rows are proved to lie in the
//! Table's order. Read from the statement the export ran (`Shared::last_export_select`), so a
//! decision that is made and not used is seen too. The rows are compared as well, with the helpers
//! of `exportorder.rs`, which has the large Tables.
use super::exportorder::*;
use super::*;
use crate::storage::ORD_GAP;
use duckdb::types::Value as Sql;
use serde_json::json;

/// A workbook whose Table `t` of `rows` rows is large enough for the proof, whatever its size.
fn small(rows: i64) -> TempWb {
    let t = with_rows(rows);
    t.wb.shared().set_export_min_rows(0);
    t
}

/// Whether a statement sorts its result. The part after the last bracket is the statement's own: a
/// sort inside a formula column does not count.
fn sorts(select: &str) -> bool {
    select.rsplit(')').next().unwrap().to_uppercase().contains("ORDER BY")
}

/// Export `view` and give the statement that ran. Its rows are checked against the sorted ones.
fn view_statement(t: &TempWb, view: u64, what: &str) -> String {
    let format = ExportFormat::Parquet;
    let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
    let table = t.wb.view_info(view).unwrap().spec.table;
    write_sorted(&t.wb, &table, &shown(&t.wb, view), "_rf_ord", &want, format);
    t.wb.reader().unwrap().export_view(view, &got, format).unwrap();
    let ran = t.wb.shared().last_export_select().expect("the export recorded no statement");
    same_rows(&t.wb, &got, &want, format, what);
    ran
}

/// Export a Table as publishing does and give the statement that ran.
fn table_statement(t: &TempWb, table: &str) -> String {
    t.wb.export_table(table, &file(t.dir.path(), ExportFormat::Parquet), ExportFormat::Parquet).unwrap();
    t.wb.shared().last_export_select().expect("the export recorded no statement")
}

/// Both exports of Table `t` go the same way: with a sort or without one.
fn expect(t: &mut TempWb, sorted: bool, what: &str) {
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for ran in [view_statement(t, view, what), table_statement(t, "t")] {
        assert_eq!(sorts(&ran), sorted, "{what}: {ran}");
        // What the engine does with it, not only what it says. In JSON: the drawn plan has other names.
        let plan = format!("{:?}", t.wb.raw_query(&format!("EXPLAIN (FORMAT json) {ran}")).unwrap());
        assert_eq!(plan.contains("ORDER_BY"), sorted, "{what}: {plan}");
    }
    t.wb.close_view(view);
}

#[test]
fn an_export_of_a_table_in_its_order_runs_without_a_sort() {
    let mut t = small(1_000);
    expect(&mut t, false, "as made");
    t.wb.sql_change("INSERT INTO t (n, s) SELECT 1000 + i, 'new' FROM range(10) r(i)", &[]).unwrap();
    expect(&mut t, false, "after an append");
    delete(&mut t, 400, 50);
    expect(&mut t, false, "after a delete in the middle");
    insert_one_by_one(&mut t, 100, 1);
    t.wb.undo_change(None, false).unwrap().unwrap();
    expect(&mut t, false, "after an insert that was undone");
    let end = number(&t.wb, "SELECT count(*) FROM main.t") as u64 - 5;
    delete(&mut t, end, 5);
    t.wb.undo_change(None, false).unwrap().unwrap();
    expect(&mut t, false, "after a delete of the last rows that was undone");
    t.reopen();
    t.wb.shared().set_export_min_rows(0);
    expect(&mut t, false, "after the workbook was opened again");
    // Waits for this: a Table made from `SELECT *` gets order keys of its own, not its source's.
    t.wb.create_table_from_query("by_text", "SELECT * FROM t ORDER BY s, n").unwrap();
    assert!(!sorts(&table_statement(&t, "by_text")), "a Table made in another order has keys of its own");
}

#[test]
fn an_export_of_a_table_out_of_its_order_sorts() {
    let mut t = small(1_000);
    insert_one_by_one(&mut t, 500, 1);
    expect(&mut t, true, "after an insert between rows");
    delete(&mut t, 500, 1);
    expect(&mut t, false, "after that row was deleted");

    let mut t = small(1_000);
    delete(&mut t, 500, 5);
    t.wb.undo_change(None, false).unwrap().unwrap();
    expect(&mut t, true, "after a delete that was undone");

    let mut t = small(1_000);
    insert_one_by_one(&mut t, 500, 25);
    expect(&mut t, true, "after inserts that used up the room");

    let mut t = small(0);
    t.wb.create_table_from_query("lists", "SELECT i AS n, [i, i + 1] AS l FROM range(1000) r(i)").unwrap();
    assert!(!sorts(&table_statement(&t, "lists")));
    t.wb.conn.execute_batch("UPDATE main.lists SET l = [7] WHERE _rf_id = 500;").unwrap();
    assert!(falls(&t.wb, "lists") > 0);
    assert!(sorts(&table_statement(&t, "lists")), "after a change of a list");
}

/// For few rows the proof and the plan cost more than the sort: less than one row group is sorted.
#[test]
fn a_small_table_is_sorted_without_a_proof() {
    for (rows, sorted) in [(10, true), (122_879, true), (122_880, false)] {
        let mut t = with_rows(rows);
        expect(&mut t, sorted, &format!("{rows} rows"));
    }
    // A small Table never comes to the proof: an error there does not reach it.
    let t = with_rows(10);
    crate::faults::fail_next("export_proof");
    table_statement(&t, "t");
    crate::faults::reset();
}

#[test]
fn the_proof_refuses_what_it_cannot_prove() {
    let rows = 250_000i64;
    let key = |row: i64, value: String| format!("UPDATE main.t SET _rf_ord = {value} WHERE _rf_id = {row};");
    // Halfway between the two rows before it.
    let early = |row: i64| key(row, format!("{} - {}", row * ORD_GAP, ORD_GAP * 3 / 2));
    let cases = [
        ("two equal keys", key(500, (499 * ORD_GAP).to_string())),
        ("no key in the first row", key(0, "NULL".into())),
        ("no key in the middle", key(500, "NULL".into())),
        ("no key in the last row", key(rows - 1, "NULL".into())),
        ("the second row out of place", key(1, "-5".into())),
        ("the last row out of place", early(rows - 1)),
        ("the first row of a row group out of place", early(122_880)),
        ("the last row of a row group out of place", early(122_879)),
    ];
    for (what, change) in cases {
        let t = small(rows);
        assert!(!sorts(&table_statement(&t, "t")), "before the change: {what}");
        t.wb.conn.execute_batch(&change).unwrap();
        let ran = table_statement(&t, "t");
        assert!(sorts(&ran), "{what}: {ran}");
    }
    for rows in [0, 1] {
        let t = small(rows);
        assert!(!sorts(&table_statement(&t, "t")), "{rows} rows are in order");
    }
}

/// A person's column named `rowid` hides the engine's own row number, so nothing can be proved with
/// it. The first two Tables lie in their order and the column rises too: only the name tells.
#[test]
fn a_table_with_a_column_named_rowid_is_sorted() {
    for name in ["rowid", "RowID"] {
        let mut t = small(0);
        t.wb.create_table_from_query("r", &format!("SELECT i AS \"{name}\", i * 2 AS n FROM range(1000) r(i)")).unwrap();
        assert_eq!(falls(&t.wb, "r"), 0);
        assert!(sorts(&table_statement(&t, "r")), "{name}, in order");
        // The same rows, stored in another order: the column still follows the Table's order.
        t.wb.conn
            .execute_batch("CREATE TEMP TABLE mixed AS SELECT * FROM main.r ORDER BY hash(_rf_id); DELETE FROM main.r; INSERT INTO main.r SELECT * FROM temp.mixed; DROP TABLE temp.mixed;")
            .unwrap();
        assert!(falls(&t.wb, "r") > 0);
        let view = t.wb.open_view(spec("r")).unwrap().view_id;
        assert!(sorts(&view_statement(&t, view, name)), "{name}, out of order");
    }
}

/// Formulas that read their own row keep the scan. A formula that reads a whole column, a lookup, a
/// window and stored results do not.
#[test]
fn only_formulas_over_the_same_row_go_without_a_sort() {
    let with = |formula: &str, language: FormulaLanguage| {
        let mut t = small(1_000);
        t.wb.create_table_from_query("rates", "SELECT i AS id, i * 3 AS v FROM range(1000) r(i)").unwrap();
        t.wb.add_formula_column_as("t", "f", formula, language).unwrap();
        t
    };
    use FormulaLanguage::{Sheet, Sql as Engine};
    for (formula, language, sorted) in [
        ("[n] / 2", Engine, false),
        ("=[@n]*2", Sheet, false),
        ("=[@n]/SUM(rates[v])", Sheet, true),
        ("=XLOOKUP([@k],rates[id],rates[v],0)", Sheet, true),
        ("sum(n) OVER (ORDER BY n)", Engine, true),
    ] {
        let mut t = with(formula, language);
        let view = t.wb.open_view(spec("t")).unwrap().view_id;
        for ran in [view_statement(&t, view, formula), table_statement(&t, "t")] {
            assert_eq!(sorts(&ran), sorted, "{formula}: {ran}");
        }
    }

    // Stored results are joined to the Table.
    let mut t = with("=XLOOKUP([@k],rates[id],rates[v],0)", Sheet);
    t.wb.shared().set_results_min_rows(1);
    t.wb.open_view(ViewSpec { sort: vec![SortKey { column: "f".into(), desc: true }], ..spec("t") }).unwrap();
    assert_eq!(t.wb.shared().results_builds(), 1);
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let ran = view_statement(&t, view, "stored results");
    assert!(ran.contains("LEFT JOIN") && sorts(&ran), "{ran}");
}

/// Each formula column adds steps to the plan, and a plan with too many is not read: the export
/// sorts then. The rows are right either way. Where that begins depends on how the engine plans, so
/// it is printed and not checked (`--nocapture`).
#[test]
fn many_formula_columns_give_the_right_rows() {
    for columns in [20, 40, 70] {
        let mut t = small(1_000);
        // Written at once: added one by one, each is checked against all the ones before it.
        t.wb.conn
            .execute_batch(&format!("INSERT INTO _rf_columns (table_name, name, formula, position, language) SELECT 't', 'f' || i, '=[@n]*2', i, 'sheet' FROM range({columns}) r(i);"))
            .unwrap();
        let view = t.wb.open_view(spec("t")).unwrap();
        assert_eq!(view.columns.len(), 5 + columns);
        let ran = view_statement(&t, view.view_id, &format!("{columns} formula columns"));
        println!("{columns} formula columns over the same row: {}", if sorts(&ran) { "sorted" } else { "no sort" });
    }
}

/// With this setting off the engine may write rows in any order, whatever the scan gives.
#[test]
fn an_export_sorts_when_the_engine_may_change_the_order() {
    let mut t = with_rows(ROWS);
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let format = ExportFormat::Parquet;
    let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
    write_sorted(&t.wb, "t", ALL, "_rf_ord", &want, format);
    t.wb.conn.execute_batch("SET preserve_insertion_order = false;").unwrap();
    t.wb.reader().unwrap().export_view(view, &got, format).unwrap();
    let ran = t.wb.shared().last_export_select().unwrap();
    // Back on before the files are read: the comparison counts rows in file order.
    t.wb.conn.execute_batch("SET preserve_insertion_order = true;").unwrap();
    assert!(sorts(&ran), "{ran}");
    same_rows(&t.wb, &got, &want, format, "the setting is off");
    expect(&mut t, false, "the setting is on again");
}

/// A sort or a filter of a view has its own order and always sorts; a hidden column changes nothing.
#[test]
fn a_view_with_its_own_order_always_sorts() {
    let mut t = small(1_000);
    let sort = vec![SortKey { column: "s".into(), desc: false }];
    let filters = vec![Filter { column: "n".into(), op: FilterOp::Gte, value: json!(500) }];
    for (own, sorted) in [
        (ViewSpec { sort, ..spec("t") }, true),
        (ViewSpec { filters, ..spec("t") }, true),
        (ViewSpec { hidden: vec!["s".into()], ..spec("t") }, false),
    ] {
        let view = t.wb.open_view(own.clone()).unwrap().view_id;
        t.wb.export_view(view, &file(t.dir.path(), ExportFormat::Csv), ExportFormat::Csv).unwrap();
        let ran = t.wb.shared().last_export_select().unwrap();
        assert_eq!(sorts(&ran), sorted, "{own:?}: {ran}");
    }
}

/// The answer is not kept: an export after a change looks at the rows again.
#[test]
fn each_export_proves_the_order_anew() {
    let mut t = small(1_000);
    for _ in 0..2 {
        expect(&mut t, false, "in order");
        insert_one_by_one(&mut t, 500, 1);
        expect(&mut t, true, "a row in the middle");
        t.wb.undo_change(None, false).unwrap().unwrap();
    }
    assert!(matches!(t.wb.raw_query("SELECT count(*) FROM main.t").unwrap()[0][0], Sql::BigInt(1_000)));
}
