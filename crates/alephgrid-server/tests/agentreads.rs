//! What an agent may rely on after it read sheet cells: every cell it asked for is in the answer,
//! or the answer says how far it got (issue #294); and what it read is evidence for what it
//! proposes, whichever tool read it (issue #295). Expected values are worked out by hand from the
//! data each test writes.

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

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

    /// A tool's structured result; panics on a tool error. A read that became a job is followed
    /// to its end.
    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let mut out = self.tool_value(name, args).await;
        for _ in 0..1200 {
            assert_eq!(out["isError"], false, "{name}: {out}");
            let v = &out["structuredContent"];
            if v["status"] != "running" {
                return v.clone();
            }
            let job = v["job"].clone();
            tokio::time::sleep(Duration::from_millis(50)).await;
            out = self.tool_value("job_status", json!({ "job": job })).await;
        }
        panic!("{name} does not end: {out}");
    }
}

/// A server that shows the proposal tools, without a daily limit on what agents read.
async fn governed(dir: &std::path::Path) -> TestServer {
    TestServer::start_with(dir, |c| {
        c.features = vec!["governance".into()];
        c.agent_read_rows_per_day = 0;
        c.agent_read_bytes_per_day = 0;
    })
    .await
}

async fn agent(server: &TestServer, wb: &str) -> Mcp {
    let (status, created) = server.send(reqwest::Method::POST, "/api/agents", Some(json!({ "name": "Test agent", "workbooks": [wb], "days": 7 }))).await;
    assert_eq!(status, 200, "{created}");
    Mcp { url: server.url("/mcp"), token: created["secret"].as_str().unwrap().to_string(), http: server.http.clone(), next: 0 }
}

/// A new sheet's index.
async fn new_sheet(ws: &mut Ws, name: &str) -> u64 {
    ws.ok("sheet_create", json!({ "name": name })).await;
    ws.ok("sheets", json!({})).await.as_array().unwrap().iter().find(|s| s["name"] == name).expect("the new sheet")["index"].as_u64().unwrap()
}

