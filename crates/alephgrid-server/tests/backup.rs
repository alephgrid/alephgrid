//! 3.08: online backups during a stream of acknowledged edits hold exactly one revision
//! per workbook; restore verifies checksums, refuses non-empty targets and damaged
//! backups without writing, and yields identical data; offline backup fails closed while
//! a server holds the data directory.

mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

async fn backup(server: &TestServer) -> (std::path::PathBuf, Value) {
    let (code, body) = server.send(Method::POST, "/api/admin/backups", None).await;
    assert_eq!(code, 200, "{body}");
    (std::path::PathBuf::from(body["path"].as_str().unwrap()), body["manifest"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_taken_during_edits_restores_exactly_one_revision() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("busy").await;
    let quiet = server.create_workbook("quiet").await;
    let mut q = server.ws(&quiet).await;
    q.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 'unchanged' AS s" })).await;
    q.ok("sheet_create", json!({ "name": "S" })).await;
    // The table's own sheet is the first.
    q.ok("sheet_set", json!({ "sheet": 1, "inputs": [{ "row": 0, "column": 0, "value": "6" }, { "row": 0, "column": 1, "value": "=A1*7" }] })).await;
    q.close().await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "log", "sql": "SELECT 0 AS k WHERE false" })).await;
    let view = ws.ok("open_view", json!({ "spec": { "table": "log" } })).await["view_id"].as_u64().unwrap();
    // Edits keep coming while backups are taken; each acknowledged edit's revision is logged.
    let writer = tokio::spawn(async move {
        let mut acked: Vec<(u64, u64)> = Vec::new(); // (revision, k)
        for k in 0..300u64 {
            let id = ws.send("edit", json!({ "view_id": view, "edits": [{ "row": k, "column": "k", "value": k.to_string() }] })).await;
            let r = ws.reply(id).await.unwrap();
            assert_eq!(r["ok"], true, "{r}");
            acked.push((r["revision"].as_u64().unwrap(), k));
        }
        ws.close().await;
        acked
    });
    let mut backups = Vec::new();
    for _ in 0..3 {
        backups.push(backup(&server).await);
    }
    let acked = writer.await.unwrap();
    let revs: Vec<u64> = backups
        .iter()
        .map(|(_, m)| m["workbooks"].as_array().unwrap().iter().find(|w| w["id"] == wb).unwrap()["revision"].as_u64().unwrap())
        .collect();
    let (first, last) = (acked.first().unwrap().0, acked.last().unwrap().0);
    eprintln!("backup revisions {revs:?}, edits at {first}..={last}");
    assert!(revs.iter().any(|&r| r > first && r < last), "at least one backup must land mid-stream: {revs:?} vs {first}..{last}");
    for (path, manifest) in backups {
        let entry = manifest["workbooks"].as_array().unwrap().iter().find(|w| w["id"] == wb).unwrap().clone();
        let revision = entry["revision"].as_u64().unwrap();
        let target = tempfile::tempdir().unwrap();
        let data = target.path().join("data");
        alephgrid_server::backup::restore(&path, &data).unwrap();
        let restored = TestServer::start(&data).await;
        let mut r = restored.ws(&wb).await;
        assert_eq!(r.hello["revision"], revision, "the restored workbook is at the backed-up revision");
        // Oracle: exactly the edits acknowledged at or before that revision, in order.
        let expected: Vec<Value> = acked.iter().filter(|(rev, _)| *rev <= revision).map(|(_, k)| json!([k])).collect();
        let v = r.ok("open_view", json!({ "spec": { "table": "log" } })).await["view_id"].as_u64().unwrap();
        assert_eq!(r.all_rows(v).await, expected, "backup at revision {revision}");
        let history = r.ok("history", json!({ "after": 0, "limit": 1000 })).await;
        assert_eq!(history.as_array().unwrap().last().unwrap()["revision"], revision);
        r.close().await;
        // The quiet workbook, sheets included.
        let mut r = restored.ws(&quiet).await;
        assert_eq!(r.ok("query", json!({ "sql": "SELECT s FROM t" })).await["rows"], json!([["unchanged"]]));
        let cells = r.ok("sheet_fetch", json!({ "sheet": 1, "row_start": 0, "row_count": 1, "column_count": 2 })).await;
        assert_eq!(cells["rows"][0][1][0], "42");
        r.close().await;
        restored.stop().await;
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_refuses_damaged_backups_and_non_empty_targets_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("w").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i FROM range(1000) r(i)" })).await;
    ws.close().await;
    let (path, _) = backup(&server).await;
    server.stop().await;

    // Non-empty target.
    let busy = tempfile::tempdir().unwrap();
    std::fs::write(busy.path().join("keep.txt"), b"mine").unwrap();
    let err = alephgrid_server::backup::restore(&path, busy.path()).unwrap_err().to_string();
    assert!(err.contains("not empty"), "{err}");
    assert_eq!(files_under(busy.path()).len(), 1);
    // A damaged file: refused before anything is written.
    let db = path.join(&wb).join("data.duckdb");
    let mut bytes = std::fs::read(&db).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&db, &bytes).unwrap();
    let target = tempfile::tempdir().unwrap();
    let data = target.path().join("data");
    let err = alephgrid_server::backup::restore(&path, &data).unwrap_err().to_string();
    assert!(err.contains("damaged"), "{err}");
    assert!(!data.exists());
    assert!(std::fs::read_dir(target.path()).unwrap().next().is_none(), "no staging left behind");
    // Without a manifest it is not a backup.
    std::fs::remove_file(path.join("manifest.json")).unwrap();
    assert!(alephgrid_server::backup::restore(&path, &data).unwrap_err().to_string().contains("not a complete backup"));
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_backup_fails_closed_while_a_server_runs_and_round_trips_when_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("off").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT i, 'v' || i AS s FROM range(500) r(i)" })).await;
    ws.close().await;
    let out = tempfile::tempdir().unwrap();
    let err = alephgrid_server::backup::backup_offline(dir.path(), &out.path().join("b")).unwrap_err().to_string();
    assert!(err.contains("is using"), "{err}");
    assert!(!out.path().join("b").exists());
    let before = server.download(&format!("/api/workbooks/{wb}/export?spec={}&format=csv", urlencode(r#"{"table":"t"}"#))).await.2;
    server.stop().await;
    let m = alephgrid_server::backup::backup_offline(dir.path(), &out.path().join("b")).unwrap();
    assert_eq!(m.workbooks.len(), 1);
    let data = out.path().join("restored");
    alephgrid_server::backup::restore(&out.path().join("b"), &data).unwrap();
    let restored = TestServer::start(&data).await;
    let after = restored.download(&format!("/api/workbooks/{wb}/export?spec={}&format=csv", urlencode(r#"{"table":"t"}"#))).await.2;
    assert_eq!(after, before, "byte-identical export after backup and restore");
    restored.stop().await;
}

/// 9.04: the documented procedure, with the binary's own `--backup-to` and `--restore-from`:
/// a data directory with accounts, a space, a workbook (table and sheet), a member and a
/// service token is backed up to another location, the original is lost, the backup is
/// restored into an empty directory and a server started on it serves the same data to the
/// same people.
#[tokio::test(flavor = "multi_thread")]
async fn the_cli_backs_up_accounts_and_workbooks_and_restores_them_on_a_clean_data_directory() {
    const PASSWORD: &str = "a long enough password";
    let original = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(original.path(), |_| {}).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let space = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Ops" }))).await["id"].as_str().unwrap().to_string();
    let wb = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "cities", "space": space }))).await["id"].as_str().unwrap().to_string();
    let (s, v) = admin.send_bytes(Method::POST, &format!("/api/workbooks/{wb}/import?filename=cities.csv"), b"city,people\nPune,7\nOslo,3\n".to_vec()).await;
    assert_eq!(s, 200, "{v}");
    let mut ws = admin.ws(&wb).await.unwrap();
    let sheet = ws.ok("sheet_create", json!({ "name": "S" })).await["index"].clone();
    ws.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 0, "value": "6" }, { "row": 0, "column": 1, "value": "=A1*7" }] })).await;
    ws.close().await;
    let code = admin.invite(&org, "editor@example.com", Some(&space), Some("editor")).await;
    let editor = server.accept(&code, "editor", PASSWORD).await;
    let token = admin.ok(Method::POST, &format!("/api/spaces/{space}/tokens"), Some(json!({ "name": "reports", "role": "viewer", "days": 30 }))).await["secret"]
        .as_str()
        .unwrap()
        .to_string();
    let export = format!("/api/workbooks/{wb}/export?spec={}&format=csv", urlencode(r#"{"table":"cities"}"#));
    let (s, before) = editor.get(&export).await;
    assert_eq!(s, 200, "{before}");
    server.stop().await;

    // Offline backup to another location, with the CLI.
    let elsewhere = tempfile::tempdir().unwrap();
    let backup = elsewhere.path().join("backup-1");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
        .args(["--data-dir", original.path().to_str().unwrap(), "--backup-to", backup.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "--backup-to: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("backed up 1 workbook to"));
    // The operator keeps the master key apart from the backups.
    let key = std::fs::read(original.path().join(".control").join("keys").join("master.key")).unwrap();
    // The original host is gone.
    drop(original);

    // Restore into an empty directory on a "clean host", with the CLI.
    let clean = tempfile::tempdir().unwrap();
    let data = clean.path().join("data");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
        .args(["--data-dir", data.to_str().unwrap(), "--restore-from", backup.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "--restore-from: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    // Restoring again over it is refused: restore never writes into a used directory.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
        .args(["--data-dir", data.to_str().unwrap(), "--restore-from", backup.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "a second restore into the same directory must fail");
    assert!(!std::fs::read_dir(&backup).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("key")), "a backup holds no master key");
    // ... and puts it back before the first start.
    std::fs::write(data.join(".control").join("keys").join("master.key"), &key).unwrap();

    let restored = TestServer::start_accounts(&data, |_| {}).await;
    assert_eq!(restored.get("/readyz").await.0, 200);
    // The member signs in with the same password and keeps the role; the data is the same.
    let editor_again = restored.login("editor@example.com", PASSWORD).await.expect("the restored user signs in");
    let (s, v) = editor_again.get(&format!("/api/workbooks/{wb}")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["role"], "editor");
    assert_eq!(v["workbook"]["space"], space.as_str());
    assert_eq!(editor_again.get(&export).await, (200, before));
    let mut ws = editor_again.ws(&wb).await.unwrap();
    let cells = ws.ok("sheet_fetch", json!({ "sheet": sheet, "row_start": 0, "row_count": 1, "column_count": 2 })).await;
    assert_eq!(cells["rows"][0][1][0], "42");
    ws.close().await;
    // The service token carries over, still read-only.
    let reports = restored.bearer(&token);
    assert_eq!(reports.get(&format!("/api/workbooks/{wb}")).await.0, 200);
    assert_eq!(reports.send(Method::PATCH, &format!("/api/workbooks/{wb}"), Some(json!({ "name": "renamed" }))).await.0, 403);
    // Sign-in sessions are in the control database too: one made before the backup still
    // works until it expires (or the user is disabled, or signs out).
    let old = Session { addr: restored.addr, ..editor.clone() };
    assert_eq!(old.get("/api/me").await.0, 200);
    restored.stop().await;
}

/// Track D1: scheduled backups go to --backup-dir, keep the newest --backup-keep, are recorded
/// (status, readiness, metrics, audit), and `backup verify` finds a damaged one.
#[tokio::test(flavor = "multi_thread")]
async fn scheduled_backups_rotate_are_recorded_and_verify() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let backups = elsewhere.path().join("backups");
    let b2 = backups.clone();
    let server = TestServer::start_with(dir.path(), move |c| {
        c.backup_dir = Some(b2);
        c.backup_every = Some(std::time::Duration::from_secs(1));
        c.backups_kept = 2;
    })
    .await;
    let wb = server.create_workbook("ledger").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 42 AS n" })).await;
    ws.close().await;
    let schedule = alephgrid_server::backup::start_schedule(&server.state).expect("a schedule");
    let listed = || alephgrid_server::backup::list(&backups).unwrap_or_default();
    eventually("three scheduled backups", || server.state.metrics.counter("alephgrid_backups_total", &[("trigger", "schedule"), ("result", "ok")]) >= 3).await;
    schedule.abort();
    assert_eq!(listed().len(), 2, "only the newest two are kept");
    assert!(!dir.path().join(".backups").exists(), "nothing went to the data directory");
    let (s, status) = server.get("/api/admin/backups/status").await;
    assert_eq!(s, 200, "{status}");
    assert_eq!(status["last_trigger"], "schedule");
    assert_eq!(status["consecutive_failures"], 0);
    assert_eq!(status["every_seconds"], 1);
    let (_, ready) = server.get("/readyz").await;
    assert_eq!(ready["checks"]["backups"], "ok", "{ready}");
    let (_, list) = server.get("/api/admin/backups").await;
    let name = list[0]["name"].as_str().unwrap().to_string();
    let (s, v) = server.get(&format!("/api/admin/backups/{name}/verify")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["problems"], json!([]), "{v}");
    let (_, audit) = server.get("/api/admin/audit?limit=50").await;
    assert!(audit.as_array().unwrap().iter().any(|e| e["action"] == "backup_created" && e["actor"] == "system" && e["detail"]["trigger"] == "schedule"), "{audit}");
    let metrics = server.request(Method::GET, "/metrics").send().await.unwrap().text().await.unwrap();
    assert!(metrics.contains("alephgrid_backup_state{state=\"ok\"} 1"), "{metrics}");

    // Every backup in the folder checks out, deep too; a changed file is found.
    let verified = alephgrid_server::backup::verify(&backups.join(&name), true).unwrap();
    assert!(verified.ok(), "{:?}", verified.problems);
    assert_eq!(verified.workbooks, 1);
    let db = backups.join(&name).join(&wb).join("data.duckdb");
    let mut bytes = std::fs::read(&db).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&db, bytes).unwrap();
    let damaged = alephgrid_server::backup::verify(&backups.join(&name), false).unwrap();
    assert!(damaged.problems.iter().any(|p| p.contains("damaged")), "{:?}", damaged.problems);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid")).args(["backup", "verify", backups.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success(), "backup verify must fail on a damaged backup: {}", String::from_utf8_lossy(&out.stdout));
    assert!(String::from_utf8_lossy(&out.stdout).contains("DAMAGED"));
    server.stop().await;
}

// ------------------------------------------------------------------ issue 336

/// A backup of a data folder that the server made itself at `made`, with a workbook in it.
async fn made_and_backed_up(made: &std::path::Path) -> (String, std::path::PathBuf) {
    let server = TestServer::start(made).await;
    let wb = server.create_workbook("kept").await;
    let mut ws = server.ws(&wb).await;
    ws.ok("create_table_from_query", json!({ "name": "t", "sql": "SELECT 7 AS n" })).await;
    ws.close().await;
    let (path, _) = backup(&server).await;
    server.stop().await;
    (wb, path)
}

/// On Unix a restored data folder has the mode of one that the server makes, and so has all
/// that is in it: these stay as they are when Windows gets its own way of making the folder.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_restored_data_folder_has_the_modes_of_one_the_server_makes() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).permissions().mode() & 0o7777;
    let parent = tempfile::tempdir().unwrap();
    std::fs::set_permissions(parent.path(), PermissionsExt::from_mode(0o777)).unwrap();
    let made = parent.path().join("made");
    let (wb, path) = made_and_backed_up(&made).await;
    // What this process gives a new folder (0777 without its umask).
    let plain = parent.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    // The files take the modes they have in the backup.
    std::fs::set_permissions(path.join(&wb).join("workbook.json"), PermissionsExt::from_mode(0o640)).unwrap();

    let restored = parent.path().join("restored");
    alephgrid_server::backup::restore(&path, &restored).unwrap();
    assert_eq!(mode(&restored), mode(&made), "restored, and made by the server");
    assert_eq!(mode(&restored), mode(&plain));
    for inside in [wb.as_str(), ".control"] {
        assert_eq!(mode(&restored.join(inside)), mode(&made.join(inside)), "{inside}");
        assert_eq!(mode(&restored.join(inside)), mode(&plain), "{inside}");
    }
    assert_eq!(mode(&restored.join(&wb).join("workbook.json")), 0o640);
    assert_eq!(mode(&restored.join(&wb).join("data.duckdb")), mode(&path.join(&wb).join("data.duckdb")));
    assert_eq!(mode(&restored.join(".control").join("control.duckdb")), mode(&path.join("control.duckdb")));
    let keys = restored.join(".control").join("keys");
    assert_eq!(mode(&keys), 0o700);
    let files = files_under(&keys);
    assert!(files.iter().any(|f| f.ends_with("master.key")), "{files:?}");
    assert!(files.iter().all(|f| mode(f) == 0o600), "{files:?}");
    assert!(!std::fs::read_dir(parent.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".alephgrid-restore-")), "no staging left behind");

    // And the server starts on it.
    let server = TestServer::start(&restored).await;
    let mut ws = server.ws(&wb).await;
    assert_eq!(ws.ok("query", json!({ "sql": "SELECT n FROM t" })).await["rows"], json!([[7]]));
    ws.close().await;
    server.stop().await;
}

/// Restore `backup` where every folder that the restore could work in is there already, made by
/// `make`. The folder's name holds the time, so the names of a stretch of time to come are taken
/// first, and the restore starts when it begins. A machine that is too slow for one stretch gets
/// a longer one that is further off. Returns the folder it all is in, the names taken, and what
/// the restore said.
async fn restore_with_every_name_taken(backup: &std::path::Path, make: impl Fn(&std::path::Path)) -> (tempfile::TempDir, Vec<std::path::PathBuf>, anyhow::Error) {
    use alephgrid_core::storage::now_ms;
    for (ahead, names) in [(5_000, 2_000), (30_000, 10_000), (120_000, 30_000)] {
        let target = tempfile::tempdir().unwrap();
        let start = now_ms() + ahead;
        let taken: Vec<_> = (start..start + names).map(|ms| target.path().join(format!(".alephgrid-restore-{ms}"))).collect();
        taken.iter().for_each(|dir| make(dir));
        if now_ms() > start {
            continue;
        }
        while now_ms() < start {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        match alephgrid_server::backup::restore(backup, &target.path().join("data")) {
            Err(e) => return (target, taken, e),
            // It chose its name after the last one that was taken.
            Ok(_) if now_ms() >= start + names => continue,
            Ok(_) => panic!("the restore worked in a folder that was there already"),
        }
    }
    panic!("this machine is too slow for the test");
}

/// SEC.14: the folder that a restore works in is always a new one. The function that makes a
/// private folder leaves one that exists as it is, so this has to be kept on purpose.
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_restore_does_not_work_in_a_folder_that_was_there() {
    let parent = tempfile::tempdir().unwrap();
    let (_, path) = made_and_backed_up(&parent.path().join("made")).await;
    let (target, _, err) = restore_with_every_name_taken(&path, |dir| std::fs::create_dir(dir).unwrap()).await;
    assert!(format!("{err:#}").contains("staging directory"), "{err:#}");
    assert!(!target.path().join("data").exists());
}

/// The same with folders whose access list names the current user alone, as the restore's own
/// would: the list does not say who made a folder, and its owner can change the list again.
/// (A folder made between a check and the making is out of reach here; for that see
/// `issue_336_a_new_private_directory_is_never_one_that_was_there` in alephgrid-auth.)
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_private_folder_that_was_there_is_not_used_on_windows() {
    let parent = tempfile::tempdir().unwrap();
    let (_, path) = made_and_backed_up(&parent.path().join("made")).await;
    let (target, taken, err) = restore_with_every_name_taken(&path, |dir| alephgrid_auth::private::create_dir(&std::fs::DirBuilder::new(), dir).unwrap()).await;
    let list = access_list(&taken[0]);
    assert!(list.len() == 1 && alephgrid_auth::private::is_private(&taken[0]).unwrap(), "the test's folders are the current user's alone: {list:?}");
    assert!(format!("{err:#}").contains("staging directory"), "{err:#}");
    assert!(!target.path().join("data").exists());
    let used: Vec<_> = taken.iter().filter(|dir| std::fs::read_dir(dir).map_or(true, |mut inside| inside.next().is_some())).collect();
    assert!(used.is_empty(), "removed or written into: {used:?}");
}

/// The entries of `path`'s access list, as `icacls` prints them: a user and what they may do.
#[cfg(windows)]
fn access_list(path: &std::path::Path) -> std::collections::BTreeSet<String> {
    let out = std::process::Command::new("icacls").arg(path).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).replace(&*path.to_string_lossy(), "");
    // One entry a line, `USER:(OI)(CI)(F)`; the last line counts the files.
    text.lines().map(str::trim).filter(|l| l.contains(":(")).map(str::to_string).collect()
}

/// Windows has no modes: the restored folder takes nothing from the folder above it, and names
/// the current user alone, as one that the server makes.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_restored_data_folder_is_private_on_windows() {
    let parent = tempfile::tempdir().unwrap();
    // Everyone (S-1-1-0) may change what is made in the folder, as on a drive's root.
    let granted = std::process::Command::new("icacls").arg(parent.path()).args(["/grant", "*S-1-1-0:(OI)(CI)(M)"]).output().unwrap();
    assert!(granted.status.success(), "{}", String::from_utf8_lossy(&granted.stderr));
    let made = parent.path().join("made");
    let (wb, path) = made_and_backed_up(&made).await;
    let own = access_list(&made);
    assert_eq!(own.len(), 1, "one the server makes is the current user's alone: {own:?}");
    let plain = parent.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let open = access_list(&plain);
    assert!(open.len() > 1 && open.iter().any(|e| e.contains("(I)")), "an ordinary folder here is open to others: {open:?}");

    // Into a folder that is not there, and into an empty one that is.
    let there = parent.path().join("there");
    std::fs::create_dir(&there).unwrap();
    for restored in [parent.path().join("restored"), there] {
        alephgrid_server::backup::restore(&path, &restored).unwrap();
        assert_eq!(access_list(&restored), own, "{}", restored.display());
        for inside in [restored.clone(), restored.join(&wb), restored.join(&wb).join("data.duckdb"), restored.join(&wb).join("workbook.json"), restored.join(".control"), restored.join(".control").join("control.duckdb"), restored.join(".control").join("keys")] {
            assert!(alephgrid_auth::private::is_private(&inside).unwrap(), "{} is open to others: {:?}", inside.display(), access_list(&inside));
        }
    }
}

