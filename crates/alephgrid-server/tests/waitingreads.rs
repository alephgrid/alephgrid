//! Reads of sheet cells that wait for a new result (issues #291 and #292). A read gives the new
//! value, or it names the cell as waiting; it never passes the earlier value off as the current
//! one. How the cells are kept waiting, and what counts as naming them, is in
//! `common/waiting.rs`. Expected values are worked out by hand from the data each test creates.

mod common;
#[path = "common/waiting.rs"]
mod waiting;

use std::collections::BTreeSet;
use std::time::Duration;

use alephgrid_server::sched::Ticket;
use common::*;
use serde_json::{json, Value};
use waiting::*;

/// An agent's connection to `/mcp`.
struct Mcp {
    url: String,
    token: String,
    http: reqwest::Client,
    next: u64,
}

impl Mcp {
    /// A tool's whole result, error or not.
    async fn tool_value(&mut self, name: &str, args: Value) -> Value {
        self.next += 1;
        let body = json!({ "jsonrpc": "2.0", "id": self.next, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let r = self.http.post(&self.url).bearer_auth(&self.token).json(&body).send().await.unwrap();
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap();
        assert_eq!(status, 200, "{name}: {v}");
        v["result"].clone()
    }

    /// A tool's structured result; panics on a tool error.
    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let v = self.tool_value(name, args).await;
        assert_eq!(v["isError"], false, "{name}: {v}");
        v["structuredContent"].clone()
    }

    /// A read made while cells wait (see `patient`). A read that became a job is followed to
    /// its end.
    async fn read(&mut self, held: &mut Option<Ticket>, name: &str, args: Value) -> Value {
        let mut v = patient(held, self.tool(name, args)).await;
        for _ in 0..1200 {
            if v["status"] != "running" {
                return v;
            }
            held.take();
            tokio::time::sleep(Duration::from_millis(50)).await;
            v = self.tool("job_status", json!({ "job": v["job"] })).await;
        }
        panic!("the read does not end: {v}");
    }
}

/// A server that shows the proposal tools too.
async fn governed(dir: &std::path::Path) -> TestServer {
    TestServer::start_with(dir, |c| c.features = vec!["governance".into()]).await
}

async fn agent(server: &TestServer, wb: &str) -> Mcp {
    let (status, created) = server.send(reqwest::Method::POST, "/api/agents", Some(json!({ "name": "Test agent", "workbooks": [wb], "days": 7 }))).await;
    assert_eq!(status, 200, "{created}");
    Mcp { url: server.url("/mcp"), token: created["secret"].as_str().unwrap().to_string(), http: server.http.clone(), next: 0 }
}

/// The sheets of a workbook these tests read.
struct Places {
    /// The sheet `Report`: its index.
    report: u64,
    /// The sheet the Table `sales` is on: its index and name.
    sales: u64,
    sales_name: String,
    /// The view of `sales` that everyone shares.
    view: u64,
}

async fn places(ws: &mut Ws) -> Places {
    let sheets = ws.ok("sheets", json!({})).await;
    let sheets = sheets.as_array().unwrap();
    let report = sheets.iter().find(|s| s["name"] == "Report").expect("the sheet Report");
    let (sales, table) = sheets
        .iter()
        .find_map(|s| s["tables"].as_array().into_iter().flatten().find(|t| t["name"] == "sales").map(|t| (s, t)))
        .expect("the Table sales is on a sheet");
    Places { report: report["index"].as_u64().unwrap(), sales: sales["index"].as_u64().unwrap(), sales_name: sales["name"].as_str().unwrap().to_string(), view: table["view_id"].as_u64().unwrap() }
}

/// `sales` has 1,000 records: `id` from 0, and `amount`, whose largest value is 96. Beside it, in
/// D2, is its largest amount. `Report` holds:
///
/// ```text
///       A         B                          C    D
///   1   Largest   =MAX(sales[amount])  96         9
///   2   Plain     7                               =D1+1  10
///   3             =B1*2               192
///   4             =B2*3                21
/// ```
///
/// B1, B3 and D2 beside the Table wait after a change of an amount. Nothing else does.
async fn fill(ws: &mut Ws) -> Places {
    ws.ok("create_table_from_query", json!({ "name": "sales", "sql": "SELECT i AS id, (i % 97)::DOUBLE AS amount FROM range(1000) r(i)" })).await;
    ws.ok("sheet_create", json!({ "name": "Report" })).await;
    let p = places(ws).await;
    let cell = |row: u32, column: u32, value: &str| json!({ "row": row, "column": column, "value": value });
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [
        cell(0, 0, "Largest"), cell(0, 1, "=MAX(sales[amount])"), cell(1, 0, "Plain"), cell(1, 1, "7"),
        cell(2, 1, "=B1*2"), cell(3, 1, "=B2*3"), cell(0, 3, "9"), cell(1, 3, "=D1+1")] })).await;
    ws.ok("sheet_set", json!({ "sheet": p.sales, "inputs": [cell(1, 3, "=MAX(sales[amount])")] })).await;
    settled(ws, p.report).await;
    settled(ws, p.sales).await;
    p
}

/// A workbook as `fill` makes it, a person's connection to it and an agent's.
async fn start(server: &TestServer) -> (String, Ws, Places, Mcp) {
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let mcp = agent(server, &wb).await;
    (wb, ws, p, mcp)
}

/// The largest amount becomes 500, and the results that follow from it are held back.
async fn largest_becomes_500(server: &TestServer, wb: &str, ws: &mut Ws, p: &Places) -> Option<Ticket> {
    let ticket = change_and_hold(server, wb, p.view, "amount", "500", true).await;
    assert_eq!(stale(ws, p.report, 10, 10).await, BTreeSet::from([(0, 1), (2, 1)]), "B1 and B3 of Report wait");
    assert_eq!(stale(ws, p.sales, 10, 10).await, BTreeSet::from([(1, 3)]), "D2 beside the Table waits");
    Some(ticket)
}

/// The cells of `Report` that change with the largest amount, once it is 500.
const NEW: [((u32, u32), &str); 4] = [((0, 1), "500"), ((1, 1), "7"), ((2, 1), "1000"), ((3, 1), "21")];

/// The receipts of agent reads in this workbook, oldest first.
fn read_receipts(server: &TestServer, wb: &str) -> Vec<Value> {
    alephgrid_server::governance::ledger::entries(&server.state.auth.store, 0, 10_000)
        .unwrap()
        .iter()
        .filter(|r| r.kind == "read" && r.workbook.as_deref() == Some(wb))
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect()
}