/// The index and the name of the sheet the Table `t` is on.
async fn table_sheet(ws: &mut Ws) -> (u64, String) {
    let sheets = ws.ok("sheets", json!({})).await;
    let s = sheets.as_array().unwrap().iter().find(|s| s["tables"].as_array().into_iter().flatten().any(|t| t["name"] == "t")).expect("the Table t is on a sheet");
    (s["index"].as_u64().unwrap(), s["name"].as_str().unwrap().to_string())
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

// ------------------------------------------------------------------ #294: every cell, or how far

/// A rectangle of cells: first row, first column, last row, last column, counted from 0.
type Cells = (u32, u32, u32, u32);

const B: u32 = 1;
const Z: u32 = 25;
const CU: u32 = 98;
const CV: u32 = 99;
const ALL: u32 = 999;

fn address((r0, c0, r1, c1): Cells) -> String {
    let letters = alephgrid_core::sheets::column_name;
    format!("{}{}:{}{}", letters(c0), r0 + 1, letters(c1), r1 + 1)
}

/// The number written in a cell: each cell has its own, and none is empty.
fn number(row: u32, column: u32) -> String {
    (column as u64 * 100_000 + row as u64 + 1).to_string()
}

/// Write its number in every cell of the rectangles.
async fn write(ws: &mut Ws, sheet: u64, parts: &[Cells]) {
    for (r0, c0, r1, c1) in parts {
        let inputs: Vec<Value> = (*r0..=*r1).flat_map(|r| (*c0..=*c1).map(move |c| json!({ "row": r, "column": c, "value": number(r, c) }))).collect();
        for some in inputs.chunks(1000) {
            ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": some })).await;
        }
    }
}

/// A workbook with the sheet `Wide`, the given cells written, and an agent's connection.
async fn wide(server: &TestServer, parts: &[Cells]) -> (String, Mcp) {
    let wb = server.create_workbook("Wide").await;
    let mut ws = server.ws(&wb).await;
    let sheet = new_sheet(&mut ws, "Wide").await;
    write(&mut ws, sheet, parts).await;
    let mcp = agent(server, &wb).await;
    ws.close().await;
    (wb, mcp)
}

/// One read and all rows of its result, page by page.
async fn read_pages(mcp: &mut Mcp, tool: &str, wb: &str, sheet: &str, range: &str) -> (Value, Vec<Vec<String>>) {
    let answer = mcp.tool(tool, json!({ "workbook": wb, "sheet": sheet, "range": range })).await;
    let mut rows: Vec<Vec<String>> = Vec::new();
    loop {
        let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"], "offset": rows.len() })).await;
        assert_eq!(page["truncated"], answer["truncated"], "{tool} {range}: a page and the first answer say the same");
        let more = page["rows"].as_array().unwrap();
        rows.extend(more.iter().map(|r| r.as_array().unwrap().iter().map(text_of).collect::<Vec<_>>()));
        if page["more"] != true {
            break;
        }
        assert!(!more.is_empty(), "{tool} {range}: a page without rows says there is more");
    }
    (answer, rows)
}

/// The contract of the issue. A read gives every cell with the value `right` has for it. Or it is
/// cut short: then it says so (`truncated`, and not `exact`), holds only rows it really read, and
/// `rows_in_result` tells how many, so that a read from the row after them gives the rest. The
/// rest is asked for here until all of it came. An empty cell in place of a value never passes.
async fn gives_every_cell(mcp: &mut Mcp, tool: &str, wb: &str, sheet: &str, asked: Cells, right: impl Fn(u32, u32) -> String) {
    let (mut r0, c0, r1, c1) = asked;
    for _ in 0..100 {
        let range = address((r0, c0, r1, c1));
        let (answer, rows) = read_pages(mcp, tool, wb, sheet, &range).await;
        for (i, row) in rows.iter().enumerate() {
            for column in c0..=c1 {
                let (r, shown) = (r0 + i as u32, &row[(column - c0) as usize]);
                assert_eq!(shown, &right(r, column), "{tool} {range}: row {}, column {}. The answer said exact: {}, truncated: {}", r + 1, column + 1, answer["exact"], answer["truncated"]);
            }
        }
        let wanted = (r1 - r0 + 1) as usize;
        assert_eq!(answer["rows_in_result"], json!(rows.len()), "{tool} {range}");
        if answer["truncated"] != true {
            assert_eq!((rows.len(), &answer["exact"]), (wanted, &json!(true)), "{tool} {range}: a read that is not cut short is whole and exact");
            return;
        }
        assert_ne!(answer["exact"], true, "{tool} {range}: a read that was cut short is not exact");
        assert!(!rows.is_empty() && rows.len() < wanted, "{tool} {range}: {} of {wanted} rows, and it says it was cut short", rows.len());
        r0 += rows.len() as u32;
    }
    panic!("{tool} {}: the rest never came", address(asked));
}

/// One column far to the right, as many cells as a read may have.
#[tokio::test(flavor = "multi_thread")]
async fn read_sheet_gives_every_cell_of_a_column_far_to_the_right() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 4999, CV)]).await;
    gives_every_cell(&mut mcp, "read_sheet", &wb, "Wide", (0, CV, 4999, CV), number).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn read_range_gives_every_cell_of_a_column_far_to_the_right() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 4999, CV)]).await;
    gives_every_cell(&mut mcp, "read_range", &wb, "Wide", (0, CV, 4999, CV), number).await;
    server.stop().await;
}

/// One row more than came back whole: the smallest range of the issue.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_row_of_a_read_is_not_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 2500, CV)]).await;
    for tool in ["read_sheet", "read_range"] {
        gives_every_cell(&mut mcp, tool, &wb, "Wide", (0, CV, 2500, CV), number).await;
    }
    server.stop().await;
}

/// The further right, the fewer rows came back: at column 1,000 only 250.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_at_column_1000_gives_every_cell() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, ALL, 999, ALL)]).await;
    assert_eq!(address((0, ALL, 999, ALL)), "ALL1:ALL1000");
    for tool in ["read_sheet", "read_range"] {
        gives_every_cell(&mut mcp, tool, &wb, "Wide", (0, ALL, 999, ALL), number).await;
    }
    server.stop().await;
}

/// The empty rows are not among the 100 rows of the first answer. An agent that fetches a later
/// page sees that page alone: the page has the values, or it says that the result was cut short.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_page_has_the_values_or_says_the_read_was_cut_short() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 4999, CV)]).await;
    let last = number(4999, CV);
    for tool in ["read_sheet", "read_range"] {
        let answer = mcp.tool(tool, json!({ "workbook": wb, "sheet": "Wide", "range": "CV1:CV5000" })).await;
        let page = mcp.tool("fetch_result", json!({ "handle": answer["handle"], "offset": 4999 })).await;
        assert!(page["truncated"] == true || page["rows"] == json!([[last]]), "{tool}: row 5,000 holds {last}: {page}");
    }
    server.stop().await;
}

