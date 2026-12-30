//! In-process test server and clients. Each test gets its own data directory and port.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use alephgrid_server::state::{AppState, Config, Shared};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub struct TestServer {
    pub addr: SocketAddr,
    pub state: Shared,
    pub data_dir: PathBuf,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
    janitor: Option<tokio::task::JoinHandle<()>>,
    pub http: reqwest::Client,
    /// The local session (`--auth local`), redeemed as the browser the server opens would.
    pub local: Option<String>,
}

/// A test that fails before `stop()` drops its server here. Stop the server's work then:
/// the tokio runtime waits for every blocking task when the test ends, so a query left
/// running (a `range(1e11)` export, say) would keep the failed test from ever reporting.
impl Drop for TestServer {
    fn drop(&mut self) {
        if self.shutdown.is_some() {
            if let Some(j) = self.janitor.take() {
                j.abort();
            }
            // A job that no interrupt ends would hold this for good.
            let _limit = Limit::new(Duration::from_secs(120), "stopping the server of a failed test");
            self.state.checkpoint_all();
        }
    }
}

thread_local! {
    /// What the last panic of this thread said. A test that hangs after it never prints it.
    static PANIC: std::sync::Arc<std::sync::Mutex<String>> = Default::default();
}

fn keep_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = PANIC.try_with(|p| *p.lock().unwrap() = info.to_string());
            before(info);
        }));
    });
}

/// A limit for work that nothing else can end: a thread that waits on a lock or in the
/// database engine cannot be stopped, and the runtime waits for it when the test ends. If this
/// is not dropped in time, the test program says what it was doing, prints the stacks of its
/// threads where a debugger is installed, and ends.
pub struct Limit {
    doing: std::sync::Arc<std::sync::Mutex<String>>,
    _done: std::sync::mpsc::Sender<()>,
}

impl Limit {
    pub fn new(within: Duration, doing: &str) -> Limit {
        keep_panics();
        let doing = std::sync::Arc::new(std::sync::Mutex::new(doing.to_string()));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (now, panic) = (doing.clone(), PANIC.with(|p| p.clone()));
        std::thread::spawn(move || {
            if rx.recv_timeout(within) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                return;
            }
            // Straight to stderr: the test harness keeps what `eprintln!` writes, and shows it
            // only when the test ends.
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "\nHANG: not finished within {within:?}: {}\nthe test's last panic: {:?}", now.lock().unwrap(), panic.lock().unwrap());
            let _ = writeln!(std::io::stderr(), "{}", stacks());
            // On Windows `abort` can open a window that waits for somebody to close it.
            // SAFETY: `_exit` only ends the process.
            #[cfg(windows)]
            unsafe {
                libc::_exit(134);
            }
            #[cfg(not(windows))]
            std::process::abort();
        });
        Limit { doing, _done: tx }
    }

    /// What is being done now, for the message.
    pub fn at(&self, doing: impl Into<String>) {
        *self.doing.lock().unwrap() = doing.into();
    }
}

/// The stacks of this program's threads, from gdb (on CI, where sudo asks nothing) or macOS's
/// `sample`; or why there are none.
fn stacks() -> String {
    if cfg!(windows) {
        return "no stacks: this is not done on Windows; what the test was doing is above".into();
    }
    let pid = std::process::id().to_string();
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("sample");
        c.args([&pid, "1"]);
        c
    } else {
        let mut c = std::process::Command::new("sudo");
        c.args(["-n", "timeout", "-k", "10", "900", "gdb", "-p", &pid, "-batch", "-ex", "set print frame-arguments none", "-ex", "thread apply all -s bt 24"]);
        c
    };
    match cmd.output() {
        Ok(o) => format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(e) => format!("no stacks: {e}"),
    }
}

impl TestServer {
    pub async fn start(data_dir: &Path) -> TestServer {
        Self::start_with(data_dir, |_| {}).await
    }