/// An answer without what differs between two reads of the same cells.
fn lasting(answer: &Value) -> Value {
    let mut v = answer.clone();
    let o = v.as_object_mut().unwrap();
    o.remove("handle");
    o.remove("premise");
    if let Some(r) = o.get_mut("receipt").and_then(Value::as_object_mut) {
        for k in ["handle", "premise", "revision", "created_ms", "expires_ms"] {
            assert!(r.remove(k).is_some(), "a receipt has {k}");
        }
    }
    v
}

fn keys(v: &Value) -> Vec<&str> {
    let mut k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    k.sort_unstable();
    k
}

// ------------------------------------------------------------------ #292: what an agent reads

/// The case of the issue, with the server's own limits: one record of a large Table changes, and
/// many formulas ask for a largest value in it. An edit does not adjust those as it adjusts sums, so
/// they keep their earlier value for a while. How many of them wait is not fixed, so every cell is
/// checked.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_reads_no_earlier_value_as_exact_beside_many_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let wb = server.create_workbook("Many").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "sales", "sql": "SELECT i AS n, 1 AS amount FROM range(40000) r(i)" })).await;
    ws.ok("sheet_create", json!({ "name": "Report" })).await;
    let p = places(&mut ws).await;
    // 200 formulas in A1:D50. The one with limit K adds K to the largest amount of n = 0 to K: K + 1.
    let limit = |row: u32, column: u32| 1000 + row * 4 + column;
    let places: Vec<(u32, u32)> = (0..50).flat_map(|r| (0..4).map(move |c| (r, c))).collect();
    let inputs: Vec<Value> = places.iter().map(|(r, c)| json!({ "row": r, "column": c, "value": format!("={0}+MAXIFS(sales[amount],sales[n],\"<={0}\")", limit(*r, *c)) })).collect();
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": inputs })).await;
    settled(&mut ws, p.report).await;
    let mut mcp = agent(&server, &wb).await;
    let args = json!({ "workbook": wb, "sheet": "Report", "range": "A1:D50" });
    let before = mcp.tool("read_sheet", args.clone()).await;
    assert_eq!((&before["rows"][0][0], &before["rows"][49][3], &before["exact"]), (&json!("1001"), &json!("1200"), &json!(true)), "{before}");

    // The amount of n = 0 goes from 1 to 1001: every result grows by 1000.
    let mut held = Some(change_and_hold(&server, &wb, p.view, "amount", "1001", false).await);
    assert!(!stale(&mut ws, p.report, 50, 4).await.is_empty(), "some of the 200 formulas wait");
    let answer = mcp.read(&mut held, "read_sheet", args).await;
    let new: Vec<((u32, u32), String)> = places.iter().map(|(r, c)| ((*r, *c), (limit(*r, *c) + 1001).to_string())).collect();
    let right: Vec<((u32, u32), &str)> = new.iter().map(|(at, v)| (*at, v.as_str())).collect();
    agent_was_told("read_sheet", &answer, (0, 0), &right);
    drop(held);
    server.stop().await;
}

/// B3 reads no Table. It is worked out from B1, so it waits with it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_is_told_which_cells_wait_and_which_follow_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    agent_was_told("read_sheet", &answer, (0, 0), &NEW);
    // B2 and B4 do not depend on the Table: to call them waiting would be wrong as well.
    let waiting = named(&answer);
    assert!(!waiting.contains(&(1, 1)) && !waiting.contains(&(3, 1)), "only cells that wait are named: {answer}");

    // Once the results are there the same read is exact again.
    drop(held.take());
    settled(&mut ws, p.report).await;
    let after = mcp.tool("read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    assert_eq!(after["rows"], json!([["Largest", "500"], ["Plain", "7"], [null, "1000"], [null, "21"]]));
    assert_eq!((&after["exact"], named(&after).len()), (&json!(true), 0), "{after}");
    server.stop().await;
}

/// A range that does not start at A1: the cells are named by their place in the sheet.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_asks_for_one_waiting_cell_is_told_about_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "B3:B3" })).await;
    agent_was_told("read_sheet", &answer, (2, 1), &[((2, 1), "1000")]);
    drop(held);
    server.stop().await;
}

/// A formula entered now has no earlier value: its cell reads as empty while it waits. An agent
/// must not take it for an empty cell.
#[tokio::test(flavor = "multi_thread")]
async fn a_formula_without_a_first_result_is_not_read_as_an_empty_cell() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let h = server.state.controller.handle(&wb).unwrap();
    let report = p.report as u32;
    h.with_engine(move |wb| wb.set_sheet_cells(report, &[alephgrid_core::SheetInput { row: 5, column: 1, value: "=MAX(sales[id])".into(), base: None }])).unwrap();
    drop(h);
    assert!(stale(&mut ws, p.report, 10, 10).await.contains(&(5, 1)), "B6 waits for its first result");
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "A6:B6" })).await;
    agent_was_told("read_sheet", &answer, (5, 0), &[((5, 1), "999")]);
    drop(held);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn read_range_names_waiting_cells_or_gives_their_new_values() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_range", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    agent_was_told("read_range", &answer, (0, 0), &NEW);
    drop(held);
    server.stop().await;
}

/// One answer with a record's new amount and, two columns on, the earlier largest amount would
/// contradict itself.
#[tokio::test(flavor = "multi_thread")]
async fn read_range_across_a_tables_edge_names_the_waiting_cell_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_range", json!({ "workbook": wb, "sheet": p.sales_name, "range": "A1:D3" })).await;
    assert_eq!(answer["rows"][1][1].as_f64(), Some(500.0), "the record itself is current: {answer}");
    agent_was_told("read_range", &answer, (0, 0), &[((1, 3), "500")]);
    drop(held);
    server.stop().await;
}

// ------------------------------------------------------------------ #292: receipts and evidence

/// Whether a record says in any way that what was read was not final: it names a cell as
/// waiting, or it says `"exact": false`. The spelling is a choice of these tests.
fn owns_up(record: &Value) -> bool {
    fn inexact(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.get("exact") == Some(&json!(false)) || o.values().any(inexact),
            Value::Array(a) => a.iter().any(inexact),
            _ => false,
        }
    }
    !named(record).is_empty() || inexact(record)
}

/// The pages of a pinned read come later, without the first answer beside them. They must carry
/// the mark themselves.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_a_read_that_met_waiting_cells_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    let page = mcp.read(&mut held, "fetch_result", json!({ "handle": answer["handle"] })).await;
    let right = page["rows"][0][1] == "500" && page["rows"][2][1] == "1000";
    assert!(right || owns_up(&page) || owns_up(&page["receipt"]), "the page holds earlier values and says nothing: {page}");
    drop(held);
    server.stop().await;
}

