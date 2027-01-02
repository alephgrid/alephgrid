//! What an export holds: every row of the Table, in the Table's order, whether or not the export
//! had to sort. Each file is compared row by row with one written by a statement that sorts by the
//! order key. The Tables are larger than four row groups and the engine has four threads, or a wrong
//! order could not show. `exportway.rs` checks which way an export took.
use super::*;
use crate::sql::{ident, lit};
use crate::storage::{Lockdown, ORD_GAP};
use duckdb::types::Value as Sql;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Rows of a large Table here: a row group is 122,880.
pub(super) const ROWS: i64 = 600_000;

/// A query of `rows` rows that all differ, with empty cells, text that needs quotes, and dates.
pub(super) fn rows_sql(rows: i64) -> String {
    format!(
        "SELECT i AS n, CASE WHEN i % 7 = 0 THEN NULL ELSE 'say \"' || (i * 7919 % {rows}) || '\", ok' END AS s, \
         i * 0.5::DOUBLE AS d, DATE '2020-01-01' + (i % 1000)::INTEGER AS day, (i % 1000)::BIGINT AS k FROM range({rows}) r(i)"
    )
}

/// A workbook on disk with the Table `t` of `rows` rows, and four threads.
pub(super) fn with_rows(rows: i64) -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", &rows_sql(rows)).unwrap();
    threads(&t, 4);
    t
}

pub(super) fn threads(t: &TempWb, n: u32) {
    t.wb.conn.execute_batch(&format!("SET threads = {n};")).unwrap();
}

pub(super) fn number(wb: &Workbook, sql: &str) -> i64 {
    match &wb.raw_query(sql).unwrap()[0][0] {
        Sql::BigInt(n) => *n,
        other => panic!("{sql}: {other:?}"),
    }
}

/// How often the order key falls from one stored row to the next. 0: the file holds the Table in
/// its order. More: an export that does not sort gives a wrong order.
pub(super) fn falls(wb: &Workbook, table: &str) -> i64 {
    number(wb, &format!("SELECT count(*) FROM (SELECT _rf_ord AS o, lag(_rf_ord) OVER () AS p FROM main.{}) WHERE o < p", ident(table)))
}

/// A new file name in the test's folder.
pub(super) fn file(dir: &Path, format: ExportFormat) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    dir.join(format!("out{}.{}", NEXT.fetch_add(1, Ordering::Relaxed), format.extension()))
}

/// Write `columns` of `table` with a statement that sorts by `order`: what the export must equal.
pub(super) fn write_sorted(wb: &Workbook, table: &str, columns: &str, order: &str, path: &Path, format: ExportFormat) {
    let base = wb.base_select(table).unwrap();
    wb.db().copy_to(&format!("SELECT {columns} FROM ({base}) ORDER BY {order}"), path, format).unwrap();
}

/// The columns a view shows, as a select list.
pub(super) fn shown(wb: &Workbook, view: u64) -> String {
    wb.view_info(view).unwrap().columns.iter().map(|c| ident(&c.name)).collect::<Vec<_>>().join(", ")
}

/// Every column a person has in a Table, as a select list.
pub(super) const ALL: &str = "* EXCLUDE (_rf_id, _rf_ord)";

