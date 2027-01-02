//! 3.09: SIGTERM stops admitting work, drains, checkpoints, records allocations as stopped
//! and exits 0. Acknowledged changes survive; unacknowledged ones are complete or absent;
//! an import cut short leaves no table. A second signal exits at once. This is process
//! termination only (the OS keeps its page cache); it says nothing about power loss.
//! Also here, because these tests read what the program prints: which log lines a person sees, and in
//! which folder it keeps workbooks.

mod common;

use std::process::{Child, Command, Stdio};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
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
    let mut cmd = program();
    // These tests are about shutdown, not sign-in: every client on this machine may change data.
    cmd.arg("--data-dir").arg(data_dir).arg("--unsafe-trust-loopback").args(extra);
    cmd.envs(rust_log.map(|levels| ("RUST_LOG", levels)));
    start(cmd).await
}

/// The program, without what the environment of these tests would tell it.
fn program() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alephgrid"));
    // A process group of its own, so that `signal` reaches the server and not this test.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x200);
    cmd.env_remove("RUST_LOG").env_remove("ALEPHGRID_DATA_DIR");
    cmd
}

/// Starts a server with the arguments that `cmd` has, and waits until it says where it listens.
async fn start(mut cmd: Command) -> Proc {
    // Let the child reserve its own port. Releasing a probe listener first races
    // parallel tests and a TCP readiness probe can connect to the wrong child.
    cmd.args(["--threads", "2", "--port", "0", "--no-browser"]);
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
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
    let mut csv = String::with_capacity(80_000_000);
    csv.push_str("a,b,c\n");
    for i in 0..4_000_000u64 {
        csv.push_str(&format!("{i},{},{}\n", i % 97, i * 3));
    }
    // A short grace period, so the import is interrupted rather than waited for.
    sigterm_during_import("big.csv", csv.into_bytes(), "1").await;
}

/// A Parquet file is read and written by several threads at once. That is soon done, so there is no
/// grace period here, and at least one of three imports must really have been interrupted.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_a_parquet_import_leaves_a_whole_table_or_none() {
    let files = tempfile::tempdir().unwrap();
    let path = files.path().join("big.parquet");
    let mut wb = alephgrid_core::Workbook::open_in_memory().unwrap();
    wb.create_table_from_query("big", "SELECT i AS a, i % 97 AS b, 'text ' || (i * 3) AS c FROM range(4000000) r(i)").unwrap();
    wb.export_table("big", &path, alephgrid_core::ExportFormat::Parquet).unwrap();
    drop(wb);
    let file = std::fs::read(&path).unwrap();
    let mut interrupted = 0;
    for _ in 0..3 {
        interrupted += usize::from(!sigterm_during_import("big.parquet", file.clone(), "0").await);
    }
    assert!(interrupted > 0, "every import was done before it could be interrupted; make the file larger");
}

/// Sends `file` to the workbook `wb`. The address that imports it.
async fn staged_import(p: &Proc, wb: &str, filename: &str, file: Vec<u8>) -> String {
    let uploads = format!("http://{}/api/workbooks/{wb}/uploads", p.addr);
    let staged: Value = p.http.post(format!("{uploads}?filename={filename}")).body(file).send().await.unwrap().json().await.unwrap();
    format!("{uploads}/{}/import", staged["upload_id"].as_str().unwrap())
}