/// The receipt in the ledger is what is left of a read for good. It must not stand for a value
/// that was not final as if it was.
#[tokio::test(flavor = "multi_thread")]
async fn the_receipt_of_a_read_that_met_waiting_cells_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    let receipt = read_receipts(&server, &wb).pop().expect("a read writes a receipt");
    assert_eq!(receipt["handle"], answer["handle"], "the receipt of this read: {receipt}");
    let right = answer["rows"][0][1] == "500" && answer["rows"][2][1] == "1000";
    assert!(right || owns_up(&receipt), "the read gave earlier values and its receipt says nothing: {receipt}");
    drop(held);
    server.stop().await;
}

/// What an agent read is the evidence of what it proposes. An earlier value is no evidence that
/// holds: once the new one is there, the proposal is refused, or it does not rest on that read.
#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_does_not_rest_on_an_earlier_value() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "B1:B1", "run": "task-w" })).await;
    let right = answer["rows"][0][0] == "500";
    drop(held.take());
    settled(&mut ws, p.report).await;
    let out = mcp.tool_value("propose_sql_change", json!({ "workbook": wb, "sql": "UPDATE sales SET amount = 1 WHERE id = 5", "title": "Lower one amount", "run": "task-w" })).await;
    let v = &out["structuredContent"];
    if right {
        assert_eq!(out["isError"], false, "the agent read the new value, and nothing changed since: {out}");
    } else if out["isError"] == true {
        assert!(v["error"].as_str().unwrap().contains("evidence"), "{out}");
    } else {
        let holds = v["premises"].as_array().into_iter().flatten().any(|p| p["check"]["status"] == "holds");
        assert!(!holds, "the proposal rests on a value that was not final: {out}");
    }
    server.stop().await;
}

// Open questions about changes that follow such a read. Governance has no rule for them today,
// and the issues give none, so no test decides them.
//
// 1. Does a direct change (`write_cells`) by an agent that has just read a waiting cell apply at
//    once, or does it wait for a person? Today only text that was read makes a change wait
//    (`governance/direct.rs`); the evidence of a run is not looked at.
//
//     let answer = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "B1:B1", "run": "task-d" })).await;
//     drop(held.take());
//     let step = mcp.tool("write_cells", json!({ "workbook": wb, "sheet": "Report", "start": "F1", "values": [[96]], "run": "task-d" })).await;
//     // Applied, applied with a note in the step, or waiting for a person?
//
// 2. What does `verify_result` say about such a read? While the cells wait it computes the same
//    earlier value again and says `"verified": true`. After the results arrived it says
//    "different", at the same revision.
//
//     let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
//     // `verified: true`, or `false` with a reason of its own ("waiting")?
//
// 3. Is a `read_range` of sheet cells evidence that is read again before a change? Today only
//    `read_sheet` is (`governance/premises.rs`), so the test above would fail with `read_range`.

// ------------------------------------------------------------------ what stays as it is

/// With nothing waiting, an answer and its receipts have the fields and values they had before.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_with_nothing_waiting_is_answered_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let shown = ws.ok("sheet_fetch", json!({ "sheet": p.report, "row_start": 0, "row_count": 4, "column_count": 2 })).await;
    let formula = |row: usize| shown["rows"][row][1][2].clone();
    let formulas = json!([{ "cell": "B1", "formula": formula(0) }, { "cell": "B3", "formula": formula(2) }, { "cell": "B4", "formula": formula(3) }]);
    let columns = json!([{ "name": "A", "type": "shown text" }, { "name": "B", "type": "shown text" }]);
    let rows = json!([["Largest", "96"], ["Plain", "7"], [null, "192"], [null, "21"]]);
    for (tool, kind, details) in [("read_sheet", "sheet", json!({ "formulas": formulas })), ("read_range", "range", json!({ "formulas": formulas, "first_row": 1 }))] {
        let answer = mcp.tool(tool, json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
        assert_eq!(keys(&answer), ["columns", "details", "exact", "handle", "premise", "receipt", "rows", "rows_in_result", "rows_shown", "truncated"], "{tool}");
        assert_eq!((&answer["columns"], &answer["rows"], &answer["details"]), (&columns, &rows, &details), "{tool}");
        assert_eq!((&answer["exact"], &answer["truncated"], &answer["rows_shown"], &answer["rows_in_result"]), (&json!(true), &json!(false), &json!(4), &json!(4)), "{tool}");

        let receipt = &answer["receipt"];
        assert_eq!(
            keys(receipt),
            ["created_ms", "engine", "expires_ms", "handle", "policy", "premise", "request", "request_sha256", "result_sha256", "revision", "rows", "sources", "truncated", "workbook"],
            "{tool}"
        );
        assert_eq!(receipt["request"], json!({ "kind": kind, "workbook": wb, "sheet": "Report", "range": "A1:B4" }));
        assert_eq!((&receipt["rows"], &receipt["truncated"], &receipt["sources"]), (&json!(4), &json!(false), &json!([{ "sheet": "Report" }])));

        let kept = read_receipts(&server, &wb).pop().expect("a read writes a receipt");
        assert_eq!(keys(&kept), ["connection", "handle", "on_behalf_of", "read_leaf", "replay", "request_sha256", "result_sha256", "revision", "rows", "run", "sources"], "{tool}");
        for k in ["handle", "request_sha256", "result_sha256", "revision", "rows", "sources"] {
            assert_eq!(kept[k], receipt[k], "{tool}: {k}");
        }
        assert_eq!(keys(&kept["read_leaf"]), ["hash", "seq", "tables"], "{tool}");

        let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"] })).await;
        assert_eq!(keys(&page), ["columns", "more", "offset", "receipt", "rows", "rows_in_result", "truncated"], "{tool}");
        assert_eq!((&page["rows"], &page["receipt"]), (&rows, receipt), "{tool}");
        let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
        assert_eq!(v["verified"], true, "{tool}: {v}");
    }
    server.stop().await;
}

/// `exact` keeps its first meaning too: a result that was cut short is not exact, waiting or not.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_was_cut_short_is_still_not_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, _ws, _p, mut mcp) = start(&server).await;
    let page = mcp.tool("preview_table", json!({ "workbook": wb, "table": "sales", "limit": 10 })).await;
    assert_eq!((&page["truncated"], &page["exact"], &page["total_rows"]), (&json!(true), &json!(false), &json!(1000)), "{page}");
    let all = mcp.tool("preview_table", json!({ "workbook": wb, "table": "sales", "filters": [{ "column": "id", "op": "gte", "value": 995 }], "limit": 10 })).await;
    assert_eq!((&all["truncated"], &all["exact"], &all["total_rows"]), (&json!(false), &json!(true), &json!(5)), "{all}");
    server.stop().await;
}