    pub async fn start_with(data_dir: &Path, configure: impl FnOnce(&mut Config)) -> TestServer {
        keep_panics();
        // Reader processes are the program itself, which these tests are not.
        let _ = alephgrid_server::governance::lake::READER_PROGRAM.set(env!("CARGO_BIN_EXE_alephgrid").into());
        let mut config = Config::new(data_dir);
        config.memory_budget = Some(1 << 30);
        config.threads = Some(2);
        config.temp_budget = Some(4 << 30);
        // No disk reserve unless a test asks: most tests would only spend time writing it.
        config.disk_reserve = 0;
        // Tests take backups back to back.
        config.backup_interval = std::time::Duration::ZERO;
        configure(&mut config);
        let state = AppState::new(config).unwrap();
        let janitor = alephgrid_server::state::start_janitor(&state);
        let app = alephgrid_server::http::router(state.clone(), None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await
                .unwrap();
        });
        let local = state.auth.local.as_ref().map(|l| l.redeem(&l.mint()).unwrap());
        TestServer { addr, state, data_dir: data_dir.to_path_buf(), shutdown: Some(tx), task: Some(task), janitor: Some(janitor), http: reqwest::Client::builder().timeout(REPLY_WITHIN).build().unwrap(), local }
    }

    /// Graceful stop, as on SIGTERM: stop admitting, drain and close every workbook (which
    /// ends their sessions), then stop serving.
    pub async fn stop(mut self) {
        if let Some(j) = self.janitor.take() {
            j.abort();
        }
        let state = self.state.clone();
        // Bounded, so a shutdown that cannot finish fails the test instead of hanging the run.
        let stopping = tokio::task::spawn_blocking(move || state.checkpoint_all());
        tokio::time::timeout(Duration::from_secs(120), stopping)
            .await
            .expect("shutdown (drain, checkpoint, close) did not finish within 120 s")
            .unwrap();
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
        }
        let state = self.state.clone();
        drop(self);
        // WebSocket sessions finish on their own once their client is gone; wait for them,
        // so that dropping the state really closes every DuckDB file.
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::sync::Arc::strong_count(&state) > 1 {
            assert!(Instant::now() < deadline, "server state still referenced after stop");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(state);
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// A request carrying the local session, if any.
    pub fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let req = self.http.request(method, self.url(path));
        match &self.local {
            Some(s) => req.header(alephgrid_server::auth::local::HEADER, s),
            None => req,
        }
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        let res = self.request(reqwest::Method::GET, path).send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.request(method, path);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn create_workbook(&self, name: &str) -> String {
        let (status, body) = self.send(reqwest::Method::POST, "/api/workbooks", Some(json!({ "name": name }))).await;
        assert_eq!(status, 200, "{body}");
        body["id"].as_str().unwrap().to_string()
    }

    pub async fn upload(&self, workbook: &str, filename: &str, bytes: Vec<u8>) -> (u16, Value) {
        let res = self
            .request(reqwest::Method::POST, &format!("/api/workbooks/{workbook}/import?filename={}", urlencode(filename)))
            .body(bytes)
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn download(&self, path: &str) -> (u16, reqwest::header::HeaderMap, Vec<u8>) {
        let res = self.request(reqwest::Method::GET, path).send().await.unwrap();
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        (status, headers, res.bytes().await.unwrap().to_vec())
    }

    pub async fn ws(&self, workbook: &str) -> Ws {
        match &self.local {
            Some(s) => Ws::try_connect_with(self.addr, workbook, &[("Sec-WebSocket-Protocol".to_string(), format!("{}{s}", alephgrid_server::auth::local::SUBPROTOCOL))]).await.unwrap(),
            None => Ws::connect(self.addr, workbook).await,
        }
    }
}

pub fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

pub struct Ws {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    pub session: u64,
    /// Events received while waiting for replies.
    pub events: Vec<Value>,
    /// Replies received while waiting for another one.
    pub replies: std::collections::HashMap<u64, Value>,
    pub hello: Value,
}

/// The longest a test waits for one reply. Events (progress, changes) can keep arriving while
/// a reply never comes; without a bound such a test would hang until CI gives up, without
/// saying where.
const REPLY_WITHIN: Duration = Duration::from_secs(180);

impl Ws {
    /// [`Ws::connect`] carrying a local session (`--auth local`), when there is one.
    pub async fn connect_local(addr: SocketAddr, workbook: &str, local: Option<&str>) -> Ws {
        match local {
            Some(s) => Ws::try_connect_with(addr, workbook, &[("Sec-WebSocket-Protocol".to_string(), format!("{}{s}", alephgrid_server::auth::local::SUBPROTOCOL))]).await.unwrap(),
            None => Ws::connect(addr, workbook).await,
        }
    }

    pub async fn connect(addr: SocketAddr, workbook: &str) -> Ws {
        Self::try_connect(addr, workbook).await.expect("websocket connect")
    }

    pub async fn try_connect(addr: SocketAddr, workbook: &str) -> Result<Ws, String> {
        let (stream, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/{workbook}")).await.map_err(|e| e.to_string())?;
        let mut ws = Ws { stream, next_id: 1, session: 0, events: vec![], replies: Default::default(), hello: Value::Null };
        let hello = ws.next_message().await.ok_or("closed before hello")?;
        assert_eq!(hello["event"], "hello");
        ws.session = hello["session"].as_u64().unwrap();
        ws.hello = hello;
        Ok(ws)
    }

    async fn next_message(&mut self) -> Option<Value> {
        loop {
            match tokio::time::timeout(Duration::from_secs(60), self.stream.next()).await.expect("websocket timed out")? {
                Ok(Message::Text(t)) => return Some(serde_json::from_str(&t).unwrap()),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => continue,
            }
        }
    }

    /// Send one operation and wait for its reply; events that arrive meanwhile are kept.
    pub async fn call(&mut self, op: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut frame = params.as_object().cloned().unwrap_or_default();
        frame.insert("id".into(), id.into());
        frame.insert("op".into(), op.into());
        self.stream.send(Message::Text(Value::Object(frame).to_string().into())).await.map_err(|e| e.to_string())?;
        let deadline = Instant::now() + REPLY_WITHIN;
        loop {
            assert!(Instant::now() < deadline, "no reply to {op} (request {id}) within {REPLY_WITHIN:?}");
            let msg = self.next_message().await.ok_or_else(|| "connection closed".to_string())?;
            if msg.get("event").is_some() {
                self.events.push(msg);
                continue;
            }
            if msg["id"].as_u64() == Some(id) {
                return if msg["ok"] == true { Ok(msg["result"].clone()) } else { Err(msg["error"].as_str().unwrap_or("").to_string()) };
            }
            if let Some(other) = msg["id"].as_u64() {
                self.replies.insert(other, msg);
            }
        }
    }

    /// Send a request frame (`params` may include `mutation_id`, `timeout_ms`) and return
    /// its id without waiting.
    pub async fn send(&mut self, op: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let mut frame = params.as_object().cloned().unwrap_or_default();
        frame.insert("id".into(), id.into());
        frame.insert("op".into(), op.into());
        self.stream.send(Message::Text(Value::Object(frame).to_string().into())).await.unwrap();
        id
    }

    /// The whole reply frame for request `id`, waiting for it (None if the connection closed).
    pub async fn reply(&mut self, id: u64) -> Option<Value> {
        if let Some(r) = self.replies.remove(&id) {
            return Some(r);
        }
        let deadline = Instant::now() + REPLY_WITHIN;
        loop {
            assert!(Instant::now() < deadline, "no reply to request {id} within {REPLY_WITHIN:?}");
            let msg = self.next_message().await?;
            if msg.get("event").is_some() {
                self.events.push(msg);
                continue;
            }
            match msg["id"].as_u64() {
                Some(i) if i == id => return Some(msg),
                Some(i) => {
                    self.replies.insert(i, msg);
                }
                None => {}
            }
        }
    }

    /// Ids of replies received so far, in arrival order is not kept; use `reply` per id.
    pub fn buffered(&self) -> usize {
        self.replies.len()
    }

    /// A WebSocket ping (what keepalives send). The server answers it; it is not activity.
    /// False once the connection is closed.
    pub async fn ping(&mut self) -> bool {
        self.stream.send(Message::Ping(Vec::new().into())).await.is_ok()
    }

    /// Send a frame without waiting for its reply.
    pub async fn send_raw(&mut self, frame: Value) {
        self.stream.send(Message::Text(frame.to_string().into())).await.unwrap();
    }

    pub async fn ok(&mut self, op: &str, params: Value) -> Value {
        match self.call(op, params.clone()).await {
            Ok(v) => v,
            Err(e) => panic!("{op} {params} failed: {e}"),
        }
    }

    /// Wait for the next event with this name (or connection close → None).
    pub async fn event(&mut self, name: &str) -> Option<Value> {
        if let Some(i) = self.events.iter().position(|e| e["event"] == name) {
            return Some(self.events.remove(i));
        }
        loop {
            let msg = self.next_message().await?;
            if msg["event"] == name {
                return Some(msg);
            }
            if msg.get("event").is_some() {
                self.events.push(msg);
            }
        }
    }

    /// The next event, whatever its name (those kept while waiting for replies first).
    pub async fn event_any(&mut self) -> Option<Value> {
        if !self.events.is_empty() {
            return Some(self.events.remove(0));
        }
        loop {
            let msg = self.next_message().await?;
            if msg.get("event").is_some() {
                return Some(msg);
            }
        }
    }

    /// True once the server has closed the connection.
    pub async fn closed(&mut self) -> bool {
        loop {
            match self.next_message().await {
                None => return true,
                Some(m) if m.get("event").is_some() => self.events.push(m),
                Some(_) => {}
            }
        }
    }

    pub async fn close(mut self) {
        let _ = self.stream.close(None).await;
        // Drain until the server acknowledges, so its session (and handle) is released.
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_secs(5), self.stream.next()).await {}
    }

    /// Every row of a view, read in fetch windows.
    pub async fn all_rows(&mut self, view: u64) -> Vec<Value> {
        let info = self.ok("view_info", json!({ "view_id": view })).await;
        let n = info["row_count"].as_u64().unwrap();
        let mut out = Vec::new();
        let mut start = 0;
        while start < n {
            let block = self.ok("fetch", json!({ "view_id": view, "row_start": start, "row_count": 5000 })).await;
            let rows = block["rows"].as_array().unwrap().clone();
            assert!(!rows.is_empty());
            start += rows.len() as u64;
            out.extend(rows);
        }
        out
    }
}

/// Poll a condition until it holds (observable state, not a fixed sleep).
pub async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// Parse simple CSV text (quoted fields, doubled quotes) into rows of strings.
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            ('\r', false) => {}
            (c, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// One sample request of every operation, in an order that runs on a workbook holding table
/// `t` (`n,s` with 3 rows). Ids written as `PLACEHOLDER`, `QUERY`, `ANALYSIS`, `DASHBOARD`,
/// `PREVIEW_REV`, `UNDO_REV` and `RECORDS` are filled in by the caller from earlier replies.
pub fn operation_script() -> Vec<(&'static str, Value)> {
    vec![
        ("tables", json!({})),
        ("open_view", json!({ "spec": { "table": "t", "sort": [], "filters": [] } })),
        ("update_view", json!({ "view_id": 1, "spec": { "table": "t", "sort": [{ "column": "n", "desc": true }], "filters": [] } })),
        ("view_info", json!({ "view_id": 1 })),
        ("fetch", json!({ "view_id": 1, "row_start": 0, "row_count": 10 })),
        ("update_view", json!({ "view_id": 1, "spec": { "table": "t" } })),
        ("edit", json!({ "view_id": 1, "edits": [{ "row": 0, "column": "s", "value": "z" }] })),
        ("insert_rows", json!({ "view_id": 1, "at": 1, "count": 1 })),
        ("delete_rows", json!({ "view_id": 1, "start": 1, "count": 1 })),
        // Take the delete back and redo it: the state that follows is unchanged.
        ("undo", json!({})),
        ("undo", json!({ "redo": true })),
        ("steps", json!({})),
        ("step_undo", json!({})),
        ("step_redo", json!({})),
        ("stats", json!({ "view_id": 1, "column": "n", "start": 0, "end": 3 })),
        ("find_in_view", json!({ "view_id": 1, "text": "1", "count": true })),
        ("column_values", json!({ "spec": { "table": "t" }, "column": "n" })),
        ("view_sql", json!({ "spec": { "table": "t", "filters": [{ "column": "n", "op": "gt", "value": "1" }], "sort": [{ "column": "n", "desc": true }] } })),
        ("add_column", json!({ "table": "t", "name": "extra", "sql_type": "INTEGER" })),
        ("add_formula_column", json!({ "table": "t", "name": "twice", "formula": "[n] * 2" })),
        ("update_formula", json!({ "table": "t", "name": "twice", "formula": "[n] * 3" })),
        ("rename_column", json!({ "table": "t", "name": "extra", "new_name": "more" })),
        ("drop_column", json!({ "table": "t", "name": "more" })),
        ("query", json!({ "sql": "SELECT n, twice FROM t" })),
        ("create_table_from_query", json!({ "name": "copy", "sql": "SELECT * FROM t" })),
        ("create_demo_table", json!({ "rows": 10 })),
        ("rename_table", json!({ "table": "copy", "new_name": "copy2" })),
        ("drop_table", json!({ "table": "copy2" })),
        // The tables' sheets are 0 and 1; the new one goes first and is the plain sheet 0 below.
        ("sheet_create", json!({ "name": "S" })),
        ("sheet_reorder", json!({ "sheet": 2, "to": 0 })),
        ("sheets", json!({})),
        ("sheet_table_fetch", json!({ "sheet": 0, "row_start": 0, "row_count": 5 })),
        ("table_view_set", json!({ "table": "t", "sort": [{ "column": "n", "desc": true }], "filters": [], "base_view_rev": 0 })),
        ("view_records", json!({ "view_id": 1, "start": 0, "count": 2 })),
        ("table_fill", json!({ "view_id": 1, "column": "s", "source": "RECORDS", "target": "RECORDS" })),
        ("area_write", json!({ "sheet": 1, "view_id": 1, "edits": [{ "row": 0, "column": "s", "value": "y" }], "cells": [{ "row": 1, "column": 6, "value": "5" }] })),
        ("area_read", json!({ "sheet": 1, "range": { "row": 0, "column": 0, "rows": 5, "columns": 8 } })),
        ("area_stats", json!({ "sheet": 1, "range": { "row": 0, "column": 0, "rows": 5, "columns": 8 } })),
        ("area_edge", json!({ "sheet": 1, "row": 0, "column": 0, "direction": "down" })),
        ("record_places", json!({ "table": "t", "records": [0, 999] })),
        ("table_buckets", json!({ "table": "t", "column": "n" })),
        ("table_points", json!({ "table": "t", "columns": ["n", "n"] })),
        ("table_boxes", json!({ "table": "t", "column": "n" })),
        ("save_chart_template", json!({ "template": { "name": "House", "kind": "line", "options": { "smooth": true } } })),
        ("chart_templates", json!({})),
        ("delete_chart_template", json!({ "name": "House" })),
        // A formula typed beside the table makes a column of it; then its results become values.
        ("calculated_column", json!({ "sheet": 1, "input": { "row": 1, "column": 3, "value": "=ROUND(A2,1)" } })),
        ("convert_to_values", json!({ "table": "t", "name": "round_n" })),
        ("drop_column", json!({ "table": "t", "name": "round_n" })),
        ("source_drafts", json!({ "table": "t" })),
        ("source_drafts_resolve", json!({ "table": "t", "keep_mine": false })),
        ("agent_writing_set", json!({ "writing": { "mode": "direct", "limit": 500 } })),
        ("agent_stop", json!({ "connection": "AGENT" })),
        ("agent_resume", json!({ "connection": "AGENT" })),
        ("agent_feed", json!({})),
        ("assistant_set", json!({ "on": true })),
        ("assistant_state", json!({})),
        ("assistant_send", json!({ "text": "Hello" })),
        ("assistant_sql", json!({ "question": "How many rows?" })),
        ("assistant_stop", json!({})),
        ("assistant_clear", json!({})),
        ("sheet_rename", json!({ "sheet": 0, "name": "Sheet A" })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 0, "column": 0, "value": "1" }, { "row": 1, "column": 0, "value": "=A1+1" }] })),
        ("sheet_fetch", json!({ "sheet": 0, "row_start": 0, "row_count": 5, "column_count": 3 })),
        ("sheet_undo", json!({})),
        ("sheet_redo", json!({})),
        ("sheet_insert_rows", json!({ "sheet": 0, "at": 0, "count": 1 })),
        ("sheet_delete_rows", json!({ "sheet": 0, "at": 0, "count": 1 })),
        ("sheet_insert_columns", json!({ "sheet": 0, "at": 0, "count": 1 })),
        ("sheet_delete_columns", json!({ "sheet": 0, "at": 0, "count": 1 })),
        ("sheet_shift_cells", json!({ "sheet": 0, "area": { "row": 95, "column": 8, "rows": 2, "columns": 1 }, "how": "down" })),
        ("sheet_define_name", json!({ "name": "FirstCells", "refers_to": "='Sheet A'!$A$1:$A$2" })),
        ("sheet_update_name", json!({ "name": "FirstCells", "new_name": "Anchor", "new_scope": 0, "refers_to": "='Sheet A'!$A$1" })),
        ("sheet_names", json!({})),
        ("sheet_delete_name", json!({ "name": "Anchor", "scope": 0 })),
        ("sheet_cell_detail", json!({ "sheet": 0, "row": 1, "column": 0 })),
        ("sheet_region", json!({ "sheet": 0, "row": 1, "column": 0 })),
        ("sheet_check_formula", json!({ "sheet": 0, "row": 0, "column": 1, "formula": "=SUM(1,,"})),
        ("sheet_fill", json!({ "sheet": 0, "area": { "row": 1, "column": 0, "rows": 3, "columns": 1 }, "direction": "down" })),
        ("sheet_drag_fill", json!({ "sheet": 0, "source": { "row": 1, "column": 0, "rows": 1, "columns": 1 }, "target": { "row": 1, "column": 0, "rows": 3, "columns": 1 } })),
        ("sheet_style", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 2, "columns": 2 }, "style": { "b": true, "fill": "#FFEEAA", "num_fmt": "0.00" } })),
        ("sheet_format_cells", json!({ "sheet": 0, "area": { "row": 90, "column": 0, "rows": 2, "columns": 2 }, "format": { "style": { "underline": "double", "indent": 2, "rotation": 45, "font": "Georgia" }, "lines": { "top": { "style": "dashed", "color": "#C00000" }, "left": { "style": "none" } } } })),
        ("sheet_format_preview", json!({ "sheet": 0, "row": 1, "column": 0, "code": "#,##0.00" })),
        ("sheet_cell_styles", json!({})),
        ("sheet_cell_style", json!({ "sheet": 0, "area": { "row": 90, "column": 3, "rows": 1, "columns": 2 }, "name": "Good" })),
        ("sheet_cell_style_save", json!({ "name": "Mine", "sheet": 0, "row": 90, "column": 0 })),
        ("sheet_cell_style_delete", json!({ "name": "Mine" })),
        ("sheet_shows", json!({ "sheet": 0 })),
        ("sheet_shows_set", json!({ "sheet": 0, "gridlines": false })),
        ("sheet_shows_set", json!({ "sheet": 0, "gridlines": true, "headings": true })),
        ("sheet_find", json!({ "sheet": 0, "search": { "text": "1" }, "count": true })),
        ("sheet_replace", json!({ "sheet": 0, "search": { "text": "zzz-none" }, "replacement": "y" })),
        ("sheet_find_all", json!({ "search": { "text": "a" } })),
        ("sheet_replace_preview", json!({ "search": { "text": "a" }, "replacement": "b" })),
        ("sheet_replace_all", json!({ "search": { "text": "zzz-none" }, "replacement": "y" })),
        ("add_comment", json!({ "sheet": 0, "row": 0, "column": 0, "text": "Check this" })),
        ("comments", json!({ "sheet": 0 })),
        ("edit_comment", json!({ "sheet": 0, "comment": "COMMENT", "text": "Checked" })),
        ("assign_comment", json!({ "sheet": 0, "comment": "COMMENT", "to": null })),
        ("resolve_comment", json!({ "sheet": 0, "comment": "COMMENT", "resolved": true })),
        ("delete_comment", json!({ "sheet": 0, "comment": "COMMENT" })),
        ("sheet_border", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 2, "columns": 2 }, "kind": "outer", "weight": "thin" })),
        ("sheet_sort", json!({ "sheet": 0, "area": { "row": 40, "column": 20, "rows": 2, "columns": 1 }, "by": [{ "column": 0, "desc": true }] })),
        ("set_sort_lists", json!({ "lists": [{ "values": ["Low", "High"] }] })),
        ("sort_lists", json!({})),
        ("sheet_range_colors", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 3, "columns": 1 }, "header": false, "column": 0 })),
        ("sheet_color", json!({ "sheet": 0, "color": "#2E75B6" })),
        ("sheet_freeze", json!({ "sheet": 0, "columns": 1 })),
        ("sheet_layout", json!({ "sheet": 0 })),
        ("sheet_resize", json!({ "sheet": 0, "axis": "columns", "start": 0, "count": 2, "size": 150 })),
        ("sheet_set_hidden", json!({ "sheet": 0, "axis": "rows", "start": 40, "count": 2, "hidden": true })),
        ("sheet_merge", json!({ "sheet": 0, "area": { "row": 70, "column": 0, "rows": 1, "columns": 2 }, "mode": "center" })),
        ("sheet_column_texts", json!({ "sheet": 0, "column": 0 })),
        ("sheet_range_values", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 3, "columns": 1 }, "header": false, "column": 0 })),
        ("sheet_numbers", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 3, "columns": 2 } })),
        ("sheet_filter", json!({ "sheet": 0, "area": { "row": 60, "column": 0, "rows": 3, "columns": 1 }, "header": false, "column": 0 })),
        ("sheet_clear_format", json!({ "sheet": 0, "area": { "row": 1, "column": 1, "rows": 1, "columns": 1 } })),
        ("sheet_paste", json!({ "from_sheet": 0, "source": { "row": 0, "column": 0, "rows": 2, "columns": 1 }, "sheet": 0, "row": 0, "column": 2, "mode": "values", "transpose": true })),
        ("sheet_move", json!({ "sheet": 0, "source": { "row": 0, "column": 2, "rows": 1, "columns": 2 }, "row": 5, "column": 2 })),
        ("sheet_paste_cells", json!({ "sheet": 0, "row": 9, "column": 6, "mode": "all", "cells": [[{ "value": "007", "text": true }, { "value": "0.5", "style": { "b": true, "num_fmt": "0%" } }, { "value": "2", "formula": "=R[0]C[-1]*4" }]] })),
        ("create_sheet_from_query", json!({ "name": "Q", "sql": "SELECT * FROM t" })),
        ("open_view", json!({ "spec": { "table": "t" } })),
        ("table_to_sheet", json!({ "view_id": 2, "name": "Copy" })),
        // Sheets now: S, the two tables, Q and Copy.
        ("sheet_delete", json!({ "sheet": 4 })),
        ("save_view", json!({ "name": "Top", "spec": { "table": "t", "sort": [{ "column": "n", "desc": true }], "filters": [], "hidden": ["s"] }, "widths": { "n": 120.0 } })),
        ("saved_views", json!({ "table": "t" })),
        ("table_from_view", json!({ "view_id": 2, "name": "snap" })),
        ("sheet_set", json!({ "sheet": 3, "inputs": [{ "row": 0, "column": 0, "value": "h" }, { "row": 1, "column": 0, "value": "1" }] })),
        ("sheet_to_table", json!({ "sheet": 3, "name": "from_sheet" })),
        ("sheet_delete", json!({ "sheet": 3 })),
        ("rename_saved_view", json!({ "saved": "PLACEHOLDER", "name": "Top two" })),
        ("delete_saved_view", json!({ "saved": "PLACEHOLDER" })),
        ("close_view", json!({ "view_id": 1 })),
        ("history", json!({ "after": 0, "limit": 5 })),
        ("schema", json!({})),
        ("save_query", json!({ "name": "Big", "sql": "SELECT n FROM t WHERE n > $min", "params": [{ "name": "min", "type": "integer", "value": "1" }] })),
        ("query_versions", json!({ "saved": "QUERY" })),
        ("saved_queries", json!({})),
        ("rename_query", json!({ "saved": "QUERY", "name": "Bigger" })),
        ("query", json!({ "sql": "SELECT n FROM t WHERE n > $min", "params": [{ "name": "min", "type": "integer", "value": "1" }], "limit": 1 })),
        ("export_query", json!({ "sql": "SELECT * FROM t", "format": "csv" })),
        ("create_table_from_query", json!({ "name": "mat", "sql": "SELECT n FROM t WHERE n > $min", "params": [{ "name": "min", "type": "integer", "value": "1" }], "saved": "QUERY", "version": 1 })),
        ("materialized", json!({})),
        ("sql_change", json!({ "sql": "UPDATE t SET s = 'q' WHERE n = 1" })),
        ("refresh_materialized", json!({ "table": "mat" })),
        ("delete_query", json!({ "saved": "QUERY" })),
        ("analyze", json!({"spec":{"kind":"profile","table":"t","columns":["s"]}})),
        ("analyses", json!({})),
        ("save_analysis", json!({"saved":null,"name":"Profile","spec":{"kind":"profile","table":"t","columns":["s"]},"chart":false})),
        ("materialize_analysis", json!({"name":"analysis_copy","spec":{"kind":"profile","table":"t","columns":["s"]}})),
        ("save_dashboard", json!({"saved":null,"name":"Board","tiles":[{"analysis":"ANALYSIS","x":0,"y":0,"w":6,"h":6}],"slicers":[]})),
        ("dashboards", json!({})),
        ("dashboard", json!({"dashboard":"DASHBOARD"})),
        ("set_validations", json!({"table":"t","rules":[{"column":"s","rule":{"kind":"required"}}]})),
        ("validations", json!({"table":"t"})),
        ("preview_transform", json!({"table":"t","transform":{"kind":"trim","column":"s"}})),
        ("apply_transform", json!({"table":"t","transform":{"kind":"trim","column":"s"},"name":"t_trimmed"})),
        ("set_validations", json!({"table":"t","rules":[]})),
        ("inspect_formula", json!({"table":"t","column":"twice"})),
        ("export_notes", json!({})),
        ("drill", json!({"spec":{"kind":"summary","table":"t","groups":["s"],"aggregate":"count","value":null,"pivot":null},"row":["x",1]})),
        ("delete_dashboard", json!({"dashboard":"DASHBOARD"})),
        ("delete_analysis", json!({"analysis":"ANALYSIS"})),
        ("presentation", json!({"table":"t"})),
        ("save_presentation", json!({"table":"t","presentation":{"hidden":[],"frozen":1,"formats":{},"rules":[],"colors":[{"column":"n","condition":"duplicate","color":"#FFC7CE"},{"column":"n","condition":"top","value":"3","color":"#FFC7CE"}],"totals":{"n":"sum"}}})),
        ("table_rule_values", json!({"table":"t"})),
        ("table_rule_marks", json!({"table":"t","records":[0,1]})),
        ("table_totals", json!({"table":"t"})),
        ("pivot_create", json!({"sheet":0,"row":1,"column":80,"spec":{"source":{"from":"table","table":"t"},"rows":[{"column":"s"}],"values":[{"aggregate":"count"}]}})),
        ("sheet_pivots", json!({"sheet":0})),
        ("table_uses", json!({"table":"t"})),
        ("pivot_columns", json!({"source":{"from":"table","table":"t"}})),
        ("pivot_items", json!({"source":{"from":"table","table":"t"},"column":"s"})),
        ("pivot_rows", json!({"sheet":0,"pivot":"p1","row":2,"column":81})),
        ("pivot_set", json!({"sheet":0,"pivot":"p1","spec":{"source":{"from":"table","table":"t"},"rows":[{"column":"s"}],"values":[{"aggregate":"count"}]}})),
        ("pivot_move", json!({"sheet":0,"pivot":"p1","to":0,"row":2,"column":80})),
        ("pivot_refresh", json!({"sheet":0,"pivot":"p1"})),
        ("pivot_delete", json!({"sheet":0,"pivot":"p1"})),
        ("sheet_slicer_add", json!({"sheet":0,"table":"t","column":"n","place":{"row":2,"column":6,"width":200,"height":240}})),
        ("sheet_slicers", json!({"sheet":0})),
        ("sheet_slicer_set", json!({"sheet":0,"slicer":"s1","place":{"row":3,"column":6,"width":200,"height":240}})),
        ("replace_preview", json!({"spec":{"table":"t","column":"s","find":"q","replacement":"changed"}})),
        ("replace_apply", json!({"spec":{"table":"t","column":"s","find":"q","replacement":"changed"},"revision":"PREVIEW_REV"})),
        ("replace_undo", json!({"revision":"UNDO_REV"})),
        ("functions", json!({})),
        ("test_function", json!({ "definition": { "name": "PLUSONE", "kind": "formula", "arguments": ["value"], "source": "value+1", "documentation": "", "tests": [{"arguments":["2"],"expected":"3"}] } })),
        ("publish_function", json!({ "definition": { "name": "PLUSONE", "kind": "formula", "arguments": ["value"], "source": "value+1", "documentation": "", "tests": [] } })),
        ("function_usage", json!({ "name": "PLUSONE" })),
        ("pin_functions", json!({ "pins": { "PLUSONE": 1 } })),
        ("refresh_functions", json!({})),
        ("rename_function", json!({ "name": "PLUSONE", "new_name": "ADDONE" })),
        ("delete_function", json!({ "name": "ADDONE" })),
        ("cancel", json!({ "request": 1 })),
        ("recalculate", json!({ "table": "t" })),
        ("cancel_recalculation", json!({ "table": "t" })),
        ("sheet_duplicate", json!({ "sheet": 0 })),
        ("set_sheet_charts", json!({ "sheet": 0, "charts": [{ "chart": "c1", "kind": "column", "title": "T", "data": { "row": 0, "column": 0, "rows": 3, "columns": 2 }, "row": 5, "column": 3, "width": 400, "height": 260 }] })),
        ("chart_cells", json!({ "sheet_id": 1, "area": { "row": 0, "column": 0, "rows": 3, "columns": 2 } })),
        ("move_chart", json!({ "sheet": 0, "chart": "c1", "new_sheet": "Chart" })),
        ("sheet_charts", json!({ "sheet": 0 })),
        ("sheet_place_summary", json!({ "sheet": 0, "row": 0, "column": 60, "cells": [[{ "value": "t by a" }], [{ "value": "a" }, { "value": "Count" }], [{ "value": "x" }, { "value": "2" }]], "formulas": [{ "row": 2, "column": 61, "value": "=1+1" }], "widths": [120, 0], "total": true })),
        ("set_sheet_rules", json!({ "sheet": 0, "rules": { "colors": [{ "area": { "row": 0, "column": 0, "rows": 5, "columns": 1 }, "condition": "greater", "value": "5", "color": "#FFC7CE" }], "validations": [{ "area": { "row": 30, "column": 30, "rows": 2, "columns": 1 }, "list": ["yes", "no"] }] } })),
        ("sheet_rules", json!({ "sheet": 0 })),
        ("sheet_rule_list", json!({ "sheet": 0, "row": 0, "column": 1 })),
        ("sheet_rule_problems", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 5, "columns": 2 } })),
        ("sheet_rule_scales", json!({ "sheet": 0 })),
        ("sheet_rule_check", json!({ "sheet": 0, "row": 30, "column": 30, "value": "maybe" })),
        ("sheet_checkboxes", json!({ "sheet": 0, "area": { "row": 116, "column": 50, "rows": 2, "columns": 1 }, "on": true })),
        ("sheet_shapes_edit", json!({ "sheet": 0, "edit": { "put": [{ "shape": "s1", "kind": "rectangle", "row": 118, "column": 1, "width": 80, "height": 40, "text": "a box" }] } })),
        ("sheet_shapes", json!({ "sheet": 0 })),
        ("comment_people", json!({})),
        ("sheet_group", json!({ "sheet": 0, "axis": "rows", "start": 80, "count": 4, "on": true })),
        ("sheet_fold", json!({ "sheet": 0, "axis": "rows", "start": 80, "count": 4, "collapsed": true })),
        ("sheet_fold_level", json!({ "sheet": 0, "axis": "rows", "level": 2 })),
        ("sheet_link_set", json!({ "sheet": 0, "row": 110, "column": 0, "target": "https://example.com", "text": "Example" })),
        ("sheet_links", json!({ "sheet": 0 })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 112, "column": 0, "value": "2" }, { "row": 112, "column": 1, "value": "=A113*3" }] })),
        ("goal_seek", json!({ "cell": { "sheet": 0, "row": 112, "column": 1 }, "goal": 12, "by": { "sheet": 0, "row": 112, "column": 0 } })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 130, "column": 0, "value": "=B113" }, { "row": 131, "column": 0, "value": "5" }, { "row": 132, "column": 0, "value": "6" }, { "row": 130, "column": 1, "value": "=B113" }] })),
        ("sheet_data_table_set", json!({ "sheet": 0, "table": { "area": { "row": 130, "column": 0, "rows": 3, "columns": 2 }, "column_input": { "row": 112, "column": 0 } } })),
        ("sheet_data_tables", json!({ "sheet": 0 })),
        ("sheet_data_tables_recalculate", json!({ "sheet": 0 })),
        ("sheet_data_table_delete", json!({ "sheet": 0, "area": { "row": 130, "column": 0, "rows": 3, "columns": 2 }, "clear": true })),
        ("sheet_scenario_set", json!({ "sheet": 0, "scenario": { "name": "High", "cells": [{ "row": 112, "column": 0, "value": "9" }] } })),
        ("sheet_scenarios", json!({ "sheet": 0 })),
        ("sheet_scenario_show", json!({ "sheet": 0, "name": "High" })),
        ("sheet_scenario_report", json!({ "sheet": 0, "results": [{ "row": 112, "column": 1 }] })),
        ("sheet_scenario_delete", json!({ "sheet": 0, "name": "High" })),
        ("solve", json!({ "sheet": 0, "model": { "cell": { "row": 112, "column": 1 }, "aim": "max", "by": [{ "row": 112, "column": 0, "rows": 1, "columns": 1 }], "limits": [{ "cells": { "row": 112, "column": 0, "rows": 1, "columns": 1 }, "kind": "le", "value": 4 }] }, "run": "r1" })),
        ("solve_progress", json!({ "run": "r1" })),
        ("solve_stop", json!({ "run": "r1" })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 140, "column": 0, "value": "1" }, { "row": 141, "column": 0, "value": "2" }, { "row": 142, "column": 0, "value": "3" }, { "row": 143, "column": 0, "value": "4" }, { "row": 140, "column": 1, "value": "10" }, { "row": 141, "column": 1, "value": "12" }, { "row": 142, "column": 1, "value": "14" }, { "row": 143, "column": 1, "value": "17" }] })),
        ("sheet_forecast", json!({ "sheet": 0, "plan": { "dates": { "row": 140, "column": 0, "rows": 4, "columns": 1 }, "values": { "row": 140, "column": 1, "rows": 4, "columns": 1 }, "steps": 2 } })),
        ("sheet_consolidate", json!({ "plan": { "sources": [{ "sheet": 0, "area": { "row": 140, "column": 0, "rows": 2, "columns": 2 } }, { "sheet": 0, "area": { "row": 142, "column": 0, "rows": 2, "columns": 2 } }], "combine": "sum", "to": { "sheet": 0, "row": 150, "column": 0 } } })),
        ("sheet_advanced_filter", json!({ "sheet": 0, "filter": { "area": { "row": 140, "column": 0, "rows": 4, "columns": 2 }, "unique": true, "to": { "sheet": 0, "row": 160, "column": 0 } } })),
        ("sheet_subtotals", json!({ "sheet": 0, "plan": { "area": { "row": 140, "column": 0, "rows": 4, "columns": 2 }, "by": 0, "columns": [1], "combine": "sum" } })),
        ("sheet_subtotals_remove", json!({ "sheet": 0, "area": { "row": 140, "column": 0, "rows": 9, "columns": 2 } })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 170, "column": 0, "value": "Ada Lovelace" }, { "row": 171, "column": 0, "value": "Alan Turing" }, { "row": 170, "column": 1, "value": "Ada" }] })),
        ("sheet_flash_fill", json!({ "sheet": 0, "row": 171, "column": 1 })),
        ("sheet_sparklines_set", json!({ "sheet": 0, "into": { "row": 111, "column": 5, "rows": 1, "columns": 1 }, "data": { "row": 111, "column": 0, "rows": 1, "columns": 4 }, "kind": "bars" })),
        ("sheet_sparklines", json!({ "sheet": 0 })),
        ("sheet_image_add", json!({ "sheet": 0, "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgqQgHAAFXANQWXYekAAAAAElFTkSuQmCC", "place": { "row": 113, "column": 0, "width": 40, "height": 40, "alt": "a dot" } })),
        ("sheet_images", json!({ "sheet": 0 })),
        ("image_data", json!({ "file": "4c2e34e9ab47032c166d74de7af3ee34b4e91d1f543a02cc25bd5fd60d5770ed" })),
        ("sheet_image_set", json!({ "sheet": 0, "image": "p1", "place": { "row": 114, "column": 1, "width": 60, "height": 40 } })),
        ("sheet_note_set", json!({ "sheet": 0, "row": 110, "column": 0, "text": "a note" })),
        ("sheet_notes", json!({ "sheet": 0 })),
        ("sheet_trace", json!({ "sheet": 0, "row": 0, "column": 0 })),
        ("calculation", json!({})),
        // Not by hand: the operations after it keep getting results.
        ("set_calculation", json!({ "options": { "manual": false, "iterate": true, "max_rounds": 10, "max_change": 0.01 } })),
        ("calculate", json!({ "sheet": 0 })),
        ("calculate", json!({})),
        ("book_links", json!({})),
        ("book_links_break", json!({})),
        ("sheet_formula_steps", json!({ "sheet": 0, "row": 112, "column": 1 })),
        ("sheet_checks", json!({ "sheet": 0, "area": { "row": 0, "column": 0, "rows": 200, "columns": 10 } })),
        ("sheet_special", json!({ "sheet": 0, "kind": "formulas", "row": 0, "column": 0 })),
        ("count_repeats", json!({ "place": { "in": "table", "table": "t", "columns": ["n"] } })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 100, "column": 0, "value": "a-b" }, { "row": 101, "column": 0, "value": "a-b" }] })),
        ("remove_repeats", json!({ "place": { "in": "cells", "sheet": 0, "area": { "row": 100, "column": 0, "rows": 2, "columns": 1 }, "columns": [0], "header": false } })),
        ("preview_split", json!({ "place": { "in": "cells", "sheet": 0, "area": { "row": 100, "column": 0, "rows": 2, "columns": 1 } }, "by": { "by": "delimiter", "text": "-" } })),
        ("split_column", json!({ "place": { "in": "cells", "sheet": 0, "area": { "row": 100, "column": 0, "rows": 2, "columns": 1 } }, "by": { "by": "delimiter", "text": "-" }, "replace": true })),
        ("sheet_set", json!({ "sheet": 0, "inputs": [{ "row": 116, "column": 0, "value": "ranged" }, { "row": 117, "column": 0, "value": "1" }] })),
        ("range_to_table", json!({ "sheet": 0, "area": { "row": 116, "column": 0, "rows": 2, "columns": 1 }, "name": "ranged", "header": true })),
        ("table_to_range", json!({ "table": "ranged" })),
        ("sheet_outline", json!({ "sheet": 0 })),
        ("set_sheet_page_setup", json!({ "sheet": 0, "setup": { "landscape": true, "row_breaks": [40] } })),
        ("sheet_page_setup", json!({ "sheet": 0 })),
        ("set_sheet_locks", json!({ "sheet": 0, "locks": { "sheet": false, "ranges": [{ "area": { "row": 90, "column": 0, "rows": 1, "columns": 1 } }] } })),
        ("sheet_locks", json!({})),
        ("unprotect_sheet", json!({ "sheet": 0 })),
        ("workbook_structure", json!({})),
        ("set_workbook_structure", json!({ "on": false })),
        ("sheet_reorder", json!({ "sheet": 1, "to": 0 })),
        ("sheet_hide", json!({ "sheet": 1 })),
        ("hidden_sheets", json!({})),
        ("sheet_unhide", json!({ "name": "HIDDEN" })),
    ]
}