/// The rows of `got` are the rows of `want`, in the same order, with the same columns. Both files
/// are removed.
pub(super) fn same_rows(wb: &Workbook, got: &Path, want: &Path, format: ExportFormat, what: &str) {
    let read = |path: &Path| {
        // The engine here has no reader for Arrow files: the copy an import makes is read.
        let arrow = (format == ExportFormat::Arrow).then(|| crate::arrowio::parquet_copy(path).unwrap());
        let name = lit(&arrow.as_deref().unwrap_or(path).to_string_lossy());
        match format {
            ExportFormat::Csv | ExportFormat::CsvExcel => format!("read_csv({name}, header = true, delim = ',', all_varchar = true, allow_quoted_nulls = false, parallel = false)"),
            ExportFormat::Json => format!("read_json({name}, format = 'newline_delimited')"),
            ExportFormat::Parquet | ExportFormat::Arrow => format!("read_parquet({name})"),
        }
    };
    let (a, b) = (read(got), read(want));
    let columns = |from: &str| format!("{:?}", wb.raw_query(&format!("DESCRIBE SELECT * FROM {from}")).unwrap());
    assert_eq!(columns(&a), columns(&b), "columns: {what}, {format:?}");
    let count = |from: &str| number(wb, &format!("SELECT count(*) FROM {from}"));
    assert_eq!(count(&a), count(&b), "number of rows: {what}, {format:?}");
    // `row_number() OVER ()` counts the rows as the file has them.
    let numbered = |from: &str| format!("(SELECT row_number() OVER () AS _n, _row FROM {from} AS _row)");
    let wrong = number(wb, &format!("SELECT count(*) FROM {} a FULL JOIN {} b USING (_n) WHERE a._row IS DISTINCT FROM b._row", numbered(&a), numbered(&b)));
    assert_eq!(wrong, 0, "rows that differ from the sorted export: {what}, {format:?}");
    for path in [got, want] {
        std::fs::remove_file(path).unwrap();
    }
}

/// Export `view` and compare it with the same columns sorted by `order`.
pub(super) fn check_view(t: &TempWb, view: u64, order: &str, format: ExportFormat, what: &str) {
    let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
    let table = t.wb.view_info(view).unwrap().spec.table;
    write_sorted(&t.wb, &table, &shown(&t.wb, view), order, &want, format);
    t.wb.reader().unwrap().export_view(view, &got, format).unwrap();
    same_rows(&t.wb, &got, &want, format, &format!("a view, {what}"));
}

/// Export a Table as publishing does and compare it with the sorted rows.
pub(super) fn check_table(t: &TempWb, table: &str, format: ExportFormat, what: &str) {
    let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
    write_sorted(&t.wb, table, ALL, "_rf_ord", &want, format);
    t.wb.export_table(table, &got, format).unwrap();
    same_rows(&t.wb, &got, &want, format, &format!("a Table, {what}"));
}

/// The plain view and the Table `t`, as CSV and as Parquet.
fn check_exports(t: &mut TempWb, what: &str) {
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    check_view(t, view, "_rf_ord", ExportFormat::Csv, what);
    check_view(t, view, "_rf_ord", ExportFormat::Parquet, what);
    check_table(t, "t", ExportFormat::Parquet, what);
    t.wb.close_view(view);
}

/// Put one row at a time at position `at`.
pub(super) fn insert_one_by_one(t: &mut TempWb, at: u64, times: u32) {
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for _ in 0..times {
        t.wb.insert_rows(view, at, 1).unwrap();
    }
    t.wb.close_view(view);
}

pub(super) fn delete(t: &mut TempWb, start: u64, count: u64) {
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    t.wb.delete_rows(view, start, count).unwrap();
    t.wb.close_view(view);
}

/// Tables that lie in their order in the file: as imported, after an append, after deletes, after an
/// insert that was undone, and after the workbook was opened again.
#[test]
fn exported_rows_equal_the_sorted_export() {
    let mut t = TempWb::new();
    threads(&t, 4);
    let source = t.dir.path().join("source.parquet");
    t.wb.conn.execute_batch(&format!("COPY ({}) TO {} (FORMAT parquet);", rows_sql(ROWS), lit(&source.to_string_lossy()))).unwrap();
    t.wb.import_file(&source, Some("t")).unwrap();
    assert_eq!((number(&t.wb, "SELECT count(*) FROM main.t"), falls(&t.wb, "t")), (ROWS, 0));
    check_exports(&mut t, "as imported");

    t.wb.sql_change(&format!("INSERT INTO t (n, s) SELECT {ROWS} + i, 'new ' || i FROM range(1000) r(i)"), &[]).unwrap();
    check_exports(&mut t, "after an append");

    delete(&mut t, 200_000, 150_000);
    delete(&mut t, 0, 10);
    assert_eq!(falls(&t.wb, "t"), 0);
    check_exports(&mut t, "after deletes");

    insert_one_by_one(&mut t, 1_000, 1);
    t.wb.undo_change(None, false).unwrap().unwrap();
    assert_eq!(falls(&t.wb, "t"), 0);
    check_exports(&mut t, "after an insert that was undone");

    t.reopen();
    threads(&t, 4);
    check_exports(&mut t, "after the workbook was opened again");
}