/// Cells that wait elsewhere on the sheet are none of this read's business: left of the range,
/// above it or below it.
#[tokio::test(flavor = "multi_thread")]
async fn waiting_cells_outside_the_range_leave_a_read_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    // D1:D4 has B1 and B3 to its left, B2 lies between them, B4 below them, A1:A4 beside them.
    let asked: Vec<(&str, Value)> = ["read_sheet", "read_range"].into_iter().flat_map(|t| ["D1:D4", "B2:B2", "B4:B4", "A1:A4"].map(|r| (t, json!({ "workbook": wb, "sheet": "Report", "range": r })))).collect();
    let mut before = Vec::new();
    for (tool, args) in &asked {
        before.push(mcp.tool(tool, args.clone()).await);
    }
    assert_eq!(before[0]["rows"], json!([["9"], ["10"], [null], [null]]));
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for ((tool, args), before) in asked.iter().zip(&before) {
        let now = mcp.read(&mut held, tool, args.clone()).await;
        assert_eq!(now["exact"], true, "{tool} {args}: {now}");
        assert_eq!(lasting(&now), lasting(before), "{tool} {args}");
    }
    drop(held);
    server.stop().await;
}

// ------------------------------------------------------------------ #291: area_read

/// Check an `area_read` made while cells waited. `right`: ordinary cells of the area, with their
/// new values. A cell that is not named shows its new value, as text and as a number.
fn area_tells(what: &str, area: &Value, right: &[((u32, u32), &str)]) {
    let waiting = named(area);
    let cells = &area["cells"];
    let (top, left) = (cells["row_start"].as_u64().unwrap() as u32, cells["column_start"].as_u64().unwrap() as u32);
    for ((row, column), new) in right {
        if waiting.contains(&(*row, *column)) {
            continue;
        }
        let (i, j) = ((row - top) as usize, (column - left) as usize);
        let shown = text_of(&cells["rows"][i][j][0]);
        assert_eq!(&shown, new, "{what}: row {row}, column {column} waited for a new result. The area has another value and does not name the cell as waiting: {area}");
        assert_eq!(area["numbers"][i][j].as_f64(), new.parse::<f64>().ok(), "{what}: the number of row {row}, column {column}: {area}");
    }
}

fn area(sheet: u64, row: u32, column: u32, rows: u32, columns: u32) -> Value {
    json!({ "sheet": sheet, "range": { "row": row, "column": column, "rows": rows, "columns": columns } })
}

/// The same cells asked for in both ways at one moment: `sheet_fetch` names those that wait, and
/// so does `area_read`, unless it gives their new values.
#[tokio::test(flavor = "multi_thread")]
async fn an_area_names_the_cells_that_wait_as_a_fetch_does() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    // All of it; one waiting cell alone, away from A1; and a part with one that waits.
    for (row, column, rows, columns) in [(0, 0, 4, 4), (2, 1, 1, 1), (1, 1, 3, 1)] {
        let inside = |(r, c): &(u32, u32)| (row..row + rows).contains(r) && (column..column + columns).contains(c);
        let fetched: BTreeSet<(u32, u32)> = stale(&mut ws, p.report, 10, 10).await.into_iter().filter(inside).collect();
        let answer = patient(&mut held, ws.ok("area_read", area(p.report, row, column, rows, columns))).await;
        let right: Vec<((u32, u32), &str)> = NEW.into_iter().filter(|(at, _)| inside(at)).collect();
        area_tells("area_read", &answer, &right);
        let waiting = named(&answer);
        if held.is_some() && !waiting.is_empty() {
            assert_eq!(waiting, fetched, "both name the same cells: {answer}");
        }
    }
    drop(held);
    server.stop().await;
}

/// Beside a Table the area holds the changed record and the cell that follows from it. A copy of
/// both must not put a new amount next to an earlier largest amount without a word.
#[tokio::test(flavor = "multi_thread")]
async fn an_area_across_a_tables_edge_names_the_waiting_cell_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = patient(&mut held, ws.ok("area_read", area(p.sales, 0, 0, 3, 4))).await;
    assert_eq!(answer["tables"][0]["records"]["rows"][0][1].as_f64(), Some(500.0), "the record itself is current: {answer}");
    area_tells("area_read", &answer, &[((1, 3), "500")]);
    drop(held);
    server.stop().await;
}

/// A long area is read in pages of at most 5,000 rows. A waiting cell on a later page counts too.
#[tokio::test(flavor = "multi_thread")]
async fn an_area_of_many_rows_names_waiting_cells_far_down() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 6000, "column": 1, "value": "=B1+1" }] })).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = patient(&mut held, ws.ok("area_read", area(p.report, 0, 0, 6001, 2))).await;
    area_tells("area_read", &answer, &[((0, 1), "500"), ((2, 1), "1000"), ((6000, 1), "501")]);
    drop(held);
    server.stop().await;
}

/// The picture on the home screen has no room for much. It shows the new value, leaves the cell
/// or the whole picture out, or marks the cell (a flag on it, or a list of cells).
#[tokio::test(flavor = "multi_thread")]
async fn the_preview_does_not_pass_an_earlier_value_off_as_current() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let path = format!("/api/workbooks/{wb}/thumbnail");
    let (status, before) = server.get(&path).await;
    assert_eq!((status, &before["sheet"], &before["rows"][1][3]["value"]), (200, &json!(p.sales_name), &json!("96")), "D2 is in the picture: {before}");
    assert!(named(&before).is_empty(), "nothing waits: {before}");

    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let (status, now) = patient(&mut held, server.get(&path)).await;
    assert_eq!(status, 200, "{now}");
    let cell = &now["rows"][1][3];
    let flagged = cell.as_object().is_some_and(|c| c.iter().any(|(k, v)| k != "head" && v == true));
    assert!(cell.is_null() || cell["value"].is_null() || cell["value"] == "500" || flagged || named(&now).contains(&(1, 3)), "the earlier value stands there with no mark: {now}");
    drop(held);
    server.stop().await;
}

/// Who only reads is told the same: a viewer, and a service token.
#[tokio::test(flavor = "multi_thread")]
async fn viewers_and_service_tokens_are_told_which_cells_wait() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let space = admin.ok(reqwest::Method::POST, "/api/spaces", Some(json!({ "name": "Team" }))).await["id"].as_str().unwrap().to_string();
    let wb = admin.ok(reqwest::Method::POST, "/api/workbooks", Some(json!({ "name": "w", "space": space }))).await["id"].as_str().unwrap().to_string();
    let code = admin.invite(&org, "viewer@example.com", Some(&space), Some("viewer")).await;
    let viewer = server.accept(&code, "viewer", "a long enough password").await;
    let made = admin.ok(reqwest::Method::POST, &format!("/api/spaces/{space}/tokens"), Some(json!({ "name": "nightly", "role": "viewer", "days": 30 }))).await;
    let token = server.bearer(made["secret"].as_str().unwrap());
    let mut ws = admin.ws(&wb).await.unwrap();
    let p = fill(&mut ws).await;
    let (mut v, mut t) = (viewer.ws(&wb).await.unwrap(), token.ws(&wb).await.unwrap());

    // With nothing waiting all three get the same answer.
    let asked = area(p.report, 0, 0, 4, 4);
    let person = ws.ok("area_read", asked.clone()).await;
    assert_eq!((v.ok("area_read", asked.clone()).await, t.ok("area_read", asked.clone()).await), (person.clone(), person));

    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for (who, ws) in [("a viewer", &mut v), ("a service token", &mut t)] {
        let answer = patient(&mut held, ws.ok("area_read", asked.clone())).await;
        area_tells(who, &answer, &NEW);
    }
    drop(held);
    server.stop().await;
}