// ------------------------------------------------------------- accounts mode

pub const ADMIN_EMAIL: &str = "admin@example.com";
pub const ADMIN_PASSWORD: &str = "correct horse battery";

impl TestServer {
    /// `--auth accounts` with the instance admin created at start.
    pub async fn start_accounts(data_dir: &Path, configure: impl FnOnce(&mut Config)) -> TestServer {
        Self::start_with(data_dir, |c| {
            c.auth.mode = alephgrid_server::auth::AuthMode::Accounts;
            c.auth.bootstrap = Some((ADMIN_EMAIL.into(), ADMIN_PASSWORD.into()));
            configure(c);
        })
        .await
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Sign in with a password.
    pub async fn login(&self, email: &str, password: &str) -> Result<Session, (u16, Value)> {
        let res = self
            .http
            .post(self.url("/api/auth/login"))
            .header("Origin", self.origin())
            .json(&json!({ "email": email, "password": password }))
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let cookie = session_cookie(res.headers());
        let body: Value = res.json().await.unwrap_or(Value::Null);
        match cookie {
            Some(c) if status == 200 => Ok(Session { addr: self.addr, http: self.http.clone(), cookie: Some(c), bearer: None, me: body }),
            _ => Err((status, body)),
        }
    }

    pub async fn admin(&self) -> Session {
        self.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.expect("admin signs in")
    }

    /// A client with no credentials at all.
    pub fn anonymous(&self) -> Session {
        Session { addr: self.addr, http: self.http.clone(), cookie: None, bearer: None, me: Value::Null }
    }

    /// A client sending `Authorization: Bearer <token>`.
    pub fn bearer(&self, token: &str) -> Session {
        Session { addr: self.addr, http: self.http.clone(), cookie: None, bearer: Some(token.into()), me: Value::Null }
    }

    /// Accept an invitation by creating a password user; returns the signed-in session.
    pub async fn accept(&self, code: &str, name: &str, password: &str) -> Session {
        let res = self
            .http
            .post(self.url("/api/invites/accept"))
            .header("Origin", self.origin())
            .json(&json!({ "code": code, "name": name, "password": password }))
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let cookie = session_cookie(res.headers());
        let body: Value = res.json().await.unwrap_or(Value::Null);
        assert_eq!(status, 200, "accepting the invitation: {body}");
        Session { addr: self.addr, http: self.http.clone(), cookie, bearer: None, me: body }
    }
}

/// The session cookie's value from a response's `Set-Cookie`.
pub fn session_cookie(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find_map(|v| {
        let first = v.split(';').next()?;
        let (k, val) = first.split_once('=')?;
        (k == "alephgrid_session" && !val.is_empty()).then(|| val.to_string())
    })
}

/// A client of one principal: its cookie or bearer token on every request, and this
/// server's `Origin` (as a browser page of the server would send).
#[derive(Clone)]
pub struct Session {
    pub addr: SocketAddr,
    pub http: reqwest::Client,
    pub cookie: Option<String>,
    pub bearer: Option<String>,
    /// What signing in returned (`/api/me`).
    pub me: Value,
}

impl Session {
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn user_id(&self) -> String {
        self.me["user"]["id"].as_str().unwrap_or_default().to_string()
    }