/// A restore removes only what it made itself: a folder that was there under the name it wanted
/// to work in stays, with what is in it.
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_refused_restore_removes_no_folder_that_was_there() {
    let parent = tempfile::tempdir().unwrap();
    let (_, path) = made_and_backed_up(&parent.path().join("made")).await;
    let target = tempfile::tempdir().unwrap();
    let now = alephgrid_core::storage::now_ms();
    let taken: Vec<_> = (now..now + 20_000).map(|ms| target.path().join(format!(".alephgrid-restore-{ms}"))).collect();
    for dir in &taken {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(dir.join("mine"), b"x").unwrap();
    }
    let done = alephgrid_server::backup::restore(&path, &target.path().join("data"));
    let after = alephgrid_core::storage::now_ms();
    assert!(after < now + 20_000, "this machine was too slow for the test: {} ms", after - now);
    assert!(format!("{:#}", done.unwrap_err()).contains("staging directory"));
    let gone: Vec<_> = taken.iter().filter(|dir| !dir.join("mine").is_file()).collect();
    assert!(gone.is_empty(), "removed: {gone:?}");
}

/// A restore that fails half-way still removes its own folder.
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_failed_restore_leaves_nothing_of_its_own() {
    let parent = tempfile::tempdir().unwrap();
    let (wb, path) = made_and_backed_up(&parent.path().join("made")).await;
    std::fs::write(path.join(&wb).join("workbook.json"), b"{").unwrap();
    let target = tempfile::tempdir().unwrap();
    let err = alephgrid_server::backup::restore(&path, &target.path().join("data")).unwrap_err();
    assert!(format!("{err:#}").contains("unreadable workbook.json"), "{err:#}");
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
}

