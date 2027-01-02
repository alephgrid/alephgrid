//! Tables inside sheets over the protocol: rows read by their place in the sheet under the
//! table's shared view, and that view changed by one person for everyone.
//!
//! Expected rows are worked out here from the table's definition, not read from the server.

mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

const PASSWORD: &str = "a long enough password";
const ROWS: i64 = 20_000;

/// `n` counts up, `k` visits every number below 20,000 once in a scattered order, `grp` is 0,
/// 1 or 2.
const TABLE_SQL: &str = "SELECT i AS n, (i * 7919) % 20000 AS k, i % 3 AS grp FROM range(20000) r(i)";

fn by_k_in_group_1() -> (Value, Value) {
    (json!([{ "column": "k", "desc": true }]), json!([{ "column": "grp", "op": "eq", "value": "1" }]))
}

/// The rows `by_k_in_group_1` shows, in order.
fn expected() -> Vec<[i64; 3]> {
    let mut rows: Vec<[i64; 3]> = (0..ROWS).map(|i| [i, (i * 7919) % 20_000, i % 3]).filter(|r| r[2] == 1).collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r[1]));
    rows
}

/// The sheet holding table `t`, and what `sheets` says about the table.
async fn placed(ws: &mut Ws) -> (u64, Value) {
    let sheets = ws.ok("sheets", json!({})).await;
    for s in sheets.as_array().unwrap() {
        if let Some(t) = s["tables"].as_array().unwrap().iter().find(|t| t["name"] == "t") {
            return (s["index"].as_u64().unwrap(), t.clone());
        }
    }
    panic!("t is in no sheet: {sheets}");
}

async fn sort_and_filter(ws: &mut Ws, base: u64) -> Value {
    let (sort, filters) = by_k_in_group_1();
    ws.ok("table_view_set", json!({ "table": "t", "sort": sort, "filters": filters, "base_view_rev": base })).await
}

