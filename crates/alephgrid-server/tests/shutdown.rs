//! 3.09: SIGTERM stops admitting work, drains, checkpoints, records allocations as stopped
//! and exits 0. Acknowledged changes survive; unacknowledged ones are complete or absent;
//! an import cut short leaves no table. A second signal exits at once. This is process
//! termination only (the OS keeps its page cache); it says nothing about power loss.
//! Also here, because these tests read what the program prints: which log lines a person sees.

mod common;

use std::process::{Child, Command, Stdio};
use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};

struct Proc {
    child: Child,
    addr: std::net::SocketAddr,
    /// One keep-alive client for every request of the test (a fresh client per request
    /// leaves a socket in TIME_WAIT each time, and a full run exhausts local ports).
    http: reqwest::Client,
    /// What the program printed so far.
    printed: Arc<Mutex<String>>,
}

/// Teardown always ends the server, even when the test failed half way.
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn spawn(data_dir: &std::path::Path, extra: &[&str]) -> Proc {
    spawn_logging(data_dir, extra, None).await
}

async fn spawn_logging(data_dir: &std::path::Path, extra: &[&str], rust_log: Option<&str>) -> Proc {
    // These tests are about shutdown, not sign-in: every client on this machine may change data.
    let mut args = vec!["--data-dir", data_dir.to_str().unwrap(), "--threads", "2", "--unsafe-trust-loopback"];
    // Let the child reserve its own port. Releasing a probe listener first races
    // parallel tests and a TCP readiness probe can connect to the wrong child.
    args.extend(["--port", "0"]);
    args.extend(extra);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alephgrid"));
    // A process group of its own, so that `signal` reaches the server and not this test.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x200);
    cmd.env_remove("RUST_LOG");
    cmd.envs(rust_log.map(|levels| ("RUST_LOG", levels)));
    let mut child = cmd.args(&args).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let printed = Arc::new(Mutex::new(String::new()));
    let keep = printed.clone();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            keep.lock().unwrap().push_str(&format!("{line}\n"));
            if let Some(url) = line.split("Alephgrid is running → http://").nth(1) {
                if let Ok(addr) = url.split('/').next().unwrap_or("").parse::<std::net::SocketAddr>() {
                    if let Some(tx) = tx.take() { let _ = tx.send(addr); }
                }
            }
        }
    });
    let addr = match tokio::time::timeout(Duration::from_secs(30), rx).await {
        Ok(Ok(addr)) => addr,
        other => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("server did not report its bound address: {other:?}");
        }
    };
    Proc { child, addr, http: reqwest::Client::new(), printed }
}

impl Proc {
    /// Windows has no SIGTERM: a Ctrl-Break event is what another program can send there.
    #[cfg(windows)]
    fn signal(&self, _sig: &str) {
        use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, CTRL_BREAK_EVENT};
        // SAFETY: takes two numbers; the id is of a process group this test started.
        let ok = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.child.id()) };
        assert!(ok != 0, "{}", std::io::Error::last_os_error());
    }

    #[cfg(not(windows))]
    fn signal(&self, sig: &str) {
        let ok = Command::new("kill").args([sig, &self.child.id().to_string()]).status().unwrap().success();
        assert!(ok);
    }

    /// Wait for the process to exit (bounded) and return its exit code.
    async fn exit_code(mut self, within: Duration) -> Option<i32> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("the server did not exit within {within:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn create(p: &Proc, name: &str) -> String {
    let r: Value = p.http.post(format!("http://{}/api/workbooks", p.addr)).json(&json!({ "name": name })).send().await.unwrap().json().await.unwrap();
    r["id"].as_str().unwrap().to_string()
}