/// With nothing waiting, an area and a fetch have the fields and values they had before.
#[tokio::test(flavor = "multi_thread")]
async fn an_area_with_nothing_waiting_is_answered_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let fetched = ws.ok("sheet_fetch", json!({ "sheet": p.report, "row_start": 0, "row_count": 4, "column_count": 2 })).await;
    assert_eq!(keys(&fetched), ["column_start", "layout", "row_start", "rows"], "{fetched}");
    let answer = ws.ok("area_read", area(p.report, 0, 0, 4, 2)).await;
    assert_eq!(keys(&answer), ["cells", "numbers", "range", "revision", "tables"], "{answer}");
    assert_eq!(answer["cells"], fetched, "the cells of an area are those of a fetch");
    let shown: Vec<String> = (0..4).map(|r| text_of(&answer["cells"]["rows"][r][1][0])).collect();
    assert_eq!(shown, ["96", "7", "192", "21"]);
    let numbers: Vec<Option<f64>> = (0..4).map(|r| answer["numbers"][r][1].as_f64()).collect();
    assert_eq!(numbers, [Some(96.0), Some(7.0), Some(192.0), Some(21.0)]);
    assert_eq!((&answer["range"], &answer["tables"]), (&json!({ "row": 0, "column": 0, "rows": 4, "columns": 2 }), &json!([])));
    server.stop().await;
}

/// Cells that wait elsewhere on the sheet are not in the answer, and `sheet_fetch` keeps its form:
/// `stale` holds `[row, column]` in the sheet, and is left out when nothing in the block waits.
#[tokio::test(flavor = "multi_thread")]
async fn waiting_cells_outside_the_area_are_not_named() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let asked = [area(p.report, 0, 3, 4, 1), area(p.report, 1, 1, 1, 1), area(p.report, 0, 0, 4, 1)];
    let mut before = Vec::new();
    for a in &asked {
        before.push(ws.ok("area_read", a.clone()).await);
    }
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let fetch = |row: u32, rows: u32| json!({ "sheet": p.report, "row_start": row, "row_count": rows, "column_count": 4 });
    assert_eq!(ws.ok("sheet_fetch", fetch(0, 4)).await["stale"], json!([[0, 1], [2, 1]]));
    assert_eq!(ws.ok("sheet_fetch", fetch(2, 1)).await["stale"], json!([[2, 1]]), "places in the sheet, not in the block");
    assert!(ws.ok("sheet_fetch", fetch(1, 1)).await.get("stale").is_none(), "nothing in this block waits");
    for (a, before) in asked.iter().zip(&before) {
        let now = patient(&mut held, ws.ok("area_read", a.clone())).await;
        assert!(named(&now).is_empty(), "{a}: {now}");
        for k in ["range", "tables", "numbers"] {
            assert_eq!(now[k], before[k], "{a}: {k}");
        }
        assert_eq!(now["cells"]["rows"], before["cells"]["rows"], "{a}");
    }
    drop(held);
    server.stop().await;
}

// ------------------------------------------------------------------ the exact form of the mark

/// Where the mark is and how it is written: `stale` holds `[row, column]` in the sheet, as in
/// `sheet_fetch`, in the answer and its pages. The receipt and the ledger hold their number.
#[tokio::test(flavor = "multi_thread")]
async fn the_waiting_cells_are_listed_as_sheet_fetch_lists_them() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for tool in ["read_sheet", "read_range"] {
        for (range, cells) in [("A1:B4", json!([[0, 1], [2, 1]])), ("B2:B3", json!([[2, 1]]))] {
            let answer = mcp.tool(tool, json!({ "workbook": wb, "sheet": "Report", "range": range })).await;
            assert_eq!((&answer["stale"], &answer["exact"], &answer["truncated"]), (&cells, &json!(false), &json!(false)), "{tool} {range}: {answer}");
            let waiting = json!(cells.as_array().unwrap().len());
            assert_eq!((&answer["waiting_cells"], &answer["receipt"]["waiting_cells"]), (&waiting, &waiting), "{tool} {range}: {answer}");
            let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"] })).await;
            assert_eq!((&page["stale"], &page["exact"], &page["receipt"]), (&cells, &json!(false), &answer["receipt"]), "{tool} {range}: {page}");
            let kept = read_receipts(&server, &wb).pop().unwrap();
            assert_eq!((&kept["handle"], &kept["waiting_cells"]), (&answer["handle"], &waiting), "{tool} {range}: {kept}");
        }
    }
    let answer = ws.ok("area_read", area(p.report, 0, 0, 4, 4)).await;
    assert_eq!(answer["cells"]["stale"], json!([[0, 1], [2, 1]]), "{answer}");
    drop(held);
    server.stop().await;
}

/// Thousands of cells can wait at once. An answer names those among the rows it shows and says how
/// many there are; each page names its own, and together the pages name all of them once.
#[tokio::test(flavor = "multi_thread")]
async fn each_page_names_the_waiting_cells_among_its_own_rows() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    // In column L, rows counted from 0. The read starts at row 2 and shows rows 2 to 101 first.
    let rows = [2, 101, 102, 300, 601];
    let inputs: Vec<Value> = rows.iter().map(|r| json!({ "row": r, "column": 11, "value": "=B1+1" })).collect();
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": inputs })).await;
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for tool in ["read_sheet", "read_range"] {
        let answer = mcp.tool(tool, json!({ "workbook": wb, "sheet": "Report", "range": "L3:L602" })).await;
        assert_eq!((&answer["rows_shown"], &answer["rows_in_result"]), (&json!(100), &json!(600)), "{tool}");
        assert_eq!((&answer["stale"], &answer["waiting_cells"], &answer["exact"]), (&json!([[2, 11], [101, 11]]), &json!(5), &json!(false)), "{tool}");
        let mut listed = 0;
        for (offset, own) in [(0, json!([[2, 11], [101, 11]])), (100, json!([[102, 11]])), (200, json!([[300, 11]])), (300, Value::Null), (400, Value::Null), (500, json!([[601, 11]]))] {
            let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"], "offset": offset, "limit": 100 })).await;
            assert_eq!(page["rows"].as_array().unwrap().len(), 100, "{tool}, from {offset}");
            assert_eq!((&page["stale"], &page["exact"]), (&own, &json!(false)), "{tool}, from {offset}");
            assert_eq!(page["receipt"], answer["receipt"], "{tool}, from {offset}");
            listed += own.as_array().map_or(0, Vec::len);
        }
        assert_eq!(json!(listed), answer["waiting_cells"], "{tool}: the pages name every cell once");
    }
    drop(held);
    server.stop().await;
}

