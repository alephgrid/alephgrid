//! A Table and the ordinary cells beside it over the protocol: read, totalled, written and
//! moved as one sheet, and refused whole.

mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

const SQL: &str = "SELECT * FROM (VALUES (1, 'a'), (2, 'b'), (3, 'c')) v(n, s)";

/// The sheet of table `t` and its description there.
async fn placed(ws: &mut Ws) -> (u64, Value) {
    for s in ws.ok("sheets", json!({})).await.as_array().unwrap() {
        if let Some(t) = s["tables"].as_array().unwrap().iter().find(|t| t["name"] == "t") {
            return (s["index"].as_u64().unwrap(), t.clone());
        }
    }
    panic!("t is in no sheet");
}

fn all(sheet: u64) -> Value {
    json!({ "sheet": sheet, "range": { "row": 0, "column": 0, "rows": 10, "columns": 6 } })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_across_the_edge_is_one_step_for_everyone() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("edge").await;
    let mut a = server.ws(&wb).await;
    a.ok("create_table_from_query", json!({ "name": "t", "sql": SQL })).await;
    let mut b = server.ws(&wb).await;
    let (sheet, t) = placed(&mut a).await;
    let view = &t["view_id"];
    let ids = a.ok("view_records", json!({ "view_id": view, "start": 0, "count": 3 })).await["ids"].clone();
    let write = |n: &str, column: u64| json!({ "sheet": sheet, "view_id": view, "edits": [{ "row": 1, "column": "n", "value": n, "record": ids[1] }], "cells": [{ "row": 2, "column": column, "value": "0.5" }] });

    // A wrong type, or a cell under the table: nothing of either half.
    let before = a.ok("area_read", all(sheet)).await;
    let e = a.call("area_write", write("two", 2)).await.unwrap_err();
    assert!(e.contains("two") && e.contains("n"), "{e}");
    a.call("area_write", write("20", 1)).await.unwrap_err();
    assert_eq!(a.ok("area_read", all(sheet)).await, before);

    a.ok("area_write", write("20", 2)).await;
    let area = b.ok("area_read", all(sheet)).await;
    assert_eq!(area["tables"][0]["header"], json!(["n", "s"]));
    assert_eq!(area["tables"][0]["records"]["rows"], json!([[1, "a"], [20, "b"], [3, "c"]]));
    assert_eq!((&area["cells"]["rows"][2][2][0], &area["numbers"][2][2]), (&json!("0.5"), &json!(0.5)));
    let s = b.ok("area_stats", all(sheet)).await;
    assert_eq!((&s["count"], &s["numbers"], &s["sum"], &s["min"], &s["max"]), (&json!(9), &json!(4), &json!(24.5), &json!(0.5), &json!(20)));
    assert!(b.event("sheet_changed").await.is_some() && (b.event("cells_changed").await.is_some()), "both halves are announced");

    assert_eq!(a.ok("sheet_undo", json!({})).await, json!(true));
    let undone = a.ok("area_read", all(sheet)).await;
    assert_eq!(undone["tables"][0]["records"]["rows"], before["tables"][0]["records"]["rows"]);
    // A cell that was filled once may still count as used; it is empty again.
    assert_eq!(before["cells"]["rows"], json!([]));
    let left = undone["cells"]["rows"].as_array().unwrap().iter().flat_map(|r| r.as_array().unwrap()).filter(|c| !c.is_null() && c[0] != "").count();
    assert_eq!(left, 0, "{undone}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_table_moves_with_the_columns_left_of_it_and_is_never_written_through() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("columns").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": SQL })).await;
    let (sheet, _) = placed(&mut ws).await;
    ws.ok("sheet_insert_columns", json!({ "sheet": sheet, "at": 0, "count": 2 })).await;
    assert_eq!(placed(&mut ws).await.1["column_start"], 2);
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 1, "column": 0, "value": "1" }] })).await;

    let area = |column: u64, columns: u64| json!({ "row": 1, "column": column, "rows": 1, "columns": columns });
    for (op, params) in [
        ("sheet_insert_columns", json!({ "sheet": sheet, "at": 3, "count": 1 })),
        ("sheet_delete_columns", json!({ "sheet": sheet, "at": 1, "count": 2 })),
        ("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 5000, "column": 2, "value": "x" }] })),
        ("sheet_drag_fill", json!({ "sheet": sheet, "source": area(0, 1), "target": area(0, 4) })),
        ("sheet_fill", json!({ "sheet": sheet, "area": area(0, 4), "direction": "right" })),
        ("sheet_paste_cells", json!({ "sheet": sheet, "row": 1, "column": 1, "mode": "all", "cells": [[{ "value": "1" }, { "value": "2" }]] })),
        ("sheet_paste", json!({ "from_sheet": sheet, "source": area(0, 1), "sheet": sheet, "row": 1, "column": 2 })),
        ("sheet_move", json!({ "sheet": sheet, "source": area(0, 1), "row": 1, "column": 3 })),
    ] {
        assert!(ws.call(op, params.clone()).await.is_err(), "{op} {params}");
    }
    ws.ok("sheet_undo", json!({})).await;
    ws.ok("sheet_undo", json!({})).await;
    assert_eq!(placed(&mut ws).await.1["column_start"], 0, "undo brings the table back");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn viewers_read_across_the_edge_and_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let space = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Team" }))).await["id"].as_str().unwrap().to_string();
    let wb = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "w", "space": space }))).await["id"].as_str().unwrap().to_string();
    let code = admin.invite(&org, "viewer@example.com", Some(&space), Some("viewer")).await;
    let viewer = server.accept(&code, "viewer", "a long enough password").await;
    let mut a = admin.ws(&wb).await.unwrap();
    a.ok("create_table_from_query", json!({ "name": "t", "sql": SQL })).await;
    let (sheet, t) = placed(&mut a).await;

    let mut v = viewer.ws(&wb).await.unwrap();
    // The table's view works only once this connection was told its id.
    let ids = json!({ "view_id": t["view_id"], "start": 0, "count": 2 });
    assert!(v.call("view_records", ids.clone()).await.unwrap_err().contains("unknown view"));
    assert_eq!(v.ok("area_read", all(sheet)).await["tables"][0]["records"]["rows"][0], json!([1, "a"]));
    v.ok("area_stats", all(sheet)).await;
    v.ok("area_edge", json!({ "sheet": sheet, "row": 0, "column": 0, "direction": "down" })).await;
    let ids = v.ok("view_records", ids).await["ids"].clone();
    let fill = json!({ "view_id": t["view_id"], "column": "s", "source": [ids[0]], "target": [ids[1]] });
    assert_eq!(v.code("table_fill", fill).await.as_deref(), Some("forbidden"));
    let write = json!({ "sheet": sheet, "view_id": t["view_id"], "edits": [{ "row": 0, "column": "s", "value": "z", "record": ids[0] }], "cells": [{ "row": 1, "column": 3, "value": "1" }] });
    assert_eq!(v.code("area_write", write).await.as_deref(), Some("forbidden"));
    let gone = json!({ "view_id": t["view_id"], "start": 0, "count": 1, "records": [ids[0]] });
    assert_eq!(v.code("delete_rows", gone).await.as_deref(), Some("forbidden"));
    server.stop().await;
}

