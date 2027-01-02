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
use alephgrid_server::state::ReadFor;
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
    let checks = h.read_blocking(ReadFor::server(), |r| Ok(alephgrid_server::governance::premises::evaluate(&server.state, &wb, r, &changeset.effect.premises))).unwrap();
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
        assert!(why.contains("\"orders\"") && why.contains("Read again in a few seconds"), "{tool}: {why}");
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

// ------------------------------------------------------------------ #321: rows of a Table whose columns read a waiting cell

/// Beside what `fill` makes, the Table `offers`: `id` 1 to 5, and two calculated columns.
/// `fixed` adds B2 of `Report`, a plain 7. `price` adds B1, the largest amount: 96, which waits
/// after a change of an amount. Gives the name of its sheet and its shared view.
async fn add_offers(ws: &mut Ws) -> (String, u64) {
    ws.ok("create_table_from_query", json!({ "name": "offers", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    for (name, formula) in [("fixed", "=[@id]+Report!$B$2"), ("price", "=[@id]+Report!$B$1")] {
        ws.ok("add_formula_column", json!({ "table": "offers", "name": name, "formula": formula, "language": "sheet" })).await;
    }
    placed(ws, "offers").await
}

/// The sheet a Table is on, by name, and the view of it that everyone shares.
async fn placed(ws: &mut Ws, table: &str) -> (String, u64) {
    let sheets = ws.ok("sheets", json!({})).await;
    sheets
        .as_array()
        .unwrap()
        .iter()
        .find_map(|s| s["tables"].as_array().into_iter().flatten().find(|t| t["name"] == table).map(|t| (s["name"].as_str().unwrap().to_string(), t["view_id"].as_u64().unwrap())))
        .expect("the Table is on a sheet")
}

/// Rows of numbers of an answer; `None` where a value is none.
fn numbers(answer: &Value) -> Vec<Vec<Option<f64>>> {
    answer["rows"].as_array().unwrap().iter().map(|r| r.as_array().unwrap().iter().map(|v| text_of(v).parse().ok()).collect()).collect()
}

/// `id` 1 to 5 with, for each of `add`, a column of `id` and that number.
fn offers(add: &[f64]) -> Vec<Vec<Option<f64>>> {
    (1..=5).map(|id| std::iter::once(id as f64).chain(add.iter().map(|a| id as f64 + a)).map(Some).collect()).collect()
}

/// Whether an answer says that its rows are not final, and gives the agent a reason: cells named
/// or counted as waiting, or `details.outdated`. Which of them is a choice of the fix.
fn says_not_final(answer: &Value) -> bool {
    answer["exact"] == false && (!named(answer).is_empty() || answer["waiting_cells"].as_u64().is_some_and(|n| n > 0) || answer["details"]["outdated"].as_str().is_some_and(|w| !w.is_empty()))
}

/// What is wrong with an answer that must hold the rows `right`, or say that it is not final.
fn silent(what: &str, answer: &Value, right: &[Vec<Option<f64>>]) -> Option<String> {
    let got = numbers(answer);
    (got != right && !says_not_final(answer)).then(|| {
        format!("{what}: gives {got:?}, the right rows are {right:?}, and nothing says that they are not final: exact {}, waiting_cells {}, stale {}, details {}", answer["exact"], answer["waiting_cells"], answer["stale"], answer["details"])
    })
}

/// The case of the issue. The rows shown, and also the rows chosen, go by the earlier value of the
/// cell: 97 to 101 where 501 to 505 is right.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_rows_of_a_column_that_reads_a_waiting_cell_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let (sheet, _) = add_offers(&mut ws).await;
    let table = |rest: Value| {
        let mut args = json!({ "workbook": wb, "table": "offers", "limit": 100 });
        args.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        args
    };
    let backwards: Vec<_> = offers(&[500.0]).into_iter().rev().collect();
    let ids: Vec<_> = offers(&[]);
    let two = json!(["id", "price"]);
    let reads = [
        ("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "A2:C6" }), offers(&[7.0, 500.0])),
        ("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "C4:C4" }), vec![vec![Some(503.0)]]),
        ("preview_table", table(json!({})), offers(&[7.0, 500.0])),
        ("preview_table", table(json!({ "columns": two, "filters": [{ "column": "id", "op": "eq", "value": 3 }] })), vec![vec![Some(3.0), Some(503.0)]]),
        ("preview_table", table(json!({ "columns": two, "sort": [{ "column": "price", "desc": true }] })), backwards),
        // The rows are chosen by the earlier results: none passes, and all should.
        ("preview_table", table(json!({ "columns": two, "filters": [{ "column": "price", "op": "gte", "value": 500 }] })), offers(&[500.0])),
        ("preview_table", table(json!({ "columns": ["id"], "filters": [{ "column": "price", "op": "gte", "value": 500 }] })), ids),
    ];
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let mut failed = Vec::new();
    for (tool, args, right) in &reads {
        let answer = mcp.read(&mut held, tool, args.clone()).await;
        failed.extend(silent(&format!("{tool} {args}"), &answer, right));
    }
    assert!(failed.is_empty(), "{failed:#?}");

    assert!(held.is_some(), "the cell waited all the time");
    // Once the result is there the same reads are exact and right.
    drop(held.take());
    settled(&mut ws, p.report).await;
    for (tool, args, right) in &reads {
        let answer = mcp.read(&mut None, tool, args.clone()).await;
        assert_eq!((&numbers(&answer), &answer["exact"], says_not_final(&answer)), (right, &json!(true), false), "{tool} {args}: {answer}");
    }
    server.stop().await;
}

/// SQL and saved analyses read the same rows.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_queries_and_analyses_over_such_rows_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let spec = json!({ "kind": "summary", "table": "offers", "groups": ["id"], "aggregate": "sum", "value": "price", "pivot": null });
    ws.ok("save_analysis", json!({ "saved": null, "name": "Prices", "spec": spec, "chart": false })).await;
    let reads = [
        ("run_query", json!({ "workbook": wb, "sql": "SELECT id, price FROM offers ORDER BY id" }), offers(&[500.0])),
        ("run_query", json!({ "workbook": wb, "sql": "SELECT sum(price) AS total FROM offers" }), vec![vec![Some(2515.0)]]),
        ("run_analysis", json!({ "workbook": wb, "analysis": "Prices" }), offers(&[500.0])),
    ];
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let mut failed = Vec::new();
    let sorted = |mut v: Value| {
        v["rows"].as_array_mut().unwrap().sort_by_key(|r| text_of(&r[0]));
        v
    };
    for (tool, args, right) in &reads {
        let answer = sorted(mcp.read(&mut held, tool, args.clone()).await);
        failed.extend(silent(&format!("{tool} {args}"), &answer, right));
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(held.is_some(), "the cell waited all the time");
    drop(held.take());
    settled(&mut ws, p.report).await;
    for (tool, args, right) in &reads {
        let answer = sorted(mcp.read(&mut None, tool, args.clone()).await);
        assert_eq!((&numbers(&answer), &answer["exact"]), (right, &json!(true)), "{tool} {args}: {answer}");
    }
    server.stop().await;
}

/// A Table with a masked column is read another way (`masked_table_rows`).
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_rows_of_a_table_with_a_masked_column_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let (status, labels) = server.send(reqwest::Method::PUT, &format!("/api/workbooks/{wb}/labels"), Some(json!([{ "table": "offers", "column": "fixed", "label": "restricted" }]))).await;
    assert_eq!(status, 200, "{labels}");
    let args = json!({ "workbook": wb, "table": "offers" });
    let right: Vec<_> = offers(&[0.0, 500.0]).into_iter().map(|r| vec![r[0], None, r[2]]).collect();
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "preview_table", args).await;
    assert!(numbers(&answer).iter().all(|r| r[1].is_none()), "the column is masked: {answer}");
    let failed = silent("preview_table", &answer, &right);
    assert!(failed.is_none(), "{}", failed.unwrap());
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    server.stop().await;
}

/// The cell can be further away: behind another column of the same Table, or in a Table that a
/// column looks up.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_rows_that_follow_through_another_column_or_table_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    ws.ok("add_formula_column", json!({ "table": "offers", "name": "twice", "formula": "=[@price]*2", "language": "sheet" })).await;
    ws.ok("create_table_from_query", json!({ "name": "carts", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "carts", "name": "pays", "formula": "=XLOOKUP([@id],offers[id],offers[price])", "language": "sheet" })).await;
    let twice: Vec<_> = (1..=5).map(|id| vec![Some(id as f64), Some((id as f64 + 500.0) * 2.0)]).collect();
    let reads = [
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", "twice"] }), twice),
        ("preview_table", json!({ "workbook": wb, "table": "carts" }), offers(&[500.0])),
    ];
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let mut failed = Vec::new();
    for (tool, args, right) in &reads {
        let answer = mcp.read(&mut held, tool, args.clone()).await;
        failed.extend(silent(&format!("{tool} {args}"), &answer, right));
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(held.is_some(), "the cell waited all the time");
    drop(held.take());
    settled(&mut ws, p.report).await;
    for (tool, args, right) in &reads {
        let answer = mcp.read(&mut None, tool, args.clone()).await;
        assert_eq!((&numbers(&answer), &answer["exact"]), (right, &json!(true)), "{tool} {args}: {answer}");
    }
    server.stop().await;
}

/// The pages, the receipt and the check of such a read say it too. After the results arrived the
/// check does not confirm it.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_what_is_left_of_such_a_read_says_that_it_was_not_final() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let args = json!({ "workbook": wb, "table": "offers", "columns": ["id", "price"] });
    let earlier = mcp.tool("preview_table", args.clone()).await;
    assert_eq!((numbers(&earlier), &earlier["exact"]), (offers(&[96.0]), &json!(true)), "{earlier}");
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    // Read before the change: it is not what the workbook holds now.
    let v = mcp.read(&mut held, "verify_result", json!({ "handle": earlier["handle"] })).await;
    assert_eq!((&v["verified"], &v["reason"]), (&json!(false), &json!("stale")), "{v}");

    let answer = mcp.read(&mut held, "preview_table", args.clone()).await;
    let page = mcp.read(&mut held, "fetch_result", json!({ "handle": answer["handle"] })).await;
    let checked = mcp.read(&mut held, "verify_result", json!({ "handle": answer["handle"] })).await;
    if numbers(&answer) != offers(&[500.0]) {
        let silent: Vec<&str> = [("the answer", &answer), ("its receipt", &answer["receipt"]), ("a page of it", &page), ("the check of it", &checked)].into_iter().filter(|(_, v)| v["exact"] != false).map(|(what, _)| what).collect();
        assert!(silent.is_empty(), "the read gave earlier values, and these do not say so: {silent:?}. The check says {checked}");
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(held.take());
    settled(&mut ws, p.report).await;
    if numbers(&answer) != offers(&[500.0]) {
        let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
        assert_eq!(v["verified"], false, "earlier values are not confirmed once the new ones are there: {v}");
    }
    let after = mcp.tool("preview_table", args).await;
    let v = mcp.tool("verify_result", json!({ "handle": after["handle"] })).await;
    assert_eq!((numbers(&after), &after["exact"], &v["verified"], v.get("exact")), (offers(&[500.0]), &json!(true), &json!(true), None), "{after} {v}");
    server.stop().await;
}

/// The ledger keeps what an agent was given after the result itself is gone. No sheet cell was read,
/// so it names no number of them.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_the_ledger_entry_of_such_a_read_says_that_it_was_not_final() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for (column, exact) in [("price", Some(&json!(false))), ("fixed", None)] {
        let answer = mcp.read(&mut held, "preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", column] })).await;
        let entries = read_receipts(&server, &wb);
        let entry = entries.iter().find(|e| e["handle"] == answer["handle"]).unwrap_or_else(|| panic!("no entry for the read: {entries:?}"));
        assert_eq!((entry.get("exact"), entry.get("waiting_cells")), (exact, None), "{column}: {entry}");
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    server.stop().await;
}