/// The receipt and the ledger entry say how many cells waited, not which: the answer and its
/// pages name them. The activity log and `verify_result` do not call such a read exact either.
#[tokio::test(flavor = "multi_thread")]
async fn records_of_a_read_say_how_many_cells_waited() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.tool("read_range", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4" })).await;
    let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"] })).await;
    for v in [&answer, &page] {
        assert_eq!((&v["stale"], &v["exact"]), (&json!([[0, 1], [2, 1]]), &json!(false)), "{v}");
    }
    let kept = read_receipts(&server, &wb).pop().unwrap();
    for record in [&answer["receipt"], &page["receipt"], &kept] {
        assert_eq!((&record["exact"], &record["waiting_cells"], record.get("stale")), (&json!(false), &json!(2), None), "{record}");
    }
    let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
    assert_eq!((&v["verified"], &v["exact"], &v["waiting_cells"]), (&json!(true), &json!(false), &json!(2)), "{v}");
    let (_, agents) = server.get("/api/agents").await;
    let id = agents.as_array().unwrap().iter().find(|a| a["name"] == "Test agent").unwrap()["id"].as_str().unwrap().to_string();
    // The log is written after the answer is sent.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (status, activity) = server.get(&format!("/api/agents/{id}/activity")).await;
        assert_eq!(status, 200, "{activity}");
        if let Some(e) = activity.as_array().unwrap().iter().find(|e| e["tool"] == "read_range") {
            assert_eq!(e["detail"]["exact"], false, "{e}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the read is not in the log: {activity}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(held);
    server.stop().await;
}

/// A page asked for while the test holds the write slot. One that waits for the slot fails here
/// instead of waiting for ever.
async fn get_while_held(server: &TestServer, path: &str) -> (u16, Value) {
    tokio::time::timeout(Duration::from_secs(30), server.get(path)).await.unwrap_or_else(|_| panic!("{path} waits for the write slot"))
}

/// While a cell a proposal rests on waits, its earlier value is all there is to compare with. The
/// person who reviews the proposal is told so.
#[tokio::test(flavor = "multi_thread")]
async fn the_reviewer_is_told_that_evidence_still_waits() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    mcp.tool("read_range", json!({ "workbook": wb, "sheet": "Report", "range": "A1:B4", "run": "task-r" })).await;
    let out = mcp.tool("propose_sql_change", json!({ "workbook": wb, "sql": "UPDATE sales SET amount = 1 WHERE id = 5", "title": "Lower one amount", "run": "task-r" })).await;
    let path = format!("/api/workbooks/{wb}/changesets/{}", out["changeset"].as_str().unwrap());
    let reason = |v: &Value| v["premises"][0]["check"]["reason"].as_str().unwrap_or_default().to_string();
    let (_, before) = server.get(&path).await;
    assert!(!reason(&before).contains("wait"), "nothing waits: {before}");
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    // The review page itself waits for the write slot, which this test holds. So the check the page
    // shows is asked for directly.
    let h = server.state.controller.handle(&wb).unwrap();
    let id = out["changeset"].as_str().unwrap().to_string();
    let changeset = h.with_engine(move |wb| wb.changeset(&id)).unwrap().unwrap();
    let checks = h.with_reader(|r| Ok(alephgrid_server::governance::premises::evaluate(&server.state, &wb, r, &changeset.effect.premises))).unwrap();
    drop(h);
    assert_eq!((checks.len(), checks[0].status.as_str()), (1, "holds"), "{}", checks[0].reason);
    assert!(checks[0].reason.contains("2 of the cells it read still wait for new results"), "{}", checks[0].reason);
    drop(held);
    settled(&mut ws, p.report).await;
    let (_, after) = server.get(&path).await;
    assert_eq!(after["premises"][0]["check"]["status"], "moved", "{}", after["premises"]);
    server.stop().await;
}

/// A large Table sorted or filtered by a formula column goes by stored results. While they are
/// out of date, its rows are not exact.
#[tokio::test(flavor = "multi_thread")]
async fn table_rows_in_the_order_of_earlier_results_are_not_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let wb = server.create_workbook("Orders").await;
    let mut ws = server.ws(&wb).await;
    // Results are stored from 200,000 rows on; 200 orders for each customer.
    ws.ok("create_table_from_query", json!({ "name": "customers", "sql": "SELECT i AS id, 'c' || lpad(CAST(i AS VARCHAR), 4, '0') AS name FROM range(1000) t(i)" })).await;
    ws.ok("create_table_from_query", json!({ "name": "orders", "sql": "SELECT i AS id, i % 1000 AS cid FROM range(200000) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "orders", "name": "who", "formula": "=XLOOKUP([@cid],customers[id],customers[name])", "language": "sheet" })).await;
    ws.ok("table_view_set", json!({ "table": "orders", "sort": [{ "column": "who", "desc": true }], "filters": [], "base_view_rev": 0 })).await;
    let sheets = ws.ok("sheets", json!({})).await;
    let on = |name: &str| sheets.as_array().unwrap().iter().find_map(|s| s["tables"].as_array().into_iter().flatten().find(|t| t["name"] == name).map(|t| (s["name"].as_str().unwrap().to_string(), t["view_id"].as_u64().unwrap()))).unwrap();
    let ((sheet, _), (_, customers)) = (on("orders"), on("customers"));
    let mut mcp = agent(&server, &wb).await;
    let reads = [
        ("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "A1:C3" })),
        ("preview_table", json!({ "workbook": wb, "table": "orders", "filters": [{ "column": "who", "op": "eq", "value": "c0999" }], "limit": 500 })),
    ];
    for (tool, args) in &reads {
        let v = mcp.read(&mut None, tool, args.clone()).await;
        assert_eq!((&v["truncated"], &v["exact"]), (&json!(false), &json!(true)), "{tool}: {}", v["rows"][1]);
    }
    // Made in the engine directly, and the new results are marked as queued without anyone
    // working them out: reads go by the earlier ones for as long as the test wants.
    let h = server.state.controller.handle(&wb).unwrap();
    let ticket = h.with_engine(move |wb| {
        wb.edit(customers, &[alephgrid_core::CellEdit { row: 999, column: "name".into(), value: Some("a999".into()), record: None, base: None }])?;
        assert_eq!(wb.stale_results()?, ["orders"]);
        Ok(wb.shared().results_queued("orders"))
    })
    .unwrap();
    for (tool, args) in &reads {
        let v = mcp.read(&mut None, tool, args.clone()).await;
        assert_eq!((&v["truncated"], &v["exact"]), (&json!(false), &json!(false)), "{tool}: {}", v["rows"][1]);
        let why = v["details"]["outdated"].as_str().expect("a reason");
        assert!(why.contains("\"orders\"") && why.contains("Read again in a moment"), "{tool}: {why}");
        // What is read later without this answer says it too. No sheet cell waited.
        let page = mcp.tool("fetch_result", json!({ "handle": v["handle"] })).await;
        let checked = mcp.read(&mut None, "verify_result", json!({ "handle": v["handle"] })).await;
        assert_eq!(checked["verified"], true, "{tool}: {checked}");
        for later in [&v["receipt"], &page, &checked] {
            assert_eq!((&later["exact"], later.get("waiting_cells"), later.get("stale")), (&json!(false), None, None), "{tool}");
        }
    }
    // The recalculation fails: reading again gives the same rows, and the agent is told. The text of
    // the failure can hold values, so it is not repeated.
    h.with_engine(move |wb| {
        wb.shared().results_failed("orders", ticket, "cannot read 'a private value'");
        Ok(())
    })
    .unwrap();
    drop(h);
    for (tool, args) in &reads {
        let v = mcp.read(&mut None, tool, args.clone()).await;
        let why = v["details"]["outdated"].as_str().expect("a reason");
        assert_eq!(v["exact"], false, "{tool}: {why}");
        assert!(why.contains("Reading again does not help") && !why.contains("private"), "{tool}: {why}");
    }
    server.stop().await;
}

/// A picture with cells left out is not kept: nothing would fill them in once the workbook is
/// closed. The picture kept before stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_with_waiting_cells_left_out_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Sales").await;
    let mut ws = server.ws(&wb).await;
    let p = fill(&mut ws).await;
    let (path, file) = (format!("/api/workbooks/{wb}/thumbnail"), server.state.workbook_dir(&wb).join("preview.json"));
    assert_eq!(server.get(&path).await.0, 200);
    let kept = std::fs::read(&file).expect("a whole picture is kept");
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let (status, now) = get_while_held(&server, &path).await;
    assert_eq!((status, &now["rows"][1][3]), (200, &Value::Null), "{now}");
    assert_eq!(std::fs::read(&file).unwrap(), kept, "the copy is the one kept before");
    drop(held);
    settled(&mut ws, p.sales).await;
    let (_, after) = server.get(&path).await;
    assert_eq!(after["rows"][1][3]["value"], "500", "{after}");
    assert_ne!(std::fs::read(&file).unwrap(), kept, "a whole picture is kept again");
    server.stop().await;
}

// ------------------------------------------------------------------ #393: a total on a hidden sheet

/// Rows of numbers of an answer; `None` where a value is none.
fn numbers(answer: &Value) -> Vec<Vec<Option<f64>>> {
    answer["rows"].as_array().unwrap().iter().map(|r| r.as_array().unwrap().iter().map(|v| text_of(v).parse().ok()).collect()).collect()
}

/// A new sheet `Calc` with one formula in A1; gives its index. The caller hides it.
async fn hidden_later(ws: &mut Ws, formula: &str) -> u64 {
    ws.ok("sheet_create", json!({ "name": "Calc" })).await;
    let sheets = ws.ok("sheets", json!({})).await;
    let calc = sheets.as_array().unwrap().iter().find(|s| s["name"] == "Calc").unwrap()["index"].as_u64().unwrap();
    ws.ok("sheet_set", json!({ "sheet": calc, "inputs": [{ "row": 0, "column": 0, "value": formula }] })).await;
    settled(ws, calc).await;
    calc
}

/// What a person sees: a total over a Table stands on a hidden sheet, and a visible cell shows it. An
/// amount changes in the grid from 0 to 500, and the total from 46995 to 47495.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_total_on_a_hidden_sheet_follows_its_table() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let calc = hidden_later(&mut ws, "=SUM(sales[amount])").await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 6, "column": 5, "value": "=Calc!A1" }] })).await;
    settled(&mut ws, p.report).await;
    ws.ok("sheet_hide", json!({ "sheet": calc })).await;
    let args = json!({ "workbook": wb, "sheet": "Report", "range": "F7:F7" });
    let before = mcp.tool("read_sheet", args.clone()).await;
    assert_eq!(numbers(&before), [[Some(46995.0)]], "{before}");
    ws.ok("edit", json!({ "view_id": p.view, "view_rev": 0, "edits": [{ "row": 0, "column": "amount", "value": "500" }] })).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let v = mcp.tool("read_sheet", args.clone()).await;
        if numbers(&v) == [[Some(47495.0)]] {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "10 seconds after the change F7 shows {}, exact {}, waiting {:?}", v["rows"], v["exact"], stale(&mut ws, p.report, 10, 10).await);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    server.stop().await;
}

/// A cell of a hidden sheet lies between a waiting cell and the one an agent reads, and a total on
/// that sheet waits itself. Neither earlier value is passed off as exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_cells_behind_a_hidden_sheet_are_marked_while_they_wait() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let calc = hidden_later(&mut ws, "=Report!B1*2").await;
    ws.ok("sheet_set", json!({ "sheet": calc, "inputs": [{ "row": 1, "column": 0, "value": "=MAX(sales[amount])+0" }] })).await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 6, "column": 5, "value": "=Calc!A1" }, { "row": 6, "column": 6, "value": "=Calc!A2" }] })).await;
    settled(&mut ws, p.report).await;
    ws.ok("sheet_hide", json!({ "sheet": calc })).await;
    let args = json!({ "workbook": wb, "sheet": "Report", "range": "F7:G7" });
    let before = mcp.tool("read_sheet", args.clone()).await;
    assert_eq!((numbers(&before), &before["exact"]), (vec![vec![Some(192.0), Some(96.0)]], &json!(true)), "{before}");
    let mut held = Some(change_and_hold(&server, &wb, p.view, "amount", "500", true).await);
    let v = mcp.read(&mut held, "read_sheet", args.clone()).await;
    assert_eq!((&v["exact"], named(&v)), (&json!(false), BTreeSet::from([(6, 5), (6, 6)])), "{v}");
    assert!(held.is_some(), "the cells waited all the time");
    drop(held);
    settled(&mut ws, p.report).await;
    let after = mcp.tool("read_sheet", args).await;
    assert_eq!((numbers(&after), &after["exact"]), (vec![vec![Some(1000.0), Some(500.0)]], &json!(true)), "{after}");
    server.stop().await;
}