/// `verify_result` computes the read again. The same gap twice is no proof.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_left_cells_out_is_not_verified() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 4999, CV)]).await;
    for tool in ["read_sheet", "read_range"] {
        let (answer, rows) = read_pages(&mut mcp, tool, &wb, "Wide", "CV1:CV5000").await;
        let whole = rows.len() == 5000 && rows.iter().enumerate().all(|(i, r)| r[0] == number(i as u32, CV));
        let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
        if whole {
            assert_eq!(v["verified"], true, "{tool}: every cell is there: {v}");
        } else {
            // An answer that says it was cut short may be verified as what it says it is.
            assert!(v["verified"] != true || answer["truncated"] == true, "{tool}: cells are missing, nothing said so, and it is verified: {v}");
        }
    }
    server.stop().await;
}

/// The receipt of the answer and the one in the ledger count the rows that were read, not rows
/// that were filled up with nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_receipt_of_a_read_counts_the_rows_it_really_read() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 4999, CV)]).await;
    for tool in ["read_sheet", "read_range"] {
        let (answer, rows) = read_pages(&mut mcp, tool, &wb, "Wide", "CV1:CV5000").await;
        let read = rows.iter().enumerate().filter(|(i, r)| r[0] == number(*i as u32, CV)).count();
        let receipt = &answer["receipt"];
        assert_eq!((&receipt["rows"], &receipt["truncated"]), (&json!(read), &json!(read < 5000)), "{tool}: {read} of 5,000 rows were read: {receipt}");
        let kept = alephgrid_server::governance::ledger::entries(&server.state.auth.store, 0, 10_000).unwrap().into_iter().rfind(|r| r.kind == "read").expect("a read writes a receipt");
        let kept: Value = serde_json::from_str(&kept.body).unwrap();
        assert_eq!((&kept["handle"], &kept["rows"]), (&answer["handle"], &json!(read)), "{tool}: {kept}");
    }
    server.stop().await;
}

/// A Table far to the right, in a range longer than what came back of ordinary cells there. Its
/// records are read apart from them and are whole today; a cut must not lose them unsaid.
#[tokio::test(flavor = "multi_thread")]
async fn read_range_gives_every_record_of_a_table_far_to_the_right() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let wb = server.create_workbook("Far").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i AS n FROM range(3000) r(i)" })).await;
    let (sheet, name) = table_sheet(&mut ws).await;
    ws.ok("sheet_insert_columns", json!({ "sheet": sheet, "at": 0, "count": CV })).await;
    let mut mcp = agent(&server, &wb).await;
    let right = |row: u32, _: u32| if row == 0 { "n".to_string() } else { (row - 1).to_string() };
    gives_every_cell(&mut mcp, "read_range", &wb, &name, (0, CV, 3000, CV), right).await;
    ws.close().await;
    server.stop().await;
}

/// The ranges that come back whole today keep their answer: exact, not cut short, verified.
#[tokio::test(flavor = "multi_thread")]
async fn ranges_that_are_whole_today_are_answered_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, B, 4999, B), (0, Z, 4999, Z), (15_000, Z, 19_999, Z), (0, CU, 2499, CU), (0, CV, 4999, CV)]).await;
    let ranges = [
        ("B1:B5000", (0, B, 4999, B)),
        ("Z1:Z5000", (0, Z, 4999, Z)),
        ("CV1:CV2500", (0, CV, 2499, CV)),
        ("CV2501:CV5000", (2500, CV, 4999, CV)),
        ("CU1:CV2500", (0, CU, 2499, CV)),
        ("Z15001:Z20000", (15_000, Z, 19_999, Z)),
    ];
    for (range, cells) in ranges {
        let (r0, c0, r1, c1) = cells;
        assert_eq!(address(cells), range);
        let right: Vec<Vec<String>> = (r0..=r1).map(|r| (c0..=c1).map(|c| number(r, c)).collect()).collect();
        for (tool, details) in [("read_sheet", json!({ "formulas": [] })), ("read_range", json!({ "formulas": [], "first_row": r0 + 1 }))] {
            let (answer, rows) = read_pages(&mut mcp, tool, &wb, "Wide", range).await;
            assert!(rows == right, "{tool} {range}: the values that were written");
            assert_eq!((&answer["exact"], &answer["truncated"]), (&json!(true), &json!(false)), "{tool} {range}");
            assert_eq!((&answer["rows_in_result"], &answer["rows_shown"], &answer["details"]), (&json!(right.len()), &json!(100), &details), "{tool} {range}");
            assert_eq!((&answer["receipt"]["rows"], &answer["receipt"]["truncated"]), (&json!(right.len()), &json!(false)), "{tool} {range}");
            let mut fields: Vec<&str> = answer.as_object().unwrap().keys().map(String::as_str).collect();
            fields.sort_unstable();
            assert_eq!(fields, ["columns", "details", "exact", "handle", "next", "premise", "receipt", "rows", "rows_in_result", "rows_shown", "truncated"], "{tool} {range}");
            let v = mcp.tool("verify_result", json!({ "handle": answer["handle"] })).await;
            assert_eq!(v["verified"], true, "{tool} {range}: {v}");
        }
    }
    server.stop().await;
}