/// The server's own limits: 200 formulas over 40,000 records take too long for one change. The
/// calculation is held open where its results would be stored. F1 adds the 200 results up.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_rows_read_while_a_large_calculation_runs_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let wb = server.create_workbook("Many").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "sales", "sql": "SELECT i AS n, 1 AS amount FROM range(40000) r(i)" })).await;
    ws.ok("sheet_create", json!({ "name": "Report" })).await;
    let p = places(&mut ws).await;
    // As in `an_agent_reads_no_earlier_value_as_exact_beside_many_formulas`: K + 1 for K = 1000 to 1199.
    let mut inputs: Vec<Value> = (0..200u32).map(|i| json!({ "row": i / 4, "column": i % 4, "value": format!("={0}+MAXIFS(sales[amount],sales[n],\"<={0}\")", 1000 + i) })).collect();
    inputs.push(json!({ "row": 0, "column": 5, "value": "=SUM(A1:D50)" }));
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": inputs })).await;
    settled(&mut ws, p.report).await;
    ws.ok("create_table_from_query", json!({ "name": "offers", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "offers", "name": "price", "formula": "=[@id]+Report!$F$1", "language": "sheet" })).await;
    let mut mcp = agent(&server, &wb).await;
    let args = json!({ "workbook": wb, "table": "offers" });
    let before = mcp.tool("preview_table", args.clone()).await;
    assert_eq!((numbers(&before), &before["exact"]), (offers(&[220_100.0]), &json!(true)), "{before}");
    // The amount of n = 0 goes from 1 to 1001: each of the 200 results grows by 1000.
    let mut held = Some(change_and_hold(&server, &wb, p.view, "amount", "1001", false).await);
    assert!(stale(&mut ws, p.report, 1, 6).await.contains(&(0, 5)), "F1 waits");
    let answer = mcp.read(&mut held, "preview_table", args.clone()).await;
    let failed = silent("preview_table", &answer, &offers(&[420_100.0]));
    assert!(failed.is_none(), "{}", failed.unwrap());
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    settled(&mut ws, p.report).await;
    let after = mcp.tool("preview_table", args).await;
    assert_eq!((numbers(&after), &after["exact"]), (offers(&[420_100.0]), &json!(true)), "{after}");
    server.stop().await;
}