/// Ends the server, with so many seconds of grace, while it imports `file`, which has 4,000,000 rows.
/// Whether the Table is there after the next start.
async fn sigterm_during_import(filename: &str, file: Vec<u8>, grace: &str) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &["--shutdown-grace", grace]).await;
    let wb = create(&p, "import").await;
    let url = staged_import(&p, &wb, filename, file.clone()).await;
    let http = p.http.clone();
    let import = tokio::spawn(async move { http.post(url).json(&json!({ "job": "j" })).send().await.map(|r| r.status().as_u16()) });
    // Signal once the import is running.
    let status_url = format!("http://{}/api/workbooks/{wb}/jobs/j", p.addr);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let st: Value = reqwest::get(&status_url).await.unwrap().json().await.unwrap();
        // Or it is done already: then it counts as one that was not interrupted.
        if st["running"] == true || import.is_finished() {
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
    if tables.is_empty() {
        // It was the signal that ended it: the same file comes in now.
        let url = staged_import(&p, &wb, filename, file).await;
        let done = p.http.post(url).json(&json!({})).send().await.unwrap();
        let (status, body) = (done.status().as_u16(), done.json::<Value>().await.unwrap());
        assert_eq!((status, &body["table"]["row_count"]), (200, &json!(4_000_000)), "{body}");
    }
    p.signal("-TERM");
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
    tables.len() == 1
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

/// Warnings stay: they say what does not work, and why.
#[tokio::test(flavor = "multi_thread")]
async fn a_person_at_their_own_computer_sees_the_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let p = spawn(dir.path(), &["--python-runtime", "/nope"]).await;
    let printed = until_printed(&p, "Python functions cannot run").await;
    let line = printed.lines().find(|l| l.contains("Python functions cannot run")).unwrap();
    assert!(line.contains("WARN"), "{line}");
    assert_eq!(server_lines(&printed), Vec::<&str>::new(), "this terminal is not the quiet one");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_for_others_a_log_collector_and_rust_log_get_every_line() {
    for (how, extra, rust_log) in [
        ("accounts", &["--auth", "accounts"][..], None),
        // `start` reads an address where the program prints this URL. Nothing asks that address.
        ("public URL", &["--public-url", "http://127.0.0.1:443"][..], None),
        ("json", &["--log-format", "json"][..], None),
        ("RUST_LOG", &[][..], Some("alephgrid=info")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_logging(dir.path(), extra, rust_log).await;
        let printed = until_printed(&p, "of disk in reserve").await;
        assert!(!server_lines(&printed).is_empty(), "{how}: {printed}");
    }
}

/// The folders of a made computer: a person's home, and the one Scoop keeps Alephgrid in.
struct Computer {
    _all: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    scoop: PathBuf,
}

impl Computer {
    fn new() -> Computer {
        let all = tempfile::tempdir().unwrap();
        // On macOS the way to a temporary folder is a link, and the program names the real place.
        let root = if cfg!(windows) { all.path().to_path_buf() } else { all.path().canonicalize().unwrap() };
        let (home, scoop) = (folder(&root, "home/ann"), folder(&root, "scoop/apps/alephgrid/0.7.1"));
        Computer { _all: all, root, home, scoop }
    }

    /// The program as this person starts it in the folder `here`, with no data folder named.
    fn program(&self, here: &Path) -> Command {
        let mut cmd = program();
        cmd.current_dir(here).env("HOME", &self.home).env("USERPROFILE", &self.home);
        cmd
    }

    /// The same for a server in which every client on this machine may change data.
    fn server(&self, here: &Path) -> Command {
        let mut cmd = self.program(here);
        cmd.arg("--unsafe-trust-loopback");
        cmd
    }
}

/// The folder `path` under `root`, made, with the strokes of this system.
fn folder(root: &Path, path: &str) -> PathBuf {
    let dir: PathBuf = root.join(path).components().collect();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A link to the folder `to`. On Windows a junction, which needs no rights.
fn link(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    {
        let made = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    }
}

/// Who may use a folder: its mode, and on Windows whether it is the current user's alone.
#[cfg(unix)]
fn rights(dir: &Path) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir).unwrap().permissions()) & 0o7777
}

#[cfg(windows)]
fn rights(dir: &Path) -> bool {
    alephgrid_auth::private::is_private(dir).unwrap()
}

/// Stops the server. Gives back the folder it said it uses, and what it said about that folder.
async fn said(p: Proc) -> (String, String) {
    p.signal("-TERM");
    let printed = until_printed(&p, "stopped cleanly").await;
    assert_eq!(p.exit_code(Duration::from_secs(20)).await, Some(0));
    let mut lines = printed.split_once("  Data: ").expect("the folder is printed").1.lines();
    let dir = lines.next().unwrap().to_string();
    (dir, lines.take_while(|l| !l.is_empty()).map(str::trim).collect::<Vec<_>>().join("\n"))
}

/// The ids in alphabetical order. The server gives them by the time of the last use.
async fn workbooks(p: &Proc) -> Vec<String> {
    let list: Value = p.http.get(format!("http://{}/api/workbooks", p.addr)).send().await.unwrap().json().await.unwrap();
    let mut ids: Vec<_> = list.as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap_or_else(|| panic!("{list}")).to_string()).collect();
    ids.sort();
    ids
}