/// Empty cells are still empty cells: past the last filled row a read is whole and exact.
#[tokio::test(flavor = "multi_thread")]
async fn cells_nobody_filled_are_read_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 9, CV)]).await;
    let right = |row: u32, column: u32| if row < 10 { number(row, column) } else { String::new() };
    for tool in ["read_sheet", "read_range"] {
        gives_every_cell(&mut mcp, tool, &wb, "Wide", (0, CV, 2499, CV), right).await;
        let (answer, rows) = read_pages(&mut mcp, tool, &wb, "Wide", "CV1:CV2500").await;
        assert_eq!((rows.len(), &answer["exact"], &answer["truncated"]), (2500, &json!(true), &json!(false)), "{tool}");
    }
    server.stop().await;
}

/// More cells than a read may have are refused, with the number asked for and the limit.
#[tokio::test(flavor = "multi_thread")]
async fn too_many_cells_are_still_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = governed(dir.path()).await;
    let (wb, mut mcp) = wide(&server, &[(0, CV, 9, CV)]).await;
    for tool in ["read_sheet", "read_range"] {
        for (range, cells) in [("A1:CV5000", "500000"), ("Z1:Z20000", "20000")] {
            let out = mcp.tool_value(tool, json!({ "workbook": wb, "sheet": "Wide", "range": range })).await;
            assert_eq!(out["isError"], true, "{tool} {range}: {out}");
            let said = out["structuredContent"]["error"].as_str().unwrap();
            assert!(said.contains(&format!("{cells} cells asked for; read at most 5000 at a time")), "{tool} {range}: {said}");
        }
    }
    server.stop().await;
}

// ------------------------------------------------------------------ #295: what was read is evidence

/// A workbook where an agent reads cells and proposes changes of the Table `t`.
struct Desk {
    server: TestServer,
    wb: String,
    ws: Ws,
    mcp: Mcp,
    /// The ordinary sheet `Notes`: 10 in A1.
    notes: u64,
    /// The sheet with `t` in column A (n is 0 to 19) and, beside it, 5 in D2.
    sheet: u64,
    sheet_name: String,
    /// Counts the changes and the runs, so that each is a new one.
    step: u32,
}

/// What a person changes after the agent's read.
#[derive(Clone, Copy)]
enum Change {
    /// `Notes!A1`.
    Note,
    /// D2, beside the Table.
    Beside,
    /// The record in row 3 of the Table's sheet.
    Record,
    /// A cell of `Notes` and one beside the Table that nobody read, and a record further down.
    Elsewhere,
}

/// The two proposals of the issue: a change by SQL, and new rows. Each is told by its number.
const PROPOSALS: [(&str, u32); 2] = [("propose_sql_change", 100), ("propose_append_rows", 200)];