/// Formulas over a large Table do not hold up an edit: the old result stays, marked, and the
/// new one arrives.
#[tokio::test(flavor = "multi_thread")]
async fn results_over_a_large_table_arrive_after_the_edit() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("late").await;
    let mut a = server.ws(&wb).await;
    a.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i AS n FROM range(1100000) r(i)" })).await;
    let (sheet, t) = placed(&mut a).await;
    let cell = json!({ "sheet": sheet, "row_start": 0, "row_count": 1, "column_count": 5 });
    a.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 4, "value": "=MAX(t[n])" }] })).await;
    assert_eq!(a.ok("sheet_fetch", cell.clone()).await["rows"][0][4][0], "1099999");

    let mut b = server.ws(&wb).await;
    a.ok("edit", json!({ "view_id": t["view_id"], "view_rev": t["view_rev"], "edits": [{ "row": 0, "column": "n", "value": "2000000" }] })).await;
    loop {
        let e = b.event("calculating").await.expect("the end is announced");
        if e["waiting"] == 0 && e["changed"] == true {
            break;
        }
    }
    let done = b.ok("sheet_fetch", cell).await;
    assert_eq!((&done["rows"][0][4][0], &done["stale"]), (&json!("2000000"), &Value::Null));
    server.stop().await;
}