// ------------------------------------------------------------------ #393: workbooks release 0.6.0 wrote

/// A workbook in the state release 0.6.0 stored, opened by a server of this version (see the README
/// beside the SQL). `Calc` is hidden; the total to look at is on `Report`.
async fn from_060(dir: &std::path::Path, table: &str, sql: &str, state: &str) -> (TestServer, String, Ws, Mcp) {
    let server = governed(dir).await;
    let wb = server.create_workbook("Old").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": table, "sql": sql })).await;
    ws.close().await;
    server.stop().await;
    let file = files_under(dir).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(&wb)).unwrap();
    let old = duckdb::Connection::open(&file).unwrap();
    old.execute_batch(state).unwrap();
    drop(old);
    let server = governed(dir).await;
    let ws = server.ws(&wb).await;
    let mcp = agent(&server, &wb).await;
    (server, wb, ws, mcp)
}

fn sales_060(rows: u32) -> String {
    format!("SELECT i AS id, CASE i%3 WHEN 0 THEN 'north' WHEN 1 THEN 'south' ELSE 'east' END AS region, (i*10)::DOUBLE AS amount FROM range(1,{}) t(i)", rows + 1)
}

/// The view everyone shares of a Table.
async fn view_of(ws: &mut Ws, table: &str) -> Value {
    let sheets = ws.ok("sheets", json!({})).await;
    let view = sheets.as_array().unwrap().iter().flat_map(|s| s["tables"].as_array().cloned().unwrap_or_default()).find(|t| t["name"] == table);
    view.unwrap_or_else(|| panic!("no Table {table}: {sheets}"))["view_id"].clone()
}

