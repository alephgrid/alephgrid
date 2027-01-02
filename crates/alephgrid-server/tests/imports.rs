//! 2.05 over HTTP: staged uploads, preview with type overrides, actionable errors with
//! retry, cancellation of a running import, progress and upload expiry.

mod common;

use std::time::{Duration, Instant};

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

async fn stage(server: &TestServer, wb: &str, filename: &str, bytes: Vec<u8>) -> (u16, Value) {
    // The local session: in local mode only the person at this machine changes workbooks.
    let res = server
        .request(reqwest::Method::POST, &format!("/api/workbooks/{wb}/uploads?filename={}", urlencode(filename)))
        .body(bytes)
        .send()
        .await
        .unwrap();
    let status = res.status().as_u16();
    (status, res.json().await.unwrap())
}

async fn tables(server: &TestServer, wb: &str) -> Vec<String> {
    let (_, info) = server.get(&format!("/api/workbooks/{wb}")).await;
    info["tables"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn stage_preview_override_and_import() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("staged").await;
    let (status, body) = stage(&server, &wb, "codes.csv", b"code,amount,when\n007,1.50,2024-02-29\n042,2.25,2024-03-01\n".to_vec()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["filename"], "codes.csv");
    assert_eq!(body["preview"]["kind"], "table");
    let preview = &body["preview"]["preview"];
    assert_eq!(preview["suggested_name"], "codes");
    let types: Vec<&str> = preview["columns"].as_array().unwrap().iter().map(|c| c["sql_type"].as_str().unwrap()).collect();
    assert_eq!(types, ["VARCHAR", "DOUBLE", "DATE"]);
    assert_eq!(preview["rows"][0], json!(["007", 1.5, "2024-02-29"]));
    assert!(tables(&server, &wb).await.is_empty(), "staging imports nothing");

    let upload = body["upload_id"].as_str().unwrap().to_string();
    let base = format!("/api/workbooks/{wb}/uploads/{upload}");
    let (status, p) = server.send(Method::POST, &format!("{base}/preview"), Some(json!({ "types": [{ "name": "amount", "sql_type": "DECIMAL(10,2)" }] }))).await;
    assert_eq!(status, 200, "{p}");
    assert_eq!(p["preview"]["rows"][0][1], "1.50");

    let (status, imported) = server
        .send(Method::POST, &format!("{base}/import"), Some(json!({ "table": "Price list", "types": [{ "name": "amount", "sql_type": "DECIMAL(10,2)" }] })))
        .await;
    assert_eq!(status, 200, "{imported}");
    assert_eq!(imported["table"]["name"], "Price_list");
    let mut ws = server.ws(&wb).await;
    let q = ws.ok("query", json!({ "sql": "SELECT code, amount, typeof(amount) FROM Price_list ORDER BY code" })).await;
    assert_eq!(q["rows"], json!([["007", "1.50", "DECIMAL(10,2)"], ["042", "2.25", "DECIMAL(10,2)"]]));
    ws.close().await;

    // The upload is consumed.
    let (status, err) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
    assert_eq!(status, 400);
    assert!(err["error"].as_str().unwrap().to_lowercase().contains("expired"), "{err}");
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_import_explains_and_retries_without_reupload() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("retry").await;
    let mut csv = String::from("n,label\n");
    for i in 0..120_000 {
        csv.push_str(&format!("{i},x\n"));
    }
    csv.push_str("oops,y\n");
    let (_, body) = stage(&server, &wb, "late.csv", csv.into_bytes()).await;
    let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
    let (status, err) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
    assert_eq!(status, 400);
    assert_eq!(err["problem"]["line"], 120_002);
    assert_eq!(err["problem"]["column"], "n");
    assert_eq!(err["problem"]["suggested_type"], "VARCHAR");
    assert!(err["error"].as_str().unwrap().starts_with("Line 120002:"), "{err}");
    assert!(tables(&server, &wb).await.is_empty());
    // Same upload, suggested type.
    let (status, imported) =
        server.send(Method::POST, &format!("{base}/import"), Some(json!({ "types": [{ "name": "n", "sql_type": "VARCHAR" }] }))).await;
    assert_eq!(status, 200, "{imported}");
    assert_eq!(imported["table"]["row_count"], 120_001);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_are_private_to_their_workbook_and_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let a = server.create_workbook("a").await;
    let b = server.create_workbook("b").await;
    let (_, body) = stage(&server, &a, "t.csv", b"x\n1\n".to_vec()).await;
    let upload = body["upload_id"].as_str().unwrap();
    let (status, _) = server.send(Method::POST, &format!("/api/workbooks/{b}/uploads/{upload}/import"), Some(json!({}))).await;
    assert_eq!(status, 400, "another workbook cannot import it");
    assert!(tables(&server, &b).await.is_empty());
    let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{a}/uploads/{upload}"), None).await;
    assert_eq!(status, 204);
    assert!(files_under(&dir.path().join(".uploads")).is_empty(), "cancel removes the file");
    let (status, _) = server.send(Method::POST, &format!("/api/workbooks/{a}/uploads/{upload}/import"), Some(json!({}))).await;
    assert_eq!(status, 400);
    // A file that cannot be read is rejected at staging, with nothing left behind.
    let (status, err) = stage(&server, &a, "bad.parquet", b"nope".to_vec()).await;
    assert_eq!(status, 400, "{err}");
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    // xlsx staging previews sheets.
    let mut src = alephgrid_core::Workbook::open_in_memory().unwrap();
    src.with_sheets(|s| s.create("Only")).unwrap();
    let x = dir.path().join("x.xlsx");
    src.sheets().export_xlsx(&x).unwrap();
    let (status, body) = stage(&server, &a, "x.xlsx", std::fs::read(&x).unwrap()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["preview"], json!({ "kind": "sheets", "sheets": [{ "index": 0, "id": 1, "name": "Only", "rows": 0, "columns": 0, "layout": 0, "frozen_columns": 0, "frozen_rows": 0 }], "warnings": [] }));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_import_reports_progress_and_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let mut csv = String::with_capacity(120_000_000);
    csv.push_str("a,b,c,d\n");
    for i in 0..6_000_000u64 {
        csv.push_str(&format!("{i},{},{},text {}\n", i * 7 % 1000, i % 13, i % 101));
    }
    // On a busy machine the import can be over before anybody looked, or before the stop arrives. Then
    // a new workbook takes the same file, until one import was seen running and was stopped.
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut tries = 0;
    let (wb, upload, import) = loop {
        tries += 1;
        let wb = server.create_workbook("cancel").await;
        let (_, body) = stage(&server, &wb, "big.csv", csv.clone().into_bytes()).await;
        let upload = body["upload_id"].as_str().unwrap().to_string();

        let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/j1"), None).await;
        assert_eq!(status, 409, "nothing to cancel yet");
        let req = server.request(Method::POST, &format!("/api/workbooks/{wb}/uploads/{upload}/import"));
        let import = tokio::spawn(async move {
            let res = req.json(&json!({ "job": "j1" })).send().await.unwrap();
            (res.status().as_u16(), res.json::<Value>().await.unwrap())
        });
        // Wait until the job runs and reports progress.
        let mut saw_progress = false;
        while !saw_progress && !import.is_finished() && Instant::now() < deadline {
            let (_, st) = server.get(&format!("/api/workbooks/{wb}/jobs/j1")).await;
            if st["running"] == true && st["percentage"].is_number() {
                saw_progress = true;
                let pct = st["percentage"].as_f64().unwrap();
                assert!((0.0..=100.0).contains(&pct), "{st}");
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        if saw_progress {
            let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/j1"), None).await;
            if status == 202 {
                break (wb, upload, import);
            }
            assert_eq!(status, 409, "a stop is accepted, or comes too late");
        }
        assert!(Instant::now() < deadline, "no import was seen running with a percentage and then stopped, in {tries} tries");
        let (status, body) = import.await.unwrap();
        assert_eq!(status, 200, "an import that was not stopped comes in: {body}");
    };
    let (status, body) = import.await.unwrap();
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "Cancelled.");
    assert!(tables(&server, &wb).await.is_empty(), "a cancelled import leaves no table");
    let (_, st) = server.get(&format!("/api/workbooks/{wb}/jobs/j1")).await;
    assert_eq!(st["running"], false);
    // The workbook keeps working, and the upload can still be imported.
    let (status, imported) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{upload}/import"), Some(json!({}))).await;
    assert_eq!(status, 200, "{imported}");
    assert_eq!(imported["table"]["row_count"], 6_000_000);
    server.stop().await;
}

/// A stop that arrives before the import has its turn on the writer counts too: it was refused
/// ("not running"), and the import went on although the person had pressed Stop.
#[tokio::test(flavor = "multi_thread")]
async fn an_import_can_be_stopped_before_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("early").await;
    let (_, body) = stage(&server, &wb, "small.csv", b"a,b\n1,2\n".to_vec()).await;
    let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
    // Keep the writer busy, so the import can only wait.
    let h = server.state.controller.handle(&wb).unwrap();
    let (held, is_held) = std::sync::mpsc::channel();
    let (free, wait) = std::sync::mpsc::channel::<()>();
    let busy = std::thread::spawn(move || h.with_engine(|_| { held.send(()).unwrap(); let _ = wait.recv(); Ok(()) }));
    is_held.recv().unwrap();
    let req = server.request(Method::POST, &format!("{base}/import"));
    let import = tokio::spawn(async move {
        let res = req.json(&json!({ "job": "early" })).send().await.unwrap();
        (res.status().as_u16(), res.json::<Value>().await.unwrap())
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let accepted = loop {
        let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/early"), None).await;
        if status == 202 || Instant::now() > deadline {
            break status == 202;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    // Another job's name stops nothing.
    let (other, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/other"), None).await;
    free.send(()).unwrap();
    busy.join().unwrap().unwrap();
    let (status, body) = import.await.unwrap();
    assert!(accepted, "the waiting import could not be stopped; it answered {status} {body}");
    assert_eq!(other, 409);
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "Cancelled.");
    assert!(tables(&server, &wb).await.is_empty());
    // It is forgotten, and the upload is still there.
    let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/early"), None).await;
    assert_eq!(status, 409);
    let (status, imported) = server.send(Method::POST, &format!("{base}/import"), Some(json!({ "job": "early" }))).await;
    assert_eq!(status, 200, "{imported}");
    assert_eq!(imported["table"]["row_count"], 1);
    server.stop().await;
}

/// A stop in the last moment, after the last statement an interrupt could hit: it is refused at
/// the commit and leaves nothing. After the commit it is too late, and the stop says so.
#[test]
fn a_stop_in_the_last_moment_wins_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = alephgrid_core::Workbook::open(&dir.path().join("w.duckdb")).unwrap();
    let csv = dir.path().join("t.csv");
    std::fs::write(&csv, "a\n1\n2\n").unwrap();
    let xlsx = dir.path().join("x.xlsx");
    let mut src = alephgrid_core::Workbook::open_in_memory().unwrap();
    src.with_sheets(|s| s.create("Only")).unwrap();
    src.sheets().export_xlsx(&xlsx).unwrap();
    for file in [&csv, &xlsx] {
        let stop = std::sync::Arc::new(alephgrid_core::import::ImportStop::default());
        let revision = wb.revision().unwrap();
        // Stopped with no interrupt: every statement of the import runs.
        let out = wb.stoppable(&stop, |wb| { assert!(stop.stop()); wb.import_any(file, None) });
        assert_eq!(out.unwrap_err().to_string(), "Cancelled.");
        assert!(wb.list_tables().unwrap().is_empty());
        assert!(wb.sheets().list().is_empty(), "no sheet is left either");
        assert_eq!(wb.revision().unwrap(), revision);
    }
    for file in [&csv, &xlsx] {
        let stop = std::sync::Arc::new(alephgrid_core::import::ImportStop::default());
        wb.stoppable(&stop, |wb| wb.import_any(file, None)).unwrap();
        assert!(!stop.stop(), "a committed import cannot be stopped");
    }
    assert_eq!(wb.list_tables().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unclaimed_uploads_expire() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("ttl").await;
    let (_, body) = stage(&server, &wb, "old.csv", b"x\n1\n".to_vec()).await;
    let old = body["upload_id"].as_str().unwrap().to_string();
    // Age the upload past the TTL, then stage another: the sweep removes the old one.
    {
        let mut uploads = server.state.uploads.lock().unwrap();
        let u = uploads.get_mut(&old).unwrap();
        u.touched = Instant::now() - alephgrid_server::state::UPLOAD_TTL - Duration::from_secs(1);
    }
    let (_, fresh) = stage(&server, &wb, "new.csv", b"x\n2\n".to_vec()).await;
    let (status, _) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{old}/import"), Some(json!({}))).await;
    assert_eq!(status, 400);
    assert_eq!(files_under(&dir.path().join(".uploads")).len(), 1, "only the fresh upload remains");
    let (status, _) = server
        .send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", fresh["upload_id"].as_str().unwrap()), Some(json!({})))
        .await;
    assert_eq!(status, 200);
    server.stop().await;
}

fn age(server: &TestServer, upload: &str) {
    let mut uploads = server.state.uploads.lock().unwrap();
    uploads.get_mut(upload).unwrap().touched = Instant::now() - alephgrid_server::state::UPLOAD_TTL - Duration::from_secs(1);
}

/// Expired uploads go on a timer, and make room for a file that would otherwise be refused:
/// before, only a later upload that fitted removed them.
#[tokio::test(flavor = "multi_thread")]
async fn expired_uploads_give_their_room_back() {
    let dir = tempfile::tempdir().unwrap();
    // The timer runs four times in this time.
    let server = TestServer::start_with(dir.path(), |c| c.view_ttl = Duration::from_secs(4)).await;
    let wb = server.create_workbook("room").await;
    let room = server.state.controller.budget_use().3;
    let hold = room - 1000;
    let (_, body) = stage(&server, &wb, "old.csv", b"x\n1\n".to_vec()).await;
    let old = body["upload_id"].as_str().unwrap().to_string();
    // As if the old upload filled the pool.
    server.state.uploads.lock().unwrap()[&old].files.reserve(hold).unwrap();
    let big = format!("x\n{}", "1\n".repeat(2000)).into_bytes();
    let (status, body) = stage(&server, &wb, "big.csv", big.clone()).await;
    assert_eq!(status, 507, "{body}");
    age(&server, &old);
    let (status, body) = stage(&server, &wb, "big.csv", big).await;
    assert_eq!(status, 200, "{body}");
    // And with no other upload at all.
    age(&server, body["upload_id"].as_str().unwrap());
    eventually("the timer to remove the upload", || server.state.uploads.lock().unwrap().is_empty()).await;
    // Its room comes back a moment later: after its file is deleted, and outside the lock.
    eventually("nothing to stay reserved", || server.state.controller.budget_use().2 == 0).await;
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

/// A client that goes away while its file is imported leaves neither the file nor its share of
/// the upload budget behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_connection_gives_the_upload_back() {
    use tokio::io::AsyncWriteExt;
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("gone").await;
    let local = server.request(Method::GET, "/x").build().unwrap().headers().clone();
    let headers: String = local.iter().map(|(k, v)| format!("{k}: {}\r\n", v.to_str().unwrap())).collect();
    let body = format!("a,b\n{}", "1,some text that takes a while\n".repeat(400_000));
    for path in [format!("/api/workbooks/{wb}/import?filename=t.csv"), format!("/api/workbooks/{wb}/uploads?filename=t.csv")] {
        // The workbook is busy, so the request is still waiting for its job when it is cut off.
        let mut ws = server.ws(&wb).await;
        ws.send("query", json!({ "sql": "SELECT count(*) FROM range(3000000) a, range(2000) b WHERE a.range + b.range = 7" })).await;
        let mut c = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        c.write_all(format!("POST {path} HTTP/1.1\r\nHost: {}\r\n{headers}Content-Length: {}\r\n\r\n", server.addr, body.len()).as_bytes()).await.unwrap();
        c.write_all(body.as_bytes()).await.unwrap();
        eventually("the file to arrive", || server.state.controller.budget_use().2 == body.len() as u64).await;
        drop(c);
        drop(ws);
        eventually("the upload to be given back", || server.state.controller.budget_use().2 == 0).await;
        assert!(files_under(&dir.path().join(".uploads")).is_empty(), "{path}");
    }
    server.stop().await;
}

/// A compressed table is charged for what it expands to, against the space's storage and the
/// workbook size limit, before anything is imported.
#[tokio::test(flavor = "multi_thread")]
async fn compressed_tables_are_charged_at_their_expanded_size() {
    use std::io::Write;
    let text = format!("a\n{}", "0000000000000000\n".repeat(2_000_000));
    let gz = {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(text.as_bytes()).unwrap();
        e.finish().unwrap()
    };
    assert!(gz.len() < 1 << 20 && text.len() > 30 << 20);
    for quota in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let server = TestServer::start_with(dir.path(), |c| if quota { c.quota.storage_bytes = Some(16 << 20) } else { c.max_workbook_bytes = Some(16 << 20) }).await;
        let wb = server.create_workbook("gz").await;
        for name in ["t.csv.gz", "t.json.gz"] {
            let (status, body) = server.upload(&wb, name, gz.clone()).await;
            assert!(status == 507 || status == 413, "{name}: {status} {body}");
        }
        let (status, body) = stage(&server, &wb, "t.csv.gz", gz.clone()).await;
        assert_eq!(status, 200, "a preview reads the start only: {body}");
        let (status, body) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", body["upload_id"].as_str().unwrap()), Some(json!({}))).await;
        assert!(status == 507 || status == 413, "{status} {body}");
        assert!(tables(&server, &wb).await.is_empty());
        // One that fits goes in.
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b"a\n1\n2\n").unwrap();
        let (status, body) = server.upload(&wb, "small.csv.gz", e.finish().unwrap()).await;
        assert_eq!(status, 200, "{body}");
        server.stop().await;
    }
}

/// An Arrow file through the whole path: out as an export, in through the reader process.
#[tokio::test(flavor = "multi_thread")]
async fn arrow_files_go_out_and_come_back_in() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("arrow").await;
    server.upload(&wb, "codes.csv", b"code,amount\nA7,1.50\nB2,2.25\n".to_vec()).await;
    let spec = urlencode(&json!({ "table": "codes", "filters": [{ "column": "code", "op": "eq", "value": "B2" }] }).to_string());
    let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export?spec={spec}&format=arrow")).await;
    assert_eq!(status, 200);
    assert!(bytes.starts_with(b"ARROW1"));
    let (status, body) = stage(&server, &wb, "back.arrow", bytes).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["preview"]["preview"]["rows"], json!([["B2", 2.25]]), "only the rows of the view");
    let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
    let (status, imported) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
    assert_eq!(status, 200, "{imported}");
    assert_eq!(imported["table"]["row_count"], 1);

    // A damaged file is refused, and the server goes on.
    let (status, err) = stage(&server, &wb, "bad.arrow", b"ARROW1\0\0 cut short".to_vec()).await;
    assert_eq!(status, 400, "{err}");
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    assert_eq!(server.get(&format!("/api/workbooks/{wb}")).await.0, 200);
    server.stop().await;
}

// ------------------------------------------------------------------ issue 335
//
// A name that a person sends may mean something else to Windows than a file: `con.csv` is the
// console there, `a.csv:x` a hidden second content of `a.csv`, and `a.csv.` is `a.csv`. The rule
// holds on every system, so that these tests mean something everywhere and a data folder can be
// moved: such a name is never a file's name on disk, and the person still sees what they sent.

/// Every name that is a device in every folder on Windows, in any letter case and with any
/// extension.
const DEVICES: [&str; 22] = [
    "CON", "NUL", "AUX", "PRN", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
    "LPT8", "LPT9",
];

/// Devices that few lists name: the console's two ends, and the digits that Windows also reads
/// as 1, 2 and 3.
const RARER_DEVICES: [&str; 8] = ["CONIN$", "CONOUT$", "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³"];

/// Why Windows would not keep a file under `name`, if it would not. Written apart from the
/// server's own rule, so that one cannot hide a mistake in the other.
fn unsafe_on_windows(name: &str) -> Option<&'static str> {
    // Windows looks at what stands before the first dot or colon, without the spaces after it.
    let base = name.split(['.', ':']).next().unwrap_or("").trim_end_matches(' ').to_uppercase();
    if DEVICES.contains(&base.as_str()) || RARER_DEVICES.contains(&base.as_str()) {
        Some("a device")
    } else if name.contains([':', '<', '>', '"', '|', '?', '*']) {
        Some("holds a character that Windows does not allow")
    } else if name.chars().any(|c| c.is_control()) {
        Some("holds a control character")
    } else if name.ends_with(['.', ' ']) {
        Some("ends in a dot or a space")
    } else {
        None
    }
}

