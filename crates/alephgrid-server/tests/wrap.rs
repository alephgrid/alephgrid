//! `alephgrid wrap`: a stdio MCP server (tests/fixtures/fake_mcp.py, one read tool and one
//! SQL tool) runs under governance. Reads reach it unchanged; a SQL write becomes a pending
//! changeset and never reaches it; other statements and unlisted tools are refused; a person
//! approves and Alephgrid applies the change in the workbook. Batches come back as one
//! array, a request the child does not answer times out (and the child is told), and closing
//! stdin ends the wrap. Payloads stay small.
mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn python() -> Option<&'static str> {
    let name = if cfg!(windows) { "python" } else { "python3" };
    std::process::Command::new(name).arg("--version").output().ok().filter(|o| o.status.success()).map(|_| name)
}

struct Wrap {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    out: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl Wrap {
    async fn send(&mut self, v: Value) {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(20), self.out.next_line()).await.expect("wrap answers").unwrap().expect("a line");
        serde_json::from_str(&line).unwrap()
    }

    async fn call(&mut self, id: u64, tool: &str, args: Value) -> Value {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } })).await;
        let v = self.next().await;
        assert_eq!(v["id"], id, "{v}");
        v
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrapped_servers_run_reads_and_propose_writes() {
    let Some(py) = python() else {
        eprintln!("skipped: python3 is not installed");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("Shop").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "orders", "sql": "SELECT i AS id, (i * 10)::INTEGER AS amount FROM range(3) r(i)" })).await;
    ws.close().await;
    let space = server.state.auth.store.setting("default_space").unwrap().unwrap();

    // The owner makes a wrap hook: query reads, execute_sql is SQL into the workbook.
    let rules = json!({ "rules": [
        { "tool": "query", "kind": "read" },
        { "tool": "slow", "kind": "read" },
        { "tool": "execute_sql", "kind": "sql", "workbook": wb },
    ] });
    let (status, made) = server.send(reqwest::Method::POST, &format!("/api/spaces/{space}/hooks"), Some(json!({ "name": "fake db", "adapter": "wrap", "auth": "bearer", "rules": rules }))).await;
    assert_eq!(status, 200, "{made}");
    let token = made["secret"].as_str().unwrap().to_string();
    assert!(token.starts_with("agw_"), "{made}");
    // A wrap hook takes only its token.
    let (status, _) = server.send(reqwest::Method::POST, &format!("/api/spaces/{space}/hooks"), Some(json!({ "name": "x", "adapter": "wrap", "auth": "hmac", "rules": rules }))).await;
    assert_eq!(status, 400);
    // A wrong token is refused.
    let (status, _) = server.send(reqwest::Method::POST, "/wrap/v1/tools", None).await;
    assert!(status == 401 || status == 400 || status == 415, "{status}");

    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mcp.py");
    let base = format!("http://{}", server.addr);
    let log = dir.path().join("child.log");

    // --dry-run prints how each tool is treated.
    let dry = tokio::process::Command::new(env!("CARGO_BIN_EXE_alephgrid")).args(["wrap", "--server", &base, "--token", &token, "--dry-run", "--", py, fixture]).output().await.unwrap();
    let text = String::from_utf8_lossy(&dry.stdout);
    assert!(dry.status.success(), "{text} {}", String::from_utf8_lossy(&dry.stderr));
    assert!(text.contains("fake-db: 3 tools"), "{text}");
    assert!(text.lines().any(|l| l.contains("execute_sql") && l.contains("sql") && l.contains(&wb)), "{text}");
    assert!(text.lines().any(|l| l.contains("query") && l.contains("read")), "{text}");
    assert!(text.contains("changeset_status"), "{text}");

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
        .args(["wrap", "--server", &base, "--token", &token, "--timeout", "2", "--", py, fixture])
        .env("FAKE_MCP_LOG", &log)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let out = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut w = Wrap { child, stdin, out };

    w.send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } })).await;
    let init = w.next().await;
    assert_eq!(init["result"]["serverInfo"]["name"], "fake-db", "{init}");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("changeset"), "{init}");
    w.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;

    // The listing: write tools say so; changeset_status is added.
    w.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    let list = w.next().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["query", "execute_sql", "slow", "changeset_status"], "{list}");
    assert_eq!(tools[0]["description"], "Read rows.");
    assert!(tools[1]["description"].as_str().unwrap().ends_with(alephgrid_server::wrap::WRITE_NOTE), "{list}");

    // A read runs in the child.
    let r = w.call(3, "query", json!({ "sql": "SELECT 1" })).await;
    assert_eq!(r["result"]["content"][0]["text"], "ran query: SELECT 1", "{r}");
    // A SQL read through the SQL tool runs too.
    let r = w.call(4, "execute_sql", json!({ "sql": "SELECT count(*) FROM orders" })).await;
    assert_eq!(r["result"]["content"][0]["text"], "ran execute_sql: SELECT count(*) FROM orders", "{r}");

    // A write becomes a pending changeset; the child never sees it.
    let r = w.call(5, "execute_sql", json!({ "sql": "UPDATE orders SET amount = 99 WHERE id = 1" })).await;
    let sc = &r["result"]["structuredContent"];
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(sc["state"], "pending", "{r}");
    assert_eq!(sc["workbook"], wb.as_str());
    let cs = sc["changeset"].as_str().unwrap().to_string();
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().starts_with(&format!("Pending changeset {cs}")), "{r}");
    // The same call again finds the same changeset.
    let again = w.call(6, "execute_sql", json!({ "sql": "UPDATE orders SET amount = 99 WHERE id = 1" })).await;
    assert_eq!(again["result"]["structuredContent"]["changeset"], cs.as_str(), "{again}");

    // Other statements and unlisted tools are refused.
    let r = w.call(7, "execute_sql", json!({ "sql": "DROP TABLE orders" })).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    let r = w.call(8, "wipe", json!({})).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("no rule"), "{r}");

    // A batch comes back as one array: a read, a ping and changeset_status.
    w.send(json!([
        { "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "query", "arguments": { "sql": "SELECT 2" } } },
        { "jsonrpc": "2.0", "id": 10, "method": "ping" },
        { "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": "changeset_status", "arguments": { "changeset": cs } } },
    ]))
    .await;
    let batch = w.next().await;
    let mut ids: Vec<u64> = batch.as_array().unwrap_or_else(|| panic!("{batch}")).iter().map(|m| m["id"].as_u64().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, [9, 10, 11], "{batch}");
    let st = batch.as_array().unwrap().iter().find(|m| m["id"] == 11).unwrap();
    assert_eq!(st["result"]["structuredContent"]["state"], "pending", "{st}");

    // A request the child never answers times out, and the child is told.
    let r = w.call(12, "slow", json!({})).await;
    assert_eq!(r["error"]["code"], -32001, "{r}");

    // A person approves: Alephgrid applies the change in the workbook.
    let (status, decided) = server.send(reqwest::Method::POST, &format!("/api/workbooks/{wb}/changesets/{cs}/decide"), Some(json!({ "approve": true }))).await;
    assert_eq!(status, 200, "{decided}");
    assert_eq!(decided["state"], "applied", "{decided}");
    let r = w.call(13, "changeset_status", json!({ "changeset": cs })).await;
    assert_eq!(r["result"]["structuredContent"]["state"], "applied", "{r}");
    let mut ws = server.ws(&wb).await;
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT amount FROM orders WHERE id = 1" })).await["rows"], json!([[99]]));
    ws.close().await;

    // Closing stdin ends the wrap and its child.
    drop(w.stdin);
    let status = tokio::time::timeout(Duration::from_secs(10), w.child.wait()).await.expect("wrap exits").unwrap();
    assert!(status.success(), "{status}");

    // What reached the child: reads only, and the cancellation of the slow call.
    let seen = std::fs::read_to_string(&log).unwrap();
    assert!(!seen.contains("UPDATE") && !seen.contains("DROP") && !seen.contains("wipe") && !seen.contains("changeset_status"), "{seen}");
    assert!(seen.contains("SELECT count(*) FROM orders"), "{seen}");
    assert!(seen.contains("notifications/cancelled"), "{seen}");
    server.stop().await;
}