    fn credentials(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(c) = &self.cookie {
            req = req.header("Cookie", format!("alephgrid_session={c}")).header(alephgrid_server::auth::csrf::HEADER, "1");
        }
        if let Some(b) = &self.bearer {
            req = req.header("Authorization", format!("Bearer {b}"));
        }
        req.header("Origin", format!("http://{}", self.addr))
    }

    pub async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.credentials(self.http.request(method, self.url(path)));
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn send_bytes(&self, method: reqwest::Method, path: &str, bytes: Vec<u8>) -> (u16, Value) {
        let res = self.credentials(self.http.request(method, self.url(path))).body(bytes).send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        self.send(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(reqwest::Method::POST, path, Some(body)).await
    }

    /// `body` of a 2xx reply, or a panic naming the request.
    pub async fn ok(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let (status, v) = self.send(method.clone(), path, body).await;
        assert!((200..300).contains(&status), "{method} {path}: {status} {v}");
        v
    }

    pub async fn ws(&self, workbook: &str) -> Result<Ws, String> {
        let mut headers = vec![("Origin".to_string(), format!("http://{}", self.addr))];
        if let Some(c) = &self.cookie {
            headers.push(("Cookie".into(), format!("alephgrid_session={c}")));
        }
        if let Some(b) = &self.bearer {
            headers.push(("Authorization".into(), format!("Bearer {b}")));
        }
        Ws::try_connect_with(self.addr, workbook, &headers).await
    }

    /// Invite `email` to `org`, optionally with a role in `space`; returns the code.
    pub async fn invite(&self, org: &str, email: &str, space: Option<&str>, role: Option<&str>) -> String {
        let v = self
            .ok(reqwest::Method::POST, &format!("/api/orgs/{org}/invites"), Some(json!({ "email": email, "space": space, "space_role": role })))
            .await;
        v["code"].as_str().unwrap().to_string()
    }
}

impl Ws {
    /// Connect with extra request headers (credentials, `Origin`).
    pub async fn try_connect_with(addr: SocketAddr, workbook: &str, headers: &[(String, String)]) -> Result<Ws, String> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://{addr}/ws/{workbook}").into_client_request().map_err(|e| e.to_string())?;
        for (k, v) in headers {
            req.headers_mut().insert(
                tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                tokio_tungstenite::tungstenite::http::HeaderValue::from_str(v).unwrap(),
            );
        }
        let (stream, _) = tokio_tungstenite::connect_async(req).await.map_err(|e| match e {
            tokio_tungstenite::tungstenite::Error::Http(r) => format!("HTTP {}", r.status().as_u16()),
            other => other.to_string(),
        })?;
        let mut ws = Ws { stream, next_id: 1, session: 0, events: vec![], replies: Default::default(), hello: Value::Null };
        let hello = ws.next_message().await.ok_or("closed before hello")?;
        assert_eq!(hello["event"], "hello");
        ws.session = hello["session"].as_u64().unwrap();
        ws.hello = hello;
        Ok(ws)
    }

    /// The error code of a request's reply (`None` if it succeeded or the connection closed).
    pub async fn code(&mut self, op: &str, params: Value) -> Option<String> {
        let id = self.send(op, params).await;
        let r = self.reply(id).await?;
        (r["ok"] != true).then(|| r["code"].as_str().unwrap_or("").to_string())
    }
}