/// A double-click on the program starts it in the program's own folder. Scoop deletes that folder when it
/// removes the program, and every workbook in it.
#[tokio::test(flavor = "multi_thread")]
async fn new_workbooks_are_not_kept_in_a_folder_that_scoop_deletes() {
    let c = Computer::new();
    let data = c.home.join("alephgrid-data");
    let p = start(c.server(&c.scoop)).await;
    let wb = create(&p, "mine").await;
    assert!(!c.scoop.join("alephgrid-data").exists(), "the workbook is in the folder that Scoop deletes");
    assert!(data.join(&wb).join("workbook.json").is_file(), "the workbook is not in the home folder");
    let told = format!("The folder you started Alephgrid in belongs to Scoop, which can delete it with the program. So your workbooks are kept in {}.", data.display());
    assert_eq!(said(p).await, (data.display().to_string(), told));

    // It gets the rights of every data folder that the server makes.
    said(start(c.server(&c.root)).await).await;
    assert_eq!(rights(&data), rights(&c.root.join("alephgrid-data")));
    #[cfg(windows)]
    assert!(rights(&data), "other accounts can open it");
}

/// Scoop and winget can be set to keep programs in any folder, and uv and pipx keep this one in the `bin` of
/// a Python environment. Each finds the same home folder.
#[tokio::test(flavor = "multi_thread")]
async fn scoop_winget_and_python_environments_are_known_in_any_folder() {
    let c = Computer::new();
    let data = c.home.join("alephgrid-data");
    folder(&c.root, "tools/shims");
    std::fs::write(folder(&c.root, "uv/tools/alephgrid").join("pyvenv.cfg"), "").unwrap();
    let mut made = Vec::new();
    for (place, who) in [
        ("tools/apps/alephgrid/0.7.1", "Scoop"),
        ("programs/Alephgrid.Alephgrid_Microsoft.Winget.Source_8wekyb3d8bbwe", "winget"),
        ("uv/tools/alephgrid/bin", "your Python package manager"),
    ] {
        let p = start(c.server(&folder(&c.root, place))).await;
        assert_eq!(workbooks(&p).await, made, "{who}");
        let wb = create(&p, who).await;
        assert!(data.join(&wb).join("workbook.json").is_file(), "{who}: the workbook is not in the home folder");
        made.push(wb);
        made.sort();
        let (used, told) = said(p).await;
        assert_eq!(used, data.display().to_string(), "{who}");
        assert!(told.contains(&format!("belongs to {who}, which can delete it")), "{told}");
    }
}

/// Workbooks that are there already stay in sight, and what the warning says to do works.
#[tokio::test(flavor = "multi_thread")]
async fn workbooks_in_scoops_folder_are_used_with_a_warning_until_somebody_moves_them() {
    let c = Computer::new();
    let (there, home) = (c.scoop.join("alephgrid-data"), c.home.join("alephgrid-data"));
    let danger = "Your workbooks are in a folder that Scoop can delete when it updates or removes Alephgrid.";
    // A person who names that folder gets the warning too.
    let mut named = c.server(&c.root);
    named.arg("--data-dir").arg(&there);
    let p = start(named).await;
    let mine = [create(&p, "mine").await];
    let what_to_do = format!("Stop Alephgrid, move {} to another folder, and name its new place with --data-dir.", there.display());
    assert_eq!(said(p).await, (there.display().to_string(), format!("{danger} {what_to_do}")));

    let p = start(c.server(&c.scoop)).await;
    assert_eq!(workbooks(&p).await, mine);
    let what_to_do = format!("Stop Alephgrid and move {} to your home folder, {}.", there.display(), c.home.display());
    assert_eq!(said(p).await, ("./alephgrid-data".to_string(), format!("{danger} {what_to_do}")));
    assert!(there.is_dir() && !home.exists(), "the program moves nothing itself");

    std::fs::rename(&there, &home).unwrap();
    let p = start(c.server(&c.scoop)).await;
    assert_eq!(workbooks(&p).await, mine);
    assert_eq!(said(p).await.0, home.display().to_string());
}