/// An empty folder that is there can be closed to others already: the restored one is as closed.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_a_stricter_mode_of_the_empty_folder_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    let parent = tempfile::tempdir().unwrap();
    let (_, path) = made_and_backed_up(&parent.path().join("made")).await;
    let plain = parent.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    for (there, restored) in [(0o700, 0o700), (0o750, 0o750 & mode(&plain)), (0o777, mode(&plain))] {
        let data = parent.path().join(format!("data-{there:o}"));
        std::fs::create_dir(&data).unwrap();
        std::fs::set_permissions(&data, PermissionsExt::from_mode(there)).unwrap();
        alephgrid_server::backup::restore(&path, &data).unwrap();
        assert_eq!(mode(&data), restored, "{there:o}: {:o}", mode(&data));
    }
}

/// Folders that are missing above the data folder are made, on every system.
#[tokio::test(flavor = "multi_thread")]
async fn issue_336_missing_folders_above_are_made() {
    let parent = tempfile::tempdir().unwrap();
    let (wb, path) = made_and_backed_up(&parent.path().join("made")).await;
    let above = parent.path().join("a").join("b");
    alephgrid_server::backup::restore(&path, &above.join("data")).unwrap();
    assert!(above.join("data").join(&wb).join("workbook.json").is_file());
    #[cfg(windows)]
    for dir in [above.clone(), parent.path().join("a")] {
        assert!(alephgrid_auth::private::is_private(&dir).unwrap(), "{}", dir.display());
    }
}

/// A workbook's id names a folder, and a backup can be a stranger's.
#[tokio::test(flavor = "multi_thread")]
async fn issue_335_a_backup_cannot_make_a_folder_named_like_a_device() {
    let parent = tempfile::tempdir().unwrap();
    let (wb, path) = made_and_backed_up(&parent.path().join("made")).await;
    let manifest = std::fs::read_to_string(path.join("manifest.json")).unwrap();
    for id in ["con", "NUL", "com1"] {
        std::fs::write(path.join("manifest.json"), manifest.replace(&wb, id)).unwrap();
        let target = tempfile::tempdir().unwrap();
        let err = alephgrid_server::backup::restore(&path, &target.path().join("data")).unwrap_err();
        assert!(format!("{err:#}").contains("invalid workbook id"), "{err:#}");
        assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
        let problems = alephgrid_server::backup::verify(&path, false).unwrap().problems;
        assert!(problems.iter().any(|p| p.contains("invalid workbook id")), "{problems:?}");
    }
}