/// A workbook opened as the server opens it, with the Table `t` of [`ROWS`] rows and four threads.
/// The engine has no threads of its own for files then, and it scans a Table in another way.
fn as_the_server_opens_it() -> TempWb {
    let dir = tempfile::tempdir().unwrap();
    let lock = Lockdown { allowed: vec![dir.path().to_path_buf()], settings: vec![("threads".into(), "4".into())] };
    let mut wb = Workbook::open_locked(&dir.path().join("wb.duckdb"), &lock).unwrap();
    assert_eq!((wb.setting("async_threads").unwrap(), wb.setting("threads").unwrap()), ("0".into(), "4".into()));
    wb.create_table_from_query("t", &rows_sql(ROWS)).unwrap();
    TempWb { dir, wb }
}

/// Every format, with four threads and with one: the engine writes a file in another way then. With
/// the server's settings; the other tests here have the engine's own.
#[test]
fn every_format_and_one_thread_give_the_rows_in_order() {
    let mut t = as_the_server_opens_it();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for n in [4, 1] {
        threads(&t, n);
        for format in [ExportFormat::Csv, ExportFormat::CsvExcel, ExportFormat::Parquet, ExportFormat::Json, ExportFormat::Arrow] {
            check_view(&t, view, "_rf_ord", format, &format!("{n} threads"));
        }
        check_table(&t, "t", ExportFormat::Csv, &format!("{n} threads"));
        check_table(&t, "t", ExportFormat::Parquet, &format!("{n} threads"));
    }
}

/// Tables whose stored order is not their own. `falls` shows first that an export without a sort
/// would be wrong.
#[test]
fn a_table_stored_out_of_order_is_exported_in_its_own_order() {
    let mut t = with_rows(ROWS);
    insert_one_by_one(&mut t, 300_000, 1);
    assert!(falls(&t.wb, "t") > 0, "the new row is stored last");
    check_exports(&mut t, "after an insert between rows");

    let mut t = with_rows(ROWS);
    delete(&mut t, 300_000, 5);
    t.wb.undo_change(None, false).unwrap().unwrap();
    assert_eq!(number(&t.wb, "SELECT count(*) FROM main.t"), ROWS);
    assert!(falls(&t.wb, "t") > 0, "the rows came back at the end of the file");
    check_exports(&mut t, "after a delete that was undone");
}

/// Inserts at one place until there is no room between two keys: the keys around it change.
#[test]
fn a_table_whose_order_keys_were_spread_again_is_exported_in_its_own_order() {
    let mut t = with_rows(ROWS);
    insert_one_by_one(&mut t, 300_000, 25);
    assert!(number(&t.wb, &format!("SELECT count(*) FROM main.t WHERE _rf_id < {ROWS} AND _rf_ord <> _rf_id * {ORD_GAP}")) > 0, "keys of old rows changed");
    assert!(falls(&t.wb, "t") > 0);
    check_exports(&mut t, "after inserts that used up the room");
}

/// A change of a list column stores the row again, at the end.
#[test]
fn a_changed_list_moves_its_row_in_the_file_and_not_in_the_export() {
    let mut t = TempWb::new();
    threads(&t, 4);
    t.wb.create_table_from_query("t", &format!("SELECT i AS n, [i, i + 1] AS l FROM range({ROWS}) r(i)")).unwrap();
    t.wb.conn.execute_batch("UPDATE main.t SET l = [7] WHERE _rf_id = 300000;").unwrap();
    assert!(falls(&t.wb, "t") > 0, "the changed row is stored last");
    check_exports(&mut t, "after a change of a list");
}