/// A large Table filtered by a looked-up column: the change of a name takes rows out of the
/// filter once the column is calculated again. The grid and a total of the rows it shows change
/// together, and nobody has to edit the Table for it.
#[tokio::test(flavor = "multi_thread")]
async fn the_rows_and_their_total_follow_new_results_of_a_calculated_column() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("looked-up").await;
    let mut a = server.ws(&wb).await;
    a.ok("create_table_from_query", json!({ "name": "names", "sql": "SELECT * FROM (VALUES (0, 'keep'), (1, 'keep'), (2, 'other')) v(id, name)" })).await;
    // Enough records for the results of its calculated columns to be stored.
    a.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT CASE WHEN i < 2 THEN i ELSE 2 END AS kind, i + 10 AS n FROM range(210000) r(i)" })).await;
    a.ok("add_formula_column", json!({ "table": "t", "name": "who", "formula": "=XLOOKUP([@kind],names[id],names[name])", "language": "sheet" })).await;
    let (sheet, t) = placed(&mut a).await;
    a.ok("table_view_set", json!({ "table": "t", "sort": [], "filters": [{ "column": "who", "op": "eq", "value": "keep" }], "base_view_rev": t["view_rev"] })).await;
    a.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 5, "value": "=SUM(B2:B50)" }] })).await;
    let area = json!({ "sheet": sheet, "range": { "row": 0, "column": 0, "rows": 10, "columns": 6 } });
    let names = a.ok("open_view", json!({ "spec": { "table": "names" } })).await["view_id"].clone();
    let read = |v: &Value| (v["tables"][0]["records"]["rows"].as_array().unwrap().len(), v["cells"]["rows"][0][5][0].clone());
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let v = a.ok("area_read", area.clone()).await;
        if read(&v) == (2, json!("21")) { break; }
        assert!(std::time::Instant::now() < limit, "before: {v}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    a.ok("edit", json!({ "view_id": names, "edits": [{ "row": 1, "column": "name", "value": "other" }] })).await;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let v = a.ok("area_read", area.clone()).await;
        if read(&v) == (1, json!("10")) { break; }
        assert!(std::time::Instant::now() < limit, "after: {v}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    server.stop().await;
}

/// While the writer is busy every read of a grid with newer results asks to have it replaced.
/// One request is enough: more would fill the queue that requests over HTTP, agents and
/// recalculations share.
#[tokio::test(flavor = "multi_thread")]
async fn reads_beside_a_busy_writer_queue_one_replacement() {
    use alephgrid_server::sched::{Class, Lane};
    use alephgrid_server::state::{Job, Work};
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("busy").await;
    let mut a = server.ws(&wb).await;
    a.ok("create_table_from_query", json!({ "name": "names", "sql": "SELECT * FROM (VALUES (0, 'keep'), (1, 'keep'), (2, 'other')) v(id, name)" })).await;
    a.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT CASE WHEN i < 2 THEN i ELSE 2 END AS kind, i + 10 AS n FROM range(210000) r(i)" })).await;
    a.ok("add_formula_column", json!({ "table": "t", "name": "who", "formula": "=XLOOKUP([@kind],names[id],names[name])", "language": "sheet" })).await;
    let (sheet, t) = placed(&mut a).await;
    a.ok("table_view_set", json!({ "table": "t", "sort": [], "filters": [{ "column": "who", "op": "eq", "value": "keep" }], "base_view_rev": t["view_rev"] })).await;
    a.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 5, "value": "=SUM(B2:B50)" }] })).await;
    let area = json!({ "sheet": sheet, "range": { "row": 0, "column": 0, "rows": 10, "columns": 6 } });
    let names = a.ok("open_view", json!({ "spec": { "table": "names" } })).await["view_id"].clone();
    let read = |v: &Value| (v["tables"][0]["records"]["rows"].as_array().unwrap().len(), v["cells"]["rows"][0][5][0].clone());
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while read(&a.ok("area_read", area.clone()).await) != (2, json!("21")) {
        assert!(std::time::Instant::now() < limit, "before");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let h = server.state.controller.handle(&wb).unwrap();
    eventually("nothing runs", || h.sched.load() == 0).await;

    // The edit runs between two holds of the writer, so nothing else gets it afterwards.
    let hold = |n: u64| h.sched.submit((1 << 50, n), Lane::Write, Class::Interactive).unwrap();
    let mut first = hold(1);
    first.granted().await;
    let edited = a.send("edit", json!({ "view_id": names, "edits": [{ "row": 1, "column": "name", "value": "other" }] })).await;
    eventually("the edit waits", || h.sched.waiting().1 == 1).await;
    let mut second = hold(2);
    drop(first);
    assert_eq!(a.reply(edited).await.unwrap()["ok"], true);
    second.granted().await;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.sched.waiting().1 == 0 {
        a.ok("area_read", area.clone()).await;
        assert!(std::time::Instant::now() < limit, "no read asked for a replacement");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    for _ in 0..40 {
        assert_eq!(read(&a.ok("area_read", area.clone()).await), (2, json!("21")), "the rows and their total stay together");
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let queued = h.sched.waiting().1;
    // Requests over HTTP and recalculations share a queue with the replacements.
    let spec = json!({ "table": "names" }).to_string();
    let exported = server.request(Method::GET, &format!("/api/workbooks/{wb}/export")).query(&[("format", "csv"), ("spec", spec.as_str())]).send().await.unwrap().status().as_u16();
    // As `recalculate_later` does it; a refusal would be stored as the reason why it failed.
    let ticket = h.with_reader(|r| Ok(r.shared().results_queued("t"))).unwrap();
    let job = Job { key: (0, 1 << 50), class: Class::Bulk, deadline: std::time::Instant::now() + std::time::Duration::from_secs(60) };
    let recalculated = h.run(job, None, None, Work::Read(Box::new(move |r: &alephgrid_core::Reader| r.recalculate("t", Some(ticket))))).await;
    let refused = recalculated.err().map(|e| e.to_string());
    assert_eq!((queued, exported, refused), (1, 200, None), "(replacements queued, the export, why the recalculation was refused)");

    drop(second);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while read(&a.ok("area_read", area.clone()).await) != (1, json!("10")) {
        assert!(std::time::Instant::now() < limit, "after");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    server.stop().await;
}