async fn refused(ws: &mut Ws, op: &str, params: Value) -> Value {
    let id = ws.send(op, params).await;
    let reply = ws.reply(id).await.expect("a reply");
    assert_eq!(reply["ok"], false, "{op} should have been refused: {reply}");
    reply
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_are_read_by_sheet_position_under_the_sort_and_filter() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("rows").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": TABLE_SQL })).await;
    let (sheet, t) = placed(&mut ws).await;
    assert_eq!((t["column_start"].as_u64(), t["view_rev"].as_u64()), (Some(0), Some(0)));
    assert_eq!((t["row_count"].as_i64(), t["total_rows"].as_i64()), (Some(ROWS), Some(ROWS)));
    assert_eq!(t["column_order"], json!(["n", "k", "grp"]));
    assert_eq!(t["source"]["read_only"], false);

    let set = sort_and_filter(&mut ws, 0).await;
    assert_eq!(set["view_rev"], 1);
    let want = expected();
    let (_, t) = placed(&mut ws).await;
    assert_eq!((t["row_count"].as_u64(), t["total_rows"].as_i64()), (Some(want.len() as u64), Some(ROWS)));

    // Row 5,000 as people count is row 4,999 here, and holds record 4,998: the header is row 0.
    let at = |row: u64, count: u64| json!({ "sheet": sheet, "row_start": row, "row_count": count });
    let block = ws.ok("sheet_table_fetch", at(4_999, 1)).await[0].clone();
    assert_eq!(block["records"]["rows"], json!([want[4_998]]));
    assert_eq!((block["row_start"].as_u64(), block["view_rev"].as_u64()), (Some(4_999), Some(1)));
    assert!(block.get("header").is_none(), "{block}");

    // From the top: the header, then the first records.
    let top = ws.ok("sheet_table_fetch", at(0, 4)).await[0].clone();
    assert_eq!(top["header"], json!(["n", "k", "grp"]));
    assert_eq!(top["records"]["rows"], json!([want[0], want[1], want[2]]));
    assert_eq!(top["row_start"], 1);

    // Two of the columns; and nothing past the last match or beside the table.
    let part = ws.ok("sheet_table_fetch", json!({ "sheet": sheet, "row_start": 1, "row_count": 1, "column_start": 1, "column_count": 9 })).await[0].clone();
    assert_eq!((part["column_start"].as_u64(), &part["records"]["rows"]), (Some(1), &json!([[want[0][1], 1]])));
    let past = ws.ok("sheet_table_fetch", at(want.len() as u64 + 1, 10)).await[0].clone();
    assert_eq!(past["records"]["rows"], json!([]));
    let beside = ws.ok("sheet_table_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": 5, "column_start": 3 })).await;
    assert_eq!(beside, json!([]));

    // A tab opened the old way keeps its own view, and the shared one has the same rows by id.
    let own = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await;
    assert_eq!(own["row_count"].as_i64(), Some(ROWS));
    let shared = ws.ok("fetch", json!({ "view_id": t["view_id"], "row_start": 4_998, "row_count": 1 })).await;
    assert_eq!(shared["ids"], block["records"]["ids"]);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_view_change_reaches_everyone_and_a_stale_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("shared").await;
    let mut a = server.ws(&wb).await;
    a.ok("create_table_from_query", json!({ "name": "t", "sql": TABLE_SQL })).await;
    let mut b = server.ws(&wb).await;
    let (sheet, seen) = placed(&mut b).await;
    let view = seen["view_id"].clone();

    let set = sort_and_filter(&mut a, 0).await;
    let ev = b.event("table_view_changed").await.expect("the other client is told");
    assert_eq!((&ev["table"], ev["view_rev"].as_u64(), ev["origin"].as_u64()), (&json!("t"), Some(1), Some(a.session)));
    assert_eq!(ev["view"], set["view"]);
    let cells = b.event("sheet_changed").await.expect("cells that read addresses in the table may differ");
    assert_eq!((&cells["sheet"], &cells["revision"]), (&Value::Null, &ev["revision"]));
    let block = b.ok("sheet_table_fetch", json!({ "sheet": sheet, "row_start": 1, "row_count": 1 })).await;
    assert_eq!(block[0]["records"]["rows"], json!([expected()[0]]), "both see the same record in the same row");

    // B's change was based on the view A replaced.
    let clear = |base: u64| json!({ "table": "t", "sort": [], "filters": [], "base_view_rev": base });
    let r = refused(&mut b, "table_view_set", clear(0)).await;
    assert_eq!(r["code"], "conflict", "{r}");
    assert_eq!(placed(&mut b).await.1["view_rev"], 1);
    // Nor may B delete by positions read under it, or without saying which view they are from.
    let r = refused(&mut b, "delete_rows", json!({ "view_id": view, "start": 0, "count": 1, "view_rev": 0 })).await;
    assert_eq!((&r["code"], &r["moved"]), (&json!("conflict"), &json!(true)), "{r}");
    refused(&mut b, "delete_rows", json!({ "view_id": view, "start": 0, "count": 1 })).await;
    // Positions of a sorted view may name others later, whatever the view; records do not.
    let r = refused(&mut b, "delete_rows", json!({ "view_id": view, "start": 0, "count": 1, "view_rev": 1 })).await;
    assert_eq!((&r["code"], &r["moved"]), (&json!("conflict"), &json!(true)), "{r}");
    let first = b.ok("view_records", json!({ "view_id": view, "start": 0, "count": 1 })).await;
    assert_eq!((&first["ids"], &first["view_rev"]), (&block[0]["records"]["ids"], &json!(1)));
    b.ok("delete_rows", json!({ "view_id": view, "start": 0, "count": 1, "records": first["ids"] })).await;
    let block = a.ok("sheet_table_fetch", json!({ "sheet": sheet, "row_start": 1, "row_count": 1 })).await;
    assert_eq!(block[0]["records"]["rows"], json!([expected()[1]]));

    // One client can neither re-point nor close the view everyone uses.
    refused(&mut b, "update_view", json!({ "view_id": view, "spec": { "table": "t" } })).await;
    b.ok("close_view", json!({ "view_id": view })).await;
    placed(&mut a).await;
    a.ok("view_info", json!({ "view_id": view })).await;

    b.ok("table_view_set", clear(1)).await;
    assert_eq!(a.event("table_view_changed").await.unwrap()["view_rev"], 1);
    assert_eq!(a.event("table_view_changed").await.unwrap()["view_rev"], 2);
    // The same view again changes nothing, and nobody is told to fetch.
    b.ok("table_view_set", clear(2)).await;
    assert_eq!(placed(&mut b).await.1["view_rev"], 2);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_people_with_access_see_or_change_the_view() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let space = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Team" }))).await["id"].as_str().unwrap().to_string();
    let wb = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "w", "space": space }))).await["id"].as_str().unwrap().to_string();
    let code = admin.invite(&org, "viewer@example.com", Some(&space), Some("viewer")).await;
    let viewer = server.accept(&code, "viewer", PASSWORD).await;
    let code = admin.invite(&org, "outsider@example.com", None, None).await;
    let outsider = server.accept(&code, "outsider", PASSWORD).await;
    let mut a = admin.ws(&wb).await.unwrap();
    a.ok("create_table_from_query", json!({ "name": "t", "sql": TABLE_SQL })).await;

    // The workbook does not exist for someone outside its space.
    assert_eq!(outsider.ws(&wb).await.err().unwrap(), "HTTP 404");

    // A viewer reads the shared view but does not change it for the others.
    let mut v = viewer.ws(&wb).await.unwrap();
    let view = json!({ "table": "t", "sort": [], "filters": [], "base_view_rev": 0 });
    assert_eq!(v.code("table_view_set", view).await.as_deref(), Some("forbidden"));
    // Its id works only once this connection was told it.
    let (sheet, t) = placed(&mut a).await;
    let e = v.call("fetch", json!({ "view_id": t["view_id"], "row_start": 0, "row_count": 1 })).await.unwrap_err();
    assert!(e.contains("unknown view"), "{e}");
    let block = v.ok("sheet_table_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": 2 })).await;
    assert_eq!(block[0]["records"]["rows"], json!([[0, 0, 0]]));
    v.ok("fetch", json!({ "view_id": t["view_id"], "row_start": 0, "row_count": 1 })).await;

    // A table that is not there is not found.
    let missing = json!({ "table": "nope", "sort": [], "filters": [], "base_view_rev": 0 });
    assert_eq!(a.code("table_view_set", missing).await.as_deref(), Some("not_found"));
    server.stop().await;
}