fn record(dir: &std::path::Path, wb: &str) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join(".control/allocations").join(format!("{wb}.json"))).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_when_idle_exits_cleanly_and_records_allocations_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &[]).await;
    let wb = create(&p, "idle").await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 1 AS x" })).await;
    p.signal("-TERM");
    let closed = ws.event("workbook_closed").await.expect("sessions are told");
    assert_eq!(closed["reason"], "shutdown");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
    assert_eq!(record(dir.path(), &wb)["state"], "stopped", "a clean stop, not a lost allocation");
    assert!(!dir.path().join(".tmp").join(&wb).exists());
    let p = spawn(dir.path(), &[]).await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT x FROM t" })).await["rows"], json!([[1]]));
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_a_stream_of_edits_keeps_every_acknowledged_one() {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &[]).await;
    let wb = create(&p, "stream").await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 0 AS a, 0 AS b FROM range(2000)" })).await;
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    // Edits one after another; the signal arrives after 300 of them. Every edit that got
    // a success reply is acknowledged; the stream stops at the first failure or close.
    let mut acked = Vec::new();
    for k in 0..2000u64 {
        if k == 300 {
            p.signal("-TERM");
        }
        // Two cells per edit: each edit is all or nothing.
        let r = ws.call("edit", json!({ "view_id": view, "edits": [{ "row": k, "column": "a", "value": "1" }, { "row": k, "column": "b", "value": "1" }] })).await;
        match r {
            Ok(_) => acked.push(k),
            Err(_) => break,
        }
    }
    let code = p.exit_code(Duration::from_secs(30)).await;
    assert_eq!(code, Some(0));
    assert!(acked.len() >= 300, "{} acknowledged", acked.len());
    let p = spawn(dir.path(), &[]).await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    let v = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    let rows = ws.all_rows(v).await;
    for k in &acked {
        assert_eq!(rows[*k as usize], json!([1, 1]), "acknowledged edit of row {k} is present");
    }
    for (k, r) in rows.iter().enumerate() {
        assert!(r == &json!([0, 0]) || r == &json!([1, 1]), "row {k} is half-applied: {r}");
    }
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_an_import_leaves_a_whole_table_or_none() {
    let dir = tempfile::tempdir().unwrap();
    // A short grace period, so the import is interrupted rather than waited for.
    let p = spawn(dir.path(), &["--shutdown-grace", "1"]).await;
    let wb = create(&p, "import").await;
    let mut csv = String::with_capacity(80_000_000);
    csv.push_str("a,b,c\n");
    for i in 0..4_000_000u64 {
        csv.push_str(&format!("{i},{},{}\n", i % 97, i * 3));
    }
    let http = p.http.clone();
    let staged: Value = http
        .post(format!("http://{}/api/workbooks/{wb}/uploads?filename=big.csv", p.addr))
        .body(csv)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let upload = staged["upload_id"].as_str().unwrap().to_string();
    let url = format!("http://{}/api/workbooks/{wb}/uploads/{upload}/import", p.addr);
    let import = tokio::spawn(async move { http.post(url).json(&json!({ "job": "j" })).send().await.map(|r| r.status().as_u16()) });
    // Signal once the import is running.
    let status_url = format!("http://{}/api/workbooks/{wb}/jobs/j", p.addr);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let st: Value = reqwest::get(&status_url).await.unwrap().json().await.unwrap();
        if st["running"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "the import never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    p.signal("-TERM");
    let reply = import.await.unwrap();
    assert_eq!(p.exit_code(Duration::from_secs(30)).await, Some(0));
    let p = spawn(dir.path(), &[]).await;
    let info: Value = reqwest::get(format!("http://{}/api/workbooks/{wb}", p.addr)).await.unwrap().json().await.unwrap();
    let tables = info["tables"].as_array().unwrap();
    match tables.as_slice() {
        [] => {}
        [t] => assert_eq!(t["row_count"], 4_000_000, "a table that exists is complete"),
        other => panic!("{other:?}"),
    }
    assert!(!matches!(reply, Ok(200)) || tables.len() == 1, "an acknowledged import must be there");
    eprintln!("import reply during shutdown: {reply:?}; tables after restart: {}", tables.len());
    assert!(files_under(&dir.path().join(".uploads")).is_empty(), "staged files do not survive a restart");
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_signal_exits_at_once_and_committed_changes_survive() {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &["--shutdown-grace", "60"]).await;
    let wb = create(&p, "twice").await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 5 AS x" })).await;
    // Something long is running, so the first signal starts a long drain. An agent runs it:
    // a query of this session would be stopped as soon as the shutdown ends the session, and
    // the server could be gone before the second signal.
    let agent: Value = p.http.post(format!("http://{}/api/agents", p.addr)).json(&json!({ "name": "long", "workbooks": [wb], "days": 1 })).send().await.unwrap().json().await.unwrap();
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "run_query", "arguments": { "workbook": wb, "sql": "SELECT sum(i) FROM range(100000000000) r(i)" } } });
    let long = p.http.post(format!("http://{}/mcp", p.addr)).bearer_auth(agent["secret"].as_str().unwrap()).json(&call);
    tokio::spawn(async move { long.send().await.map(|r| r.status()) });
    let resources = format!("http://{}/api/admin/resources", p.addr);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let u: Value = reqwest::get(&resources).await.unwrap().json().await.unwrap();
        if u["allocations"].as_array().unwrap().iter().any(|a| a["jobs"].as_u64() > Some(0)) {
            break;
        }
        assert!(Instant::now() < deadline, "the query never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    p.signal("-TERM");
    // Draining has begun once the session is told the workbook is closing.
    ws.event("workbook_closed").await.expect("closing announced");
    // Long enough for a drain with nothing to wait for to be over.
    tokio::time::sleep(Duration::from_secs(2)).await;
    p.signal("-TERM");
    let started = Instant::now();
    let code = p.exit_code(Duration::from_secs(10)).await;
    assert_eq!(code, Some(130));
    assert!(started.elapsed() < Duration::from_secs(10));
    let p = spawn(dir.path(), &[]).await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT x FROM t" })).await["rows"], json!([[5]]));
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
}