/// Sorting: a new Table made in another order, the sort everyone sees a Table with, and views with
/// their own sort, filter and hidden columns. A hidden column alone leaves the Table's order.
#[test]
fn sorted_filtered_and_narrowed_views_keep_their_own_order() {
    let mut t = with_rows(ROWS);
    t.wb.create_table_from_query("by_text", "SELECT * FROM t ORDER BY s, n").unwrap();
    check_table(&t, "by_text", ExportFormat::Parquet, "a Table made in another order");

    let by_text = vec![SortKey { column: "s".into(), desc: true }];
    let upper = vec![Filter { column: "n".into(), op: FilterOp::Gte, value: json!(ROWS / 2) }];
    let hidden = vec!["d".to_string()];
    let order = "s DESC NULLS LAST, _rf_ord";
    let sorted = t.wb.open_view(ViewSpec { sort: by_text.clone(), hidden: hidden.clone(), ..spec("t") }).unwrap().view_id;
    let narrowed = t.wb.open_view(ViewSpec { hidden: hidden.clone(), ..spec("t") }).unwrap();
    assert_eq!(narrowed.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["n", "s", "day", "k"]);
    for format in [ExportFormat::Csv, ExportFormat::Parquet] {
        check_view(&t, sorted, order, format, "sorted");
        check_view(&t, narrowed.view_id, "_rf_ord", format, "a hidden column");
    }
    let filtered = t.wb.open_view(ViewSpec { filters: upper, ..spec("t") }).unwrap().view_id;
    let (got, want) = (file(t.dir.path(), ExportFormat::Parquet), file(t.dir.path(), ExportFormat::Parquet));
    t.wb.db().copy_to(&format!("SELECT {} FROM main.t WHERE n >= {} ORDER BY _rf_ord", shown(&t.wb, filtered), ROWS / 2), &want, ExportFormat::Parquet).unwrap();
    t.wb.export_view(filtered, &got, ExportFormat::Parquet).unwrap();
    same_rows(&t.wb, &got, &want, ExportFormat::Parquet, "a filtered view");

    // The sort everyone sees belongs to the view: publishing the Table keeps the Table's order.
    t.wb.set_table_view("t", ViewSpec { sort: by_text, ..spec("t") }).unwrap();
    let everyone = t.wb.shared().table_view("t").id;
    check_view(&t, everyone, order, ExportFormat::Parquet, "the Table's own sort");
    check_table(&t, "t", ExportFormat::Parquet, "with a sort everyone sees");
    t.wb.set_table_view("t", spec("t")).unwrap();
    check_view(&t, everyone, "_rf_ord", ExportFormat::Parquet, "the Table's own sort taken away");
}

/// A mask holds for agents. A person's export gives the values, as before.
#[test]
fn a_masked_column_is_exported_as_it_was() {
    let mut t = with_rows(ROWS);
    let label = ColumnLabel { table: "t".into(), column: "s".into(), label: Label::Restricted, mask: Mask::Null, author: String::new(), updated_at: 0 };
    t.wb.set_labels(&[label], "user:test", "a salt for the tests, long enough").unwrap();
    check_exports(&mut t, "a masked column");
}

/// Formula columns: one that reads its own row only, and a lookup, which the engine answers with a
/// join. A join does not keep the order of the rows.
#[test]
fn tables_with_formulas_are_exported_in_order() {
    let mut t = with_rows(ROWS);
    t.wb.create_table_from_query("rates", "SELECT i AS id, i * 3 AS v FROM range(1000) r(i)").unwrap();
    t.wb.add_formula_column("t", "half", "[n] / 2").unwrap();
    t.wb.add_formula_column_as("t", "twice", "=[@n]*2", FormulaLanguage::Sheet).unwrap();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for format in [ExportFormat::Csv, ExportFormat::Parquet] {
        check_view(&t, view, "_rf_ord", format, "formulas over the same row");
    }
    t.wb.add_formula_column_as("t", "rate", "=XLOOKUP([@k],rates[id],rates[v],0)", FormulaLanguage::Sheet).unwrap();
    for format in [ExportFormat::Csv, ExportFormat::Parquet] {
        check_view(&t, view, "_rf_ord", format, "a lookup");
    }
}