/// A summary is written whole or not at all, and one undo takes all of it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_summary_is_placed_in_one_step() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("summary").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": TABLE_SQL })).await;
    let (sheet, _) = placed(&mut ws).await;
    let summary = |target: Value, formula: &str| {
        let mut p = json!({
            "row": 0, "column": 10, "widths": [140, 0], "total": true,
            "cells": [[{ "value": "t by grp" }], [{ "value": "grp" }, { "value": "Rows" }], [{ "value": "1" }, { "value": "6667" }], [{ "value": "Total" }, { "value": "" }]],
            "formulas": [{ "row": 3, "column": 11, "value": formula }],
        });
        p.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
        p
    };
    // The rows only: an undo gives the sheet a new layout number.
    let texts = |v: &Value| v["rows"].to_string();
    let sheets = ws.ok("sheets", json!({})).await;

    // A formula the engine refuses: no cells, and no new sheet either.
    refused(&mut ws, "sheet_place_summary", summary(json!({ "sheet": sheet }), "=SUM(t[nope])")).await;
    refused(&mut ws, "sheet_place_summary", summary(json!({ "new_sheet": "Summary" }), "=SUM(t[nope])")).await;
    refused(&mut ws, "sheet_place_summary", summary(json!({}), "=1")).await;
    assert_eq!(ws.ok("sheets", json!({})).await, sheets);
    let mut outside = summary(json!({ "sheet": sheet }), "=1");
    outside["formulas"][0]["column"] = json!(30);
    refused(&mut ws, "sheet_place_summary", outside).await;
    let mut over = summary(json!({ "sheet": sheet }), "=1");
    over["column"] = json!(0);
    over["formulas"][0]["column"] = json!(1);
    refused(&mut ws, "sheet_place_summary", over).await;

    let cells = json!({ "sheet": sheet, "row_start": 0, "row_count": 5, "column_count": 14 });
    let before = texts(&ws.ok("sheet_fetch", cells.clone()).await);
    let done = ws.ok("sheet_place_summary", summary(json!({ "sheet": sheet }), "=SUM(L3:L3)")).await;
    assert_eq!(done["area"], json!({ "row": 0, "column": 10, "rows": 4, "columns": 2 }));
    let after = texts(&ws.ok("sheet_fetch", cells.clone()).await);
    assert!(after.contains("t by grp") && after.matches("6667").count() >= 2, "{after}");
    ws.ok("step_undo", json!({})).await;
    assert_eq!(texts(&ws.ok("sheet_fetch", cells).await), before);

    let made = ws.ok("sheet_place_summary", summary(json!({ "new_sheet": "Summary" }), "=SUM(L3:L3)")).await;
    assert_eq!(made["sheet"]["name"], "Summary");
    ws.ok("step_undo", json!({})).await;
    assert_eq!(ws.ok("sheets", json!({})).await.as_array().unwrap().len(), sheets.as_array().unwrap().len(), "the sheet goes with it");
}