/// With calculation by hand, formulas over Tables still follow their data, and wait like others.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_with_calculation_by_hand_such_rows_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    ws.ok("set_calculation", json!({ "options": { "manual": true } })).await;
    let args = json!({ "workbook": wb, "table": "offers", "columns": ["id", "price"] });
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let answer = mcp.read(&mut held, "preview_table", args.clone()).await;
    let failed = silent("preview_table", &answer, &offers(&[500.0]));
    assert!(failed.is_none(), "{}", failed.unwrap());
    assert!(held.is_some(), "the cell waited all the time");
    // B3 reads B1 and is calculated only when someone asks, so only B1 is looked at.
    drop(held);
    settled(&mut ws, p.report).await;
    let after = mcp.tool("preview_table", args).await;
    assert_eq!((numbers(&after), &after["exact"]), (offers(&[500.0]), &json!(true)), "{after}");
    server.stop().await;
}

/// The mark does not spread through a total over the Table (#361). A total over `offers` is read by
/// a column of `far`: while the largest amount waits, neither that total nor `far` is marked.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "#361: the waiting mark does not spread through totals over Tables"]
async fn issue_361_rows_behind_a_total_over_such_rows_are_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 5, "column": 5, "value": "=SUM(offers[price])" }] })).await;
    settled(&mut ws, p.report).await;
    ws.ok("create_table_from_query", json!({ "name": "far", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "far", "name": "all", "formula": "=[@id]+Report!$F$6", "language": "sheet" })).await;
    let mut held = Some(change_and_hold(&server, &wb, p.view, "amount", "500", true).await);
    let answer = mcp.read(&mut held, "preview_table", json!({ "workbook": wb, "table": "far" })).await;
    let failed = silent("preview_table", &answer, &offers(&[2515.0]));
    assert!(failed.is_none(), "{}", failed.unwrap());
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    server.stop().await;
}

// ------------------------------------------------------------------ #321: reads beside a change that is not committed yet

/// How long a read may take beside such a change. The change stays open until the test ends it,
/// so a read that waits for it never makes this.
const PROMPT: Duration = Duration::from_secs(5);

/// A change of `Report` that was made and is not committed. It ends when this is closed or dropped.
struct Open {
    end: std::sync::mpsc::Sender<()>,
    change: tokio::task::JoinHandle<()>,
}

impl Open {
    async fn close(self) {
        drop(self.end);
        self.change.await.unwrap();
    }
}

/// Change a cell of `Report` that nothing reads, and stop before the commit. The task that stores
/// results is in the same place for as long as its transaction takes: it has changed the sheets and
/// has not committed. The ticket of `change_and_hold` is taken before any transaction, so it does
/// not show what this does.
async fn leave_a_change_open(server: &TestServer, wb: &str, p: &Places) -> Open {
    let h = server.state.controller.handle(wb).expect("the workbook is open");
    // The task has worked the results out and queues to store them, behind the ticket. Before that
    // it reads the sheets itself: it would wait for this change, and other reads would wait for it.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while h.sched.waiting().1 == 0 {
        assert!(std::time::Instant::now() < deadline, "the results are not worked out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let report = p.report as u32;
    let (made, is_made) = tokio::sync::oneshot::channel();
    let (end, ended) = std::sync::mpsc::channel::<()>();
    let change = tokio::task::spawn_blocking(move || {
        h.with_engine(|wb| {
            let m = alephgrid_core::Mutation { id: None, op: "sheet_set", actor: None, summary: "A note".into() };
            wb.mutate(m, None, |wb| {
                wb.set_sheet_cells(report, &[alephgrid_core::SheetInput { row: 8, column: 0, value: "a note".into(), base: None }])?;
                let _ = made.send(());
                // An end by itself, so that no mistake here can hang the suite.
                let _ = ended.recv_timeout(Duration::from_secs(120));
                Ok(Value::Null)
            })
        })
        .unwrap();
    });
    tokio::time::timeout(Duration::from_secs(30), is_made).await.expect("the change is made").unwrap();
    Open { end, change }
}

/// While results are stored, a read of Table rows answers at once. Whether B2 of `Report`, a plain
/// 7, is changed by the open transaction cannot be known, so the rows are not called exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_rows_are_read_at_once_beside_a_change_that_is_not_committed() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let sql = "SELECT id, fixed FROM offers ORDER BY id";
    ws.ok("save_query", json!({ "name": "Fixed", "sql": sql })).await;
    let spec = json!({ "kind": "summary", "table": "offers", "groups": ["id"], "aggregate": "sum", "value": "fixed", "pivot": null });
    ws.ok("save_analysis", json!({ "saved": null, "name": "Sums", "spec": spec, "chart": false })).await;
    let reads = [
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", "fixed"] })),
        ("run_query", json!({ "workbook": wb, "sql": sql })),
        ("run_saved_query", json!({ "workbook": wb, "query": "Fixed" })),
        ("run_analysis", json!({ "workbook": wb, "analysis": "Sums" })),
    ];
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let mut failed = Vec::new();
    for (tool, args) in &reads {
        let open = leave_a_change_open(&server, &wb, &p).await;
        match tokio::time::timeout(PROMPT, mcp.tool(tool, args.clone())).await {
            Err(_) => failed.push(format!("{tool}: no answer within {PROMPT:?}: it waits for the commit")),
            Ok(v) if v["status"] == "running" => failed.push(format!("{tool}: became a job: it waits for the commit")),
            Ok(v) => {
                let mut rows = numbers(&v);
                rows.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap());
                if rows != offers(&[7.0]) || v["exact"] != false || v["details"]["outdated"].as_str().is_none_or(str::is_empty) {
                    failed.push(format!("{tool}: rows {rows:?}, exact {}, details {}", v["exact"], v["details"]));
                }
            }
        }
        open.close().await;
    }
    assert!(stale(&mut ws, p.report, 10, 10).await.contains(&(0, 1)), "B1 waited all the time");
    drop(held);
    assert!(failed.is_empty(), "{failed:#?}");
    server.stop().await;
}