/// Run `export` on a reader in its own thread, and `meanwhile` here when it comes to `point`.
fn while_an_export_waits(t: &mut TempWb, point: &'static str, export: impl FnOnce(&Reader) -> anyhow::Result<()> + Send + 'static, meanwhile: impl FnOnce(&mut Workbook)) {
    let reader = t.wb.reader().unwrap();
    let (reached, wait_reached) = std::sync::mpsc::channel();
    let (resume, wait_resume) = std::sync::mpsc::channel::<()>();
    let job = std::thread::spawn(move || {
        crate::faults::run_at(point, move || {
            reached.send(()).unwrap();
            let _ = wait_resume.recv();
        });
        export(&reader)
    });
    // An error here means that the thread ended and never came to the point.
    let stopped = wait_reached.recv().is_ok();
    if stopped {
        meanwhile(&mut t.wb);
    }
    drop(resume);
    job.join().unwrap().unwrap();
    assert!(stopped, "the export never came to the point {point:?}");
}

/// Somebody inserts and deletes rows while an export runs: just before the order is proved, and
/// just before the file is written. The file holds the Table as it was when the export began.
///
/// Both moments are needed. With the proof and the copy in two snapshots, a change at the first one
/// is not in the proof and is in the copy, with the new rows at the end. At the second one the
/// snapshot of the copy can be fixed already, and the file is right by luck.
#[test]
fn a_change_between_the_proof_and_the_copy_is_not_in_the_file() {
    for (point, whole_table) in [("export_proof", false), ("export_proof", true), ("export_copy", false), ("export_copy", true)] {
        let what = format!("a change at {point}, whole Table: {whole_table}");
        let mut t = with_rows(ROWS);
        let view = t.wb.open_view(spec("t")).unwrap().view_id;
        let format = ExportFormat::Parquet;
        let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
        write_sorted(&t.wb, "t", ALL, "_rf_ord", &want, format);
        let out = got.clone();
        let export = move |r: &Reader| if whole_table { r.export_table_parquet("t", &out) } else { r.export_view(view, &out, format) };
        while_an_export_waits(&mut t, point, export, |wb| {
            wb.insert_rows(view, 1_000, 3).unwrap();
            wb.delete_rows(view, 400_000, 50).unwrap();
        });
        assert!(falls(&t.wb, "t") > 0, "the change is in the workbook: {what}");
        same_rows(&t.wb, &got, &want, format, &what);
        // The next export has the change.
        check_table(&t, "t", format, &format!("after {what}"));
    }
}

/// An error while the order is looked at ends the export. It does not begin to sort, and the
/// connection works afterwards.
#[test]
fn an_error_in_the_proof_ends_the_export() {
    let mut t = with_rows(ROWS);
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let r = t.wb.reader().unwrap();
    let copies = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = copies.clone();
    crate::faults::run_at("export_copy", move || counted.set(counted.get() + 1));
    crate::faults::fail_next("export_proof");
    let out = file(t.dir.path(), ExportFormat::Parquet);
    let e = r.export_view(view, &out, ExportFormat::Parquet).expect_err("the proof failed, and the export went on");
    assert!(format!("{e:#}").contains("injected fault at export_proof"), "{e:#}");
    assert_eq!((copies.get(), out.exists()), (0, false), "no file was begun");
    r.export_view(view, &out, ExportFormat::Parquet).unwrap();
    assert_eq!((copies.get(), out.exists()), (1, true));
}

