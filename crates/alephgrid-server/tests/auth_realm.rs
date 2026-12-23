//! EA.1.9, gate G-F0 (docs/AUTH_ARCHITECTURE.md §6, §16): rows of another realm are
//! invisible to every lookup, listing, credential check and invitation, and never
//! authenticate.

mod common;

use common::*;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn rows_of_another_realm_are_invisible_and_never_authenticate() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let store = server.state.auth.store.clone();
    let password = alephgrid_server::auth::hash_password("ghost password 123").unwrap();
    let now = alephgrid_server::auth::now_ms() as i64;
    let day = 86_400_000i64;
    let (cookie, agent, invite) = ("ghost-cookie", "ghost-agent-secret", "ghost-invite-secret");
    let (cookie_h, agent_h, invite_h) = (store.hash(cookie), store.hash(agent), store.hash(invite));
    store
        .txn(|c| {
            c.execute("INSERT INTO orgs (id, name, created_at, realm_id) VALUES ('ghostorg', 'Ghost org', ?, 'other')", duckdb::params![now])?;
            c.execute("INSERT INTO spaces (id, org_id, name, created_at) VALUES ('ghostspace', 'ghostorg', 'Ghost space', ?)", duckdb::params![now])?;
            c.execute(
                "INSERT INTO users (id, email, name, password_hash, groups, instance_admin, disabled, created_at, realm_id) VALUES ('ghostuser', 'ghost@example.com', 'Ghost', ?, '[]', true, false, ?, 'other')",
                duckdb::params![password, now],
            )?;
            c.execute("INSERT INTO org_members VALUES ('ghostorg', 'ghostuser', 'admin')", [])?;
            c.execute("INSERT INTO sessions (hash, user_id, created_at, expires_at, via, realm_id) VALUES (?, 'ghostuser', ?, ?, 'password', 'other')", duckdb::params![cookie_h, now, now + day])?;
            c.execute(
                "INSERT INTO agent_connections (id, hash, name, space_id, created_by, created_at, expires_at, realm_id) VALUES ('ghostagent000000', ?, 'ghost', 'ghostspace', 'user:ghostuser', ?, ?, 'other')",
                duckdb::params![agent_h, now, now + day],
            )?;
            c.execute(
                "INSERT INTO invites (id, hash, org_id, email, org_role, created_by, created_at, expires_at, realm_id) VALUES ('ghostinvite', ?, 'ghostorg', 'new@example.com', 'admin', 'user:ghostuser', ?, ?, 'other')",
                duckdb::params![invite_h, now, now + day],
            )?;
            Ok(())
        })
        .unwrap();

    // The password of a user of another realm never signs in.
    assert!(server.login("ghost@example.com", "ghost password 123").await.is_err());
    // Its session cookie is unknown.
    let mut ghost = server.anonymous();
    ghost.cookie = Some(cookie.into());
    assert_eq!(ghost.get("/api/me").await.0, 401);
    // Its agent connection is refused at /mcp.
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } });
    let (s, _) = server.bearer(&format!("agc_ghostagent000000_{agent}")).post("/mcp", init).await;
    assert_eq!(s, 401);
    // Its invitation does not exist.
    let (s, _) = server.anonymous().post("/api/invites/lookup", json!({ "code": format!("ghostinvite.{invite}") })).await;
    assert!(s == 404 || s == 400, "{s}");
    let (s, _) = server.anonymous().get(&format!("/api/invites/ghostinvite.{invite}")).await;
    assert_eq!(s, 404, "an unknown API address is not found, not the web page");
    // Listings never show its organization, space, user or connection, even to the instance admin.
    let (_, orgs) = admin.get("/api/orgs").await;
    assert!(!orgs.to_string().contains("ghostorg"), "{orgs}");
    let (_, spaces) = admin.get("/api/spaces").await;
    assert!(!spaces.to_string().contains("ghostspace"), "{spaces}");
    let (_, agents) = admin.get("/api/agents").await;
    assert!(!agents.to_string().contains("ghostagent"), "{agents}");
    let (_, users): (u16, Value) = admin.get("/api/admin/users").await;
    assert!(!users.to_string().contains("ghost@example.com"), "{users}");
    assert_eq!(store.user_count().unwrap(), 1, "only the admin of this realm counts");
    server.stop().await;
}