/// Rows of Tables whose columns read no cell are none of that change's business.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_read_no_cell_are_exact_beside_a_change_that_is_not_committed() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    ws.ok("create_table_from_query", json!({ "name": "own", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "own", "name": "more", "formula": "=[@id]+7", "language": "sheet" })).await;
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let open = leave_a_change_open(&server, &wb, &p).await;
    for (tool, args, right) in [
        ("preview_table", json!({ "workbook": wb, "table": "own" }), offers(&[7.0])),
        ("run_query", json!({ "workbook": wb, "sql": "SELECT * FROM own ORDER BY id" }), offers(&[7.0])),
        ("run_query", json!({ "workbook": wb, "sql": "SELECT max(amount) AS m FROM sales" }), vec![vec![Some(500.0)]]),
        // The other columns of this Table read cells; the one shown does not.
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id"] }), offers(&[])),
    ] {
        let v = tokio::time::timeout(PROMPT, mcp.tool(tool, args.clone())).await.unwrap_or_else(|_| panic!("{tool} {args} waits for the commit"));
        assert_eq!((&numbers(&v), &v["exact"], says_not_final(&v)), (&right, &json!(true), false), "{tool} {args}: {v}");
    }
    open.close().await;
    assert!(stale(&mut ws, p.report, 10, 10).await.contains(&(0, 1)), "B1 waited all the time");
    drop(held);
    server.stop().await;
}

/// The reviewer of a proposal sees whether its evidence holds. Rows that go by a waiting cell can
/// be the same as they were and still change in a moment: the review says so, as it does for
/// sheet cells (`the_reviewer_is_told_that_evidence_still_waits`).
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_the_reviewer_is_told_that_rows_in_the_evidence_still_wait() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    // The query reads `sales` too, whose data the change moves: only such evidence is read again.
    let query = |column: &str| format!("SELECT id, {column} FROM offers WHERE (SELECT count(*) FROM sales) = 1000 ORDER BY id");
    let reads = |run: &str| {
        ["price", "fixed"].map(|c| [
            ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", c], "run": run })),
            ("run_query", json!({ "workbook": wb, "sql": query(c), "run": run })),
        ]).concat()
    };
    for (tool, args) in reads("before") {
        mcp.tool(tool, args).await;
    }
    let connection = read_receipts(&server, &wb).pop().unwrap()["connection"].as_str().unwrap().to_string();
    let h = server.state.controller.handle(&wb).unwrap();
    // The review page waits for the write slot, which this test holds: its check is asked for directly.
    let check = |run: &str| -> Vec<(String, String, String)> {
        use alephgrid_server::governance::premises::{evaluate, for_proposal};
        let (premises, _) = for_proposal(&server.state, &connection, run, &wb).unwrap();
        assert_eq!(premises.len(), 4, "each read is evidence");
        let checks = h.read_blocking(ReadFor::server(), |r| Ok(evaluate(&server.state, &wb, r, &premises))).unwrap();
        premises.iter().zip(checks).map(|(p, c)| (format!("{} {}", p.tool, p.request), c.status, c.reason)).collect()
    };
    for (what, status, reason) in check("before") {
        assert!(status == "holds" && !reason.contains("wait"), "nothing waits. {what}: {status}, {reason}");
    }
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for (tool, args) in reads("while") {
        mcp.read(&mut held, tool, args).await;
    }
    let mut silent = Vec::new();
    for run in ["before", "while"] {
        for (what, status, reason) in check(run) {
            if what.contains("price") {
                if status == "holds" && !reason.contains("wait") {
                    silent.push(format!("read {run} the cell waited, {what}: {status}, {reason}"));
                }
            } else if what.starts_with("preview_table") {
                // (A query counts every column of its Tables, so either answer is right for it.)
                assert!(status == "holds" && !reason.contains("wait"), "these rows go by no waiting cell. {what}: {status}, {reason}");
            }
        }
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(h);
    drop(held);
    assert!(silent.is_empty(), "the review calls this evidence good and does not say that it still waits: {silent:#?}");
    server.stop().await;
}

/// Some values never come to rest: a column that reads `RAND()` and a total over that column move
/// each other. The server cannot tell such a cell from one that is done in a moment. An agent that is only
/// told to read again would do it for ever, so each answer says which cell it is, and that it may
/// never settle. The wording around these is free.
#[tokio::test(flavor = "multi_thread")]
async fn issue_321_an_agent_is_told_which_cell_waits_and_that_it_may_never_settle() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    add_offers(&mut ws).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let mut failed = Vec::new();
    for (tool, args) in [
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", "price"] })),
        ("run_query", json!({ "workbook": wb, "sql": "SELECT id, price FROM offers" })),
    ] {
        for time in ["first", "second"] {
            let v = mcp.read(&mut held, tool, args.clone()).await;
            let why = v["details"]["outdated"].as_str().unwrap_or_default().to_string();
            let names = why.contains("Report") && why.replace('$', "").contains("B1");
            if !names || !why.contains("may never settle") {
                failed.push(format!("{tool}, {time} read: {why}"));
            }
        }
    }
    assert!(held.is_some(), "the cell waited all the time");
    // Beside an open change the cell is not known. The answer still must not send the agent back
    // without end.
    let open = leave_a_change_open(&server, &wb, &p).await;
    let args = json!({ "workbook": wb, "table": "offers", "columns": ["id", "fixed"] });
    match tokio::time::timeout(PROMPT, mcp.tool("preview_table", args)).await {
        Err(_) => failed.push("beside an open change: no answer".into()),
        Ok(v) => {
            let why = v["details"]["outdated"].as_str().unwrap_or_default().to_string();
            if why.is_empty() || (why.to_lowercase().contains("read again") && !["never settle", "keeps changing", "does not help"].iter().any(|s| why.contains(s))) {
                failed.push(format!("beside an open change: {why:?}"));
            }
        }
    }
    open.close().await;
    drop(held);
    assert!(failed.is_empty(), "{failed:#?}");
    server.stop().await;
}