/// Read one cell of `Report` as an agent until it is `right` and exact. No answer before that may call
/// itself exact.
async fn told_only(mcp: &mut Mcp, wb: &str, cell: &str, right: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let v = mcp.tool("read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": format!("{cell}:{cell}") })).await;
        let shown = text_of(&v["rows"][0][0]);
        if shown == right {
            return;
        }
        assert!(v["exact"] != true, "{cell} is told as exact with {shown:?}; right is {right}: {v}");
        assert!(std::time::Instant::now() < deadline, "10 seconds after opening, {cell} shows {shown:?}, not {right}: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Changes that have nothing to do with what is wrong, and showing the sheet, are taken.
async fn takes_changes(ws: &mut Ws, table: &str, column: &str, value: &str, name: &str) {
    let view = view_of(ws, table).await;
    let mut refused = Vec::new();
    let sheets = ws.ok("sheets", json!({})).await;
    let report = sheets.as_array().unwrap().iter().find(|s| s["name"] == "Report").unwrap()["index"].clone();
    for (op, params) in [
        ("edit", json!({ "view_id": view, "view_rev": 0, "edits": [{ "row": 0, "column": column, "value": value }] })),
        ("sheet_set", json!({ "sheet": report, "inputs": [{ "row": 9, "column": 5, "value": value }] })),
        ("sheet_create", json!({ "name": name })),
    ] {
        if let Err(e) = ws.call(op, params).await {
            refused.push(format!("{op}: {e}"));
        }
    }
    assert!(refused.is_empty(), "refused: {refused:?}");
}

/// Case B2, `SUM(sales[amount])*#REF!`: an agent is told the error, and the workbook takes changes, also
/// after the server was started again.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_lost_reference_of_060_is_told_and_refuses_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(50), include_str!("../../alephgrid-core/tests/fixtures/hidden060/B2.sql")).await;
    told_only(&mut mcp, &wb, "B2", "#REF!").await;
    takes_changes(&mut ws, "sales", "amount", "20", "One").await;
    ws.close().await;
    server.stop().await;
    let server = governed(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    takes_changes(&mut ws, "sales", "amount", "30", "Two").await;
    ws.ok("sheet_unhide", json!({ "name": "Calc" })).await;
    told_only(&mut agent(&server, &wb).await, &wb, "B2", "#REF!").await;
    server.stop().await;
}

/// Case B, `COUNTIFS(sales[region],#REF!)`: never a count of 0, or the earlier 16, as exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_lost_criterion_of_060_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(50), include_str!("../../alephgrid-core/tests/fixtures/hidden060/B.sql")).await;
    told_only(&mut mcp, &wb, "B2", "#REF!").await;
    takes_changes(&mut ws, "sales", "amount", "20", "One").await;
    server.stop().await;
}

/// Case C: the anchor is gone and a row came in above. The right count, an error, or an answer that is
/// not exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_dropped_anchor_of_060_is_not_told_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(50), include_str!("../../alephgrid-core/tests/fixtures/hidden060/C.sql")).await;
    // While the task that works results out has its turn, and after it.
    for _ in 0..20 {
        let v = mcp.tool("read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "B4:B4" })).await;
        let shown = text_of(&v["rows"][0][0]);
        assert!(v["exact"] != true || shown == "16" || shown.starts_with('#'), "B4 is told as exact with {shown:?}; right is 16: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    takes_changes(&mut ws, "sales", "amount", "20", "One").await;
    server.stop().await;
}

/// Case D: a circle through a hidden sheet, which 0.6.0 accepted. The workbook takes every change that
/// makes no new one, the way out of it included.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_circle_060_accepted_is_told_and_refuses_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "offers", "SELECT i AS id FROM range(1,6) t(i)", include_str!("../../alephgrid-core/tests/fixtures/hidden060/D.sql")).await;
    takes_changes(&mut ws, "offers", "id", "7", "One").await;
    told_only(&mut mcp, &wb, "B1", "#CIRC!").await;
    ws.ok("sheet_unhide", json!({ "name": "Calc" })).await;
    let sheets = ws.ok("sheets", json!({})).await;
    let report = sheets.as_array().unwrap().iter().find(|s| s["name"] == "Report").unwrap()["index"].clone();
    // The ids are 7, 2, 3, 4 and 5 now.
    ws.ok("sheet_set", json!({ "sheet": report, "inputs": [{ "row": 0, "column": 1, "value": "2" }, { "row": 0, "column": 2, "value": "=Calc!A1" }] })).await;
    told_only(&mut mcp, &wb, "C1", "42").await;
    server.stop().await;
}

/// Cases E1 and E3: results 0.6.0 left behind, which nothing in the file marks.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_results_060_left_behind_are_not_told_as_exact() {
    let mut wrong = Vec::new();
    for (rows, cell, right, state) in [
        (1000, "A1", "5005500", include_str!("../../alephgrid-core/tests/fixtures/hidden060/E1.sql")),
        (50, "A2", "18", include_str!("../../alephgrid-core/tests/fixtures/hidden060/E3.sql")),
    ] {
        let one = tokio::spawn(async move {
            let dir = tempfile::tempdir().unwrap();
            let (server, wb, _ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(rows), state).await;
            told_only(&mut mcp, &wb, cell, right).await;
            server.stop().await;
        });
        if let Err(e) = one.await {
            let why = e.into_panic();
            wrong.push(format!("{cell}: {}", why.downcast_ref::<String>().cloned().unwrap_or_default()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