/// A person cancels an export, at four moments from the proof on. As in the server, the stop is sent
/// again until the export has ended: one that falls between two statements is lost. The export ends
/// with an error or is complete, and the same connection exports the right rows afterwards. Opened as
/// the server does: with the engine's other way to write files a cancelled one can wait for ever.
#[test]
fn a_cancelled_export_leaves_a_connection_that_works() {
    let mut t = as_the_server_opens_it();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let format = ExportFormat::Parquet;
    let mut r = t.wb.reader().unwrap();
    let mut cancelled = 0;
    for wait in [0, 5, 20, 80] {
        let (stop, out) = (r.interrupt_handle(), file(t.dir.path(), format));
        let (proving, wait_proving) = std::sync::mpsc::channel();
        let job = std::thread::spawn(move || {
            crate::faults::run_at("export_proof", move || proving.send(()).unwrap());
            let done = r.export_view(view, &out, format);
            (r, done)
        });
        wait_proving.recv().expect("the export never came to the point \"export_proof\"");
        std::thread::sleep(std::time::Duration::from_millis(wait));
        while !job.is_finished() {
            stop.interrupt();
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let (back, done) = job.join().unwrap();
        r = back;
        if let Err(e) = done {
            cancelled += 1;
            assert!(format!("{e:#}").to_lowercase().contains("interrupt"), "after {wait} ms: {e:#}");
        }
        // A stop can hit the end of the transaction too. The server does this before the connection
        // is used again.
        r.release();
        let (got, want) = (file(t.dir.path(), format), file(t.dir.path(), format));
        write_sorted(&t.wb, "t", ALL, "_rf_ord", &want, format);
        r.export_view(view, &got, format).unwrap();
        same_rows(&t.wb, &got, &want, format, "after a cancelled export");
    }
    assert!(cancelled > 0, "no export was cancelled");
}

/// The names of the steps the engine plans for `select`, from the top, and whether each has at most
/// one below it.
fn steps(wb: &Workbook, select: &str) -> (Vec<String>, bool) {
    let rows = wb.raw_query(&format!("EXPLAIN (FORMAT json) {select}")).unwrap();
    let Some(Sql::Text(text)) = rows[0].last() else { panic!("{rows:?}") };
    let plan: Value = serde_json::from_str(text).unwrap();
    let (mut level, mut names, mut chain) = (plan.as_array().cloned().unwrap_or_else(|| vec![plan.clone()]), Vec::new(), true);
    while let Some(first) = level.first().cloned() {
        chain &= level.len() == 1;
        names.push(first["name"].as_str().unwrap_or_else(|| panic!("a step without a name: {text}")).trim().to_string());
        level = first["children"].as_array().cloned().unwrap_or_default();
    }
    (names, chain)
}

/// The steps an export may have without a sort, as this engine names them. A new engine that names
/// them in another way would make every export sort again, and nobody would be told.
#[test]
fn the_plan_of_a_plain_export_is_a_chain_over_one_scan() {
    let mut t = with_rows(1_000);
    t.wb.create_table_from_query("rates", "SELECT i AS id, i * 3 AS v FROM range(1000) r(i)").unwrap();
    let plain = |t: &TempWb| format!("SELECT {ALL} FROM ({})", t.wb.base_select("t").unwrap());
    let is_plain = |t: &TempWb| {
        let (names, chain) = steps(&t.wb, &plain(t));
        let (last, above) = names.split_last().unwrap();
        (chain && last == "SEQ_SCAN" && above.iter().all(|n| n == "PROJECTION"), names)
    };
    let (ok, names) = is_plain(&t);
    assert!(ok, "no formula: {names:?}");
    t.wb.add_formula_column("t", "half", "[n] / 2").unwrap();
    t.wb.add_formula_column_as("t", "twice", "=[@n]*2", FormulaLanguage::Sheet).unwrap();
    let (ok, names) = is_plain(&t);
    assert!(ok, "formulas over the same row: {names:?}");
    let (names, _) = steps(&t.wb, &format!("{} ORDER BY _rf_ord", plain(&t)));
    assert!(names.iter().any(|n| n == "ORDER_BY"), "a sort shows in the plan: {names:?}");
    t.wb.add_formula_column_as("t", "rate", "=XLOOKUP([@k],rates[id],rates[v],0)", FormulaLanguage::Sheet).unwrap();
    let (ok, names) = is_plain(&t);
    assert!(!ok, "a lookup is no plain scan: {names:?}");
}

/// Seconds of an export with and without the sort, and of the proof. Opt-in:
/// `cargo test -p alephgrid-core --lib export_timings -- --ignored --nocapture`; `ALEPHGRID_BENCH_ROWS`
/// sets the rows.
#[test]
#[ignore]
fn export_timings() {
    let rows: i64 = std::env::var("ALEPHGRID_BENCH_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000_000);
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", &rows_sql(rows)).unwrap();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let time = |label: &str, f: &dyn Fn()| {
        let took: Vec<String> = (0..3)
            .map(|_| {
                let start = std::time::Instant::now();
                f();
                format!("{:.3}", start.elapsed().as_secs_f64())
            })
            .collect();
        println!("{label:<36} {} s", took.join(" "));
    };
    println!("{rows} rows, {:?} threads", t.wb.setting("threads").unwrap());
    let proof = |keys: &str, test: &str| {
        format!("SELECT count(*) FROM (SELECT 1 FROM (SELECT {keys} FROM main.t) WHERE NOT coalesce({test}, false) LIMIT 2)")
    };
    let order = proof("_rf_ord AS o, lag(_rf_ord) OVER () AS po", "o > po");
    let both = proof("_rf_ord AS o, rowid AS r, lag(_rf_ord) OVER () AS po, lag(rowid) OVER () AS pr", "o > po AND r > pr");
    time("proof, order key only", &|| assert_eq!(number(&t.wb, &order), 1));
    time("proof, order key and row number", &|| assert_eq!(number(&t.wb, &both), 1));
    let plain = format!("SELECT {ALL} FROM ({})", t.wb.base_select("t").unwrap());
    let sorted = format!("{plain} ORDER BY _rf_ord");
    for format in [ExportFormat::Parquet, ExportFormat::Csv] {
        let out = file(t.dir.path(), format);
        time(&format!("{format:?}, with the sort"), &|| t.wb.db().copy_to(&sorted, &out, format).unwrap());
        time(&format!("{format:?}, without the sort"), &|| t.wb.db().copy_to(&plain, &out, format).unwrap());
        time(&format!("{format:?}, export of the view"), &|| t.wb.export_view(view, &out, format).unwrap());
    }
}

/// Seconds of an export with and without the sort when the engine has little memory, and how often
/// one fails: 800,000 rows of long text, two threads, files written as the server writes them.
/// Opt-in: `cargo test -p alephgrid-core --lib export_timings_with_little_memory -- --ignored --nocapture`.
#[test]
#[ignore]
fn export_timings_with_little_memory() {
    let mut t = TempWb::new();
    let text = (0..8).map(|k| format!("md5((i + {k}0000000)::VARCHAR)")).collect::<Vec<_>>().join(" || ");
    t.wb.create_table_from_query("t", &format!("SELECT i AS n, {text} AS s FROM range(800000) r(i)")).unwrap();
    t.wb.conn.execute_batch("CHECKPOINT; SET threads = 2; SET async_threads = 0; SET max_temp_directory_size = '10GiB';").unwrap();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    for memory in [192, 256, 384] {
        t.wb.conn.execute_batch(&format!("SET memory_limit = '{memory}MiB';")).unwrap();
        for format in [ExportFormat::Parquet, ExportFormat::Csv] {
            for sorted in [true, false] {
                let took: Vec<String> = (0..5)
                    .map(|_| {
                        let out = file(t.dir.path(), format);
                        let start = std::time::Instant::now();
                        let done = if sorted { t.wb.db().copy_to("SELECT n, s FROM main.t ORDER BY _rf_ord", &out, format) } else { t.wb.export_view(view, &out, format) };
                        let took = start.elapsed().as_secs_f64();
                        let _ = std::fs::remove_file(&out);
                        if done.is_ok() { format!("{took:.2}") } else { "failed".into() }
                    })
                    .collect();
                println!("{memory} MiB, {format:?}, {}: {}", if sorted { "with the sort" } else { "export of the view" }, took.join(" "));
            }
        }
    }
}