/// A workbook that 0.6.0 saved with a filter on `4/1/27`, which it read as a day in the year 4.
#[tokio::test(flavor = "multi_thread")]
async fn results_that_an_older_version_saved_are_renewed_for_someone_who_only_looks() {
    use std::hash::{Hash, Hasher};
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("older").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT * FROM (VALUES (DATE '2027-04-01', 'b', 200), (DATE '0004-01-27', 'c', 300)) v(day, who, n)" })).await;
    let (sheet, _) = placed(&mut ws).await;
    ws.ok("sheet_slicer_add", json!({ "sheet": sheet, "table": "t", "column": "day", "place": { "row": 0, "column": 12, "width": 200, "height": 200 } })).await;
    let filter = |day: &str| json!([{ "column": "day", "op": "eq", "value": day }]);
    ws.ok("table_view_set", json!({ "table": "t", "sort": [], "filters": filter("0004-01-27"), "base_view_rev": 0 })).await;
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 6, "value": "=SUM(C2:C9)" }] })).await;
    let spec = json!({ "source": { "from": "table", "table": "t" }, "rows": [{ "column": "who" }], "columns": [], "values": [{ "aggregate": "sum", "column": "n" }], "slicers": true });
    ws.ok("pivot_create", json!({ "sheet": sheet, "row": 20, "column": 6, "spec": spec })).await;
    let cell = |row: u64, column: u64| json!({ "sheet": sheet, "row_start": row, "row_count": 1, "column_start": column, "column_count": 1 });
    assert_eq!(ws.ok("sheet_fetch", cell(0, 6)).await["rows"][0][0][0], "300");
    ws.close().await;
    server.stop().await;

    // As 0.6.0 leaves it.
    let file = files_under(dir.path()).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(&wb)).unwrap();
    let old = duckdb::Connection::open(&file).unwrap();
    let mark = |day: &str| {
        let filters: Vec<alephgrid_core::Filter> = serde_json::from_value(filter(day)).unwrap();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        serde_json::to_string(&(filters, vec![None::<String>])).unwrap().hash(&mut h);
        format!("#{:x}", h.finish())
    };
    assert_eq!(old.execute("UPDATE _rf_meta SET value = replace(value, ?, ?) WHERE key = 'pivot_written' AND contains(value, ?)", [mark("0004-01-27"), mark("4/1/27"), mark("0004-01-27")]).unwrap(), 1);
    assert_eq!(old.execute("UPDATE _rf_sheet_tables SET view = replace(view, '0004-01-27', '4/1/27')", []).unwrap(), 1);
    drop(old);

    let server = TestServer::start(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let pivot = ws.ok("sheet_pivots", json!({ "sheet": sheet })).await[0].clone();
        let last = pivot["area"]["row"].as_u64().unwrap() + pivot["area"]["rows"].as_u64().unwrap() - 1;
        let sum = ws.ok("sheet_fetch", cell(0, 6)).await;
        let total = ws.ok("sheet_fetch", cell(last, 7)).await["rows"][0][0][0].clone();
        if sum["rows"][0][0][0] == "200" && total == "200" && pivot["stale"] == false && sum["stale"].is_null() {
            break;
        }
        assert!(std::time::Instant::now() < limit, "still old: {sum} {total} {pivot}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // A download of a view that this server would not open anew is not refused.
    let own = json!({ "table": "t", "sort": [], "filters": [{ "column": "day", "op": "neq", "value": "13/1/27" }], "hidden": [] });
    assert!(ws.call("open_view", json!({ "spec": own })).await.unwrap_err().contains("is not a date"));
    let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export?spec={}&format=csv", urlencode(&own.to_string()))).await;
    assert_eq!((status, parse_csv(&String::from_utf8(bytes).unwrap()).len()), (200, 3));
    server.stop().await;
}

/// The totals of issue #290, wrong in the file: Calculate now works them out from the rows, and
/// they are right after a restart too.
#[tokio::test(flavor = "multi_thread")]
async fn issue_290_calculate_works_wrong_totals_in_the_file_out_from_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("totals").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT * FROM (VALUES ('open', 1000.5::DOUBLE), ('open', 200.06), ('lost', 34.0), ('open', 50.44)) v(status, amount)" })).await;
    let (sheet, _) = placed(&mut ws).await;
    let formulas = ["=SUM(t[amount])", "=SUMIFS(t[amount],t[status],\"open\")", "=SUM(B2:B3000)"];
    let inputs: Vec<Value> = formulas.iter().enumerate().map(|(row, f)| json!({ "row": row, "column": 6, "value": f })).collect();
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": inputs })).await;
    let cells = json!({ "sheet": sheet, "row_start": 0, "row_count": 3, "column_start": 6, "column_count": 1 });
    let shown = |block: &Value| -> Vec<String> { (0..3).map(|r| block["rows"][r][0][0].as_str().unwrap_or_default().to_string()).collect() };
    assert_eq!(shown(&ws.ok("sheet_fetch", cells.clone()).await), ["1285", "1251", "1285"]);
    ws.close().await;
    server.stop().await;

    // The last amount is 50, and the totals in the file do not know: 1285 for 1284.56.
    let file = files_under(dir.path()).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(&wb)).unwrap();
    let rows = duckdb::Connection::open(&file).unwrap();
    assert_eq!(rows.execute("UPDATE main.t SET amount = 50 WHERE amount = 50.44", []).unwrap(), 1);
    drop(rows);

    let right = ["1284.56", "1250.56", "1284.56"];
    let server = TestServer::start(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    let block = ws.ok("sheet_fetch", cells.clone()).await;
    assert_eq!((shown(&block), block["stale"].is_null()), (["1285", "1251", "1285"].map(String::from).to_vec(), true), "opening does not repair them");
    ws.ok("calculate", json!({})).await;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        // A result may come a little later, but then the cell says that it waits.
        let block = ws.ok("sheet_fetch", cells.clone()).await;
        if block["stale"].is_null() {
            assert_eq!(shown(&block), right, "after calculate, and no cell waits");
            break;
        }
        assert!(std::time::Instant::now() < limit, "still waiting: {block}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    ws.close().await;
    server.stop().await;

    let server = TestServer::start(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    let block = ws.ok("sheet_fetch", cells).await;
    assert_eq!((shown(&block), block["stale"].is_null()), (right.map(String::from).to_vec(), true), "after a restart");
    ws.close().await;
    server.stop().await;
}

/// The command again and again, with every result put off as for a large Table: each time it is
/// taken, and the total arrives.
#[tokio::test(flavor = "multi_thread")]
async fn issue_290_the_calculate_command_can_be_used_again_and_again() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("again").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(amount)" })).await;
    let (sheet, _) = placed(&mut ws).await;
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 6, "value": "=SUM(t[amount])" }] })).await;
    server.state.controller.handle(&wb).unwrap().with_engine(|wb| { wb.put_off_results(Some(0)); Ok(()) }).unwrap();
    let cell = json!({ "sheet": sheet, "row_start": 0, "row_count": 1, "column_start": 6, "column_count": 1 });
    for time in 1..=4 {
        if let Err(e) = ws.call("calculate", json!({})).await {
            panic!("calculate number {time} was refused: {e}");
        }
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let block = ws.ok("sheet_fetch", cell.clone()).await;
            if block["stale"].is_null() {
                assert_eq!(block["rows"][0][0][0], "3", "time {time}");
                break;
            }
            assert!(std::time::Instant::now() < limit, "still waiting: {block}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    ws.close().await;
    server.stop().await;
}

/// Calculate now, then an ordinary edit, then Undo: the edit is taken back.
#[tokio::test(flavor = "multi_thread")]
async fn issue_290_an_edit_right_after_the_calculate_command_can_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("undo").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("sheet_create", json!({ "name": "Plain" })).await;
    let set = |value: &str| json!({ "sheet": 0, "inputs": [{ "row": 0, "column": 0, "value": value }] });
    ws.ok("sheet_set", set("1")).await;
    ws.ok("calculate", json!({})).await;
    ws.ok("sheet_set", set("2")).await;
    if let Err(e) = ws.call("step_undo", json!({})).await {
        panic!("the edit after calculate cannot be undone: {e}");
    }
    let block = ws.ok("sheet_fetch", json!({ "sheet": 0, "row_start": 0, "row_count": 1, "column_count": 1 })).await;
    assert_eq!(block["rows"][0][0][0], "1");
    ws.close().await;
    server.stop().await;
}