impl Desk {
    async fn new(dir: &std::path::Path) -> Desk {
        let server = governed(dir).await;
        let wb = server.create_workbook("Desk").await;
        let mut ws = server.ws(&wb).await;
        ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i::INTEGER AS n FROM range(20) r(i)" })).await;
        let notes = new_sheet(&mut ws, "Notes").await;
        let (sheet, sheet_name) = table_sheet(&mut ws).await;
        ws.ok("sheet_set", json!({ "sheet": notes, "inputs": [{ "row": 0, "column": 0, "value": "10" }] })).await;
        ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 1, "column": 3, "value": "5" }] })).await;
        let mcp = agent(&server, &wb).await;
        Desk { server, wb, ws, mcp, notes, sheet, sheet_name, step: 0 }
    }

    async fn stop(self) {
        self.ws.close().await;
        self.server.stop().await;
    }

    /// The agent reads in a run of its own; the run's name.
    async fn read(&mut self, tool: &str, sheet: &str, range: &str) -> String {
        self.step += 1;
        let run = format!("task-{}", self.step);
        self.mcp.tool(tool, json!({ "workbook": self.wb, "sheet": sheet, "range": range, "run": run })).await;
        run
    }

    async fn change(&mut self, what: Change) {
        self.step += 1;
        let value = 1000 + self.step;
        let mut cells = Vec::new();
        match what {
            Change::Note => cells.push((self.notes, 0, 0)),
            Change::Beside => cells.push((self.sheet, 1, 3)),
            // n = 1 at first, then what this wrote before.
            Change::Record => {
                self.ws.ok("sql_change", json!({ "sql": format!("UPDATE t SET n = {value} WHERE n = 1 OR n BETWEEN 1000 AND 1999") })).await;
            }
            Change::Elsewhere => {
                cells.extend([(self.notes, 8, 5), (self.sheet, 8, 5)]);
                self.ws.ok("sql_change", json!({ "sql": format!("UPDATE t SET n = {} WHERE n = 15 OR n BETWEEN 2000 AND 2999", value + 1000) })).await;
            }
        }
        for (sheet, row, column) in cells {
            self.ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": row, "column": column, "value": value.to_string() }] })).await;
        }
    }

    /// The proposal's whole result, refused or not.
    async fn propose(&mut self, tool: &str, number: u32, run: &str) -> Value {
        let args = if tool == "propose_sql_change" {
            json!({ "workbook": self.wb, "sql": format!("UPDATE t SET n = {number} WHERE n = 10"), "title": "Change one number", "run": run })
        } else {
            json!({ "workbook": self.wb, "table": "t", "columns": ["n"], "rows": [[number]], "title": "Add one number", "run": run })
        };
        self.mcp.tool_value(tool, args).await
    }

    /// How many records have the number a proposal writes.
    async fn written(&mut self, number: u32) -> Value {
        self.ws.ok("query", json!({ "sql": format!("SELECT count(*) AS n FROM t WHERE n = {number}") })).await["rows"][0][0].clone()
    }

    /// The change as the person who reviews it sees it.
    async fn reviewed(&self, changeset: &str) -> Value {
        let (status, view) = self.server.get(&format!("/api/workbooks/{}/changesets/{changeset}", self.wb)).await;
        assert_eq!(status, 200, "{view}");
        view
    }

    async fn approve(&self, changeset: &str) -> Value {
        let path = format!("/api/workbooks/{}/changesets/{changeset}/decide", self.wb);
        let (status, decided) = self.server.send(reqwest::Method::POST, &path, Some(json!({ "approve": true }))).await;
        assert_eq!(status, 200, "{decided}");
        decided
    }

    /// The cells change between the read and the proposal: the proposal is refused, and the
    /// refusal names the evidence.
    async fn refuses_a_late_proposal(&mut self, tool: &str, sheet: &str, range: &str, what: Change) {
        for (proposal, number) in PROPOSALS {
            let run = self.read(tool, sheet, range).await;
            self.change(what).await;
            let out = self.propose(proposal, number, &run).await;
            assert_eq!(out["isError"], true, "{tool} {range}, then {proposal}: what was read changed before the proposal: {out}");
            let said = out["structuredContent"]["error"].as_str().unwrap();
            assert!(said.contains("evidence") && said.contains(tool), "{tool} {range}, then {proposal}: {said}");
            assert_eq!(self.written(number).await, json!(0));
        }
    }

    /// The cells change between the proposal and its approval: the reviewer sees that the
    /// evidence moved, and approving writes nothing.
    async fn does_not_apply_on_moved_evidence(&mut self, tool: &str, sheet: &str, range: &str, what: Change) {
        for (proposal, number) in PROPOSALS {
            let run = self.read(tool, sheet, range).await;
            let out = self.propose(proposal, number, &run).await;
            assert_eq!(out["isError"], false, "nothing changed yet: {out}");
            let changeset = out["structuredContent"]["changeset"].as_str().unwrap().to_string();
            self.change(what).await;
            let view = self.reviewed(&changeset).await;
            assert_eq!(view["premises"][0]["check"]["status"], "moved", "{tool} {range}, then {proposal}: {}", view["premises"]);
            let decided = self.approve(&changeset).await;
            assert_eq!(decided["state"], "stale", "{tool} {range}, then {proposal}: {decided}");
            assert!(decided["reason"].as_str().unwrap().contains("Nothing was written"), "{decided}");
            assert_eq!(self.written(number).await, json!(0));
        }
    }

    /// Other cells change, before the proposal and after it: the evidence holds, and the change
    /// is applied.
    async fn applies_when_the_cells_read_are_the_same(&mut self, tool: &str, sheet: &str, range: &str) {
        for (proposal, number) in PROPOSALS {
            let run = self.read(tool, sheet, range).await;
            self.change(Change::Elsewhere).await;
            let out = self.propose(proposal, number, &run).await;
            assert_eq!(out["isError"], false, "{tool} {range}, then {proposal}: the cells read are the same: {out}");
            let changeset = out["structuredContent"]["changeset"].as_str().unwrap().to_string();
            self.change(Change::Elsewhere).await;
            let view = self.reviewed(&changeset).await;
            assert_eq!(view["premises"][0]["check"]["status"], "holds", "{tool} {range}, then {proposal}: {}", view["premises"]);
            let decided = self.approve(&changeset).await;
            assert_eq!(decided["state"], "applied", "{tool} {range}, then {proposal}: {decided}");
            assert_eq!(self.written(number).await, json!(1));
        }
    }
}