// ------------------------------------------------------------------ older gaps, with their own issues

/// A formula over one Table takes a waiting cell as its condition. The cell is a formula over a
/// Table itself, so the mark of the other does not reach it, nor the rows that read it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "#394: a formula over a Table is not marked when its condition is a waiting cell"]
async fn issue_394_a_total_with_a_waiting_cell_as_its_condition_is_marked() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    ws.ok("create_table_from_query", json!({ "name": "small", "sql": "SELECT * FROM (VALUES (96, 1), (500, 2)) t(k, v)" })).await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 6, "column": 5, "value": "=SUMIFS(small[v],small[k],B1)" }] })).await;
    behind_f7(&server, &wb, &mut ws, &p, &mut mcp, 1.0, 2.0).await;
    server.stop().await;
}

/// A cell of a hidden sheet lies between a waiting cell and the one that is read.
#[tokio::test(flavor = "multi_thread")]
async fn issue_395_a_cell_behind_a_hidden_sheet_is_marked() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let calc = hidden_later(&mut ws, "=Report!B1*2").await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 6, "column": 5, "value": "=Calc!A1" }] })).await;
    settled(&mut ws, p.report).await;
    ws.ok("sheet_hide", json!({ "sheet": calc })).await;
    behind_f7(&server, &wb, &mut ws, &p, &mut mcp, 192.0, 1000.0).await;
    server.stop().await;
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

// ------------------------------------------------------------------ #393: a total on a hidden sheet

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