/// Calculate now is one revision, with a line in the history that a person can read, and other
/// open sessions hear of it.
#[tokio::test(flavor = "multi_thread")]
async fn issue_290_the_calculate_command_is_one_line_of_history() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("history").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("sheet_create", json!({ "name": "Plain" })).await;
    let before = ws.ok("history", json!({ "after": 0 })).await.as_array().unwrap().last().unwrap()["revision"].as_u64().unwrap();
    let mut other = server.ws(&wb).await;
    ws.ok("calculate", json!({})).await;
    let lines = ws.ok("history", json!({ "after": before })).await;
    assert_eq!(lines.as_array().unwrap().len(), 1, "{lines}");
    let line = &lines[0];
    assert_eq!((&line["op"], &line["summary"], &line["step"]["label"]), (&json!("calculate"), &json!("Calculated the sheets"), &json!("calculation")), "{line}");
    assert_eq!(line["revision"], before + 1);
    assert_eq!(other.event("sheet_changed").await.unwrap()["revision"], before + 1);
    other.close().await;
    ws.close().await;
    server.stop().await;
}

/// A grid is fetched at the moment a store has changed which cells wait and has not committed. It
/// gets the earlier values with their marks, or it waits and gets the new ones. Without this, the
/// test of #290 below failed about once in a hundred runs.
#[tokio::test(flavor = "multi_thread")]
async fn issue_309_a_fetch_while_results_are_stored_has_marks_or_the_new_values() {
    use alephgrid_server::sched::{Class, Lane};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("fetched while stored").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(amount)" })).await;
    let (sheet, table) = placed(&mut ws).await;
    let view = table["view_id"].as_u64().unwrap();
    // The largest is read from the rows after an edit; a sum would move with it at once.
    let inputs: Vec<Value> = ["=MAX(t[amount])", "=G1*2", "=G2+1"].iter().enumerate().map(|(row, f)| json!({ "row": row, "column": 6, "value": f })).collect();
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": inputs })).await;
    let near = json!({ "sheet": sheet, "row_start": 0, "row_count": 3, "column_start": 6, "column_count": 1 });
    let h = server.state.controller.handle(&wb).unwrap();
    for (manual, amount, new) in [(false, "12", ["12", "24", "25"]), (true, "22", ["22", "44", "45"])] {
        ws.ok("set_calculation", json!({ "options": { "manual": manual } })).await;
        // The server's own task cannot store while this holds the write slot; the test does it.
        let mut slot = h.sched.submit((u64::MAX, 1), Lane::Write, Class::Interactive).unwrap();
        slot.granted().await;
        h.with_engine(|wb| {
            wb.put_off_results(Some(0));
            wb.edit(view, &[alephgrid_core::CellEdit { row: 1, column: "amount".into(), value: Some(amount.into()), record: None, base: None }])?;
            if manual {
                wb.calculate(None)?;
            }
            Ok(())
        }).unwrap();
        let (there, came) = tokio::sync::oneshot::channel();
        let (go_on, may) = std::sync::mpsc::channel::<()>();
        let own = h.clone();
        let store = tokio::task::spawn_blocking(move || {
            let results = own.read_blocking(alephgrid_server::state::ReadFor::server(), |r| r.waiting_results()).unwrap().expect("the largest waits");
            own.with_engine(move |wb| {
                alephgrid_core::faults::run_at("set_waiting", move || {
                    there.send(()).unwrap();
                    let _ = may.recv_timeout(Duration::from_secs(20));
                });
                wb.store_results(results)
            }).unwrap();
        });
        came.await.expect("the store changes which cells wait");
        let fetch = ws.ok("sheet_fetch", near.clone());
        tokio::pin!(fetch);
        let block = match tokio::time::timeout(Duration::from_secs(1), &mut fetch).await {
            Ok(early) => early,
            Err(_) => {
                go_on.send(()).unwrap();
                fetch.await
            }
        };
        drop(go_on);
        store.await.unwrap();
        drop(slot);
        let shown: Vec<&str> = block["rows"].as_array().unwrap().iter().map(|r| r[0][0].as_str().unwrap_or_default()).collect();
        let marked = block["stale"].as_array().map_or(0, Vec::len);
        assert!(marked == 3 || (marked == 0 && shown == new), "by hand: {manual}, {marked} marks: {shown:?}, and the new values are {new:?}");
    }
    ws.close().await;
    server.stop().await;
}