/// The names of all files and folders under `dir`.
fn names_under(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        out.push(e.file_name().to_string_lossy().to_string());
        if e.path().is_dir() {
            out.extend(names_under(&e.path()));
        }
    }
    out
}

/// What is wrong with the names under `dir`, each with the name that was sent.
fn unsafe_names(dir: &std::path::Path, sent: &str) -> Vec<String> {
    names_under(dir).iter().filter_map(|n| unsafe_on_windows(n).map(|why| format!("{sent:?} was stored as {n:?} ({why})"))).collect()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

/// Stage a small table under each name. Each must be accepted, shown under the name that was
/// sent, and kept under a safe one. Returns everything that was not so.
async fn stage_each(names: &[String]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("names").await;
    let mut wrong = unsafe_names(dir.path(), "(nothing yet)");
    for name in names {
        let table = b"city,people\nPune,7\n".to_vec();
        let (status, body) = stage(&server, &wb, name, if name.ends_with(".gz") { gzip(&table) } else { table }).await;
        if status != 200 {
            wrong.push(format!("{name:?} was refused: {status} {body}"));
            continue;
        }
        wrong.extend(unsafe_names(dir.path(), name));
        if body["filename"] != name.as_str() {
            wrong.push(format!("{name:?} is shown as {}", body["filename"]));
        }
        let preview = &body["preview"]["preview"];
        let suggested = name.split('.').next().unwrap();
        if preview["suggested_name"] != suggested {
            wrong.push(format!("{name:?}: the table is to be called {}, not {suggested:?}", preview["suggested_name"]));
        }
        if preview["rows"] != json!([["Pune", 7]]) {
            wrong.push(format!("{name:?} was read as {preview}"));
        }
        let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap()), None).await;
        assert_eq!(status, 204, "{name:?}");
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
    wrong
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_335_an_upload_named_like_a_device_is_kept_under_another_name() {
    let mut names = Vec::new();
    for d in DEVICES {
        let mixed = format!("{}{}", &d[..1], d[1..].to_lowercase());
        names.extend([d.to_string(), format!("{}.csv", d.to_lowercase()), format!("{mixed}.Csv"), format!("{}.tar.gz", d.to_lowercase())]);
    }
    // Windows does not count spaces before the dot, nor dots and spaces at the end.
    names.extend(["con .csv", "nul.", "aux ", "PRN. .", "com1.csv.", "lpt1.csv ", "nul:", "con:x.csv"].map(String::from));
    let wrong = stage_each(&names).await;
    assert!(wrong.is_empty(), "{} of {} names:\n{}", wrong.len(), names.len(), wrong.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_335_the_rarer_device_names_are_devices_too() {
    let names: Vec<String> = RARER_DEVICES.iter().flat_map(|d| [d.to_string(), format!("{}.csv", d.to_lowercase())]).collect();
    let wrong = stage_each(&names).await;
    assert!(wrong.is_empty(), "{} of {} names:\n{}", wrong.len(), names.len(), wrong.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_335_an_upload_name_that_windows_cannot_hold_is_kept_under_another_name() {
    // `a:b.csv` is a name as well, and not `b.csv` on a drive `a:`.
    let mut names: Vec<String> = ["a.csv:x", "a:b.csv", "ab:c.csv", "sales.csv.", "sales.csv ", "sales.csv. .", "sales."].map(String::from).to_vec();
    names.extend("<>\"|?*".chars().map(|c| format!("q{c}4.csv")));
    names.extend(["???.csv".to_string(), "*".to_string()]);
    names.extend(['\0', '\u{1}', '\t', '\n', '\r', '\u{1f}', '\u{7f}'].map(|c| format!("q{c}4.csv")));
    let wrong = stage_each(&names).await;
    assert!(wrong.is_empty(), "{} of {} names:\n{}", wrong.len(), names.len(), wrong.join("\n"));
}

/// The rule must not reach further than it has to: these are names of files like any other.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_ordinary_names_are_kept_as_they_were_sent() {
    let names = [
        "CONFIG.csv", "console.csv", "nulls.csv", "auxiliary.csv", "prn2.csv", "COM0.csv", "COM10.csv", "LPT0.csv", "lpt12.csv", "com.csv", "lpt.csv", "con_.csv", "_con.csv", "con-2024.csv",
        "my con.csv", "report.con", "data.nul.csv", "Q3 sales (final).csv", "a.b.c.csv", "-x.csv", "it's.csv", "50% & more #1.csv", "日本語.csv", "São Paulo.csv", "данные.csv", "📈.csv", "no extension",
    ];
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("ordinary").await;
    for name in names {
        assert_eq!(unsafe_on_windows(name), None, "{name:?}");
        let (status, body) = stage(&server, &wb, name, b"city,people\nPune,7\n".to_vec()).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        assert_eq!(body["filename"], name);
        assert_eq!(body["preview"]["preview"]["suggested_name"], name.split('.').next().unwrap());
        assert_eq!(body["preview"]["preview"]["rows"], json!([["Pune", 7]]), "{name:?}");
        let kept = files_under(&dir.path().join(".uploads"));
        assert_eq!(kept.len(), 1, "{kept:?}");
        // Some file systems write an accent in their own way in a listing, and still find the
        // file under the name it was given.
        let same = kept[0].file_name().unwrap() == name || !name.is_ascii() && kept[0].with_file_name(name).is_file();
        assert!(same, "{name:?} was stored as {kept:?}");
        let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap()), None).await;
        assert_eq!(status, 204);
    }
    // No name at all is refused, as before.
    for name in ["", ".", "..", "/", "a/..", ".hidden", ".con", "x/.csv"] {
        let (status, body) = stage(&server, &wb, name, b"a\n1\n".to_vec()).await;
        assert_eq!((status, &body["error"]), (400, &json!("Invalid filename")), "{name:?}");
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

/// The longest name a file can have, and one more. A device's name that is that long has no
/// room for anything to be added to it. (Not on Windows, where the whole path has a limit.)
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_very_long_names() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("long").await;
    let of = |start: &str, len: usize| format!("{start}{}.csv", "x".repeat(len - start.len() - 4));
    let probe = dir.path().join(of("probe", 255));
    std::fs::write(&probe, b"x").expect("this test needs a folder for temporary files that holds names of 255 bytes");
    std::fs::remove_file(&probe).unwrap();
    let mut wrong = Vec::new();
    for name in [of("sales", 255), of("con.", 255), of("sales?", 255)] {
        let (status, body) = stage(&server, &wb, &name, b"a\n1\n".to_vec()).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        assert_eq!(body["filename"], name.as_str());
        wrong.extend(unsafe_names(dir.path(), &name));
        server.send(Method::DELETE, &format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap()), None).await;
    }
    // Longer than a file's name can be: kept under a shorter one or refused, but nothing is left.
    for name in [of("sales", 256), of("con.", 5_000)] {
        let (status, body) = stage(&server, &wb, &name, b"a\n1\n".to_vec()).await;
        match status {
            200 => {
                wrong.extend(unsafe_names(dir.path(), &name));
                server.send(Method::DELETE, &format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap()), None).await;
            }
            400 => assert!(!body["error"].as_str().unwrap().is_empty()),
            _ => panic!("{status} {body}"),
        }
        assert!(files_under(&dir.path().join(".uploads")).is_empty());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// What a person sees of the file after the import: the table's name, where the table says it
/// comes from, and the audit record.
async fn shown_after_import(server: &TestServer, wb: &str, table: &str) -> (Value, Vec<Value>) {
    let mut ws = server.ws(wb).await;
    let sheets = ws.ok("sheets", json!({})).await;
    ws.close().await;
    let source = sheets.as_array().unwrap().iter().flat_map(|s| s["tables"].as_array().cloned().unwrap_or_default()).find(|t| t["name"] == table).unwrap_or_else(|| panic!("no table {table} in {sheets}"))["source"]["label"].clone();
    // Records are written in the background.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (status, events) = server.get("/api/admin/audit?limit=1000").await;
        assert_eq!(status, 200, "{events}");
        let files: Vec<Value> = events.as_array().unwrap().iter().filter(|e| e["workbook"] == wb && e["action"] == "data_imported").map(|e| e["detail"]["file"].clone()).collect();
        if !files.is_empty() {
            return (source, files);
        }
        assert!(Instant::now() < deadline, "no audit record of the import");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The staged way, to its end: options, the import, and a second try after a refusal.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_staged_device_name_is_imported_and_shown_as_it_was_sent() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let mut wrong = Vec::new();
    for (name, table) in [("con.csv", "con"), ("Nul.csv", "Nul"), ("ab:c.csv", "ab_c"), ("sales.csv.", "sales")] {
        let wb = server.create_workbook("staged").await;
        let (status, body) = stage(&server, &wb, name, b"code,amount\n007,1.50\n042,x\n".to_vec()).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        wrong.extend(unsafe_names(dir.path(), name));
        let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
        let as_number = json!({ "types": [{ "name": "amount", "sql_type": "DOUBLE" }] });
        let (status, err) = server.send(Method::POST, &format!("{base}/import"), Some(as_number)).await;
        assert_eq!(status, 400, "{err}");
        let (status, p) = server.send(Method::POST, &format!("{base}/preview"), Some(json!({ "types": [{ "name": "amount", "sql_type": "VARCHAR" }] }))).await;
        assert_eq!(status, 200, "{p}");
        assert_eq!(p["preview"]["suggested_name"], name.split('.').next().unwrap(), "asked again, the same name");
        wrong.extend(unsafe_names(dir.path(), name));
        let (status, imported) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
        assert_eq!(status, 200, "{imported}");
        assert_eq!((&imported["table"]["name"], &imported["table"]["row_count"]), (&json!(table), &json!(2)));
        assert_eq!(shown_after_import(&server, &wb, table).await, (json!(name), vec![json!(name)]), "{name:?}: where the table comes from, and the audit record");
        wrong.extend(unsafe_names(dir.path(), name));
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// `/import` removes its file before it answers, so the folder is looked at while half of the
/// body is still to come.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_direct_import_named_like_a_device_is_kept_under_another_name() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let local = server.request(Method::GET, "/x").build().unwrap().headers().clone();
    let headers: String = local.iter().map(|(k, v)| format!("{k}: {}\r\n", v.to_str().unwrap())).collect();
    let body = "city,people\nPune,7\nOslo,3\n";
    let mut wrong = Vec::new();
    for (name, table) in [("con.csv", "con"), ("COM1", "COM1"), ("lpt9.old.csv", "lpt9"), ("a.csv:x", "a"), ("q?4.csv", "q_4"), ("q\n4.csv", "q_4"), ("q\x004.csv", "q_4"), ("sales.csv ", "sales"), ("plain.csv", "plain")] {
        let wb = server.create_workbook("direct").await;
        let mut c = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let path = format!("/api/workbooks/{wb}/import?filename={}", urlencode(name));
        c.write_all(format!("POST {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{}", server.addr, body.len(), &body[..14]).as_bytes()).await.unwrap();
        eventually("the file to be made", || !files_under(&dir.path().join(".uploads")).is_empty()).await;
        wrong.extend(unsafe_names(dir.path(), name));
        c.write_all(&body.as_bytes()[14..]).await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(Duration::from_secs(60), c.read_to_string(&mut answer)).await.expect("an answer").unwrap();
        let (head, json) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{name:?}: {answer}");
        let imported: Value = serde_json::from_str(json).unwrap();
        assert_eq!((&imported["table"]["name"], &imported["table"]["row_count"]), (&json!(table), &json!(2)), "{name:?}");
        assert_eq!(shown_after_import(&server, &wb, table).await, (json!(name), vec![json!(name)]), "{name:?}: where the table comes from, and the audit record");
        assert!(files_under(&dir.path().join(".uploads")).is_empty(), "{name:?}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// The reader is picked by the end of the file's name, so a safe name keeps it. The copy that is
/// made of an Arrow file stands next to it, under a name made from its name.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_every_kind_of_file_is_still_read_under_a_safe_name() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("kinds").await;
    let (status, body) = server.upload(&wb, "t.csv", b"city,people\nPune,7\n".to_vec()).await;
    assert_eq!(status, 200, "{body}");
    let spec = urlencode(r#"{"table":"t"}"#);
    let mut files = vec![("aux.tsv", "CSV", b"city\tpeople\nPune\t7\n".to_vec()), ("prn.csv.gz", "CSV", gzip(b"city,people\nPune,7\n")), ("nul.jsonl", "JSON", b"{\"city\":\"Pune\",\"people\":7}\n".to_vec())];
    for (name, format, label) in [("con.json", "json", "JSON"), ("com1.parquet", "parquet", "Parquet"), ("lpt1.arrow", "arrow", "Arrow"), ("what?.arrow", "arrow", "Arrow")] {
        let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export?spec={spec}&format={format}")).await;
        assert_eq!(status, 200);
        files.push((name, label, bytes));
    }
    for (name, kind) in [("com2.xlsx", "xlsx"), ("lpt2.ods", "ods")] {
        let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export.{kind}?tables=1")).await;
        assert_eq!(status, 200);
        files.push((name, "", bytes));
    }
    let mut wrong = Vec::new();
    for (name, label, bytes) in files {
        let (status, body) = stage(&server, &wb, name, bytes).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        assert_eq!(body["filename"], name);
        wrong.extend(unsafe_names(dir.path(), name));
        if label.is_empty() {
            assert_eq!(body["preview"]["kind"], "sheets", "{name:?}: {body}");
        } else {
            let p = &body["preview"]["preview"];
            assert_eq!((&p["format"], &p["rows"]), (&json!(label), &json!([["Pune", 7]])), "{name:?}: {body}");
            assert_eq!(p["suggested_name"], name.split('.').next().unwrap());
        }
        let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
        let (status, imported) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
        assert_eq!(status, 200, "{name:?}: {imported}");
        wrong.extend(unsafe_names(dir.path(), name));
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// A refusal that names the file names the one the person sent, not the one on disk.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_refusal_names_the_file_as_it_was_sent() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("refused").await;
    for name in ["con.json", "plain.json"] {
        let (status, body) = stage(&server, &wb, name, b"{\"a\": 1}\n{\"a\": \n".to_vec()).await;
        assert_eq!(status, 400, "{name:?}: {body}");
        let error = body["error"].as_str().unwrap();
        eprintln!("{name}: {error}");
        assert!(error.contains(&format!("\"{name}\"")), "{error}");
        assert!(!error.contains(".uploads"), "{error}");
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

/// Names of workbooks and tables are free text too. They do not reach the disk. (What the file
/// that is sent is called is for the tests of issue 354.)
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_workbooks_and_tables_named_like_devices_reach_no_file_name() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("CON").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "nul", "sql": "SELECT 7 AS n" })).await;
    let spec = urlencode(r#"{"table":"nul"}"#);
    for (path, name) in [
        (format!("/api/workbooks/{wb}/export?spec={spec}&format=csv&prepare=1"), "nul.csv"),
        (format!("/api/workbooks/{wb}/export?spec={spec}&format=arrow&prepare=1"), "nul.arrow"),
        (format!("/api/workbooks/{wb}/export.xlsx?tables=1&prepare=1"), "CON.xlsx"),
        (format!("/api/workbooks/{wb}/export.ods?tables=1&prepare=1"), "CON.ods"),
    ] {
        // Prepared files wait on disk until they are fetched.
        let (status, body) = server.get(&path).await;
        assert_eq!(status, 200, "{body}");
        let file_name = body["file_name"].as_str().unwrap();
        assert!(file_name.contains(&name[..3]) && file_name.ends_with(&name[3..]), "{file_name:?}");
        assert_eq!(unsafe_names(dir.path(), name), Vec::<String>::new());
        let (status, headers, bytes) = server.download(&format!("/api/workbooks/{wb}/downloads/{}", body["download"].as_str().unwrap())).await;
        assert_eq!((status, bytes.is_empty()), (200, false));
        assert!(headers["content-disposition"].to_str().unwrap().contains(&format!("\"{file_name}\"")), "{headers:?}");
    }
    ws.close().await;
    let (status, body) = server.send(Method::POST, "/api/admin/backups", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(unsafe_names(dir.path(), "a backup"), Vec::<String>::new());
    server.stop().await;
}

/// `alephgrid FILE` puts the file into the data folder as an upload. (Not on Windows: a file with
/// such a name cannot be made there to begin with.)
#[cfg(unix)]
#[test]
fn issue_335_a_local_file_named_like_a_device_is_staged_under_another_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrong = Vec::new();
    for (i, name) in ["con.csv", "NUL", "Com1.tar.gz", "lpt9.parquet", "aux ", "a:b.csv", "q?4.csv", "sales.csv.", "plain.csv", "日本語 1.csv", "CONFIG.csv"].into_iter().enumerate() {
        let from = dir.path().join(name);
        std::fs::write(&from, "a\n1\n").unwrap();
        let scratch = dir.path().join("scratch").join(i.to_string());
        std::fs::create_dir_all(&scratch).unwrap();
        let (staged, d) = alephgrid_server::state::stage_file(&scratch, &from).unwrap();
        assert_eq!((staged.parent().unwrap(), &d), (scratch.as_path(), &scratch));
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "a\n1\n");
        if unsafe_on_windows(name).is_none() {
            assert_eq!(staged, scratch.join(name), "an ordinary name stays");
        }
        wrong.extend(unsafe_names(&scratch, name));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same with the program itself: what the person sees keeps the file's own name.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_the_program_opens_a_file_named_like_a_device_and_shows_its_name() {
    use std::io::BufRead;
    struct Stop(std::process::Child);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = dir.path().join("con.csv");
    // Large enough to be seen in the data folder while it is read: it is gone afterwards.
    std::fs::write(&file, format!("city,people\n{}", "Pune,7\n".repeat(2_000_000))).unwrap();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watching = {
        let (uploads, done) = (data.join(".uploads"), done.clone());
        std::thread::spawn(move || {
            let mut seen = std::collections::BTreeSet::new();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                seen.extend(names_under(&uploads));
                std::thread::sleep(Duration::from_millis(1));
            }
            seen
        })
    };
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
        .args(["--data-dir", data.to_str().unwrap(), "--threads", "2", "--memory-budget", "1GB", "--port", "0", "--no-browser", "--unsafe-trust-loopback"])
        .arg(&file)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let _stop = Stop(child);
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let (Some(at), true) = (line.split("running → http://").nth(1), tx.is_some()) {
                let _ = tx.take().unwrap().send(at.trim().to_string());
            }
        }
    });
    // `127.0.0.1:PORT/w/WORKBOOK`
    let at = tokio::time::timeout(Duration::from_secs(120), rx).await.expect("the server starts").expect("the server says its address");
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let seen = watching.join().unwrap();
    assert!(seen.iter().any(|n| n.ends_with(".csv")), "the file was never seen in the data folder: {seen:?}");
    let wrong: Vec<_> = seen.iter().filter_map(|n| unsafe_on_windows(n).map(|why| format!("{n:?} ({why})"))).collect();
    assert!(wrong.is_empty(), "con.csv was stored as {}", wrong.join(", "));
    let (addr, wb) = at.split_once("/w/").unwrap();
    let mut ws = Ws::connect(addr.parse().unwrap(), wb).await;
    let sheets = ws.ok("sheets", json!({})).await;
    let table = sheets.as_array().unwrap().iter().flat_map(|s| s["tables"].as_array().cloned().unwrap_or_default()).next().expect("a table");
    assert_eq!((&table["name"], &table["source"]["label"]), (&json!("con"), &json!("con.csv")), "{table}");
    assert_eq!(unsafe_names(&data, "con.csv"), Vec::<String>::new());
    ws.close().await;
}

/// A backslash parts folders on Windows. Elsewhere it is a letter of the name, and is not kept.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_backslash_is_no_part_of_a_name_on_disk() {
    let names = [r"a\con.csv", r"C:\data\sales.csv", r"..\up.csv", r"\\?\con"].map(String::from);
    // `..\up.csv` starts with a dot and is refused, as before.
    let wrong = stage_each(&names).await;
    assert_eq!(wrong.len(), 1, "{}", wrong.join("\n"));
    assert!(wrong[0].contains("was refused: 400") && wrong[0].contains("up.csv"), "{}", wrong[0]);

    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("slashes").await;
    let (status, body) = stage(&server, &wb, r"a\b.csv", b"a\n1\n".to_vec()).await;
    assert_eq!((status, &body["filename"]), (200, &json!(r"a\b.csv")), "{body}");
    let kept = names_under(&dir.path().join(".uploads"));
    assert!(kept.iter().any(|n| n == "a_b.csv") && !kept.iter().any(|n| n.contains('\\')), "{kept:?}");
    server.stop().await;
}

/// A name that no file system holds is refused before anything is read, with words that say why.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_name_that_is_too_long_is_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("too long").await;
    for name in [format!("{}.csv", "x".repeat(252)), format!("con.{}.csv", "x".repeat(252))] {
        let (status, body) = stage(&server, &wb, &name, b"a\n1\n".to_vec()).await;
        assert_eq!(status, 400, "{body}");
        assert!(body["error"].as_str().unwrap().contains("at most 255 characters"), "{body}");
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

/// Names that are longer in bytes than in letters: three bytes for a Chinese or Devanagari one,
/// two for a Cyrillic one, four for an emoji, which Windows and macOS count as two units.
fn long_names() -> Vec<String> {
    let of = |letters: &str, n: usize, end: &str| format!("{}{end}", letters.chars().cycle().take(n).collect::<String>());
    let mut names = Vec::new();
    for letters in ["数据表格销售", "बिक्रीकासार", "продажи"] {
        names.extend([of(letters, 100, ".csv"), of(letters, 250, ".csv")]);
    }
    names.extend([of("📈", 50, ".csv"), of("📈📊", 125, ".csv"), of("数据表格销售", 248, ".csv.gz")]);
    assert!(names.iter().all(|n| n.encode_utf16().count() <= 255));
    names
}

/// What is wrong with the one file kept under `dir` for `sent`, if anything is.
fn kept_wrongly(dir: &std::path::Path, sent: &str) -> Option<String> {
    let kept = names_of_files(dir);
    let end = if sent.ends_with(".csv.gz") { ".csv.gz" } else { ".csv" };
    let fits = |n: &String| n.len() <= 255 && n.ends_with(end) && n.len() > end.len() && unsafe_on_windows(n).is_none();
    (kept.len() != 1 || !kept.iter().all(fits)).then(|| format!("stored as {:?}", kept.iter().map(|n| (n.len(), n)).collect::<Vec<_>>()))
}

fn names_of_files(dir: &std::path::Path) -> Vec<String> {
    files_under(dir).iter().map(|f| f.file_name().unwrap().to_string_lossy().to_string()).collect()
}

/// A name of up to 255 UTF-16 units is accepted on every system, also where a file's name holds
/// 255 bytes: it is cut on disk and shown whole.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_long_names_in_any_script_are_accepted_and_shown_whole() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let uploads = dir.path().join(".uploads");
    let mut wrong = Vec::new();
    for name in long_names() {
        let what = format!("{}... ({} letters, {} units, {} bytes)", name.chars().take(6).collect::<String>(), name.chars().count(), name.encode_utf16().count(), name.len());
        let table = b"city,people\nPune,7\n".to_vec();
        let table = if name.ends_with(".gz") { gzip(&table) } else { table };
        let wb = server.create_workbook("staged").await;
        let (status, body) = stage(&server, &wb, &name, table.clone()).await;
        if status == 200 {
            wrong.extend(kept_wrongly(&uploads, &name).map(|w| format!("{what}: {w}")));
            assert_eq!(body["filename"], name.as_str());
            assert_eq!(body["preview"]["preview"]["suggested_name"], name.split('.').next().unwrap());
            let (status, imported) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", body["upload_id"].as_str().unwrap()), Some(json!({}))).await;
            assert_eq!((status, &imported["table"]["row_count"]), (200, &json!(1)), "{what}: {imported}");
            let shown = shown_after_import(&server, &wb, imported["table"]["name"].as_str().unwrap()).await;
            assert_eq!(shown, (json!(name), vec![json!(name)]), "{what}");
        } else {
            wrong.push(format!("{what}, staged: {status} {body}"));
        }
        let wb = server.create_workbook("direct").await;
        let (status, imported) = server.upload(&wb, &name, table).await;
        if status == 200 {
            let shown = shown_after_import(&server, &wb, imported["table"]["name"].as_str().unwrap()).await;
            assert_eq!(shown, (json!(name), vec![json!(name)]), "{what}");
        } else {
            wrong.push(format!("{what}, imported directly: {status} {imported}"));
        }
        assert!(files_under(&uploads).is_empty(), "{what}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// One unit more than any system's file names hold, in any script.
fn too_long_names() -> Vec<String> {
    let names = vec![format!("{}.csv", "x".repeat(252)), format!("{}.csv", "表".repeat(252)), format!("{}.csv", "📈".repeat(126)), format!("con.{}.csv", "д".repeat(248))];
    assert!(names.iter().all(|n| n.encode_utf16().count() == 256));
    names
}

/// The refusal says the limit, and not in bytes: a name of more bytes than that is accepted.
fn says_the_limit(error: &str) -> bool {
    error.contains("255") && !error.contains("bytes")
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_name_of_256_units_is_refused_with_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("too long").await;
    let mut wrong = Vec::new();
    for name in too_long_names() {
        for (how, (status, body)) in [("staged", stage(&server, &wb, &name, b"a\n1\n".to_vec()).await), ("direct", server.upload(&wb, &name, b"a\n1\n".to_vec()).await)] {
            assert_eq!(status, 400, "{how}: {body}");
            if !says_the_limit(body["error"].as_str().unwrap()) {
                wrong.push(format!("{how}, {} bytes: {}", name.len(), body["error"]));
            }
        }
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// `alephgrid FILE` answers the same. A file system that holds 255 bytes a name cannot have the
/// long ones to begin with; there only the shorter ones are tried.
#[cfg(unix)]
#[test]
fn issue_335_long_names_of_local_files_get_the_same_answers() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrong = Vec::new();
    let mut tried = 0;
    for (i, name) in long_names().into_iter().enumerate() {
        let from = dir.path().join(&name);
        if let Err(e) = std::fs::write(&from, "a\n1\n") {
            assert!(name.len() > 255 && !cfg!(target_os = "macos"), "{} bytes: {e}", name.len());
            continue;
        }
        tried += 1;
        let scratch = dir.path().join("scratch").join(i.to_string());
        std::fs::create_dir_all(&scratch).unwrap();
        match alephgrid_server::state::stage_file(&scratch, &from) {
            Ok(_) => wrong.extend(kept_wrongly(&scratch, &name).map(|w| format!("{} bytes: {w}", name.len()))),
            Err(e) => wrong.push(format!("{} bytes: {e:#}", name.len())),
        }
    }
    assert!(tried >= 2, "{tried}");
    // No file can have these names here; the answer is about the name all the same.
    for name in too_long_names() {
        let scratch = dir.path().join("scratch").join("too-long");
        std::fs::create_dir_all(&scratch).unwrap();
        let error = format!("{:#}", alephgrid_server::state::stage_file(&scratch, std::path::Path::new(&name)).unwrap_err());
        if !says_the_limit(&error.replace(&name, "NAME")) {
            wrong.push(format!("256 units: {}", error.replace(&name, "NAME")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Control characters go no further than the person's own words: the source label, the audit
/// record and the name offered for the table have them as they were sent, the table's name has `_`.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_file_whose_name_holds_a_control_character_is_imported() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    for c in ['\0', '\u{1}', '\t', '\n', '\r', '\u{1b}', '\u{7f}'] {
        let name = format!("q{c}4.csv");
        let wb = server.create_workbook("control").await;
        let (status, body) = stage(&server, &wb, &name, b"city,people\nPune,7\n".to_vec()).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        assert_eq!((&body["filename"], &body["preview"]["preview"]["suggested_name"]), (&json!(name), &json!(format!("q{c}4"))));
        assert_eq!(unsafe_names(dir.path(), &name), Vec::<String>::new());
        let (status, imported) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", body["upload_id"].as_str().unwrap()), Some(json!({}))).await;
        assert_eq!(status, 200, "{name:?}: {imported}");
        assert_eq!((&imported["table"]["name"], &imported["table"]["row_count"]), (&json!("q_4"), &json!(1)), "{name:?}");
        assert_eq!(shown_after_import(&server, &wb, "q_4").await, (json!(name), vec![json!(name)]), "{name:?}");
        assert_eq!(unsafe_names(dir.path(), &name), Vec::<String>::new());
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    server.stop().await;
}

// ------------------------------------------------------------------ issue 354

/// The two names a download is offered under: the plain one, which the app takes, and the exact
/// one, which a browser takes when it is given both.
fn offered(headers: &reqwest::header::HeaderMap) -> [String; 2] {
    let text = headers["content-disposition"].to_str().unwrap();
    let plain = text.split("filename=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_else(|| panic!("no plain name in {text}"));
    let exact = text.split("filename*=UTF-8''").nth(1).unwrap_or_else(|| panic!("no exact name in {text}"));
    let (mut bytes, mut rest) = (Vec::new(), exact.as_bytes());
    while let Some((&b, after)) = rest.split_first() {
        if b == b'%' {
            bytes.push(u8::from_str_radix(std::str::from_utf8(&after[..2]).unwrap(), 16).unwrap());
            rest = &after[2..];
        } else {
            bytes.push(b);
            rest = after;
        }
    }
    [plain.to_string(), String::from_utf8(bytes).unwrap()]
}

/// Every name that the exports of a workbook called `name` and of its table `table` are offered
/// under, each with the name before the extension that a person would look for, and the extension.
async fn offered_by_exports(server: &TestServer, name: &str, table: &str) -> Vec<(String, String, &'static str)> {
    let wb = server.create_workbook(name).await;
    let mut ws = server.ws(&wb).await;
    let made = ws.ok("create_table_from_query", json!({ "name": table, "sql": "SELECT 7 AS n" })).await;
    ws.close().await;
    assert_eq!(made["name"], table);
    let spec = urlencode(&json!({ "table": table }).to_string());
    let mut out = Vec::new();
    for (path, called, end) in [
        (format!("/api/workbooks/{wb}/export?spec={spec}&format=csv"), table, ".csv"),
        (format!("/api/workbooks/{wb}/export?spec={spec}&format=parquet"), table, ".parquet"),
        (format!("/api/workbooks/{wb}/export.xlsx?tables=1"), name, ".xlsx"),
        (format!("/api/workbooks/{wb}/export.ods?tables=1"), name, ".ods"),
    ] {
        // At once, and prepared first and then fetched, as the app does.
        let (status, headers, bytes) = server.download(&path).await;
        assert_eq!((status, bytes.is_empty()), (200, false), "{path}");
        let mut names = offered(&headers).to_vec();
        let (status, body) = server.get(&format!("{path}&prepare=1")).await;
        assert_eq!(status, 200, "{body}");
        names.push(body["file_name"].as_str().unwrap().to_string());
        let (status, headers, bytes) = server.download(&format!("/api/workbooks/{wb}/downloads/{}", body["download"].as_str().unwrap())).await;
        assert_eq!((status, bytes.is_empty()), (200, false), "{path}");
        names.extend(offered(&headers));
        out.extend(names.into_iter().map(|n| (n, called.to_string(), end)));
    }
    out
}

/// A device's name is no name for a download. What is offered instead can still be recognised
/// and still opens in the right program.
#[tokio::test(flavor = "multi_thread")]
async fn issue_354_a_download_is_never_offered_under_the_name_of_a_device() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let mut wrong = std::collections::BTreeSet::new();
    // What stands after the first dot makes no difference: `CON.backup.xlsx` is the console.
    for (name, table) in [("CON", "nul"), ("prn", "AUX"), ("Com1", "lpt9"), ("COM²", "com¹"), ("CON.backup", "Con"), ("nul ", "LPT1")] {
        for (offer, called, end) in offered_by_exports(&server, name, table).await {
            if let Some(why) = unsafe_on_windows(&offer) {
                wrong.insert(format!("{called:?} is offered as {offer:?} ({why})"));
            }
            assert!(offer.ends_with(end), "{called:?} is offered as {offer:?}");
            // The plain name has no letters outside ASCII.
            let word: String = called.trim().chars().take_while(char::is_ascii_alphanumeric).collect();
            assert!(offer.contains(&word), "{called:?} is offered as {offer:?}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.into_iter().collect::<Vec<_>>().join("\n"));
    server.stop().await;
}

/// Names that only look like a device's, and all others, are offered as they are.
#[tokio::test(flavor = "multi_thread")]
async fn issue_354_other_downloads_keep_their_names() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    for (name, table) in [("CONFIG", "console"), ("COM10", "com0"), ("my con", "nul_2"), ("report.con", "lpt"), ("Q3 sales (final)", "Orders"), ("日本語", "продажи")] {
        for (i, (offer, called, end)) in offered_by_exports(&server, name, table).await.into_iter().enumerate() {
            let exact = format!("{called}{end}");
            // Of the five names of each export the first and the fourth are the plain ones.
            if i % 5 == 0 || i % 5 == 3 {
                let plain: String = exact.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
                assert_eq!(offer, plain);
            } else {
                assert_eq!(offer, exact);
            }
        }
    }
    server.stop().await;
}

// ------------------------------------------------------------------ issue 355

/// A small table as an Arrow file.
async fn arrow_table(server: &TestServer) -> Vec<u8> {
    let wb = server.create_workbook("source").await;
    let (status, body) = server.upload(&wb, "t.csv", b"city,people\nPune,7\n".to_vec()).await;
    assert_eq!(status, 200, "{body}");
    let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export?spec={}&format=arrow", urlencode(r#"{"table":"t"}"#))).await;
    assert_eq!(status, 200);
    bytes
}

/// Import the Arrow file `bytes` under each name, staged and directly. Returns what went wrong.
async fn import_arrow_as(names: &[String]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let bytes = arrow_table(&server).await;
    let uploads = dir.path().join(".uploads");
    let mut wrong = Vec::new();
    for name in names {
        let what = format!("a name of {} bytes, {} letters", name.len(), name.chars().count());
        let wb = server.create_workbook("staged").await;
        let (status, body) = stage(&server, &wb, name, bytes.clone()).await;
        if status == 200 {
            assert_eq!(body["filename"], name.as_str());
            assert_eq!(body["preview"]["preview"]["rows"], json!([["Pune", 7]]), "{what}");
            let base = format!("/api/workbooks/{wb}/uploads/{}", body["upload_id"].as_str().unwrap());
            let (status, again) = server.send(Method::POST, &format!("{base}/preview"), Some(json!({}))).await;
            assert_eq!((status, &again["preview"]["rows"]), (200, &json!([["Pune", 7]])), "{what}: {again}");
            let (status, imported) = server.send(Method::POST, &format!("{base}/import"), Some(json!({}))).await;
            assert_eq!((status, &imported["table"]["row_count"]), (200, &json!(1)), "{what}: {imported}");
            let shown = shown_after_import(&server, &wb, imported["table"]["name"].as_str().unwrap()).await;
            assert_eq!(shown, (json!(name), vec![json!(name)]), "{what}");
        } else {
            wrong.push(format!("{what}, staged: {status} {body}"));
        }
        let wb = server.create_workbook("direct").await;
        let (status, imported) = server.upload(&wb, name, bytes.clone()).await;
        if status == 200 {
            assert_eq!(imported["table"]["row_count"], 1, "{what}");
        } else {
            wrong.push(format!("{what}, imported directly: {status} {imported}"));
        }
        assert!(files_under(&uploads).is_empty(), "{what}: nothing is left of the upload or its copy");
    }
    server.stop().await;
    wrong
}

/// The length of an Arrow file's name makes no difference, up to the longest a file can have.
/// (Not on Windows, where the whole path has a limit.)
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_355_an_arrow_file_with_a_long_name_is_imported() {
    let of = |len: usize, end: &str| format!("{}{end}", "x".repeat(len - end.len()));
    let names = [of(243, ".arrow"), of(248, ".feather"), of(250, ".arrow"), of(255, ".arrow"), of(255, ".ipc"), format!("{}.arrow", "語".repeat(83))];
    assert!(names.iter().all(|n| (243..=255).contains(&n.len())));
    let wrong = import_arrow_as(&names).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The names that work already: up to 242 bytes, and those that are cut on disk.
#[tokio::test(flavor = "multi_thread")]
async fn issue_355_shorter_and_cut_arrow_names_are_still_imported() {
    let of = |start: &str, len: usize| format!("{start}{}.arrow", "x".repeat(len - start.len() - 6));
    let names = [of("", 7), of("", 240), of("", 242), of("con.", 255), of("q?", 255), format!("{}.arrow", "語".repeat(249))];
    let wrong = import_arrow_as(&names).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The engine by itself, as `alephgrid FILE` uses it. Two files that lie side by side are not
/// taken for each other, however long the part is that their names share.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_355_arrow_files_side_by_side_are_not_mixed_up() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(&dir.path().join("data")).await;
    let wb = server.create_workbook("source").await;
    let mut tables = Vec::new();
    for rows in [1, 2] {
        server.upload(&wb, &format!("t{rows}.csv"), format!("n\n{}", "5\n".repeat(rows)).into_bytes()).await;
        let (status, _, bytes) = server.download(&format!("/api/workbooks/{wb}/export?spec={}&format=arrow", urlencode(&json!({ "table": format!("t{rows}") }).to_string()))).await;
        assert_eq!(status, 200);
        tables.push(bytes);
    }
    server.stop().await;
    for len in [10, 242] {
        let mut wb = alephgrid_core::Workbook::open_in_memory().unwrap();
        let paths = ["a", "b"].map(|last| dir.path().join(format!("{}{last}.arrow", "x".repeat(len - 7))));
        for (path, bytes) in paths.iter().zip(&tables) {
            std::fs::write(path, bytes).unwrap();
        }
        let rows = paths.each_ref().map(|p| wb.import_file(p, None).unwrap().row_count);
        assert_eq!(rows, [1, 2], "names of {len} bytes");
    }
}

// ------------------------------------------------------------------ issue 357

/// The folder of the server that `text` tells, if it tells one.
/// (`<data>` is what an answer over HTTP says for the data folder.)
fn told_folder(text: &str, data: &std::path::Path, wb: &str) -> Option<String> {
    let real = data.canonicalize().unwrap();
    let last = data.file_name().unwrap().to_string_lossy().to_string();
    let mut parts = vec![data.to_string_lossy().to_string(), real.to_string_lossy().to_string(), last, ".uploads".to_string(), "<data>".to_string(), wb.to_string()];
    // As it stands in JSON, and with the quotes doubled as in SQL.
    parts.extend(parts.clone().iter().flat_map(|p| [p.replace('\\', "\\\\"), p.replace('\'', "''")]));
    parts.into_iter().find(|p| text.contains(p.as_str()))
}

/// A Parquet file whose end claims a table of contents of `len` bytes.
fn parquet_ending(len: u32) -> Vec<u8> {
    [b"PAR1".as_slice(), &[b'x'; 40], &len.to_le_bytes(), b"PAR1"].concat()
}

/// Broken files, each with whether its refusal names the file.
fn broken_files() -> Vec<(&'static str, Vec<u8>, bool)> {
    let text = || b"only a few words, and no table at all\n".to_vec();
    let mut cut = gzip("city,people\nPune,7\n".repeat(5_000).as_bytes());
    cut.truncate(cut.len() / 2);
    vec![
        ("orders.parquet", parquet_ending(5_000_000), true),
        ("q?4.parquet", parquet_ending(5_000_000), true),
        ("con.parquet", parquet_ending(5_000_000), true),
        ("it's Q3, final.parquet", parquet_ending(5_000_000), true),
        ("orders.csv.gz", text(), true),
        ("com1.csv.gz", text(), true),
        ("a:b 'x'.csv.gz", text(), true),
        // Other damage may be told without a name, but never with a folder.
        ("words?.parquet", text(), false),
        ("tiny?.parquet", b"x".to_vec(), false),
        ("empty?.parquet", Vec::new(), false),
        ("contents?.parquet", parquet_ending(16), false),
        ("cut?.csv.gz", cut.clone(), false),
        ("words?.jsonl.gz", text(), false),
        ("cut?.json.gz", cut, false),
        ("words?.arrow", text(), false),
        ("words?.xlsx", text(), false),
        ("words?.json", text(), false),
    ]
}

/// Send each broken file both ways, to a server whose data is in `data`.
async fn refusals(data: &std::path::Path, files: Vec<(&'static str, Vec<u8>, bool)>) -> Vec<String> {
    std::fs::create_dir_all(data).unwrap();
    let server = TestServer::start(data).await;
    let wb = server.create_workbook("broken").await;
    let mut wrong = Vec::new();
    for (name, bytes, named) in files {
        for (how, (status, body)) in [("staged", stage(&server, &wb, name, bytes.clone()).await), ("direct", server.upload(&wb, name, bytes.clone()).await)] {
            if status == 200 {
                // Some damage can still be read as something; there is no refusal to look at.
                assert!(!named, "{name:?}, {how}: {body}");
                continue;
            }
            assert_eq!(status, 400, "{name:?}, {how}: {body}");
            let error = body["error"].as_str().unwrap();
            eprintln!("{name:?}, {how}: {error}");
            assert!(!error.trim().is_empty());
            if let Some(folder) = told_folder(&body.to_string(), data, &wb).or_else(|| told_folder(error, data, &wb)) {
                wrong.push(format!("{name:?}, {how}, tells {folder:?}: {error}"));
            }
            let kept = alephgrid_server::names::stored_name(name);
            if kept != name && error.contains(&*kept) {
                wrong.push(format!("{name:?}, {how}, is called {kept:?}: {error}"));
            }
            if named && !error.contains(name) {
                wrong.push(format!("{name:?}, {how}, is not named: {error}"));
            }
        }
    }
    server.stop().await;
    wrong
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_357_a_broken_file_is_named_as_it_was_sent_and_without_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let wrong = refusals(&dir.path().join("server data"), broken_files()).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A mark that quotes a name in the error can also stand in the folder's own name.
#[tokio::test(flavor = "multi_thread")]
async fn issue_357_no_folder_is_told_whatever_the_folder_is_called() {
    let dir = tempfile::tempdir().unwrap();
    let wrong = refusals(&dir.path().join("Ada's server data"), broken_files()).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `alephgrid FILE` names the file it was given, and not the one it made in its data folder.
#[test]
fn issue_357_the_program_does_not_name_its_own_copy_of_a_broken_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut wrong = Vec::new();
    for (name, bytes) in [("orders.parquet", parquet_ending(5_000_000)), ("orders.csv.gz", b"only a few words\n".to_vec())] {
        let file = dir.path().join(name);
        std::fs::write(&file, bytes).unwrap();
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
            .args(["--data-dir", dir.path().join("data").to_str().unwrap(), "--threads", "2", "--memory-budget", "1GB", "--port", "0", "--no-browser", "--unsafe-trust-loopback"])
            .arg(&file)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::from(std::fs::File::create(dir.path().join("said")).unwrap()))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        let ended = loop {
            match child.try_wait().unwrap() {
                Some(ended) => break ended,
                None if Instant::now() > deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{name}: the program goes on with a file that it cannot read");
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let said = std::fs::read_to_string(dir.path().join("said")).unwrap();
        assert!(!ended.success() && said.contains(name), "{said}");
        if said.contains(".uploads") {
            wrong.push(said);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Whole files under the same names are read as before.
#[tokio::test(flavor = "multi_thread")]
async fn issue_357_whole_files_of_these_kinds_are_still_imported() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("Ada's server data");
    std::fs::create_dir_all(&data).unwrap();
    let server = TestServer::start(&data).await;
    let wb = server.create_workbook("whole").await;
    let (status, body) = server.upload(&wb, "t.csv", b"city,people\nPune,7\n".to_vec()).await;
    assert_eq!(status, 200, "{body}");
    let (status, _, parquet) = server.download(&format!("/api/workbooks/{wb}/export?spec={}&format=parquet", urlencode(r#"{"table":"t"}"#))).await;
    assert_eq!(status, 200);
    let table = gzip(b"city,people\nPune,7\n");
    for (name, bytes) in [("orders.parquet", &parquet), ("q?4.parquet", &parquet), ("it's Q3, final.parquet", &parquet), ("com1.csv.gz", &table), ("a:b 'x'.csv.gz", &table)] {
        let (status, body) = stage(&server, &wb, name, bytes.clone()).await;
        assert_eq!((status, &body["filename"], &body["preview"]["preview"]["rows"]), (200, &json!(name), &json!([["Pune", 7]])), "{body}");
        let (status, imported) = server.upload(&wb, name, bytes.clone()).await;
        assert_eq!((status, &imported["table"]["row_count"]), (200, &json!(1)), "{name:?}: {imported}");
    }
    server.stop().await;
}

// ------------------------------------------------------------------ issue 358

/// Import a table of `rows` rows from a file called `name`, staged or directly; the new table's
/// name, or the refusal.
async fn import_rows(server: &TestServer, wb: &str, name: &str, rows: usize, staged: bool) -> Result<String, String> {
    let bytes = format!("n\n{}", "5\n".repeat(rows)).into_bytes();
    let (status, body) = if staged {
        let (status, body) = stage(server, wb, name, bytes).await;
        assert_eq!(status, 200, "{name:?}: {body}");
        server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", body["upload_id"].as_str().unwrap()), Some(json!({}))).await
    } else {
        server.upload(wb, name, bytes).await
    };
    if status == 200 {
        assert_eq!(body["table"]["row_count"], rows, "{name:?}: {body}");
        Ok(body["table"]["name"].as_str().unwrap().to_string())
    } else {
        Err(format!("{name:?}: {status} {body}"))
    }
}

/// How many rows a query finds in each table, by the names the tables have.
async fn rows_of(server: &TestServer, wb: &str) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut ws = server.ws(wb).await;
    for t in tables(server, wb).await {
        let found = ws.ok("query", json!({ "sql": format!("SELECT count(*) FROM \"{t}\""), "limit": 1 })).await;
        out.push((t, found["rows"][0][0].clone()));
    }
    ws.close().await;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_358_a_file_that_differs_from_a_table_only_in_capitals_gets_a_free_name() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let mut wrong = Vec::new();
    for staged in [true, false] {
        let wb = server.create_workbook("capitals").await;
        assert_eq!(import_rows(&server, &wb, "Orders.csv", 1, staged).await.unwrap(), "Orders");
        for (rows, name, wanted) in [(2, "orders.csv", "orders_2"), (3, "ORDERS.csv", "orders_3")] {
            match import_rows(&server, &wb, name, rows, staged).await {
                // Whose capitals the new name has is not the point; that it is free is.
                Ok(got) if got.eq_ignore_ascii_case(wanted) => {}
                Ok(got) => wrong.push(format!("staged {staged}, {name:?}: {got:?}, not {wanted:?}")),
                Err(e) => wrong.push(format!("staged {staged}, {e}")),
            }
        }
        let rows = rows_of(&server, &wb).await;
        assert!(rows.contains(&("Orders".to_string(), json!(1))), "the first table is as it was: {rows:?}");
        if wrong.is_empty() {
            let mut counts: Vec<_> = rows.iter().map(|r| r.1.as_u64().unwrap()).collect();
            counts.sort();
            assert_eq!(counts, [1, 2, 3], "each table has its own rows: {rows:?}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// The next number is looked for without regard to capitals too, and a name that the person
/// chose for the table is treated like the file's.
#[tokio::test(flavor = "multi_thread")]
async fn issue_358_numbered_and_chosen_names_are_compared_without_capitals_too() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let mut wrong = Vec::new();
    let wb = server.create_workbook("numbered").await;
    for name in ["orders.csv", "ORDERS_2.csv"] {
        import_rows(&server, &wb, name, 1, false).await.unwrap();
    }
    match import_rows(&server, &wb, "orders.csv", 2, false).await {
        Ok(got) => assert!(got.eq_ignore_ascii_case("orders_3"), "{got:?}"),
        Err(e) => wrong.push(e),
    }
    let wb = server.create_workbook("chosen").await;
    import_rows(&server, &wb, "Orders.csv", 1, false).await.unwrap();
    let (status, body) = stage(&server, &wb, "march.csv", b"n\n5\n".to_vec()).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = server.send(Method::POST, &format!("/api/workbooks/{wb}/uploads/{}/import", body["upload_id"].as_str().unwrap()), Some(json!({ "table": "orders" }))).await;
    if status == 200 {
        assert!(body["table"]["name"].as_str().unwrap().eq_ignore_ascii_case("orders_2"), "{body}");
    } else {
        wrong.push(format!("the chosen name \"orders\": {status} {body}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// A table that is made or renamed in the workbook gets its name in the same way.
#[tokio::test(flavor = "multi_thread")]
async fn issue_358_new_and_renamed_tables_get_a_free_name_too() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("made").await;
    import_rows(&server, &wb, "Orders.csv", 1, false).await.unwrap();
    import_rows(&server, &wb, "march.csv", 2, false).await.unwrap();
    let mut ws = server.ws(&wb).await;
    let mut wrong = Vec::new();
    for (op, params) in [("create_table_from_query", json!({ "name": "orders", "sql": "SELECT 7 AS n" })), ("rename_table", json!({ "table": "march", "new_name": "ORDERS" }))] {
        if let Err(e) = ws.call(op, params).await {
            wrong.push(format!("{op}: {e}"));
        }
    }
    ws.close().await;
    let mut names: Vec<String> = tables(&server, &wb).await.iter().map(|t| t.to_lowercase()).collect();
    names.sort();
    if wrong.is_empty() {
        assert_eq!(names, ["orders", "orders_2", "orders_3"]);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.stop().await;
}

/// What a table's name is today where more than capitals differ, or nothing does.
#[tokio::test(flavor = "multi_thread")]
async fn issue_358_other_names_are_given_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("others").await;
    for (file, table) in [
        ("orders.csv", "orders"),
        ("orders.csv", "orders_2"),
        ("Order.csv", "Order"),
        ("Orders2.csv", "Orders2"),
        ("Orders 2024.csv", "Orders_2024"),
        ("my_Orders.csv", "my_Orders"),
        ("Zürich.csv", "Zürich"),
        ("Zurich.csv", "Zurich"),
        ("日本語.csv", "日本語"),
    ] {
        assert_eq!(import_rows(&server, &wb, file, 1, false).await.unwrap(), table, "{file:?}");
    }
    server.stop().await;
}

/// A table is not in the way of its own new name: only its capitals can be changed.
#[tokio::test(flavor = "multi_thread")]
async fn issue_358_a_table_can_still_be_renamed_to_its_name_in_other_capitals() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("capitals").await;
    import_rows(&server, &wb, "Orders.csv", 3, false).await.unwrap();
    let mut ws = server.ws(&wb).await;
    assert_eq!(ws.ok("rename_table", json!({ "table": "Orders", "new_name": "orders" })).await, "orders");
    ws.close().await;
    assert_eq!(rows_of(&server, &wb).await, [("orders".to_string(), json!(3))]);
    server.stop().await;
}

/// Letters outside ASCII have capitals too. Whether such names count as equal is left open here;
/// both files are imported, and into two tables.
#[tokio::test(flavor = "multi_thread")]
async fn issue_358_capitals_outside_ascii_are_no_obstacle() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("accents").await;
    for (rows, name) in [(1, "ZÜRICH.csv"), (2, "zürich.csv")] {
        import_rows(&server, &wb, name, rows, false).await.unwrap();
    }
    let mut counts: Vec<_> = rows_of(&server, &wb).await.into_iter().map(|r| r.1.as_u64().unwrap()).collect();
    counts.sort();
    assert_eq!(counts, [1, 2]);
    server.stop().await;
}