/// The cells of the issue, read with `read_range`.
#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_is_refused_when_cells_read_with_read_range_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    desk.refuses_a_late_proposal("read_range", "Notes", "A1:A1", Change::Note).await;
    desk.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_not_applied_when_cells_read_with_read_range_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    desk.does_not_apply_on_moved_evidence("read_range", "Notes", "A1:A1", Change::Note).await;
    desk.stop().await;
}

/// `read_sheet` does this already and goes on doing it.
#[tokio::test(flavor = "multi_thread")]
async fn cells_read_with_read_sheet_stay_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    desk.refuses_a_late_proposal("read_sheet", "Notes", "A1:A1", Change::Note).await;
    desk.does_not_apply_on_moved_evidence("read_sheet", "Notes", "A1:A1", Change::Note).await;
    desk.applies_when_the_cells_read_are_the_same("read_sheet", "Notes", "A1:A1").await;
    desk.stop().await;
}

/// A range with records and ordinary cells: the ordinary cell beside the Table changes, and no
/// record does.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "waits for a separate fix: a sheet cell read together with Table rows in one range is not checked yet (#304)"]
async fn a_cell_beside_a_table_is_evidence_of_a_read_across_the_edge() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let sheet = desk.sheet_name.clone();
    desk.refuses_a_late_proposal("read_range", &sheet, "A1:D3", Change::Beside).await;
    desk.does_not_apply_on_moved_evidence("read_range", &sheet, "A1:D3", Change::Beside).await;
    desk.stop().await;
}

/// The same range, and a record in it changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_is_evidence_of_a_read_across_the_edge() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let sheet = desk.sheet_name.clone();
    desk.refuses_a_late_proposal("read_range", &sheet, "A1:D3", Change::Record).await;
    desk.does_not_apply_on_moved_evidence("read_range", &sheet, "A1:D3", Change::Record).await;
    desk.stop().await;
}

/// Cells and records outside the range are no evidence: the proposal is taken and applied.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_applied_when_the_cells_read_with_read_range_are_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    desk.applies_when_the_cells_read_are_the_same("read_range", "Notes", "A1:A1").await;
    desk.stop().await;
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let sheet = desk.sheet_name.clone();
    desk.applies_when_the_cells_read_are_the_same("read_range", &sheet, "A1:D3").await;
    desk.stop().await;
}