/// With calculation by hand and results put off, one `calculate` is enough: once no cell waits,
/// what reads the total is right on both sheets, and nothing is left to calculate.
#[tokio::test(flavor = "multi_thread")]
async fn issue_290_by_hand_one_calculate_command_finishes_what_reads_a_total() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("by hand").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT * FROM (VALUES (1.0::DOUBLE), (2.0)) v(amount)" })).await;
    let (sheet, _) = placed(&mut ws).await;
    let inputs: Vec<Value> = ["=SUM(t[amount])", "=G1*2", "=G2+1"].iter().enumerate().map(|(row, f)| json!({ "row": row, "column": 6, "value": f })).collect();
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": inputs })).await;
    let far = ws.ok("sheet_create", json!({ "name": "Far" })).await["index"].as_u64().unwrap();
    let home = ws.ok("sheets", json!({})).await.as_array().unwrap().iter().find(|s| s["index"] == sheet).unwrap()["name"].as_str().unwrap().to_string();
    let inputs = json!([{ "row": 0, "column": 0, "value": format!("='{home}'!G1+1") }, { "row": 1, "column": 0, "value": "=A1*10" }]);
    ws.ok("sheet_set", json!({ "sheet": far, "inputs": inputs })).await;
    ws.ok("set_calculation", json!({ "options": { "manual": true } })).await;
    let near = json!({ "sheet": sheet, "row_start": 0, "row_count": 3, "column_start": 6, "column_count": 1 });
    let away = json!({ "sheet": far, "row_start": 0, "row_count": 2, "column_start": 0, "column_count": 1 });
    let shown = |block: &Value| -> Vec<String> { block["rows"].as_array().unwrap().iter().map(|r| r[0][0].as_str().unwrap_or_default().to_string()).collect() };
    assert_eq!((shown(&ws.ok("sheet_fetch", near.clone()).await), shown(&ws.ok("sheet_fetch", away.clone()).await)), (vec!["3".into(), "6".into(), "7".into()], vec!["4".into(), "40".into()]));
    ws.close().await;
    server.stop().await;

    let file = files_under(dir.path()).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(&wb)).unwrap();
    let rows = duckdb::Connection::open(&file).unwrap();
    assert_eq!(rows.execute("UPDATE main.t SET amount = 12 WHERE amount = 2", []).unwrap(), 1);
    drop(rows);

    let server = TestServer::start(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    server.state.controller.handle(&wb).unwrap().with_engine(|wb| { wb.put_off_results(Some(0)); Ok(()) }).unwrap();
    ws.ok("calculate", json!({})).await;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let (near, away) = loop {
        let blocks = (ws.ok("sheet_fetch", near.clone()).await, ws.ok("sheet_fetch", away.clone()).await);
        // Both without a mark: the one total is there, and nothing is to follow.
        if blocks.0["stale"].is_null() && blocks.1["stale"].is_null() {
            break blocks;
        }
        assert!(std::time::Instant::now() < limit, "still waiting: {blocks:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let pending = ws.ok("calculation", json!({})).await["pending"].clone();
    assert_eq!(
        (shown(&near), shown(&away), pending),
        (vec!["13".into(), "26".into(), "27".into()], vec!["14".into(), "140".into()], json!(false)),
        "beside the Table, on the other sheet, and whether something is to be calculated"
    );
    ws.close().await;
    server.stop().await;
}

/// Wait until no cell of `Report` waits; what its first two columns show then.
async fn settled(ws: &mut Ws, sheet: u32) -> Value {
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let block = ws.ok("sheet_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": 2, "column_start": 0, "column_count": 2 })).await;
        if block["stale"].is_null() {
            return block["rows"].clone();
        }
        assert!(std::time::Instant::now() < limit, "still waiting: {block}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A person can hide a sheet with a total of a Table (#393). What reads the total goes on following.
#[tokio::test(flavor = "multi_thread")]
async fn hiding_a_sheet_with_a_total_of_a_table_is_allowed_and_the_total_follows() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Hide").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "sales", "sql": "SELECT i AS amount FROM range(1, 11) t(i)" })).await;
    for name in ["Report", "Calc"] {
        ws.ok("sheet_create", json!({ "name": name })).await;
    }
    ws.ok("sheet_set", json!({ "sheet": 2, "inputs": [{ "row": 0, "column": 0, "value": "=SUM(sales[amount])" }] })).await;
    ws.ok("sheet_set", json!({ "sheet": 1, "inputs": [{ "row": 0, "column": 0, "value": "=Calc!A1" }] })).await;
    ws.ok("sheet_hide", json!({ "sheet": 2 })).await;
    assert_eq!(settled(&mut ws, 1).await[0][0][0], "55");
    let view = ws.ok("open_view", json!({ "spec": { "table": "sales" } })).await["view_id"].clone();
    ws.ok("edit", json!({ "view_id": view, "view_rev": 0, "edits": [{ "row": 0, "column": "amount", "value": "7" }] })).await;
    assert_eq!(settled(&mut ws, 1).await[0][0][0], "61", "after a change of the Table");
    ws.ok("sheet_unhide", json!({ "name": "Calc" })).await;
    ws.ok("sheet_hide", json!({ "sheet": 1 })).await;
}

/// A sheet 0.6.0 damaged when it was hidden is shown, and the number that needed the lost cell is right.
#[tokio::test(flavor = "multi_thread")]
async fn showing_a_sheet_that_was_damaged_is_no_internal_error() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Old").await;
    let mut ws = server.ws(&wb).await;
    let sql = "SELECT i AS id, CASE i%3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE 'east' END AS region, (i*10)::DOUBLE AS amount FROM range(1,51) t(i)";
    ws.ok("create_table_from_query", json!({ "name": "sales", "sql": sql })).await;
    ws.close().await;
    server.stop().await;
    let file = files_under(dir.path()).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(&wb)).unwrap();
    let old = duckdb::Connection::open(&file).unwrap();
    old.execute_batch(include_str!("../../alephgrid-core/tests/fixtures/hidden060/B2.sql")).unwrap();
    drop(old);
    let server = TestServer::start(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    ws.ok("sheet_unhide", json!({ "name": "Calc" })).await;
    assert_eq!(settled(&mut ws, 2).await[1][1][0], "25500");
}
