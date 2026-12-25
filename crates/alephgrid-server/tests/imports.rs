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
    let wb = server.create_workbook("cancel").await;
    let mut csv = String::with_capacity(120_000_000);
    csv.push_str("a,b,c,d\n");
    for i in 0..6_000_000u64 {
        csv.push_str(&format!("{i},{},{},text {}\n", i * 7 % 1000, i % 13, i % 101));
    }
    let (_, body) = stage(&server, &wb, "big.csv", csv.into_bytes()).await;
    let upload = body["upload_id"].as_str().unwrap().to_string();

    let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/j1"), None).await;
    assert_eq!(status, 409, "nothing to cancel yet");
    let req = server.request(Method::POST, &format!("/api/workbooks/{wb}/uploads/{upload}/import"));
    let import = tokio::spawn(async move {
        let res = req.json(&json!({ "job": "j1" })).send().await.unwrap();
        (res.status().as_u16(), res.json::<Value>().await.unwrap())
    });
    // Wait until the job runs and reports progress.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut saw_progress = false;
    loop {
        let (_, st) = server.get(&format!("/api/workbooks/{wb}/jobs/j1")).await;
        if st["running"] == true && st["percentage"].is_number() {
            saw_progress = true;
            let pct = st["percentage"].as_f64().unwrap();
            assert!((0.0..=100.0).contains(&pct), "{st}");
            break;
        }
        if import.is_finished() || Instant::now() > deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(saw_progress, "the import finished before progress could be observed; make the file larger");
    let (status, _) = server.send(Method::DELETE, &format!("/api/workbooks/{wb}/jobs/j1"), None).await;
    assert_eq!(status, 202);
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
    // The files and their room go right after the list, outside its lock.
    eventually("nothing to stay reserved", || server.state.controller.budget_use().2 == 0).await;
    eventually("the files to go", || files_under(&dir.path().join(".uploads")).is_empty()).await;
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