/// Rows of a Table whose columns read cells of a hidden sheet: one that waits itself, one behind a
/// waiting cell of a visible sheet, and one that is plain. While the first two wait, rows that show
/// them say so and name the cell; rows that show the plain one stay exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_rows_that_read_a_waiting_cell_of_a_hidden_sheet_are_marked() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let calc = hidden_later(&mut ws, "=MAX(sales[amount])").await;
    ws.ok("sheet_set", json!({ "sheet": calc, "inputs": [{ "row": 1, "column": 0, "value": "=Report!B1*2" }, { "row": 2, "column": 0, "value": "7" }] })).await;
    ws.ok("create_table_from_query", json!({ "name": "far", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    for (name, formula) in [("own", "=[@id]+Calc!$A$1"), ("behind", "=[@id]+Calc!$A$2"), ("plain", "=[@id]+Calc!$A$3")] {
        ws.ok("add_formula_column", json!({ "table": "far", "name": name, "formula": formula, "language": "sheet" })).await;
    }
    settled(&mut ws, p.report).await;
    ws.ok("sheet_hide", json!({ "sheet": calc })).await;
    let of = |column: &str| json!({ "workbook": wb, "table": "far", "columns": ["id", column] });
    let cases = [("own", "A1", 96.0, 500.0), ("behind", "A2", 192.0, 1000.0), ("plain", "A3", 7.0, 7.0)];
    for (column, _, earlier, _) in cases {
        let v = mcp.tool("preview_table", of(column)).await;
        assert_eq!((numbers(&v), &v["exact"]), (offers(&[earlier]), &json!(true)), "{column}, before the change: {v}");
    }
    let mut held = Some(change_and_hold(&server, &wb, p.view, "amount", "500", true).await);
    for (column, cell, earlier, _) in cases {
        let v = mcp.read(&mut held, "preview_table", of(column)).await;
        let why = v["details"]["outdated"].as_str().unwrap_or_default();
        assert_eq!((numbers(&v), &v["exact"]), (offers(&[earlier]), &json!(column == "plain")), "{column}, while cells wait: {v}");
        assert_eq!(why.contains(&format!("Calc!{cell}")), column != "plain", "{column}: {why:?}");
    }
    assert!(held.is_some(), "the cells waited all the time");
    drop(held);
    settled(&mut ws, p.report).await;
    for (column, _, _, new) in cases {
        let v = mcp.tool("preview_table", of(column)).await;
        assert_eq!((numbers(&v), &v["exact"]), (offers(&[new]), &json!(true)), "{column}, afterwards: {v}");
    }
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

/// Case B2, `SUM(sales[amount])*#REF!`: the file still says which cell was lost, and it holds 2. An agent is told
/// twice the total, and the workbook takes changes, also after the server was started again.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_lost_reference_of_060_is_told_and_refuses_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(50), include_str!("../../alephgrid-core/tests/fixtures/hidden060/B2.sql")).await;
    told_only(&mut mcp, &wb, "B2", "25500").await;
    takes_changes(&mut ws, "sales", "amount", "20", "One").await;
    told_only(&mut mcp, &wb, "B2", "25520").await;
    ws.close().await;
    server.stop().await;
    let server = governed(dir.path()).await;
    let mut ws = server.ws(&wb).await;
    takes_changes(&mut ws, "sales", "amount", "30", "Two").await;
    ws.ok("sheet_unhide", json!({ "name": "Calc" })).await;
    told_only(&mut agent(&server, &wb).await, &wb, "B2", "25540").await;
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

/// Case C: the anchor is gone and a row came in above. An error, or until then an answer that is not exact.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_a_dropped_anchor_of_060_is_not_told_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let (server, wb, mut ws, mut mcp) = from_060(dir.path(), "sales", &sales_060(50), include_str!("../../alephgrid-core/tests/fixtures/hidden060/C.sql")).await;
    told_only(&mut mcp, &wb, "B4", "#REF!").await;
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

/// F7 of `Report` goes from `earlier` to `new` with the largest amount. While that waits, neither
/// F7 nor rows that read it are passed off as exact.
async fn behind_f7(server: &TestServer, wb: &str, ws: &mut Ws, p: &Places, mcp: &mut Mcp, earlier: f64, new: f64) {
    ws.ok("create_table_from_query", json!({ "name": "far", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "far", "name": "all", "formula": "=[@id]+Report!$F$7", "language": "sheet" })).await;
    settled(ws, p.report).await;
    let reads = [
        ("read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "F7:F7" }), vec![vec![Some(earlier)]], vec![vec![Some(new)]]),
        ("preview_table", json!({ "workbook": wb, "table": "far" }), offers(&[earlier]), offers(&[new])),
    ];
    for (tool, args, earlier, _) in &reads {
        let v = mcp.tool(tool, args.clone()).await;
        assert_eq!((&numbers(&v), &v["exact"]), (earlier, &json!(true)), "{tool}, before the change: {v}");
    }
    let mut held = Some(change_and_hold(server, wb, p.view, "amount", "500", true).await);
    let mut failed = Vec::new();
    for (tool, args, _, new) in &reads {
        let v = mcp.read(&mut held, tool, args.clone()).await;
        failed.extend(silent(tool, &v, new));
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(held.take());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    for (tool, args, _, new) in &reads {
        loop {
            let v = mcp.tool(tool, args.clone()).await;
            if (&numbers(&v), &v["exact"]) == (new, &json!(true)) {
                break;
            }
            if std::time::Instant::now() > deadline {
                failed.push(format!("{tool}, 30 seconds after the change: {:?}, exact {}", numbers(&v), v["exact"]));
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

// ------------------------------------------------------------------ #321: what stays as it is

/// While cells wait, a Table that reads none of them is answered as before: one without
/// formulas, one with a formula of its own columns, and one that reads a cell which does not wait.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_read_no_waiting_cell_stay_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let (offers_sheet, _) = add_offers(&mut ws).await;
    for (table, column, formula) in [("plain", None, ""), ("own", Some("twice"), "=[@id]*2"), ("still", Some("fixed"), "=[@id]+Report!$B$2")] {
        ws.ok("create_table_from_query", json!({ "name": table, "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
        if let Some(name) = column {
            ws.ok("add_formula_column", json!({ "table": table, "name": name, "formula": formula, "language": "sheet" })).await;
        }
    }
    let mut asked = vec![("read_range", json!({ "workbook": wb, "sheet": offers_sheet, "range": "A2:A6" }))];
    for table in ["plain", "own", "still"] {
        let (sheet, _) = placed(&mut ws, table).await;
        asked.push(("preview_table", json!({ "workbook": wb, "table": table })));
        asked.push(("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "A1:B6" })));
        asked.push(("run_query", json!({ "workbook": wb, "sql": format!("SELECT * FROM {table} ORDER BY id") })));
    }
    let mut before = Vec::new();
    for (tool, args) in &asked {
        before.push(mcp.read(&mut None, tool, args.clone()).await);
    }
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for ((tool, args), before) in asked.iter().zip(&before) {
        let now = mcp.read(&mut held, tool, args.clone()).await;
        assert_eq!(now["exact"], true, "{tool} {args}: {now}");
        assert_eq!(lasting(&now), lasting(before), "{tool} {args}");
    }
    assert!(held.is_some(), "none of these reads waited for the results");
    drop(held);
    server.stop().await;
}

/// Two columns read two cells and one of those waits. A read that shows, filters and sorts by the
/// other column alone is final: to call it not exact would send the agent back for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_column_that_reads_another_cell_stays_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    let (sheet, _) = add_offers(&mut ws).await;
    let mut held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    for (tool, args) in [
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", "fixed"] })),
        ("preview_table", json!({ "workbook": wb, "table": "offers", "columns": ["id", "fixed"], "sort": [{ "column": "fixed" }], "filters": [{ "column": "fixed", "op": "gte", "value": 8 }] })),
        ("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "A2:B6" })),
    ] {
        let answer = mcp.read(&mut held, tool, args.clone()).await;
        assert_eq!((numbers(&answer), &answer["exact"]), (offers(&[7.0]), &json!(true)), "{tool} {args}: {answer}");
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    server.stop().await;
}

/// A person's grid keeps its form: the earlier rows, with the fields it had before. The cell itself
/// is marked where it stands.
#[tokio::test(flavor = "multi_thread")]
async fn the_grid_of_such_a_table_shows_what_it_showed_before() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, _mcp) = start(&server).await;
    let (_, view) = add_offers(&mut ws).await;
    let fetch = json!({ "view_id": view, "row_start": 0, "row_count": 5 });
    let before = ws.ok("fetch", fetch.clone()).await;
    assert_eq!(numbers(&before), offers(&[7.0, 96.0]), "{before}");
    let held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
    let now = ws.ok("fetch", fetch.clone()).await;
    assert_eq!((numbers(&now), keys(&now)), (offers(&[7.0, 96.0]), keys(&before)), "{now}");
    drop(held);
    settled(&mut ws, p.report).await;
    let after = ws.ok("fetch", fetch).await;
    assert_eq!((numbers(&after), keys(&after)), (offers(&[7.0, 500.0]), keys(&before)), "{after}");
    server.stop().await;
}

/// `RAND()` gives another number at each calculation, but its cell waits for nothing. Rows that
/// read it belong to the number the sheet shows at that revision, and they are exact: were they
/// marked, they would be marked for ever.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_read_a_cell_with_a_random_number_are_exact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut ws, p, mut mcp) = start(&server).await;
    ws.ok("sheet_set", json!({ "sheet": p.report, "inputs": [{ "row": 7, "column": 6, "value": "=RAND()" }] })).await;
    ws.ok("create_table_from_query", json!({ "name": "lots", "sql": "SELECT i AS id FROM range(1, 6) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "lots", "name": "drawn", "formula": "=[@id]+Report!$G$8", "language": "sheet" })).await;
    let mut held = None;
    for when in ["nothing waits", "other cells wait"] {
        if when == "other cells wait" {
            held = largest_becomes_500(&server, &wb, &mut ws, &p).await;
        }
        let cell = mcp.read(&mut held, "read_sheet", json!({ "workbook": wb, "sheet": "Report", "range": "G8:G8" })).await;
        let rows = mcp.read(&mut held, "preview_table", json!({ "workbook": wb, "table": "lots" })).await;
        assert_eq!((&cell["exact"], &rows["exact"]), (&json!(true), &json!(true)), "{when}: {rows}");
        assert_eq!(cell["receipt"]["revision"], rows["receipt"]["revision"], "{when}");
        let shown = numbers(&cell)[0][0].unwrap();
        for (row, id) in numbers(&rows).iter().zip(1..) {
            assert!((row[1].unwrap() - id as f64 - shown).abs() < 1e-6, "{when}: the cell shows {shown}, the row {row:?}");
        }
    }
    assert!(held.is_some(), "the cell waited all the time");
    drop(held);
    server.stop().await;
}

// ------------------------------------------------------------------ #393: data tables that are marked

/// On `Plan`, in A3:B5, `A1` times ten plus `B1` for the values 1 and 2 of `A1`: the results 110 and 120
/// are in B4:B5, and D1 adds them up. `offers[price]` is `id` (1 to 3) plus D1.
async fn planned(ws: &mut Ws) -> u64 {
    ws.ok("sheet_create", json!({ "name": "Plan" })).await;
    let plan = plan_of(ws).await;
    let cell = |row: u32, column: u32, value: &str| json!({ "row": row, "column": column, "value": value });
    ws.ok("sheet_set", json!({ "sheet": plan, "inputs": [cell(0, 0, "7"), cell(0, 1, "100"), cell(2, 1, "=A1*10+B1"), cell(3, 0, "1"), cell(4, 0, "2")] })).await;
    let area = json!({ "row": 2, "column": 0, "rows": 3, "columns": 2 });
    ws.ok("sheet_data_table_set", json!({ "sheet": plan, "table": { "area": area, "column_input": { "row": 0, "column": 0 } } })).await;
    ws.ok("sheet_set", json!({ "sheet": plan, "inputs": [cell(0, 3, "=B4+B5")] })).await;
    plan
}

async fn plan_of(ws: &mut Ws) -> u64 {
    let sheets = ws.ok("sheets", json!({})).await;
    sheets.as_array().unwrap().iter().find(|s| s["name"] == "Plan").expect("the sheet Plan")["index"].as_u64().unwrap()
}

/// Close the workbook, change its file and open it again.
async fn with_the_file(server: TestServer, dir: &std::path::Path, wb: &str, change: &str) -> TestServer {
    server.stop().await;
    let file = files_under(dir).into_iter().find(|p| p.extension().is_some_and(|e| e == "duckdb") && p.to_string_lossy().contains(wb)).unwrap();
    let file = duckdb::Connection::open(&file).unwrap();
    file.execute_batch(change).unwrap();
    drop(file);
    governed(dir).await
}

/// `B1` becomes 200, so D1 is 430 and the prices are 431 to 433. The results of the data table are still
/// those of before, and marked: it is too slow to follow, or the file could not be checked. No total over
/// a Table waits. The agent is told the same of the rows as of the cell.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_rows_that_go_by_a_marked_data_table_are_not_passed_off_as_exact() {
    let mut failed = Vec::new();
    for case in ["too slow to follow", "the file could not be checked"] {
        let dir = tempfile::tempdir().unwrap();
        let server = governed(dir.path()).await;
        let wb = server.create_workbook("Plan").await;
        let mut ws = server.ws(&wb).await;
        planned(&mut ws).await;
        ws.ok("create_table_from_query", json!({ "name": "offers", "sql": "SELECT i AS id FROM range(1, 4) t(i)" })).await;
        ws.ok("add_formula_column", json!({ "table": "offers", "name": "price", "formula": "=[@id]+Plan!$D$1", "language": "sheet" })).await;
        let (sheet, _) = placed(&mut ws, "offers").await;
        ws.close().await;
        // The second hides the data table from the change, then breaks a step so that the check fails.
        let before = match case {
            "too slow to follow" => r#"UPDATE _rf_meta SET value = replace(value, '"stale":false', '"stale":true') WHERE starts_with(key, 'sheet_data_tables:')"#,
            _ => "UPDATE _rf_meta SET key = 'away:' || key WHERE starts_with(key, 'sheet_data_tables:')",
        };
        let mut server = with_the_file(server, dir.path(), &wb, before).await;
        let mut ws = server.ws(&wb).await;
        let plan = plan_of(&mut ws).await;
        ws.ok("sheet_set", json!({ "sheet": plan, "inputs": [{ "row": 0, "column": 1, "value": "200" }] })).await;
        if case != "too slow to follow" {
            ws.close().await;
            let broken = r#"UPDATE _rf_meta SET key = substr(key, 6) WHERE starts_with(key, 'away:');
                DELETE FROM _rf_meta WHERE key = 'shown_rows';
                INSERT INTO _rf_meta (key, value) VALUES ('shown_rows', '[]');
                ALTER TABLE _rf_steps ALTER COLUMN parts DROP NOT NULL;
                INSERT INTO _rf_steps BY NAME SELECT 1000 AS step, 'local' AS actor, 'sheet_set' AS op, 'edit' AS label, 1798689415519 AS at_ms, [1] AS flips, 1 AS last, true AS done,
                    NULL AS parts, '{"moved":[],"settings":[],"formulas":false}' AS sheets, 0 AS rows_kept, 0 AS cells_kept"#;
            server = with_the_file(server, dir.path(), &wb, broken).await;
        }
        let mut mcp = agent(&server, &wb).await;
        let cell = mcp.read(&mut None, "read_range", json!({ "workbook": wb, "sheet": "Plan", "range": "D1:D1" })).await;
        assert!(numbers(&cell) == [[Some(230.0)]] && says_not_final(&cell), "{case}: the cell itself is marked: {cell}");
        let right: Vec<_> = (1..=3).map(|id| vec![Some(id as f64), Some(id as f64 + 430.0)]).collect();
        let reads = [
            ("preview_table", json!({ "workbook": wb, "table": "offers", "limit": 100 }), right.clone()),
            ("run_query", json!({ "workbook": wb, "sql": "SELECT id, price FROM offers ORDER BY id" }), right.clone()),
            ("run_query", json!({ "workbook": wb, "sql": "SELECT sum(price) AS total FROM offers" }), vec![vec![Some(1296.0)]]),
            ("read_range", json!({ "workbook": wb, "sheet": sheet, "range": "A2:B4" }), right),
        ];
        for (tool, args, right) in reads {
            let answer = mcp.read(&mut None, tool, args.clone()).await;
            failed.extend(silent(&format!("{case}: {tool} {args}"), &answer, &right));
        }
        server.stop().await;
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// More formulas than are looked at to tell what reads what, and one small data table. What an agent reads
/// of the other formulas is exact, after a change and in a file that arrives with the data table marked.
#[tokio::test(flavor = "multi_thread")]
async fn issue_393_one_data_table_does_not_make_a_large_workbook_inexact() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let wb = server.create_workbook("Large").await;
    let mut ws = server.ws(&wb).await;
    let plan = planned(&mut ws).await;
    // F1 to F300100, each its row and H1.
    ws.ok("sheet_set", json!({ "sheet": plan, "inputs": [{ "row": 0, "column": 7, "value": "1000" }, { "row": 0, "column": 5, "value": "=ROW()+$H$1" }] })).await;
    // In three parts: one fill of 300,100 rows can run past the 30 seconds of a request on a slow machine
    // (seen twice on the Windows check). Each part starts at the last filled row.
    for (row, rows) in [(0, 100_100), (100_099, 100_001), (200_099, 100_001)] {
        ws.ok("sheet_fill", json!({ "sheet": plan, "area": { "row": row, "column": 5, "rows": rows, "columns": 1 }, "direction": "down" })).await;
    }
    ws.ok("sheet_set", json!({ "sheet": plan, "inputs": [{ "row": 0, "column": 7, "value": "2000" }] })).await;
    let mut mcp = agent(&server, &wb).await;
    let args = json!({ "workbook": wb, "sheet": "Plan", "range": "F1:F3" });
    let right = json!([["2001"], ["2002"], ["2003"]]);
    let changed = mcp.read(&mut None, "read_range", args.clone()).await;
    assert_eq!(numbers(&changed), numbers(&json!({ "rows": right })), "{changed}");
    ws.close().await;
    let server = with_the_file(server, dir.path(), &wb, r#"UPDATE _rf_meta SET value = replace(value, '"stale":false', '"stale":true') WHERE starts_with(key, 'sheet_data_tables:')"#).await;
    let opened = agent(&server, &wb).await.read(&mut None, "read_range", args).await;
    assert_eq!(numbers(&opened), numbers(&json!({ "rows": right })), "{opened}");
    assert_eq!([&changed["exact"], &opened["exact"]], [&json!(true), &json!(true)], "after a change, and in a file that arrives so: {changed} {opened}");
    server.stop().await;
}

// ------------------------------------------- #443: a data table that cannot follow through a Table formula

/// In `Calc!I1:J3`, for 100 and 900 in `A1`: 1200 and 2800. Then `D1` begins to read the Table with `A1`,
/// and right would be 900 and 100, which a data table cannot work out. The results stay, and an agent is
/// told of every read over them that they are not final; of `F1:G1` beside them it is not. The same after
/// *Recalculate* and when the workbook was opened again.
#[tokio::test(flavor = "multi_thread")]
async fn issue_443_a_data_table_that_cannot_follow_is_not_passed_off_as_exact() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = governed(dir.path()).await;
    let wb = server.create_workbook("What if").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "big", "sql": "SELECT i AS k, 1.0::DOUBLE AS amount FROM range(1, 1001) r(i)" })).await;
    ws.ok("sheet_create", json!({ "name": "Calc" })).await;
    let sheets = ws.ok("sheets", json!({})).await;
    let calc = sheets.as_array().unwrap().iter().find(|s| s["name"] == "Calc").unwrap()["index"].as_u64().unwrap();
    let cell = |row: u32, column: u32, value: &str| json!({ "row": row, "column": column, "value": value });
    let inputs = [cell(0, 0, "0"), cell(0, 3, "=$A$1*2+SUM(big[amount])"), cell(0, 9, "=D1"), cell(1, 8, "100"), cell(2, 8, "900"), cell(0, 5, "5"), cell(0, 6, "=F1*2")];
    ws.ok("sheet_set", json!({ "sheet": calc, "inputs": inputs })).await;
    ws.ok("sheet_data_table_set", json!({ "sheet": calc, "table": { "area": { "row": 0, "column": 8, "rows": 3, "columns": 2 }, "column_input": { "row": 0, "column": 0 } } })).await;
    ws.ok("create_table_from_query", json!({ "name": "offers", "sql": "SELECT i AS id FROM range(1, 4) t(i)" })).await;
    ws.ok("add_formula_column", json!({ "table": "offers", "name": "price", "formula": "=[@id]+Calc!$J$2", "language": "sheet" })).await;
    let results = json!({ "workbook": wb, "sheet": "Calc", "range": "J2:J3" });
    let query = json!({ "workbook": wb, "sql": "SELECT sum(price) AS total FROM offers" });
    let mut mcp = agent(&server, &wb).await;
    for (tool, args) in [("read_range", &results), ("run_query", &query)] {
        let before = mcp.read(&mut None, tool, args.clone()).await;
        assert_eq!(before["exact"], true, "before the change, {tool}: {before}");
    }
    ws.ok("sheet_set", json!({ "sheet": calc, "inputs": [cell(0, 3, "=SUMIFS(big[amount],big[k],\">\"&$A$1)")] })).await;

    let mut failed = Vec::new();
    for when in ["changed", "recalculated", "opened again"] {
        if when == "recalculated" {
            ws.ok("sheet_data_tables_recalculate", json!({ "sheet": calc })).await;
        }
        if when == "opened again" {
            ws.close().await;
            server = with_the_file(server, dir.path(), &wb, "SELECT 1").await;
            ws = server.ws(&wb).await;
            mcp = agent(&server, &wb).await;
        }
        for (tool, args) in [("read_sheet", json!({ "workbook": wb, "sheet": "Calc", "range": "I1:J3" })), ("read_range", results.clone()), ("run_query", query.clone())] {
            let answer = mcp.read(&mut None, tool, args).await;
            let text = answer.to_string();
            // 3 times 1200, and 1 + 2 + 3.
            let kept = if tool == "run_query" { text.contains("3606") } else { text.contains("1200") && text.contains("2800") };
            if answer["exact"] != false || !kept {
                failed.push(format!("{when}: {tool}: {answer}"));
            }
        }
        let beside = mcp.read(&mut None, "read_range", json!({ "workbook": wb, "sheet": "Calc", "range": "F1:G1" })).await;
        if beside["exact"] != true {
            failed.push(format!("{when}: F1:G1 has nothing to do with it: {beside}"));
        }
        let told = ws.ok("sheet_data_tables", json!({ "sheet": calc })).await;
        if !told[0]["reason"].as_str().is_some_and(|why| why.contains("Calc!D1 reads a Table")) {
            failed.push(format!("{when}: the list of data tables gives no reason: {told}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
    server.stop().await;
}