/// Somebody linked a folder of their own into the folder of the program, to keep their workbooks.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_a_safe_folder_is_used_as_it_is() {
    let c = Computer::new();
    let kept = folder(&c.home, "Documents/workbooks");
    #[cfg(unix)]
    std::fs::set_permissions(&kept, std::os::unix::fs::PermissionsExt::from_mode(0o750)).unwrap();
    let before = rights(&kept);
    link(&kept, &c.scoop.join("alephgrid-data"));
    let p = start(c.server(&c.scoop)).await;
    let wb = create(&p, "mine").await;
    assert!(kept.join(&wb).join("workbook.json").is_file(), "the workbook is not behind the link");
    assert_eq!(said(p).await, ("./alephgrid-data".to_string(), String::new()));

    // Scoop's own link to the version in use is another way to the same place.
    let current = c.scoop.with_file_name("current");
    link(&c.scoop, &current);
    let p = start(c.server(&current)).await;
    assert_eq!(workbooks(&p).await, [wb]);
    assert_eq!(said(p).await, ("./alephgrid-data".to_string(), String::new()));
    assert!(!c.home.join("alephgrid-data").exists());
    assert_eq!(rights(&kept), before, "Alephgrid did not make this folder, so it leaves its rights as they are");
}

/// Everywhere else nothing changes, also where somebody unpacked the zip by hand.
#[tokio::test(flavor = "multi_thread")]
async fn in_an_ordinary_folder_workbooks_are_kept_there_as_before() {
    let c = Computer::new();
    let here = folder(&c.root, "Downloads/alephgrid-0.7.1");
    let p = start(c.server(&here)).await;
    let wb = create(&p, "mine").await;
    assert!(here.join("alephgrid-data").join(&wb).join("workbook.json").is_file(), "the workbook is not in the folder of the start");
    assert_eq!(said(p).await, ("./alephgrid-data".to_string(), String::new()));
    assert!(!c.home.join("alephgrid-data").exists());
    let help = c.program(&here).arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("[default: ./alephgrid-data]"), "{help}");
}

/// Also when it is the folder that Alephgrid would choose: a person who named it needs no explanation.
#[tokio::test(flavor = "multi_thread")]
async fn a_data_folder_that_the_person_names_wins() {
    let c = Computer::new();
    let documents = folder(&c.root, "Documents");
    for (variable, data) in [(false, documents.join("flag")), (true, documents.join("variable")), (false, c.home.join("alephgrid-data"))] {
        let mut cmd = c.server(&c.scoop);
        if variable {
            cmd.env("ALEPHGRID_DATA_DIR", &data);
        } else {
            cmd.arg("--data-dir").arg(&data);
        }
        let p = start(cmd).await;
        let wb = create(&p, "mine").await;
        assert!(data.join(&wb).join("workbook.json").is_file(), "{}", data.display());
        assert_eq!(said(p).await, (data.display().to_string(), String::new()));
        assert!(!c.scoop.join("alephgrid-data").exists());
    }
}

/// A command that looks elsewhere finds no workbooks, or makes a folder that the next start then takes
/// for the one with the workbooks. `alephgrid extensions` downloads, so no test starts it: the tests in
/// src/data_folder.rs read its default instead.
#[tokio::test(flavor = "multi_thread")]
async fn every_command_finds_the_workbooks_that_are_in_the_home_folder() {
    let c = Computer::new();
    let data = c.home.join("alephgrid-data");
    let cities = c.root.join("cities.csv");
    std::fs::write(&cities, "city\nPune\n").unwrap();
    let mut missed = Vec::new();
    let mut ask = |cmd: &mut Command, args: &[&str], answer: &str| {
        let out = cmd.args(args).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if !out.status.success() || !text.contains(answer) {
            missed.push(format!("{args:?}: {text}"));
        }
    };
    // The server is told the folder, so that each command is judged by itself. `open` needs a server that
    // does not trust every program.
    let mut cmd = c.program(&c.scoop);
    cmd.arg("--data-dir").arg(&data).arg(&cities);
    let p = start(cmd).await;
    ask(&mut c.program(&c.scoop), &["open", "--print"], &data.join(".control").join("run").display().to_string());
    said(p).await;
    ask(&mut c.program(&c.scoop), &["diagnose"], "\"workbooks\": 1,");
    ask(&mut c.program(&c.scoop), &["keys", "rotate-signing", "receipts", "--yes"], "rotated the receipts keys");
    ask(&mut c.program(&c.scoop), &["receipts", "export"], "key_rotated");
    // This one reads its arguments itself, and the variable too, like the others.
    ask(c.program(&c.root).env("ALEPHGRID_DATA_DIR", &data), &["receipts", "export"], "key_rotated");
    ask(&mut c.program(&c.scoop), &["--backup-to", c.root.join("backup").to_str().unwrap()], "backed up 1 workbook to");
    assert!(missed.is_empty(), "{missed:#?}");
    assert!(!c.scoop.join("alephgrid-data").exists(), "a command made a folder that the next start would use");
}