/// The person who reviews a change sees what was read: the sheet and the range, by name.
#[tokio::test(flavor = "multi_thread")]
async fn the_reviewer_sees_which_range_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let beside = desk.sheet_name.clone();
    for (tool, sheet, range) in [("read_sheet", "Notes", "A1:A1"), ("read_range", "Notes", "A1:A1"), ("read_range", beside.as_str(), "A1:D3")] {
        let run = desk.read(tool, sheet, range).await;
        let out = desk.propose("propose_append_rows", 200, &run).await;
        assert_eq!(out["isError"], false, "{out}");
        let view = desk.reviewed(out["structuredContent"]["changeset"].as_str().unwrap()).await;
        assert_eq!(view["premises"].as_array().unwrap().len(), 1, "one read in this run: {view}");
        let premise = &view["premises"][0];
        assert_eq!(premise["tool"], tool);
        let what = premise["what"].as_str().unwrap();
        assert!(what.contains(sheet) && what.contains(range), "{tool} of {sheet}, {range} is described as {what:?}");
    }
    // The agent reads the same description when its proposal is refused.
    let run = desk.read("read_range", &beside, "A1:D3").await;
    desk.change(Change::Record).await;
    let out = desk.propose("propose_append_rows", 200, &run).await;
    let said = out["structuredContent"]["error"].as_str().expect("a record in the range changed: the proposal is refused");
    assert!(said.contains(&beside) && said.contains("A1:D3"), "{said}");
    desk.stop().await;
}

/// A read stored before `read_range` counted as evidence has no description. It is checked like
/// a new one: it holds while its cells are the same, and not after they changed. Either way the
/// person who reviews the change is told what was read.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_range_stored_without_a_description_is_checked_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let as_stored_before = |server: &TestServer| {
        let n = server.state.auth.store.txn(|c| Ok(c.execute(r#"UPDATE agent_premises SET body = replace(body, '"what":"Notes!A1:A1"', '"what":""')"#, [])?)).unwrap();
        assert!(n > 0, "a read is stored");
    };
    let run = desk.read("read_range", "Notes", "A1:A1").await;
    as_stored_before(&desk.server);
    let out = desk.propose("propose_append_rows", 200, &run).await;
    assert_eq!(out["isError"], false, "nothing changed: {out}");
    let changeset = out["structuredContent"]["changeset"].as_str().unwrap().to_string();
    let premise = desk.reviewed(&changeset).await["premises"][0].clone();
    assert_eq!((&premise["check"]["status"], &premise["what"]), (&json!("holds"), &json!("Notes!A1:A1")), "{premise}");
    desk.change(Change::Note).await;
    let decided = desk.approve(&changeset).await;
    assert_eq!(decided["state"], "stale", "{decided}");
    assert!(decided["reason"].as_str().unwrap().contains("Notes!A1:A1"), "{decided}");

    let run = desk.read("read_range", "Notes", "A1:A1").await;
    as_stored_before(&desk.server);
    desk.change(Change::Note).await;
    let out = desk.propose("propose_append_rows", 200, &run).await;
    assert_eq!(out["isError"], true, "the cell changed: {out}");
    assert_eq!(desk.written(200).await, json!(0));
    desk.stop().await;
}

/// Sorting or filtering a Table changes none of its data: a proposal that rests on records read
/// with `read_range` is still applied. Once a record changed, it is refused.
#[tokio::test(flavor = "multi_thread")]
async fn sorting_or_filtering_a_table_does_not_move_records_read_with_read_range() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let sheet = desk.sheet_name.clone();
    let views = [json!([[{ "column": "n", "desc": true }], []]), json!([[], [{ "column": "n", "op": "gte", "value": 5 }]])];
    for (rev, ((proposal, number), view)) in PROPOSALS.into_iter().zip(views).enumerate() {
        let run = desk.read("read_range", &sheet, "A1:A3").await;
        let out = desk.propose(proposal, number, &run).await;
        assert_eq!(out["isError"], false, "{out}");
        let changeset = out["structuredContent"]["changeset"].as_str().unwrap().to_string();
        desk.ws.ok("table_view_set", json!({ "table": "t", "sort": view[0], "filters": view[1], "base_view_rev": rev })).await;
        let seen = desk.reviewed(&changeset).await;
        assert_eq!(seen["premises"][0]["check"]["status"], "holds", "{proposal}: {}", seen["premises"]);
        let decided = desk.approve(&changeset).await;
        assert_eq!(decided["state"], "applied", "{proposal}: {decided}");
        assert_eq!(desk.written(number).await, json!(1));
    }
    desk.stop().await;

    let dir = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(dir.path()).await;
    let sheet = desk.sheet_name.clone();
    desk.refuses_a_late_proposal("read_range", &sheet, "A1:A3", Change::Record).await;
    desk.stop().await;
}
