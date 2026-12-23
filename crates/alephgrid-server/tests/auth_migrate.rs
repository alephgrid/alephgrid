//! EA.1 (docs/AUTH_ARCHITECTURE.md §9, §10.3, §11): stored secrets are keyed hashes under the
//! master key. A schema-1 control database, whose secrets are plain SHA-256 hashes, migrates
//! in place with nobody signed out; afterwards a plain SHA-256 never verifies; and a data
//! directory without its master key only forces people to sign in again.

mod common;

use common::*;
use reqwest::Method;
use serde_json::json;
use sha2::{Digest, Sha256};

fn sha256_hex(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn control(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(".control").join("control.duckdb")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_1_control_database_migrates_without_signing_anyone_out() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let key_file = dir.path().join(".control").join("keys").join("master.key");
    assert_eq!(std::fs::metadata(&key_file).unwrap().len(), 32, "the master key is made at first start");
    let admin = server.admin().await;
    let cookie = admin.cookie.clone().unwrap();
    let space = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Ops" }))).await["id"].as_str().unwrap().to_string();
    let made = admin.ok(Method::POST, &format!("/api/spaces/{space}/tokens"), Some(json!({ "name": "nightly", "role": "viewer", "days": 30 }))).await;
    let token = made["secret"].as_str().unwrap().to_string();
    let (tid, token_secret) = token.strip_prefix("agt_").unwrap().split_once('_').unwrap();
    let (tid, token_secret) = (tid.to_string(), token_secret.to_string());
    let stored = server.state.auth.store.hash(&cookie);
    assert_ne!(stored, sha256_hex(&cookie), "stored keyed, not as a plain SHA-256");
    server.stop().await;

    // Turn the file back into what 0.1.0 wrote: plain SHA-256 hashes and schema 1.
    {
        let c = duckdb::Connection::open(control(dir.path())).unwrap();
        c.execute_batch("CREATE TEMP TABLE s AS SELECT * FROM sessions; DELETE FROM sessions;").unwrap();
        c.execute("INSERT INTO sessions (hash, user_id, created_at, expires_at, via) SELECT ?, user_id, created_at, expires_at, via FROM s WHERE hash = ?", duckdb::params![sha256_hex(&cookie), stored]).unwrap();
        c.execute("UPDATE tokens SET hash = ? WHERE id = ?", duckdb::params![sha256_hex(&token_secret), tid]).unwrap();
        c.execute_batch("UPDATE settings SET value = '1' WHERE key = 'schema'; DELETE FROM settings WHERE key LIKE 'auth.%';").unwrap();
    }

    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    assert!(dir.path().join(".control").join("control.duckdb.schema1.bak").exists(), "a copy is kept before migrating");
    assert_eq!(server.state.auth.store.setting("schema").unwrap().as_deref(), Some("2"));
    let mut session = server.anonymous();
    session.cookie = Some(cookie.clone());
    let (s, me) = session.get("/api/me").await;
    assert_eq!((s, me["kind"].as_str()), (200, Some("user")), "the session survives the migration: {me}");
    assert_eq!(server.bearer(&token).get("/api/spaces").await.0, 200, "the token survives the migration");

    // A row planted with a plain SHA-256 hash never verifies.
    let planted = "planted-secret";
    server.state.auth.store.create_token("0123456789abcdef", &sha256_hex(planted), "planted", &space, alephgrid_server::auth::SpaceRole::Viewer, "test", alephgrid_server::auth::now_ms() + 86_400_000).unwrap();
    assert_eq!(server.bearer(&format!("agt_0123456789abcdef_{planted}")).get("/api/spaces").await.0, 401);
    // Opening again does not migrate again.
    server.stop().await;
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    assert!(!std::fs::read_dir(dir.path().join(".control")).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("schema2")));
    assert_eq!(server.bearer(&token).get("/api/spaces").await.0, 200);
    server.stop().await;

    // Without its master key the directory still opens: secrets made before stop working and
    // people sign in again with their passwords.
    std::fs::remove_file(&key_file).unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let mut session = server.anonymous();
    session.cookie = Some(cookie);
    assert_eq!(session.get("/api/me").await.0, 401);
    assert_eq!(server.bearer(&token).get("/api/spaces").await.0, 401);
    server.admin().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_master_key_can_come_from_a_file_or_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let file = keys.path().join("k");
    std::fs::write(&file, [9u8; 32]).unwrap();
    let server = TestServer::start_accounts(dir.path(), |c| c.auth.master_key = alephgrid_auth::KeySource::File(file.clone())).await;
    assert!(!dir.path().join(".control").join("keys").join("master.key").exists(), "no default master key file when one is given");
    let admin = server.admin().await;
    let cookie = admin.cookie.clone().unwrap();
    server.stop().await;
    // The same key given as hex keeps the session.
    let hex = "09".repeat(32);
    let server = TestServer::start_accounts(dir.path(), |c| c.auth.master_key = alephgrid_auth::KeySource::Value(zeroize::Zeroizing::new(hex))).await;
    let mut session = server.anonymous();
    session.cookie = Some(cookie);
    assert_eq!(session.get("/api/me").await.0, 200);
    server.stop().await;
}