/// How many hours the clock of `NOW()` is from UTC in a server started with `extra`. `TODAY()`
/// must be the day of the same clock.
async fn clock_of(extra: &[&str]) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), extra).await;
    let wb = create(&p, "clock").await;
    let mut ws = Ws::connect(p.addr, &wb).await;
    ws.ok("sheet_create", json!({ "name": "Days" })).await;
    let sheet = ws.ok("sheets", json!({})).await.as_array().unwrap().iter().find(|s| s["name"] == "Days").unwrap()["index"].clone();
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 0, "value": "=TEXT(NOW(),\"0.00000\")" }, { "row": 0, "column": 1, "value": "=TEXT(TODAY(),\"0\")" }] })).await;
    let utc = 25_569.0 + std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() / 86_400.0;
    let rows = ws.ok("sheet_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": 1, "column_count": 2 })).await["rows"].clone();
    let cell = |c: usize| rows[0][c][0].as_str().and_then(|v| v.parse::<f64>().ok()).unwrap_or_else(|| panic!("{rows}"));
    let (now, today) = (cell(0), cell(1));
    assert!(today == now.floor() || (now - now.round()).abs() < 0.001, "TODAY {today}, NOW {now}");
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
    (now - utc) * 24.0
}

/// Kiritimati and the far side of the date line never have the same date.
#[tokio::test(flavor = "multi_thread")]
async fn now_and_today_follow_the_zone_that_the_operator_names() {
    for (zone, hours) in [("Pacific/Kiritimati", 14.0), ("Etc/GMT+12", -12.0), ("UTC", 0.0)] {
        let got = clock_of(&["--time-zone", zone]).await;
        assert!((got - hours).abs() < 0.05, "{zone}: {got} hours from UTC");
    }
}

/// Without a named zone, local mode takes the one set in Windows. This changes the zone of the
/// machine, so it runs on CI only, and puts back what was there.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn local_mode_follows_the_zone_set_in_windows() {
    if std::env::var_os("CI").is_none() {
        eprintln!("not run: it changes the time zone of this computer (set CI to run it)");
        return;
    }
    fn tzutil(args: &[&str]) -> String {
        let out = Command::new("tzutil").args(args).output().unwrap();
        assert!(out.status.success(), "tzutil {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
    struct Before(String);
    impl Drop for Before {
        fn drop(&mut self) {
            let _ = Command::new("tzutil").args(["/s", &self.0]).status();
        }
    }
    let _before = Before(tzutil(&["/g"]));
    for (zone, hours) in [("India Standard Time", 5.5), ("Line Islands Standard Time", 14.0), ("Dateline Standard Time", -12.0), ("UTC", 0.0)] {
        tzutil(&["/s", zone]);
        let got = clock_of(&[]).await;
        assert!((got - hours).abs() < 0.05, "{zone}: {got} hours from UTC");
    }
}

/// The information lines of the server's own parts, as printed.
fn server_lines(printed: &str) -> Vec<&str> {
    printed.lines().filter(|l| l.contains("INFO") && l.contains("alephgrid_server::")).collect()
}

/// Waits until the program printed this.
async fn until_printed(p: &Proc, text: &str) -> String {
    for _ in 0..500 {
        let printed = p.printed.lock().unwrap().clone();
        if printed.contains(text) {
            return printed;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{text:?} was not printed: {}", p.printed.lock().unwrap());
}

/// "allocation ready" and its like tell a person at their own computer nothing. They stay in the
/// diagnostics bundle, where somebody who helps that person finds them.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_at_their_own_computer_sees_no_server_lines() {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &[]).await;
    create(&p, "mine").await;
    let bundle = p.http.get(format!("http://{}/api/admin/diagnostics", p.addr)).send().await.unwrap().text().await.unwrap();
    assert!(bundle.contains("allocation ready"), "the bundle keeps the line: {bundle}");
    p.signal("-TERM");
    let printed = until_printed(&p, "stopped cleanly").await;
    assert_eq!(server_lines(&printed), Vec::<&str>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_for_others_a_log_collector_and_rust_log_get_every_line() {
    for (how, extra, rust_log) in [
        ("accounts", &["--auth", "accounts"][..], None),
        ("json", &["--log-format", "json"][..], None),
        ("RUST_LOG", &[][..], Some("alephgrid=info")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_logging(dir.path(), extra, rust_log).await;
        let printed = until_printed(&p, "of disk in reserve").await;
        assert!(!server_lines(&printed).is_empty(), "{how}: {printed}");
    }
}
