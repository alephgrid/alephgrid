//! 3.T03: real storage faults.
//!
//! * Disk full: needs a small, disposable filesystem named by `ALEPHGRID_SMALL_FS` (a
//!   64 MB tmpfs in CI, a disk image on macOS: `hdiutil create -size 64m -fs HFS+
//!   -volname rfsmall -attach /tmp/rfsmall.dmg`). Without it these tests say so and
//!   return without checking anything; the matrix records whether they ran.
//! * Permissions: a read-only workbook directory (skipped when running as root, which
//!   ignores permissions).
//!
//! Not simulated here: fsync failures, torn writes, power loss, media errors.

mod common;

use common::*;
use serde_json::json;

fn small_fs() -> Option<std::path::PathBuf> {
    match std::env::var("ALEPHGRID_SMALL_FS") {
        Ok(p) if !p.is_empty() => Some(std::path::PathBuf::from(p)),
        _ => {
            eprintln!("ALEPHGRID_SMALL_FS is not set: disk-full test not run");
            None
        }
    }
}

/// Take away, or give back, the right to write to `path`. Windows has no such mode for a
/// directory: there only the database file becomes read-only.
fn writable(path: &std::path::Path, yes: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match (path.is_dir(), yes) {
            (true, true) => 0o755,
            (true, false) => 0o555,
            (false, true) => 0o644,
            (false, false) => 0o444,
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    if path.is_file() {
        let mut p = std::fs::metadata(path).unwrap().permissions();
        p.set_readonly(!yes);
        std::fs::set_permissions(path, p).unwrap();
    }
}

fn is_root() -> bool {
    std::process::Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_fails_the_change_and_keeps_everything_acknowledged() {
    let Some(fs) = small_fs() else { return };
    let dir = tempfile::tempdir_in(&fs).unwrap();
    // A 4 MiB disk reserve (3.T03): given back when the disk fills, so the restart below
    // can still record its allocations.
    let server = TestServer::start_with(dir.path(), |c| {
        c.temp_budget = Some(8 << 20);
        c.disk_reserve = 4 << 20;
    })
    .await;
    assert!(dir.path().join(".control/reserve").exists(), "the reserve is kept while there is room");
    let wb = server.create_workbook("full").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i AS n FROM range(1000) r(i)" })).await;
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    for k in 0..20 {
        ws.ok("edit", json!({ "view_id": view, "edits": [{ "row": k, "column": "n", "value": "-1" }] })).await;
    }
    let revision = ws.ok("history", json!({ "after": 0, "limit": 1000 })).await.as_array().unwrap().last().unwrap()["revision"].as_u64().unwrap();
    // Far more than the filesystem holds (random text does not compress).
    let err = ws
        .call("create_table_from_query", json!({ "name": "huge", "sql": "SELECT md5(i::VARCHAR) || md5((i + 1)::VARCHAR) AS s FROM range(20000000) r(i)" }))
        .await
        .unwrap_err();
    eprintln!("disk full error: {err}");
    // The reserve was given back. Read the release count, not the file: the janitor recreates
    // the reserve as soon as the rolled-back change has freed room for it again.
    let metrics = server.request(reqwest::Method::GET, "/metrics").send().await.unwrap().text().await.unwrap();
    let releases: u64 = metrics
        .lines()
        .find_map(|l| l.strip_prefix("alephgrid_disk_reserve_releases_total "))
        .and_then(|v| v.trim().parse().ok())
        .expect("the release counter is exported");
    assert_eq!(releases, 1, "the full disk released the reserve once");
    let tables: Vec<String> = ws.ok("tables", json!({})).await.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(tables, ["t"], "the failed change left nothing");
    let history = ws.ok("history", json!({ "after": 0, "limit": 1000 })).await;
    assert_eq!(history.as_array().unwrap().last().unwrap()["revision"], revision, "no revision for the failed change");
    // An upload larger than the free space fails cleanly too.
    let res = server.request(reqwest::Method::POST, &format!("/api/workbooks/{wb}/uploads?filename=big.csv")).body(vec![b'x'; 200 << 20]).send().await;
    if let Ok(res) = res {
        // For lack of room, not for lack of credentials.
        assert!(!res.status().is_success() && ![401, 403].contains(&res.status().as_u16()), "{}", res.status());
    }
    assert!(files_under(&dir.path().join(".uploads")).is_empty());
    ws.close().await;
    server.stop().await;
    // After a restart the acknowledged state is intact, though the disk is still nearly full
    // (the rolled-back table's blocks stay in the file).
    let server = TestServer::start_with(dir.path(), |c| c.disk_reserve = 4 << 20).await;
    let mut ws = server.ws(&wb).await;
    assert_eq!(ws.hello["revision"], revision);
    let v = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    let rows = ws.all_rows(v).await;
    assert!(rows[..20].iter().all(|r| r == &json!([-1])));
    assert_eq!(rows[20], json!([20]));
    ws.close().await;
    server.stop().await;
}

/// Work that needs more temporary files than `--temp-budget` allows says so in plain words, with
/// what to do about it, and no path.
#[tokio::test(flavor = "multi_thread")]
async fn a_small_temp_budget_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_with(dir.path(), |c| {
        c.memory_budget = Some(128 << 20);
        c.min_workbook_memory = 64 << 20;
        c.temp_budget = Some(8 << 20); // half of it for the engine
    })
    .await;
    let wb = server.create_workbook("wide").await;
    let mut ws = server.ws(&wb).await;
    // Text that does not compress, more of it than fits in memory.
    let text = (0..8).map(|k| format!("md5((i + {k}0000000)::VARCHAR)")).collect::<Vec<_>>().join(" || ");
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": format!("SELECT i AS n, {text} AS s FROM range(800000) r(i)") })).await;
    let spec = json!({ "table": "t", "sort": [{ "column": "s", "desc": true }] });
    for format in ["parquet", "csv"] {
        for prepare in ["", "&prepare=1"] {
            let (status, v) = server.get(&format!("/api/workbooks/{wb}/export?spec={}&format={format}{prepare}", urlencode(&spec.to_string()))).await;
            assert_eq!((status, v["error"].as_str()), (507, Some("This export needs more temporary disk space than the server may use (4 MiB). Start Alephgrid with a larger --temp-budget, or use fewer rows.")), "{format}{prepare}: {v}");
        }
    }
    // The same for a query, and the workbook goes on working.
    let e = ws.call("query", json!({ "sql": "SELECT max(k) FROM (SELECT row_number() OVER (ORDER BY s) AS k, s FROM t)" })).await.unwrap_err();
    assert!(e.contains("this needs more temporary disk space than the server may use (4 MiB)") && !e.contains("max_temp_directory_size"), "{e}");
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT count(*) FROM t" })).await["rows"], json!([[800000]]));
    ws.close().await;
    server.stop().await;
}

/// A Table that lies in its order in the file is exported without a sort, so its export needs no
/// temporary room for one. The same Table sorted by a column does not fit.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordered_export_needs_no_room_for_a_sort() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_with(dir.path(), |c| {
        // Enough for the rows being written by two threads, and not for a sort of them. All of it
        // for the one workbook.
        c.memory_budget = Some(384 << 20);
        c.min_workbook_memory = 384 << 20;
        c.threads = Some(2);
        c.temp_budget = Some(8 << 20); // half of it for the engine
    })
    .await;
    let wb = server.create_workbook("wide").await;
    let mut ws = server.ws(&wb).await;
    let text = (0..8).map(|k| format!("md5((i + {k}0000000)::VARCHAR)")).collect::<Vec<_>>().join(" || ");
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": format!("SELECT i AS n, {text} AS s FROM range(800000) r(i)") })).await;
    let sorted = json!({ "table": "t", "sort": [{ "column": "s", "desc": true }] });
    let plain = json!({ "table": "t" });
    for format in ["parquet", "csv"] {
        let path = |spec: &serde_json::Value| format!("/api/workbooks/{wb}/export?spec={}&format={format}&prepare=1", urlencode(&spec.to_string()));
        let (status, v) = server.get(&path(&sorted)).await;
        assert_eq!(status, 507, "{format}, sorted by a column: {v}");
        let (status, v) = server.get(&path(&plain)).await;
        assert_eq!(status, 200, "{format}, in the Table's order: {v}");
        assert!(v["bytes"].as_u64().unwrap() > 80 << 20, "{format}: {v}");
    }
    ws.close().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_workbook_directory_fails_to_open_cleanly_and_recovers() {
    if is_root() {
        eprintln!("running as root: permission test not run");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("ro").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 9 AS x" })).await;
    ws.close().await;
    let (code, _) = server.send(reqwest::Method::POST, &format!("/api/workbooks/{wb}/runtime"), Some(json!({ "action": "stop" }))).await;
    assert_eq!(code, 200);
    let wbdir = dir.path().join(&wb);
    let db = wbdir.join("data.duckdb");
    writable(&db, false);
    writable(&wbdir, false);
    let before = std::fs::read(&db).unwrap();
    let (code, err) = server.get(&format!("/api/workbooks/{wb}")).await;
    assert_eq!(code, 503, "{err}");
    eprintln!("read-only error: {}", err["error"]);
    assert_eq!(std::fs::read(&db).unwrap(), before, "nothing was written");
    writable(&wbdir, true);
    writable(&db, true);
    let mut ws = server.ws(&wb).await;
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT x FROM t" })).await["rows"], json!([[9]]));
    ws.close().await;
    server.stop().await;
    // A data directory the server cannot write is refused at startup with a clear error.
    let locked = tempfile::tempdir().unwrap();
    writable(locked.path(), false);
    // On Windows a file stands where the directory should be made.
    #[cfg(windows)]
    std::fs::write(locked.path().join("data"), b"").unwrap();
    let err = alephgrid_server::state::AppState::new(alephgrid_server::state::Config::new(locked.path().join("data")))
        .err()
        .expect("must fail")
        .to_string();
    assert!(err.contains("creating data dir") || err.contains("ermission"), "{err}");
    writable(locked.path(), true);
}
