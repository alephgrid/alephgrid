//! Phase 7 (7.01–7.06, 7.17; 7.T01): organizations and spaces, sign-in, roles enforced on
//! every HTTP route and WebSocket operation, cross-space ids, revocation, service tokens,
//! browser protections, single sign-on and the migration from workspaces.
//!
//! Expected permissions are written out here by hand from docs/TEAMS.md; they are not read
//! from the server's own tables.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use common::*;
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PASSWORD: &str = "a long enough password";

fn csv() -> Vec<u8> {
    b"n,s\n1,a\n2,b\n3,c\n".to_vec()
}

/// An organization with spaces Alpha and Beta, a workbook with table `t` in each, and users
/// with each role in Alpha plus an organization member with no space role.
struct Team {
    server: TestServer,
    admin: Session,
    org: String,
    alpha: String,
    beta: String,
    wa: String,
    wb: String,
    viewer: Session,
    editor: Session,
    owner: Session,
    outsider: Session,
}

async fn team(dir: &std::path::Path) -> Team {
    team_with(dir, |_| {}).await
}

async fn team_with(dir: &std::path::Path, configure: impl FnOnce(&mut alephgrid_server::state::Config)) -> Team {
    let server = TestServer::start_accounts(dir, configure).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let alpha = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Alpha" }))).await["id"].as_str().unwrap().to_string();
    let beta = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Beta" }))).await["id"].as_str().unwrap().to_string();
    let mut wbs = Vec::new();
    for (name, space) in [("wa", &alpha), ("wb", &beta)] {
        let id = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": name, "space": space }))).await["id"].as_str().unwrap().to_string();
        let (s, v) = admin.send_bytes(Method::POST, &format!("/api/workbooks/{id}/import?filename=t.csv"), csv()).await;
        assert_eq!(s, 200, "{v}");
        wbs.push(id);
    }
    let mut people = Vec::new();
    for (email, role) in [("viewer@example.com", Some("viewer")), ("editor@example.com", Some("editor")), ("owner@example.com", Some("owner")), ("outsider@example.com", None)] {
        let code = admin.invite(&org, email, role.map(|_| alpha.as_str()), role).await;
        people.push(server.accept(&code, email.split('@').next().unwrap(), PASSWORD).await);
    }
    let outsider = people.pop().unwrap();
    let owner = people.pop().unwrap();
    let editor = people.pop().unwrap();
    let viewer = people.pop().unwrap();
    Team { server, admin, org, alpha, beta, wa: wbs[0].clone(), wb: wbs[1].clone(), viewer, editor, owner, outsider }
}

/// A refusal of access: 401, 403, or the "not found" a principal gets for what it cannot see.
/// (A 404 for an object that is simply missing — an upload, a download, a member — is an
/// answer to an allowed request.)
fn refused(status: u16, v: &Value) -> bool {
    let msg = v["error"].as_str().unwrap_or("").to_lowercase();
    let hidden = (msg.starts_with("workbook ") && msg.ends_with(" not found")) || msg == "space not found" || msg == "organization not found";
    matches!(status, 401 | 403) || (status == 404 && hidden)
}

/// Every HTTP route answers each principal as docs/TEAMS.md says (7.T01).
#[tokio::test(flavor = "multi_thread")]
async fn every_http_route_follows_the_role_table() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (wa, alpha, org) = (t.wa.clone(), t.alpha.clone(), t.org.clone());
    let spec = common::urlencode(&json!({ "table": "t" }).to_string());
    // (method, path, body, who may: viewer < editor < owner, or org/instance admins only)
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Least {
        /// Any signed-in principal (what it sees is filtered).
        Anyone,
        Viewer,
        Editor,
        Owner,
        OrgAdmin,
        /// An admin of the space's organization; others in the space are refused, outsiders
        /// do not see it.
        SpaceOrgAdmin,
        InstanceAdmin,
    }
    use Least::*;
    /// Method, path, JSON body, raw body, who may.
    type Row = (Method, String, Option<Value>, Option<Vec<u8>>, Least);
    let admin_id = t.admin.user_id();
    let other = t.viewer.user_id();
    let rows: Vec<Row> = vec![
        (Method::GET, "/api/me".into(), None, None, Anyone),
        (Method::GET, "/api/workbooks".into(), None, None, Anyone),
        (Method::GET, "/api/spaces".into(), None, None, Anyone),
        (Method::GET, "/api/trash".into(), None, None, Anyone),
        (Method::DELETE, "/api/trash".into(), None, None, Anyone),
        (Method::GET, "/api/orgs".into(), None, None, Anyone),
        (Method::POST, "/api/spaces".into(), Some(json!({ "name": "" })), None, Anyone),
        (Method::GET, format!("/api/workbooks/{wa}/downloads/none"), None, None, Viewer),
        (Method::POST, format!("/api/workbooks/{wa}/uploads/none/preview"), Some(json!({})), None, Editor),
        (Method::POST, format!("/api/workbooks/{wa}/uploads/none/import"), Some(json!({})), None, Editor),
        (Method::DELETE, format!("/api/workbooks/{wa}/uploads/none"), None, None, Editor),
        (Method::POST, format!("/api/trash/{wa}/restore"), None, None, Editor),
        (Method::DELETE, format!("/api/trash/{wa}"), None, None, Owner),
        (Method::DELETE, format!("/api/spaces/{alpha}/members/group/nobody"), None, None, Owner),
        (Method::POST, format!("/api/spaces/{alpha}/tokens"), Some(json!({ "name": "t", "role": "viewer", "days": 0 })), None, Owner),
        (Method::DELETE, format!("/api/spaces/{alpha}/tokens/none"), None, None, Owner),
        (Method::DELETE, format!("/api/spaces/{alpha}"), None, None, Owner),
        (Method::PATCH, format!("/api/orgs/{org}/members/{admin_id}"), Some(json!({ "role": "member" })), None, OrgAdmin),
        (Method::DELETE, format!("/api/orgs/{org}/members/nobody"), None, None, OrgAdmin),
        (Method::POST, format!("/api/orgs/{org}/invites"), Some(json!({ "email": "not an email" })), None, OrgAdmin),
        (Method::DELETE, format!("/api/orgs/{org}/invites/none"), None, None, OrgAdmin),
        (Method::PATCH, format!("/api/users/{other}"), Some(json!({ "disabled": false })), None, InstanceAdmin),
        (Method::POST, "/api/admin/backups".into(), None, None, InstanceAdmin),
        (Method::GET, format!("/api/orgs/{org}/usage"), None, None, OrgAdmin),
        (Method::GET, "/api/admin/usage".into(), None, None, InstanceAdmin),
        (Method::PUT, format!("/api/spaces/{alpha}/quota"), Some(json!({})), None, SpaceOrgAdmin),
        (Method::GET, format!("/api/spaces/{alpha}/library"), None, None, Viewer),
        (Method::GET, format!("/api/spaces/{alpha}/library/none"), None, None, Viewer),
        (Method::PATCH, format!("/api/spaces/{alpha}/library/none"), Some(json!({})), None, Viewer),
        (Method::POST, format!("/api/spaces/{alpha}/library"), Some(json!({ "workbook": wa, "kind": "query", "object": "none" })), None, Editor),
        (Method::GET, "/api/templates".into(), None, None, Anyone),
        (Method::POST, "/api/templates/none".into(), Some(json!({})), None, Anyone),
        (Method::DELETE, "/api/templates/none".into(), None, None, Anyone),
        (Method::POST, format!("/api/workbooks/{wa}/template"), Some(json!({ "name": "" })), None, Editor),
        (Method::GET, format!("/api/workbooks/{wa}/versions"), None, None, Viewer),
        (Method::POST, format!("/api/workbooks/{wa}/versions"), Some(json!({ "name": "" })), None, Editor),
        (Method::DELETE, format!("/api/workbooks/{wa}/versions/none"), None, None, Editor),
        (Method::POST, format!("/api/workbooks/{wa}/versions/none/restore"), None, None, Editor),
        (Method::GET, format!("/api/workbooks/{wa}/links"), None, None, Owner),
        (Method::POST, format!("/api/workbooks/{wa}/links"), Some(json!({ "role": "viewer", "days": 0 })), None, Owner),
        (Method::DELETE, format!("/api/workbooks/{wa}/links/none"), None, None, Owner),
        (Method::GET, format!("/api/workbooks/{wa}/shareable"), None, None, Viewer),
        (Method::POST, format!("/api/workbooks/{wa}/library"), Some(json!({ "entry": "none" })), None, Editor),
        (Method::GET, format!("/api/workbooks/{wa}"), None, None, Viewer),
        (Method::GET, format!("/api/workbooks/{wa}/runtime"), None, None, Viewer),
        (Method::POST, format!("/api/workbooks/{wa}/runtime"), Some(json!({ "action": "start" })), None, Viewer),
        (Method::GET, format!("/api/workbooks/{wa}/profiles"), None, None, Viewer),
        (Method::PUT, format!("/api/spaces/{alpha}/profiles"), Some(json!({ "profiles": [] })), None, SpaceOrgAdmin),
        (Method::GET, format!("/api/workbooks/{wa}/export?spec={spec}&format=csv"), None, None, Viewer),
        (Method::GET, format!("/api/workbooks/{wa}/export.xlsx"), None, None, Viewer),
        (Method::GET, format!("/api/workbooks/{wa}/export.ods"), None, None, Viewer),
        (Method::GET, format!("/api/workbooks/{wa}/jobs/nothing"), None, None, Viewer),
        (Method::GET, format!("/api/spaces/{alpha}/members"), None, None, Viewer),
        (Method::PATCH, format!("/api/workbooks/{wa}"), Some(json!({ "starred": true })), None, Editor),
        (Method::POST, format!("/api/workbooks/{wa}/duplicate"), None, None, Editor),
        (Method::POST, format!("/api/workbooks/{wa}/uploads?filename=u.csv"), None, Some(csv()), Editor),
        (Method::POST, format!("/api/workbooks/{wa}/import?filename=i.csv"), None, Some(csv()), Editor),
        (Method::DELETE, format!("/api/workbooks/{wa}/jobs/nothing"), None, None, Editor),
        (Method::POST, format!("/api/workbooks/{wa}/runtime"), Some(json!({ "action": "cancel" })), None, Editor),
        (Method::POST, "/api/workbooks".into(), Some(json!({ "name": "new", "space": alpha })), None, Editor),
        (Method::PUT, format!("/api/spaces/{alpha}/members"), Some(json!({ "kind": "group", "principal": "analysts", "role": "viewer" })), None, Owner),
        (Method::GET, format!("/api/spaces/{alpha}/tokens"), None, None, Owner),
        (Method::PATCH, format!("/api/spaces/{alpha}"), Some(json!({ "name": "Alpha" })), None, Owner),
        (Method::GET, format!("/api/orgs/{org}/members"), None, None, OrgAdmin),
        (Method::GET, format!("/api/orgs/{org}/invites"), None, None, OrgAdmin),
        (Method::GET, format!("/api/orgs/{org}/audit"), None, None, OrgAdmin),
        (Method::PATCH, format!("/api/orgs/{org}"), Some(json!({ "name": "Default organization" })), None, OrgAdmin),
        (Method::GET, "/api/admin/resources".into(), None, None, InstanceAdmin),
        (Method::GET, "/api/admin/sessions".into(), None, None, InstanceAdmin),
        (Method::GET, "/api/admin/audit".into(), None, None, InstanceAdmin),
        (Method::POST, "/api/orgs".into(), Some(json!({ "name": "Second" })), None, InstanceAdmin),
    ];
    let principals: Vec<(&str, &Session, u8)> = vec![("viewer", &t.viewer, 1), ("editor", &t.editor, 2), ("owner", &t.owner, 3), ("outsider", &t.outsider, 0), ("admin", &t.admin, 9)];
    // Every route of the router is here, except opening a link (teams/sharing.rs), `/ws/{id}` and deleting a workbook (their own
    // tests below) and `/api/me/password` (only for oneself).
    let shape = |p: &str| {
        p.split('?').next().unwrap().split('/').map(|seg| if [&wa, &alpha, &org, &admin_id, &other].contains(&&seg.to_string()) || seg == "none" || seg == "nothing" || seg == "nobody" { "{}" } else { seg }).collect::<Vec<_>>().join("/")
    };
    let covered: BTreeSet<String> = rows.iter().map(|(m, p, ..)| format!("{m} {}", shape(p))).collect();
    let api_routes = [
        "GET /api/me", "GET /api/workbooks", "POST /api/workbooks", "GET /api/workbooks/{}", "PATCH /api/workbooks/{}", "POST /api/workbooks/{}/duplicate",
        "GET /api/workbooks/{}/export.xlsx", "GET /api/workbooks/{}/export.ods", "GET /api/trash", "DELETE /api/trash", "DELETE /api/trash/{}", "POST /api/trash/{}/restore", "GET /api/spaces",
        "POST /api/spaces", "PATCH /api/spaces/{}", "DELETE /api/spaces/{}", "GET /api/spaces/{}/members", "PUT /api/spaces/{}/members",
        "DELETE /api/spaces/{}/members/group/{}", "GET /api/spaces/{}/tokens", "POST /api/spaces/{}/tokens", "DELETE /api/spaces/{}/tokens/{}", "GET /api/orgs",
        "POST /api/orgs", "PATCH /api/orgs/{}", "GET /api/orgs/{}/members", "PATCH /api/orgs/{}/members/{}", "DELETE /api/orgs/{}/members/{}",
        "GET /api/orgs/{}/invites", "POST /api/orgs/{}/invites", "DELETE /api/orgs/{}/invites/{}", "GET /api/orgs/{}/audit", "PATCH /api/users/{}",
        "POST /api/workbooks/{}/import", "GET /api/workbooks/{}/export", "GET /api/workbooks/{}/downloads/{}", "POST /api/workbooks/{}/uploads",
        "DELETE /api/workbooks/{}/uploads/{}", "POST /api/workbooks/{}/uploads/{}/preview", "POST /api/workbooks/{}/uploads/{}/import",
        "GET /api/workbooks/{}/jobs/{}", "DELETE /api/workbooks/{}/jobs/{}", "GET /api/workbooks/{}/runtime", "POST /api/workbooks/{}/runtime",
        "GET /api/admin/resources", "GET /api/admin/sessions", "POST /api/admin/backups", "GET /api/admin/audit",
        "GET /api/orgs/{}/usage", "GET /api/admin/usage", "PUT /api/spaces/{}/quota", "GET /api/spaces/{}/library", "POST /api/spaces/{}/library",
        "GET /api/spaces/{}/library/{}", "PATCH /api/spaces/{}/library/{}", "GET /api/templates", "POST /api/templates/{}", "DELETE /api/templates/{}", "POST /api/workbooks/{}/template", "GET /api/workbooks/{}/versions",
        "POST /api/workbooks/{}/versions", "DELETE /api/workbooks/{}/versions/{}", "POST /api/workbooks/{}/versions/{}/restore",
        "GET /api/workbooks/{}/links", "POST /api/workbooks/{}/links", "DELETE /api/workbooks/{}/links/{}", "GET /api/workbooks/{}/shareable", "POST /api/workbooks/{}/library",
    ];
    for r in api_routes {
        assert!(covered.contains(r), "route {r} is not in the matrix ({covered:?})");
    }
    let anonymous = t.server.anonymous();
    for (method, path, body, bytes, least) in &rows {
        let send = |s: &Session| {
            let (s, method, path, body, bytes) = (s.clone(), method.clone(), path.clone(), body.clone(), bytes.clone());
            async move {
                match bytes {
                    Some(b) => s.send_bytes(method, &path, b).await,
                    None => s.send(method, &path, body).await,
                }
            }
        };
        let (status, v) = send(&anonymous).await;
        assert_eq!(status, 401, "anonymous {method} {path}: {v}");
        for (who, s, rank) in &principals {
            let (status, v) = send(s).await;
            let space_scoped = matches!(least, Viewer | Editor | Owner | SpaceOrgAdmin);
            let needed = match least {
                Anyone => 0,
                Viewer => 1,
                Editor => 2,
                Owner => 3,
                OrgAdmin | SpaceOrgAdmin | InstanceAdmin => 9,
            };
            if *rank >= needed {
                assert!(!refused(status, &v), "{who} may {method} {path}, got {status} {v}");
            } else if space_scoped && *rank == 0 {
                assert_eq!(status, 404, "{who} cannot see {method} {path}: {v}");
            } else {
                assert_eq!(status, 403, "{who} may not {method} {path}: {v}");
            }
        }
    }
    t.server.stop().await;
}

/// Ids from a space one cannot see answer exactly like ids that do not exist (7.T01).
#[tokio::test(flavor = "multi_thread")]
async fn ids_from_another_space_are_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (wb, beta) = (t.wb.clone(), t.beta.clone());
    for (path, missing) in [
        (format!("/api/workbooks/{wb}"), "/api/workbooks/000000000000".to_string()),
        (format!("/api/workbooks/{wb}/export.xlsx"), "/api/workbooks/000000000000/export.xlsx".into()),
        (format!("/api/workbooks/{wb}/export.ods"), "/api/workbooks/000000000000/export.ods".into()),
        (format!("/api/spaces/{beta}/members"), "/api/spaces/0000000000000000/members".into()),
    ] {
        let (s1, v1) = t.owner.get(&path).await;
        let (s2, v2) = t.owner.get(&missing).await;
        assert_eq!((s1, s2), (404, 404), "{v1} {v2}");
        let strip = |v: &Value| v["error"].as_str().unwrap().replace(&wb, "ID").replace("000000000000", "ID");
        assert_eq!(strip(&v1), strip(&v2), "the same message for {path}");
    }
    for (method, path, body) in [
        (Method::PATCH, format!("/api/workbooks/{wb}"), Some(json!({ "name": "mine" }))),
        (Method::DELETE, format!("/api/workbooks/{wb}"), None),
        (Method::POST, format!("/api/workbooks/{wb}/duplicate"), None),
        (Method::POST, format!("/api/trash/{wb}/restore"), None),
        (Method::DELETE, format!("/api/trash/{wb}"), None),
        (Method::POST, "/api/workbooks".into(), Some(json!({ "name": "x", "space": beta }))),
        (Method::DELETE, format!("/api/spaces/{beta}"), None),
        (Method::GET, format!("/api/spaces/{beta}/tokens"), None),
    ] {
        let (s, v) = t.owner.send(method.clone(), &path, body).await;
        assert_eq!(s, 404, "{method} {path}: {v}");
    }
    // Moving one's workbook into a space one cannot see.
    let (s, v) = t.owner.send(Method::PATCH, &format!("/api/workbooks/{}", t.wa), Some(json!({ "space": beta }))).await;
    assert_eq!(s, 404, "{v}");
    // Opening a WebSocket.
    let e = t.owner.ws(&wb).await.err().unwrap();
    assert_eq!(e, "HTTP 404");
    // A download made in Beta, fetched through a workbook of Alpha.
    let mut admin_ws = t.admin.ws(&wb).await.unwrap();
    let export = admin_ws.ok("export_query", json!({ "sql": "SELECT * FROM t" })).await;
    let download = export["download"].as_str().unwrap();
    let (s, _) = t.owner.get(&format!("/api/workbooks/{}/downloads/{download}", t.wa)).await;
    assert_eq!(s, 404);
    let (s, _) = t.owner.get(&format!("/api/workbooks/{wb}/downloads/{download}")).await;
    assert_eq!(s, 404);
    let (s, _) = t.admin.get(&format!("/api/workbooks/{wb}/downloads/{download}")).await;
    assert_eq!(s, 200, "the admin, who can see Beta, still gets it");
    // Listings show only what one can see.
    let (_, list) = t.owner.get("/api/workbooks").await;
    let ids: BTreeSet<&str> = list.as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap()).collect();
    assert!(ids.contains(t.wa.as_str()) && !ids.contains(wb.as_str()), "{list}");
    assert!(list.as_array().unwrap().iter().all(|w| w["role"] == "owner"), "{list}");
    let (_, spaces) = t.viewer.get("/api/spaces").await;
    assert_eq!(spaces.as_array().unwrap().iter().map(|s| (s["name"].as_str().unwrap(), s["role"].as_str().unwrap())).collect::<Vec<_>>(), vec![("Alpha", "viewer")]);
    let (_, none) = t.outsider.get("/api/spaces").await;
    assert_eq!(none, json!([]));
    let (_, none) = t.outsider.get("/api/workbooks").await;
    assert_eq!(none, json!([]));
    admin_ws.close().await;
    t.server.stop().await;
}

/// Operations a viewer may send (independent of `ws::required_caps`): reading, querying and
/// exporting. Everything else needs an editor.
const VIEWER_OPS: &[&str] = &[
    "calculation", "book_links",
    "sheet_format_preview", "sheet_cell_styles", "sheet_shows",
    "sort_lists", "sheet_range_colors", "tables", "open_view", "update_view", "view_info", "fetch", "stats", "find_in_view", "column_values", "view_sql", "sheet_find", "sheet_find_all", "sheet_replace_preview", "comments", "hidden_sheets", "sheet_rules", "sheet_rule_list", "sheet_rule_problems", "sheet_rule_scales", "sheet_locks", "sheet_outline", "sheet_page_setup", "sheet_links", "goal_seek", "sheet_data_tables", "sheet_scenarios", "solve", "solve_progress", "solve_stop", "sheet_flash_fill", "sheet_images", "sheet_shapes", "sheet_rule_check", "comment_people", "image_data", "sheet_notes", "sheet_sparklines", "sheet_trace", "sheet_formula_steps", "sheet_checks", "sheet_special", "count_repeats", "preview_split", "sheet_charts", "table_buckets", "table_points", "table_boxes", "chart_templates", "chart_cells", "sheet_layout", "sheet_column_texts", "sheet_range_values", "sheet_numbers", "query", "sheets", "sheet_fetch", "sheet_table_fetch", "view_records", "area_read", "area_stats", "area_edge", "sheet_names", "sheet_cell_detail",
    "sheet_check_formula", "sheet_region", "close_view", "history", "schema", "saved_views", "query_versions", "saved_queries", "export_query", "materialized",
    "analyze", "analyses", "dashboards", "dashboard", "validations", "preview_transform", "inspect_formula", "export_notes", "drill",
    "presentation", "table_rule_values", "table_rule_marks", "table_totals", "sheet_slicers", "sheet_pivots", "table_uses", "pivot_columns", "pivot_items", "pivot_rows", "replace_preview", "functions", "function_usage", "test_function", "cancel",
    "workbook_structure",
    "steps", "agent_feed", "record_places", "source_drafts", "assistant_state", "assistant_send", "assistant_stop", "assistant_clear", "assistant_sql",
];

/// Operations that need an owner.
const OWNER_OPS: &[&str] = &["agent_writing_set", "assistant_set", "set_sheet_locks", "set_workbook_structure"];

/// A viewer sees how the workbook calculates and which cells read other workbooks; only an
/// editor changes either, or calculates.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_reads_calculation_and_links_but_changes_neither() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let by_hand = json!({ "options": { "manual": true, "iterate": false, "max_rounds": 100, "max_change": 0.001 } });
    let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
    let mut editor = t.editor.ws(&t.wa).await.unwrap();
    for (op, params) in [("set_calculation", by_hand.clone()), ("calculate", json!({})), ("book_links_break", json!({}))] {
        assert_eq!(viewer.code(op, params).await.as_deref(), Some("forbidden"), "a viewer may not {op}");
    }
    assert_eq!(viewer.ok("calculation", json!({})).await["options"]["manual"], false);
    assert_eq!(viewer.ok("book_links", json!({})).await["count"], 0);
    editor.ok("set_calculation", by_hand).await;
    editor.ok("calculate", json!({})).await;
    editor.ok("book_links_break", json!({})).await;
    assert_eq!(viewer.ok("calculation", json!({})).await["options"]["manual"], true);
    viewer.close().await;
    editor.close().await;
    t.server.stop().await;
}

/// Every WebSocket operation answers a viewer and an editor as the role table says (7.T01).
#[tokio::test(flavor = "multi_thread")]
async fn every_websocket_operation_follows_the_role_table() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    // Off, the assistant refuses everybody with the same code; on, it asks for a key.
    t.owner.ws(&t.wa).await.unwrap().ok("assistant_set", json!({ "on": true })).await;
    let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
    assert_eq!(viewer.hello["role"], "viewer");
    let mut editor = t.editor.ws(&t.wa).await.unwrap();
    assert_eq!(editor.hello["role"], "editor");
    let script = common::operation_script();
    let all: BTreeSet<&str> = alephgrid_server::protocol::RESULTS.iter().map(|(op, _)| *op).collect();
    assert_eq!(script.iter().map(|(op, _)| *op).collect::<BTreeSet<_>>(), all, "the script covers every operation");
    let revision = |ws: &Ws| ws.hello["revision"].as_u64().unwrap();
    let before = revision(&viewer);
    // Ids of objects the viewer never made: any well-formed value will do.
    let fill = |mut p: Value| {
        for (k, placeholder, value) in [("saved", "PLACEHOLDER", json!("none")), ("saved", "QUERY", json!("none")), ("analysis", "ANALYSIS", json!("none")),
            ("dashboard", "DASHBOARD", json!("none")), ("revision", "PREVIEW_REV", json!(1)), ("revision", "UNDO_REV", json!(1)),
            ("source", "RECORDS", json!([1])), ("target", "RECORDS", json!([2]))] {
            if p[k] == placeholder {
                p[k] = value;
            }
        }
        if p["tiles"][0]["analysis"] == "ANALYSIS" {
            p["tiles"][0]["analysis"] = json!("none");
        }
        p
    };
    for (op, params) in &script {
        let code = viewer.code(op, fill(params.clone())).await;
        if VIEWER_OPS.contains(op) {
            assert_ne!(code.as_deref(), Some("forbidden"), "a viewer may {op}");
        } else {
            assert_eq!(code.as_deref(), Some("forbidden"), "a viewer may not {op}");
        }
    }
    // The viewer changed nothing.
    let again = t.viewer.ws(&t.wa).await.unwrap();
    assert_eq!(revision(&again), before, "refused operations changed nothing");
    again.close().await;
    for (op, params) in &script {
        let code = editor.code(op, fill(params.clone())).await;
        if OWNER_OPS.contains(op) {
            assert_eq!(code.as_deref(), Some("forbidden"), "only an owner may {op}");
        } else {
            assert_ne!(code.as_deref(), Some("forbidden"), "an editor may {op}");
        }
    }
    viewer.close().await;
    editor.close().await;
    t.server.stop().await;
}

/// Open connections follow role changes, removal, sign-out, disabling and moves at once.
#[tokio::test(flavor = "multi_thread")]
async fn open_connections_lose_access_when_it_is_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let alpha = t.alpha.clone();
    let mut editor = t.editor.ws(&t.wa).await.unwrap();
    let view = editor.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    editor.ok("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "x" }] })).await;
    // Demoted to viewer: told so, and the next change is refused.
    t.owner.ok(Method::PUT, &format!("/api/spaces/{alpha}/members"), Some(json!({ "kind": "user", "principal": "editor@example.com", "role": "viewer" }))).await;
    let ev = editor.event("role_changed").await.expect("role_changed");
    assert_eq!(ev["role"], "viewer");
    assert_eq!(editor.code("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "y" }] })).await.as_deref(), Some("forbidden"));
    editor.ok("fetch", json!({ "view_id": view, "row_start": 0, "row_count": 3 })).await;
    // Removed from the space: the connection ends.
    let editor_id = t.editor.user_id();
    t.owner.ok(Method::DELETE, &format!("/api/spaces/{alpha}/members/user/{editor_id}"), None).await;
    let ev = editor.event("access_revoked").await.expect("access_revoked");
    assert_eq!(ev["reason"], "no_access");
    assert!(editor.closed().await, "the server closed the connection");
    assert_eq!(t.editor.ws(&t.wa).await.err().unwrap(), "HTTP 404");

    // Signing out ends the session's connections.
    let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
    let (s, _) = t.viewer.post("/api/auth/logout", json!({})).await;
    assert_eq!(s, 204);
    let ev = viewer.event("access_revoked").await.expect("access_revoked");
    assert_eq!(ev["reason"], "signed_out");
    assert_eq!(t.viewer.get("/api/me").await.0, 401);

    // Disabling a user ends theirs too, and they cannot sign in again.
    let mut owner = t.owner.ws(&t.wa).await.unwrap();
    t.admin.ok(Method::PATCH, &format!("/api/users/{}", t.owner.user_id()), Some(json!({ "disabled": true }))).await;
    assert_eq!(owner.event("access_revoked").await.unwrap()["reason"], "signed_out");
    assert_eq!(t.owner.get("/api/workbooks").await.0, 401);
    assert!(t.server.login("owner@example.com", PASSWORD).await.is_err());

    // Moving a workbook into a space someone cannot see ends their connection.
    let code = t.admin.invite(&t.org, "watcher@example.com", Some(&alpha), Some("viewer")).await;
    let watcher = t.server.accept(&code, "watcher", PASSWORD).await;
    let mut w = watcher.ws(&t.wa).await.unwrap();
    t.admin.ok(Method::PATCH, &format!("/api/workbooks/{}", t.wa), Some(json!({ "space": t.beta }))).await;
    assert_eq!(w.event("access_revoked").await.unwrap()["reason"], "no_access");
    t.server.stop().await;
}

/// An open view belongs to the connection that opened it: another session of the workbook,
/// a viewer's say, cannot read it, re-point it at other rows or close it, so an editor's
/// change by position always lands on the rows the editor was shown.
#[tokio::test(flavor = "multi_thread")]
async fn views_belong_to_the_connection_that_opened_them() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let mut editor = t.editor.ws(&t.wa).await.unwrap();
    let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
    let info = editor.ok("open_view", json!({ "spec": { "table": "t" } })).await;
    let view = info["view_id"].as_u64().unwrap();
    for (op, params) in [
        ("update_view", json!({ "view_id": view, "spec": { "table": "t", "sort": [{ "column": "s", "desc": true }] } })),
        ("view_info", json!({ "view_id": view })),
        ("fetch", json!({ "view_id": view, "row_start": 0, "row_count": 3 })),
        ("stats", json!({ "view_id": view, "column": "s", "start": 0, "end": 1 })),
        ("close_view", json!({ "view_id": view })),
    ] {
        let e = viewer.call(op, params).await.expect_err(op);
        assert!(e.contains("unknown view"), "{op}: {e}");
    }
    // The editor's view is untouched and still theirs.
    let again = editor.ok("view_info", json!({ "view_id": view })).await;
    assert_eq!(again["row_count"], info["row_count"]);
    editor.ok("fetch", json!({ "view_id": view, "row_start": 0, "row_count": 3 })).await;
    t.server.stop().await;
}

/// Service tokens: one space, their role, header only, revocable, expiring (7.02).
#[tokio::test(flavor = "multi_thread")]
async fn service_tokens_are_scoped_to_their_space_and_role() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let alpha = t.alpha.clone();
    let (s, v) = t.owner.post(&format!("/api/spaces/{alpha}/tokens"), json!({ "name": "nightly", "role": "owner", "days": 30 })).await;
    assert_eq!(s, 400, "no owner tokens: {v}");
    let (s, _) = t.owner.post(&format!("/api/spaces/{alpha}/tokens"), json!({ "name": "nightly", "role": "viewer", "days": 400 })).await;
    assert_eq!(s, 400, "at most 366 days");
    let made = t.owner.ok(Method::POST, &format!("/api/spaces/{alpha}/tokens"), Some(json!({ "name": "nightly", "role": "viewer", "days": 30 }))).await;
    let secret = made["secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("agt_"));
    let token = t.server.bearer(&secret);
    assert_eq!(token.get(&format!("/api/workbooks/{}", t.wa)).await.0, 200);
    assert_eq!(token.get(&format!("/api/workbooks/{}", t.wb)).await.0, 404, "another space");
    assert_eq!(token.post("/api/spaces", json!({ "name": "Mine" })).await.0, 403);
    let (_, spaces) = token.get("/api/spaces").await;
    assert_eq!(spaces.as_array().unwrap().len(), 1);
    let mut ws = token.ws(&t.wa).await.unwrap();
    assert_eq!(ws.hello["role"], "viewer");
    ws.ok("tables", json!({})).await;
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    assert_eq!(ws.code("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "q" }] })).await.as_deref(), Some("forbidden"));
    // Never from a URL.
    let (s, _) = t.server.anonymous().get(&format!("/api/workbooks/{}?token={secret}", t.wa)).await;
    assert_eq!(s, 401);
    // Its secret is shown once: listings carry neither it nor its hash.
    let (_, list) = t.owner.get(&format!("/api/spaces/{alpha}/tokens")).await;
    let text = list.to_string();
    // `agt_<id>_<secret>`: the id is hex, the secret URL-safe base64 (which may itself hold `_`).
    let (id_part, raw) = secret.strip_prefix("agt_").unwrap().split_once('_').unwrap();
    assert_eq!((id_part.len(), raw.len()), (16, 43), "token id and secret parsed whole");
    assert!(!text.contains(raw) && !text.contains("hash"), "{text}");
    // A wrong secret for a real id.
    let forged = format!("agt_{id_part}_{}", "x".repeat(43));
    assert_eq!(t.server.bearer(&forged).get("/api/spaces").await.0, 401);
    // Revoked: refused at once, and its connection ends.
    let tid = made["token"]["id"].as_str().unwrap();
    t.owner.ok(Method::DELETE, &format!("/api/spaces/{alpha}/tokens/{tid}"), None).await;
    assert_eq!(ws.event("access_revoked").await.unwrap()["reason"], "signed_out");
    assert_eq!(token.get(&format!("/api/workbooks/{}", t.wa)).await.0, 401);
    // Expired.
    let store = &t.server.state.auth.store;
    let h = store.hash("expired-secret");
    store.create_token("deadbeef00000000", &h, "old", &alpha, alephgrid_server::auth::SpaceRole::Viewer, "test", alephgrid_server::auth::now_ms() - 1).unwrap();
    assert_eq!(t.server.bearer("agt_deadbeef00000000_expired-secret").get("/api/spaces").await.0, 401);
    t.server.stop().await;
}

/// Proxy identity headers, other sites' pages and other host names are refused (7.06, 7.17).
#[tokio::test(flavor = "multi_thread")]
async fn browser_and_proxy_protections() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let url = |p: &str| t.server.url(p);
    let cookie = format!("alephgrid_session={}", t.editor.cookie.as_deref().unwrap());
    let http = t.server.http.clone();
    for h in ["X-Forwarded-User", "X-Remote-User", "Remote-User", "X-Auth-Request-Email", "X-Forwarded-Email"] {
        let r = http.get(url("/api/me")).header("Cookie", &cookie).header(h, "admin@example.com").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 400, "{h}");
        let r = http.get(url("/api/config")).header(h, "admin@example.com").send().await.unwrap();
        assert_eq!(r.status().as_u16(), 400, "{h} on a public route");
    }
    // A change from another site's page, and one with a cookie that says nothing of where it comes from.
    let body = json!({ "name": "x", "space": t.alpha });
    let r = http.post(url("/api/workbooks")).header("Cookie", &cookie).header("Origin", "http://evil.example").json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let said = r.text().await.unwrap();
    assert!(said.contains("other sites") && !said.contains("127.0.0.1"), "another site is not told this server's address: {said}");
    let r = http.post(url("/api/workbooks")).header("Cookie", &cookie).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let r = http.post(url("/api/workbooks")).header("Cookie", &cookie).header("Sec-Fetch-Site", "same-origin").json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 403, "a same-origin fetch still needs the CSRF header");
    let r = http.post(url("/api/workbooks")).header("Cookie", &cookie).header("Sec-Fetch-Site", "same-origin").header("X-Alephgrid-CSRF", "1").json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "a same-origin fetch without Origin");
    // A WebSocket opened from another site's page.
    let e = Ws::try_connect_with(t.server.addr, &t.wa, &[("Cookie".into(), cookie.clone()), ("Origin".into(), "http://evil.example".into())]).await.err().unwrap();
    assert_eq!(e, "HTTP 403");
    // Another host name (DNS rebinding to a loopback server).
    let r = http.get(url("/api/config")).header("Host", "evil.example").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 421);
    let said = r.text().await.unwrap();
    assert!(said.contains("host name") && !said.contains("127.0.0.1"), "nor which names it answers to: {said}");
    // The session cookie's attributes.
    let r = http.post(url("/api/auth/login")).header("Origin", t.server.origin()).json(&json!({ "email": ADMIN_EMAIL, "password": ADMIN_PASSWORD })).send().await.unwrap();
    let set = r.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Path=/"), "{set}");
    t.server.stop().await;
}

/// A session ends at its expiry, and its connections with it.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_expire() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |c| c.auth.session_ttl = Duration::from_secs(3)).await;
    let admin = server.admin().await;
    let wb = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "w" }))).await["id"].as_str().unwrap().to_string();
    let mut ws = admin.ws(&wb).await.unwrap();
    assert_eq!(admin.get("/api/me").await.0, 200);
    let ev = tokio::time::timeout(Duration::from_secs(10), ws.event("access_revoked")).await.expect("revoked within 10 s");
    assert_eq!(ev.unwrap()["reason"], "signed_out");
    assert_eq!(admin.get("/api/me").await.0, 401);
    server.stop().await;
}

/// First start without users: the one-time setup code creates the instance admin (7.02).
#[tokio::test(flavor = "multi_thread")]
async fn setup_code_creates_the_instance_admin_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_with(dir.path(), |c| c.auth.mode = alephgrid_server::auth::AuthMode::Accounts).await;
    let (_, config) = server.get("/api/config").await;
    assert_eq!(config["auth"], "accounts");
    assert_eq!(config["setup_required"], true);
    let anon = server.anonymous();
    assert_eq!(anon.get("/api/workbooks").await.0, 401);
    assert_eq!(anon.get("/ws/x").await.0, 401);
    let code = server.state.auth.setup_code().unwrap();
    let body = |code: &str, password: &str| json!({ "code": code, "email": "Root@Example.com", "name": "Root", "password": password });
    assert_eq!(anon.post("/api/auth/setup", body("wrong-code", PASSWORD)).await.0, 403);
    assert_eq!(anon.post("/api/auth/setup", body(&code, "short")).await.0, 400);
    let (s, me) = anon.post("/api/auth/setup", body(&code, PASSWORD)).await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["user"]["email"], "root@example.com");
    assert_eq!(me["instance_admin"], true);
    assert_eq!(me["orgs"][0]["role"], "admin");
    assert_eq!(anon.post("/api/auth/setup", body(&code, PASSWORD)).await.0, 400, "once");
    assert_eq!(server.get("/api/config").await.1["setup_required"], false);
    let root = server.login("root@example.com", PASSWORD).await.unwrap();
    assert_eq!(root.get("/api/admin/resources").await.0, 200);
    server.stop().await;
}

/// Wrong passwords: one answer for every mistake, then a lockout for that email (7.02).
#[tokio::test(flavor = "multi_thread")]
async fn password_sign_in_refuses_guessing() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let (s1, wrong_password) = server.login(ADMIN_EMAIL, "not the password").await.err().unwrap();
    let (s2, wrong_email) = server.login("nobody@example.com", "not the password").await.err().unwrap();
    assert_eq!((s1, s2), (403, 403));
    assert_eq!(wrong_password["error"], wrong_email["error"], "nothing tells whether the email exists");
    for _ in 0..4 {
        assert!(server.login(ADMIN_EMAIL, "not the password").await.is_err());
    }
    let (_, locked) = server.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.err().expect("locked out after 5 failures");
    assert!(locked["error"].as_str().unwrap().to_lowercase().contains("too many failed sign-ins"), "{locked}");
    let audit = server.state.auth.store.audit_events(None, None, None, 100).unwrap();
    assert!(audit.iter().filter(|e| e.action == "sign_in_failed").count() >= 5);
    server.stop().await;
}

/// Attempts sent all at once count too: at most 5 passwords are checked per lockout window,
/// however many arrive together (each attempt is counted before its slow check runs).
#[tokio::test(flavor = "multi_thread")]
async fn password_lockout_holds_under_concurrent_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let tries = (0..40).map(|_| server.login(ADMIN_EMAIL, "not the password"));
    let replies = futures_util::future::join_all(tries).await;
    let checked = replies.iter().filter(|r| r.as_ref().err().is_some_and(|(_, b)| b["error"].as_str().unwrap_or("").to_lowercase().contains("wrong"))).count();
    let refused = replies.iter().filter(|r| r.as_ref().err().is_some_and(|(_, b)| b["error"].as_str().unwrap_or("").to_lowercase().contains("too many"))).count();
    assert_eq!(checked, alephgrid_server::auth::MAX_FAILURES as usize, "only {} passwords may be checked", alephgrid_server::auth::MAX_FAILURES);
    assert_eq!(checked + refused, 40);
    assert!(server.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.is_err(), "the right password is refused while locked out");
    server.stop().await;
}

/// Changing one's password needs the current one and ends one's other sessions.
#[tokio::test(flavor = "multi_thread")]
async fn password_change_needs_the_current_password() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let here = server.admin().await;
    let elsewhere = server.admin().await;
    let new = "another long password";
    let (s, v) = here.post("/api/me/password", json!({ "current": "wrong", "new": new })).await;
    assert_eq!(s, 403, "{v}");
    assert_eq!(here.post("/api/me/password", json!({ "current": ADMIN_PASSWORD, "new": "short" })).await.0, 400);
    assert_eq!(here.post("/api/me/password", json!({ "current": ADMIN_PASSWORD, "new": new })).await.0, 204);
    assert_eq!(here.get("/api/me").await.0, 200, "this session goes on");
    assert_eq!(elsewhere.get("/api/me").await.0, 401, "the other one ends");
    assert!(server.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.is_err());
    assert!(server.login(ADMIN_EMAIL, new).await.is_ok());
    let token = server.bearer("agt_x_y");
    assert_eq!(token.post("/api/me/password", json!({ "current": "a", "new": new })).await.0, 401);
    server.stop().await;
}

/// Invitations: one use, the named email, expiry; an existing user signs in first.
#[tokio::test(flavor = "multi_thread")]
async fn invitations_are_single_use_and_bound_to_their_email() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let code = t.admin.invite(&t.org, "new@example.com", Some(&t.alpha), Some("editor")).await;
    let anon = t.server.anonymous();
    let (s, info) = anon.post("/api/invites/lookup", json!({ "code": code })).await;
    assert_eq!(s, 200);
    assert_eq!(info["email"], "new@example.com");
    assert_eq!(info["space"], "Alpha");
    assert_eq!(info["space_role"], "editor");
    // The secret part matters.
    let forged = format!("{}.{}", code.split('.').next().unwrap(), "x".repeat(43));
    assert_eq!(anon.post("/api/invites/lookup", json!({ "code": forged })).await.0, 404);
    // Signed in as someone else.
    let (s, v) = t.viewer.post("/api/invites/accept", json!({ "code": code })).await;
    assert_eq!(s, 403, "{v}");
    let new = t.server.accept(&code, "New", PASSWORD).await;
    assert_eq!(new.get(&format!("/api/workbooks/{}", t.wa)).await.1["role"], "editor");
    assert_eq!(anon.post("/api/invites/accept", json!({ "code": code, "password": PASSWORD })).await.0, 404, "used once");
    // An invitation for an existing user is accepted by signing in as them.
    let code = t.admin.invite(&t.org, "viewer@example.com", Some(&t.beta), Some("viewer")).await;
    let (s, v) = anon.post("/api/invites/accept", json!({ "code": code, "password": PASSWORD })).await;
    assert_eq!(s, 400, "{v}");
    let viewer = t.server.login("viewer@example.com", PASSWORD).await.unwrap();
    let (s, v) = viewer.post("/api/invites/accept", json!({ "code": code })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(viewer.get(&format!("/api/workbooks/{}", t.wb)).await.0, 200);
    // Revoked.
    let made = t.admin.ok(Method::POST, &format!("/api/orgs/{}/invites", t.org), Some(json!({ "email": "late@example.com" }))).await;
    t.admin.ok(Method::DELETE, &format!("/api/orgs/{}/invites/{}", t.org, made["invite"]["id"].as_str().unwrap()), None).await;
    assert_eq!(anon.post("/api/invites/lookup", json!({ "code": made["code"] })).await.0, 404);
    // Only organization admins invite.
    assert_eq!(t.owner.post(&format!("/api/orgs/{}/invites", t.org), json!({ "email": "x@example.com" })).await.0, 403);
    t.server.stop().await;
}

/// Organization and space rules: members only, last admin kept, spaces deleted only when empty.
#[tokio::test(flavor = "multi_thread")]
async fn membership_rules() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    // A role goes only to members of the organization.
    let second = t.admin.ok(Method::POST, "/api/orgs", Some(json!({ "name": "Second" }))).await["id"].as_str().unwrap().to_string();
    let code = t.admin.invite(&second, "stranger@example.com", None, None).await;
    t.server.accept(&code, "Stranger", PASSWORD).await;
    let (s, v) = t.owner.send(Method::PUT, &format!("/api/spaces/{}/members", t.alpha), Some(json!({ "kind": "user", "principal": "stranger@example.com", "role": "viewer" }))).await;
    assert_eq!(s, 400, "{v}");
    // The last admin stays.
    let admin_id = t.admin.user_id();
    let (s, v) = t.admin.send(Method::PATCH, &format!("/api/orgs/{}/members/{admin_id}", t.org), Some(json!({ "role": "member" }))).await;
    assert_eq!(s, 400, "{v}");
    // Making someone else admin makes them owner of every space.
    t.admin.ok(Method::PATCH, &format!("/api/orgs/{}/members/{}", t.org, t.outsider.user_id()), Some(json!({ "role": "admin" }))).await;
    assert_eq!(t.outsider.get(&format!("/api/workbooks/{}", t.wb)).await.1["role"], "owner");
    // Removing from the organization removes space roles.
    t.admin.ok(Method::DELETE, &format!("/api/orgs/{}/members/{}", t.org, t.editor.user_id()), None).await;
    assert_eq!(t.editor.get(&format!("/api/workbooks/{}", t.wa)).await.0, 404);
    let (_, members) = t.admin.get(&format!("/api/spaces/{}/members", t.alpha)).await;
    assert!(!members.to_string().contains(&t.editor.user_id()), "{members}");
    // Deleting a workbook needs an editor.
    assert_eq!(t.viewer.send(Method::DELETE, &format!("/api/workbooks/{}", t.wa), None).await.0, 403);
    // Spaces: refused while they hold workbooks, the trash included.
    let (s, v) = t.owner.send(Method::DELETE, &format!("/api/spaces/{}", t.alpha), None).await;
    assert_eq!(s, 400, "{v}");
    t.owner.ok(Method::DELETE, &format!("/api/workbooks/{}", t.wa), None).await;
    assert_eq!(t.owner.send(Method::DELETE, &format!("/api/spaces/{}", t.alpha), None).await.0, 400, "trash still holds it");
    t.owner.ok(Method::DELETE, &format!("/api/trash/{}", t.wa), None).await;
    t.owner.ok(Method::DELETE, &format!("/api/spaces/{}", t.alpha), None).await;
    assert_eq!(t.viewer.get("/api/spaces").await.1, json!([]));
    // Editors restore but do not purge.
    let w = t.admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "w", "space": t.beta }))).await["id"].as_str().unwrap().to_string();
    t.admin.ok(Method::PUT, &format!("/api/spaces/{}/members", t.beta), Some(json!({ "kind": "user", "principal": "viewer@example.com", "role": "editor" }))).await;
    t.viewer.ok(Method::DELETE, &format!("/api/workbooks/{w}"), None).await;
    let (_, trash) = t.viewer.get("/api/trash").await;
    assert_eq!(trash.as_array().unwrap().len(), 1);
    assert_eq!(t.viewer.send(Method::DELETE, &format!("/api/trash/{w}"), None).await.0, 403);
    t.viewer.ok(Method::POST, &format!("/api/trash/{w}/restore"), None).await;
    t.server.stop().await;
}

/// Nothing a client can read contains password hashes, secrets or identity-provider subjects;
/// the audit log records who did what (7.06, 7.T01).
#[tokio::test(flavor = "multi_thread")]
async fn secrets_stay_out_of_replies_and_the_audit_log_attributes_actions() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let made = t.owner.ok(Method::POST, &format!("/api/spaces/{}/tokens", t.alpha), Some(json!({ "name": "ci", "role": "viewer", "days": 1 }))).await;
    let secret = made["secret"].as_str().unwrap().to_string();
    let session = t.owner.cookie.clone().unwrap();
    let mut texts = Vec::new();
    for path in [
        "/api/me".to_string(),
        format!("/api/orgs/{}/members", t.org),
        format!("/api/orgs/{}/invites", t.org),
        format!("/api/orgs/{}/audit", t.org),
        "/api/admin/audit".into(),
        "/api/admin/sessions".into(),
        format!("/api/spaces/{}/members", t.alpha),
        format!("/api/spaces/{}/tokens", t.alpha),
        "/api/workbooks".into(),
    ] {
        let (s, v) = t.admin.get(&path).await;
        assert_eq!(s, 200, "{path}");
        texts.push(v.to_string());
    }
    for text in &texts {
        for secret_text in ["$argon2", "password_hash", PASSWORD, ADMIN_PASSWORD, secret.as_str(), session.as_str(), "oidc_subject"] {
            assert!(!text.contains(secret_text), "{secret_text:?} leaked: {text}");
        }
    }
    let events = t.server.state.auth.store.audit_events(Some(&t.org), None, None, 1000).unwrap();
    // Oldest first: the first time each happened.
    let find = |action: &str| events.iter().rev().find(|e| e.action == action).unwrap_or_else(|| panic!("no {action} in {events:?}"));
    assert_eq!(find("token_created").actor, format!("user:{}", t.owner.user_id()));
    assert_eq!(find("token_created").space_id.as_deref(), Some(t.alpha.as_str()));
    assert_eq!(find("invitation_accepted").org_id.as_deref(), Some(t.org.as_str()));
    assert_eq!(find("workbook_created").workbook.as_deref(), Some(t.wa.as_str()));
    assert_eq!(find("space_created").actor, format!("user:{}", t.admin.user_id()));
    // The data directory never appears in errors.
    let (_, v) = t.editor.send_bytes(Method::POST, &format!("/api/workbooks/{}/import?filename=bad.parquet", t.wa), b"not parquet".to_vec()).await;
    let dir_text = dir.path().to_string_lossy().to_string();
    assert!(!v.to_string().contains(&dir_text), "{v}");
    t.server.stop().await;
}

/// 7.01: workspaces of an older version become spaces; workbooks, live and trashed, keep their
/// grouping; the migration runs once and survives being repeated.
#[tokio::test(flavor = "multi_thread")]
async fn workspaces_migrate_to_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let a = server.create_workbook("in finance").await;
    let b = server.create_workbook("unfiled").await;
    let c = server.create_workbook("trashed in sales").await;
    assert_eq!(server.send(Method::DELETE, &format!("/api/workbooks/{c}"), None).await.0, 204);
    server.stop().await;
    // Make the directory look like a pre-spaces one.
    let control = dir.path().join(".control");
    std::fs::remove_file(control.join("control.duckdb")).unwrap();
    let _ = std::fs::remove_file(control.join("control.duckdb.wal"));
    std::fs::write(dir.path().join("workspaces.json"), json!([
        { "id": "ws0finance", "name": "Finance", "created_at": 1 },
        { "id": "ws0sales", "name": "Sales", "created_at": 2 },
        { "id": "ws0general", "name": "General", "created_at": 3 },
    ]).to_string()).unwrap();
    for (dir, ws) in [(dir.path().join(&a), Some("ws0finance")), (dir.path().join(&b), None), (dir.path().join(".trash").join(&c), Some("ws0sales"))] {
        let p = dir.join("workbook.json");
        let mut meta: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        meta.as_object_mut().unwrap().remove("space");
        meta["workspace"] = json!(ws);
        std::fs::write(&p, meta.to_string()).unwrap();
    }
    let server = TestServer::start(dir.path()).await;
    let (_, spaces) = server.get("/api/spaces").await;
    let by_name: HashMap<String, String> = spaces.as_array().unwrap().iter().map(|s| (s["name"].as_str().unwrap().to_string(), s["id"].as_str().unwrap().to_string())).collect();
    assert_eq!(by_name.get("Finance").map(String::as_str), Some("ws0finance"), "{spaces}");
    assert_eq!(by_name.get("Sales").map(String::as_str), Some("ws0sales"));
    assert_eq!(by_name.get("General").map(String::as_str), Some("ws0general"), "a workspace named General keeps its name");
    let general = &by_name["General (2)"];
    let (_, list) = server.get("/api/workbooks").await;
    let space_of: HashMap<&str, &str> = list.as_array().unwrap().iter().map(|w| (w["id"].as_str().unwrap(), w["space"].as_str().unwrap())).collect();
    assert_eq!(space_of[a.as_str()], "ws0finance");
    assert_eq!(space_of[b.as_str()], general.as_str(), "unfiled workbooks join the default space");
    let (_, trash) = server.get("/api/trash").await;
    assert_eq!(trash[0]["space"], "ws0sales");
    assert!(!dir.path().join("workspaces.json").exists());
    assert!(control.join("workspaces.json.migrated").exists());
    let meta: Value = serde_json::from_slice(&std::fs::read(dir.path().join(&a).join("workbook.json")).unwrap()).unwrap();
    assert!(meta.get("workspace").is_none(), "{meta}");
    server.stop().await;
    // Again: nothing changes.
    let server = TestServer::start(dir.path()).await;
    let (_, again) = server.get("/api/spaces").await;
    assert_eq!(again.as_array().unwrap().len(), spaces.as_array().unwrap().len());
    // A restored workbook goes back to its space.
    assert_eq!(server.send(Method::POST, &format!("/api/trash/{c}/restore"), None).await.1["space"], "ws0sales");
    server.stop().await;
}

/// A backup carries the control database: restored users sign in and keep their roles.
#[tokio::test(flavor = "multi_thread")]
async fn backups_restore_identities_and_roles() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (s, v) = t.admin.post("/api/admin/backups", json!({})).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["manifest"]["control_sha256"].is_string());
    let backup = std::path::PathBuf::from(v["path"].as_str().unwrap());
    let (wa, alpha) = (t.wa.clone(), t.alpha.clone());
    t.server.stop().await;
    let restored = tempfile::tempdir().unwrap();
    let target = restored.path().join("data");
    alephgrid_server::backup::restore(&backup, &target).unwrap();
    let server = TestServer::start_accounts(&target, |_| {}).await;
    let editor = server.login("editor@example.com", PASSWORD).await.expect("restored user signs in");
    let (s, v) = editor.get(&format!("/api/workbooks/{wa}")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["role"], "editor");
    assert_eq!(v["workbook"]["space"], alpha.as_str());
    server.stop().await;
    // A damaged control database is refused.
    std::fs::write(backup.join("control.duckdb"), b"damaged").unwrap();
    let again = restored.path().join("again");
    let e = alephgrid_server::backup::restore(&backup, &again).unwrap_err();
    assert!(format!("{e:#}").contains("control database is damaged"), "{e:#}");
}

/// A lost instance admin password is reset offline with `alephgrid --reset-password`
/// (docs/OPERATIONS.md runbook): refused while a server runs, then the new password works,
/// the old one and the old sessions do not, and the reset is audited.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_admin_password_is_reset_offline() {
    let dir = tempfile::tempdir().unwrap();
    let reset = |password: &str, email: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_alephgrid"))
            .args(["--data-dir", dir.path().to_str().unwrap(), "--reset-password", email])
            .env("ALEPHGRID_NEW_PASSWORD", password)
            .output()
            .unwrap()
    };
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let old = server.admin().await;
    let out = reset("a brand new password", ADMIN_EMAIL);
    assert!(!out.status.success(), "refused while the server runs");
    assert!(String::from_utf8_lossy(&out.stderr).contains("stop it first"), "{}", String::from_utf8_lossy(&out.stderr));
    server.stop().await;

    assert!(!reset("short", ADMIN_EMAIL).status.success(), "the password rules apply");
    assert!(!reset("a brand new password", "nobody@example.com").status.success());
    let out = reset("a brand new password", ADMIN_EMAIL);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));

    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    assert!(server.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.is_err(), "the old password no longer works");
    let old = Session { addr: server.addr, ..old };
    assert_eq!(old.get("/api/me").await.0, 401, "sessions made before the reset are ended");
    let admin = server.login(ADMIN_EMAIL, "a brand new password").await.expect("the new password works");
    assert_eq!(admin.get("/api/admin/audit").await.0, 200);
    let events = server.state.auth.store.audit_events(None, None, None, 1000).unwrap();
    assert!(events.iter().any(|e| e.action == "password_reset" && e.actor == "cli"), "{events:?}");
    server.stop().await;
}

// ------------------------------------------------------------- single sign-on

/// A minimal OpenID provider: discovery, keys, and a token endpoint that checks PKCE and the
/// client's credentials and returns the ID token the test prepared for a code.
struct Idp {
    issuer: String,
    codes: Arc<Mutex<HashMap<String, Grant>>>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
struct Grant {
    claims: Value,
    challenge: String,
    /// Sign with the provider's key (`idp`), a stranger's (`other`) or not at all (`none`).
    signer: &'static str,
}

const CLIENT_ID: &str = "alephgrid-test";
const CLIENT_SECRET: &str = "client secret";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oidc").join(name)).unwrap()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn sign(claims: &Value, signer: &str) -> String {
    match signer {
        "none" => format!("{}.{}.", b64(br#"{"alg":"none","typ":"JWT"}"#), b64(claims.to_string().as_bytes())),
        s => {
            let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
            header.kid = Some("k1".into());
            let key = jsonwebtoken::EncodingKey::from_rsa_pem(fixture(if s == "other" { "other.pem" } else { "idp.pem" }).as_bytes()).unwrap();
            jsonwebtoken::encode(&header, claims, &key).unwrap()
        }
    }
}

impl Idp {
    async fn start() -> Idp {
        use axum::routing::{get, post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let codes: Arc<Mutex<HashMap<String, Grant>>> = Arc::default();
        let disc = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "jwks_uri": format!("{issuer}/jwks"),
            "token_endpoint_auth_methods_supported": ["client_secret_basic"],
        });
        let jwks = json!({ "keys": [{ "kty": "RSA", "kid": "k1", "use": "sig", "alg": "RS256", "n": fixture("idp.n").trim(), "e": "AQAB" }] });
        let c = codes.clone();
        let app = axum::Router::new()
            .route("/.well-known/openid-configuration", get(move || async move { axum::Json(disc) }))
            .route("/jwks", get(move || async move { axum::Json(jwks) }))
            .route(
                "/token",
                post(move |headers: axum::http::HeaderMap, axum::Form(form): axum::Form<HashMap<String, String>>| {
                    let c = c.clone();
                    async move {
                        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{}", CLIENT_SECRET.replace(' ', "%20"))));
                        if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(basic.as_str()) {
                            return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_client" })));
                        }
                        let grant = c.lock().unwrap().remove(form.get("code").map(String::as_str).unwrap_or(""));
                        let Some(g) = grant else { return (axum::http::StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" }))) };
                        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                        if b64(&Sha256::digest(verifier.as_bytes())) != g.challenge || form.get("grant_type").map(String::as_str) != Some("authorization_code") {
                            return (axum::http::StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" })));
                        }
                        (axum::http::StatusCode::OK, axum::Json(json!({ "access_token": "x", "token_type": "Bearer", "id_token": sign(&g.claims, g.signer) })))
                    }
                }),
            );
        let task = tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap();
        });
        Idp { issuer, codes, task }
    }
}

/// Starts a sign-in at the server as a browser would: the identity provider's query and the
/// sign-in cookie the server gave this browser.
async fn start_sso(server: &TestServer, idp: &Idp) -> (HashMap<String, String>, String) {
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let r = http.get(server.url("/api/auth/oidc/start?next=/w/abc")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 303);
    let flow = r.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find_map(|v| v.split(';').next()?.strip_prefix("alephgrid_sso=").map(str::to_string)).expect("the sign-in is held in a cookie");
    let location = reqwest::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    assert!(location.as_str().starts_with(&format!("{}/authorize", idp.issuer)));
    let q: HashMap<String, String> = location.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["client_id"], CLIENT_ID);
    (q, flow)
}

/// Plays the identity provider's part with `claims` for a started sign-in (the nonce is
/// filled in unless `claims` sets one) and returns the code to come back with.
fn grant(idp: &Idp, q: &HashMap<String, String>, claims: Value, signer: &'static str) -> String {
    let mut claims = claims;
    if claims.get("nonce").is_none() {
        claims["nonce"] = json!(q["nonce"]);
    }
    let code = alephgrid_server::auth::random_id();
    idp.codes.lock().unwrap().insert(code.clone(), Grant { claims, challenge: q["code_challenge"].clone(), signer });
    code
}

/// Comes back from the identity provider with `cookie` (if any) as the browser's cookies.
async fn callback(server: &TestServer, code: &str, state: &str, cookie: Option<&str>) -> (u16, String, Option<String>) {
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let mut req = http.get(server.url(&format!("/api/auth/oidc/callback?code={code}&state={}", common::urlencode(state))));
    if let Some(c) = cookie {
        req = req.header("Cookie", c);
    }
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    let cookie = session_cookie(r.headers());
    let to = r.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (status, to, cookie)
}

/// A whole sign-in in one browser; returns the callback's reply.
async fn sso(server: &TestServer, idp: &Idp, claims: Value, signer: &'static str) -> (u16, String, Option<String>) {
    let (q, flow) = start_sso(server, idp).await;
    let code = grant(idp, &q, claims, signer);
    callback(server, &code, &q["state"], Some(&format!("alephgrid_sso={flow}"))).await
}

fn claims(idp: &Idp, sub: &str, email: &str, groups: &[&str]) -> Value {
    let now = alephgrid_server::auth::now_ms() / 1000;
    json!({ "iss": idp.issuer, "aud": CLIENT_ID, "sub": sub, "email": email, "email_verified": true, "name": "Sam", "groups": groups, "iat": now, "exp": now + 300 })
}

/// 7.02, 7.17: OIDC sign-in, invitations, group roles, refusal of bad tokens and of
/// unconfirmed or colliding emails.
#[tokio::test(flavor = "multi_thread")]
async fn single_sign_on_maps_claims_to_users_and_roles() {
    let idp = Idp::start().await;
    let dir = tempfile::tempdir().unwrap();
    let issuer = idp.issuer.clone();
    let t = team_with(dir.path(), move |c| {
        c.auth.oidc = Some(alephgrid_server::auth::oidc::OidcConfig {
            issuer,
            client_id: CLIENT_ID.into(),
            client_secret: Some(CLIENT_SECRET.into()),
            scopes: "openid email profile".into(),
            groups_claim: "groups".into(),
            label: "Sign in with Test".into(),
            join: alephgrid_server::auth::oidc::OidcJoin::Invite,
            redirect_uri: "http://127.0.0.1/api/auth/oidc/callback".into(),
        });
    })
    .await;
    let s = &t.server;
    assert_eq!(s.get("/api/config").await.1["sso"]["label"], "Sign in with Test");
    // Not invited.
    let (status, to, cookie) = sso(s, &idp, claims(&idp, "sub-1", "sam@example.com", &[]), "idp").await;
    assert_eq!(status, 303);
    assert!(to.starts_with("/login?error=") && to.contains("invited"), "{to}");
    assert!(cookie.is_none());
    // Invited (to the organization only); the group grants a role in Beta.
    t.admin.invite(&t.org, "sam@example.com", None, None).await;
    t.admin.ok(Method::PUT, &format!("/api/spaces/{}/members", t.beta), Some(json!({ "kind": "group", "principal": "analysts", "role": "editor" }))).await;
    let (status, to, cookie) = sso(s, &idp, claims(&idp, "sub-1", "sam@example.com", &["analysts"]), "idp").await;
    assert_eq!((status, to.as_str()), (303, "/w/abc"), "back where the sign-in started");
    let sam = Session { cookie, ..s.anonymous() };
    let (st, me) = sam.get("/api/me").await;
    assert_eq!(st, 200);
    assert_eq!(me["user"]["email"], "sam@example.com");
    assert_eq!(me["user"]["sign_in"], json!(["sso"]));
    assert_eq!(sam.get(&format!("/api/workbooks/{}", t.wb)).await.1["role"], "editor", "through the group");
    assert_eq!(sam.get(&format!("/api/workbooks/{}", t.wa)).await.0, 404);
    // Next sign-in without the group: the role is gone. The same subject is the same user,
    // even with another email.
    let (_, _, cookie) = sso(s, &idp, claims(&idp, "sub-1", "sam.renamed@example.com", &[]), "idp").await;
    let sam2 = Session { cookie, ..s.anonymous() };
    assert_eq!(sam2.get("/api/me").await.1["user"]["id"], me["user"]["id"]);
    assert_eq!(sam2.get(&format!("/api/workbooks/{}", t.wb)).await.0, 404, "group removed at the identity provider");

    // Refused: wrong audience, wrong issuer, expired, another nonce, a stranger's key, no signature.
    let mut cases = Vec::new();
    let base = || claims(&idp, "sub-2", "pat@example.com", &[]);
    t.admin.invite(&t.org, "pat@example.com", None, None).await;
    let mut c = base();
    c["aud"] = json!("someone-else");
    cases.push(("audience", c, "idp"));
    let mut c = base();
    c["iss"] = json!("http://127.0.0.1:1");
    cases.push(("issuer", c, "idp"));
    let mut c = base();
    c["exp"] = json!(alephgrid_server::auth::now_ms() / 1000 - 3600);
    cases.push(("expired", c, "idp"));
    // Time claims of the wrong JSON type are refused, not skipped (GHSA-h395-gr6q-cpjc).
    let mut c = base();
    c["exp"] = json!((alephgrid_server::auth::now_ms() / 1000 - 3600).to_string());
    cases.push(("expiry as text", c, "idp"));
    let mut c = base();
    c["nbf"] = json!(alephgrid_server::auth::now_ms() / 1000 + 3600);
    cases.push(("not yet valid", c, "idp"));
    let mut c = base();
    c["nbf"] = json!((alephgrid_server::auth::now_ms() / 1000 + 3600).to_string());
    cases.push(("not-before as text", c, "idp"));
    let mut c = base();
    c["nonce"] = json!("replayed");
    cases.push(("nonce", c, "idp"));
    let mut c = base();
    c["aud"] = json!([CLIENT_ID, "other"]);
    c["azp"] = json!("other");
    cases.push(("authorized party", c, "idp"));
    cases.push(("foreign key", base(), "other"));
    cases.push(("unsigned", base(), "none"));
    let mut c = base();
    c["email_verified"] = json!(false);
    cases.push(("unverified email", c, "idp"));
    let mut c = base();
    c["sub"] = json!("sub-3");
    c["email"] = json!("viewer@example.com");
    cases.push(("email of a password account", c, "idp"));
    for (what, c, signer) in cases {
        let (status, to, cookie) = sso(s, &idp, c, signer).await;
        assert_eq!(status, 303, "{what}");
        assert!(to.starts_with("/login?error="), "{what}: {to}");
        assert!(cookie.is_none(), "{what} must not sign in");
    }
    // The state is good once.
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let r = http.get(s.url("/api/auth/oidc/callback?code=x&state=never-issued")).send().await.unwrap();
    assert!(r.headers()["location"].to_str().unwrap().contains("expired"), "{:?}", r.headers());
    // A sign-in finishes only in the browser that started it: a callback link someone else
    // started (code and state of their own sign-in) signs no other browser in, whether it
    // has no sign-in cookie or the cookie of a sign-in of its own (login CSRF).
    let (q, flow) = start_sso(s, &idp).await;
    let code = grant(&idp, &q, base(), "idp");
    let (_, to, cookie) = callback(s, &code, &q["state"], None).await;
    assert!(to.starts_with("/login?error=") && cookie.is_none(), "no cookie: {to}");
    let (_, other) = start_sso(s, &idp).await;
    let (_, to, cookie) = callback(s, &code, &q["state"], Some(&format!("alephgrid_sso={other}"))).await;
    assert!(to.starts_with("/login?error=") && cookie.is_none(), "another browser's sign-in: {to}");
    let (_, to, cookie) = callback(s, &code, &q["state"], Some(&format!("alephgrid_sso={flow}x"))).await;
    assert!(to.starts_with("/login?error=") && cookie.is_none(), "a tampered cookie: {to}");
    // Starting sign-ins keeps nothing on the server, so anonymous starts cannot fill a table
    // and keep others from signing in.
    for _ in 0..50 {
        start_sso(s, &idp).await;
    }
    let (_, to, cookie) = sso(s, &idp, base(), "idp").await;
    assert_eq!(to, "/w/abc");
    assert!(cookie.is_some());
    // The valid one still works after all that.
    let (_, to, cookie) = sso(s, &idp, base(), "idp").await;
    assert_eq!(to, "/w/abc");
    assert!(cookie.is_some());
    // Only the server's own paths are followed afterwards.
    assert_eq!(alephgrid_server::auth::oidc::safe_next("//evil.example/x"), "/");
    assert_eq!(alephgrid_server::auth::oidc::safe_next("https://evil.example"), "/");
    assert_eq!(alephgrid_server::auth::oidc::safe_next("/w/1?x=2"), "/w/1?x=2");
    idp.task.abort();
    t.server.stop().await;
}

/// 7.10: changes, imports, exports, downloads and function publication are attributed to who
/// made them, filtered by workbook for admins, and survive a restart right after them.
#[tokio::test(flavor = "multi_thread")]
async fn changes_imports_exports_and_publication_are_audited() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let wa = t.wa.clone();
    let user = |s: &Session| format!("user:{}", s.user_id());
    // An import over HTTP: audited, and the workbook's history names the importer.
    let (s, v) = t.editor.send_bytes(Method::POST, &format!("/api/workbooks/{wa}/import?filename=more.csv"), csv()).await;
    assert_eq!(s, 200, "{v}");
    let mut editor = t.editor.ws(&wa).await.unwrap();
    let history = editor.ok("history", json!({ "after": 0, "limit": 100 })).await;
    let import = history.as_array().unwrap().iter().rev().find(|h| h["op"] == "import").unwrap().clone();
    assert_eq!(import["actor"], user(&t.editor).as_str());
    // A change, a function published and pinned.
    let view = editor.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    editor.ok("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "audited" }] })).await;
    editor.ok("publish_function", json!({ "definition": { "name": "TWICE", "kind": "formula", "arguments": ["x"], "source": "x*2", "documentation": "", "tests": [] } })).await;
    editor.ok("pin_functions", json!({ "pins": { "TWICE": 1 } })).await;
    // A viewer's refused change leaves nothing; their exports are recorded.
    let mut viewer = t.viewer.ws(&wa).await.unwrap();
    let vview = viewer.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    assert_eq!(viewer.code("edit", json!({ "view_id": vview, "edits": [{ "row": 0, "column": "s", "value": "x" }] })).await.as_deref(), Some("forbidden"));
    let export = viewer.ok("export_query", json!({ "sql": "SELECT * FROM t" })).await;
    assert_eq!(t.viewer.get(&format!("/api/workbooks/{wa}/downloads/{}", export["download"].as_str().unwrap())).await.0, 200);
    let spec = common::urlencode(&json!({ "table": "t" }).to_string());
    assert_eq!(t.viewer.get(&format!("/api/workbooks/{wa}/export?spec={spec}&format=csv")).await.0, 200);
    assert_eq!(t.viewer.get(&format!("/api/workbooks/{wa}/export.xlsx")).await.0, 200);
    // One last change, then stop at once: it is recorded all the same.
    editor.ok("edit", json!({ "view_id": view, "edits": [{ "row": 1, "column": "s", "value": "last" }] })).await;
    editor.close().await;
    viewer.close().await;
    let (org, admin_email) = (t.org.clone(), ADMIN_EMAIL);
    let (editor_actor, viewer_actor) = (user(&t.editor), user(&t.viewer));
    t.server.stop().await;
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.login(admin_email, ADMIN_PASSWORD).await.unwrap();
    let (s, events) = admin.get(&format!("/api/orgs/{org}/audit?workbook={wa}&limit=1000")).await;
    assert_eq!(s, 200, "{events}");
    let events = events.as_array().unwrap();
    assert!(events.iter().all(|e| e["workbook"] == wa.as_str()), "filtered by workbook");
    let of = |actor: &str, action: &str| events.iter().filter(|e| e["actor"] == actor && e["action"] == action).cloned().collect::<Vec<_>>();
    let imported = of(&editor_actor, "data_imported");
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0]["detail"]["file"], "more.csv");
    assert_eq!(imported[0]["space_id"], t.alpha.as_str());
    let changed = of(&editor_actor, "workbook_changed");
    let ops: Vec<&str> = changed.iter().rev().map(|e| e["detail"]["op"].as_str().unwrap()).collect();
    assert_eq!(ops, vec!["edit", "publish_function", "pin_functions", "edit"], "in order, the last one included");
    assert_eq!(of(&editor_actor, "function_published")[0]["detail"]["function"], "TWICE");
    assert_eq!(of(&editor_actor, "functions_pinned").len(), 1);
    assert!(of(&viewer_actor, "workbook_changed").is_empty(), "refused changes are not changes");
    let exported: BTreeSet<String> = of(&viewer_actor, "data_exported").iter().map(|e| e["detail"]["kind"].as_str().unwrap().to_string()).collect();
    assert_eq!(exported, ["query", "table", "xlsx"].into_iter().map(String::from).collect());
    assert_eq!(of(&viewer_actor, "export_downloaded").len(), 1);
    server.stop().await;
}

const SLOW_SQL: &str = "SELECT sum(i) AS s FROM range(100000000000) r(i)";

/// 7.07: per-space limits on storage, workbooks, bulk jobs and open workbooks, set by
/// organization admins over server defaults, and the usage they see.
#[tokio::test(flavor = "multi_thread")]
async fn space_quotas_limit_storage_workbooks_jobs_and_open_workbooks() {
    let dir = tempfile::tempdir().unwrap();
    let t = team_with(dir.path(), |c| c.quota.workbooks = Some(2)).await;
    let (alpha, beta, org) = (t.alpha.clone(), t.beta.clone(), t.org.clone());
    let quota = |space: &str, q: Value| {
        let (admin, space) = (t.admin.clone(), space.to_string());
        async move { admin.ok(Method::PUT, &format!("/api/spaces/{space}/quota"), Some(q)).await }
    };
    // Workbooks: the default of 2 (Alpha holds one).
    let new = |s: &Session, space: &str| {
        let (s, space) = (s.clone(), space.to_string());
        async move { s.post("/api/workbooks", json!({ "name": "n", "space": space })).await }
    };
    assert_eq!(new(&t.owner, &alpha).await.0, 200);
    let (s, v) = new(&t.owner, &alpha).await;
    assert_eq!(s, 507, "{v}");
    assert!(v["error"].as_str().unwrap().to_lowercase().contains("holds 2 workbooks,"), "{v}");
    // Owners cannot raise their own limits; organization admins can.
    assert_eq!(t.owner.send(Method::PUT, &format!("/api/spaces/{alpha}/quota"), Some(json!({ "workbooks": 10 }))).await.0, 403);
    assert_eq!(t.outsider.send(Method::PUT, &format!("/api/spaces/{alpha}/quota"), Some(json!({ "workbooks": 10 }))).await.0, 404);
    let u = quota(&alpha, json!({ "workbooks": 10 })).await;
    assert_eq!(u["limits"]["workbooks"], 10);
    assert_eq!(u["overrides"]["workbooks"], 10);
    assert_eq!(new(&t.owner, &alpha).await.0, 200);

    // Storage: over the limit, imports and bulk changes are refused and change nothing;
    // small edits still work, so people can make room.
    quota(&alpha, json!({ "workbooks": 10, "storage_bytes": 1 })).await;
    let (s, v) = t.editor.send_bytes(Method::POST, &format!("/api/workbooks/{}/import?filename=big.csv", t.wa), csv()).await;
    assert_eq!(s, 507, "{v}");
    let mut ws = t.editor.ws(&t.wa).await.unwrap();
    assert_eq!(ws.code("create_table_from_query", json!({ "name": "copy", "sql": "SELECT * FROM t" })).await.as_deref(), Some("quota"));
    // A data tool's result is a copy of the table too.
    assert_eq!(ws.code("apply_transform", json!({ "table": "t", "transform": { "kind": "trim", "column": "s" }, "name": "trimmed" })).await.as_deref(), Some("quota"));
    let tables: Vec<String> = ws.ok("tables", json!({})).await.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(tables, vec!["t"], "nothing was added");
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    ws.ok("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "still editable" }] })).await;
    assert_eq!(new(&t.owner, &alpha).await.0, 507, "no new workbooks either");
    quota(&alpha, json!({ "workbooks": 10 })).await;
    ws.ok("create_table_from_query", json!({ "name": "copy", "sql": "SELECT * FROM t" })).await;

    // Jobs: one bulk job at a time in Alpha; other spaces are not affected.
    quota(&alpha, json!({ "workbooks": 10, "jobs": 1 })).await;
    let slow = ws.send("query", json!({ "sql": SLOW_SQL })).await;
    let admin = t.admin.clone();
    let running = || {
        let admin = admin.clone();
        let (org, alpha) = (org.clone(), alpha.clone());
        async move {
            let (_, usage) = admin.get(&format!("/api/orgs/{org}/usage")).await;
            usage.as_array().unwrap().iter().find(|u| u["space"]["id"] == alpha.as_str()).unwrap()["jobs"].as_u64().unwrap()
        }
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while running().await == 0 {
        assert!(std::time::Instant::now() < deadline, "the slow query never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut other = t.viewer.ws(&t.wa).await.unwrap();
    assert_eq!(other.code("query", json!({ "sql": "SELECT 1" })).await.as_deref(), Some("quota"));
    other.ok("tables", json!({})).await;
    let mut beta_ws = t.admin.ws(&t.wb).await.unwrap();
    beta_ws.ok("query", json!({ "sql": "SELECT 1" })).await;
    ws.ok("cancel", json!({ "request": slow })).await;
    assert!(ws.reply(slow).await.unwrap()["ok"] == false);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while running().await > 0 {
        assert!(std::time::Instant::now() < deadline, "the job slot was not released");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    other.ok("query", json!({ "sql": "SELECT 1" })).await;

    // Open workbooks: Beta may have one open at a time.
    quota(&beta, json!({ "open_workbooks": 1 })).await;
    let (s, v) = new(&t.admin, &beta).await;
    assert_eq!(s, 429, "Beta's workbook is open: {v}");
    beta_ws.close().await;
    t.admin.ok(Method::POST, &format!("/api/workbooks/{}/runtime", t.wb), Some(json!({ "action": "stop" }))).await;
    let (s, v) = new(&t.admin, &beta).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.admin.get(&format!("/api/workbooks/{}", t.wb)).await;
    assert_eq!(s, 429, "the new one is open now: {v}");

    // Usage as admins see it.
    let (_, usage) = t.admin.get(&format!("/api/orgs/{org}/usage")).await;
    let a = usage.as_array().unwrap().iter().find(|u| u["space"]["id"] == alpha.as_str()).unwrap().clone();
    assert!(a["storage_bytes"].as_u64().unwrap() > 0);
    assert_eq!(a["workbooks"], 3);
    assert_eq!(a["limits"]["jobs"], 1);
    assert_eq!(t.owner.get(&format!("/api/orgs/{org}/usage")).await.0, 403);
    let (_, all) = t.admin.get("/api/admin/usage").await;
    assert_eq!(all["defaults"]["workbooks"], 2);
    let events = t.server.state.auth.store.audit_events(Some(&org), None, None, 1000).unwrap();
    assert!(events.iter().any(|e| e.action == "space_quota_changed" && e.space_id.as_deref() == Some(alpha.as_str())));
    for w in [ws, other] {
        w.close().await;
    }
    t.server.stop().await;
}

/// 7.11: a space library shares saved queries, views and function versions; publishing,
/// changing entries and using them need different permissions, and a space can keep
/// publishing to its owners.
#[tokio::test(flavor = "multi_thread")]
async fn space_libraries_share_saved_objects_with_distinct_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (alpha, wa) = (t.alpha.clone(), t.wa.clone());
    let lib = format!("/api/spaces/{alpha}/library");
    // The editor saves a query and a view and publishes them.
    let mut ed = t.editor.ws(&wa).await.unwrap();
    let q = ed.ok("save_query", json!({ "name": "Big", "sql": "SELECT n FROM t WHERE n > 1" })).await;
    let v = ed.ok("save_view", json!({ "name": "Desc", "spec": { "table": "t", "sort": [{ "column": "n", "desc": true }], "filters": [] } })).await;
    let published = t.editor.ok(Method::POST, &lib, Some(json!({ "workbook": wa, "kind": "query", "object": q["id"] }))).await;
    assert_eq!((published["name"].as_str(), published["latest"]["version"].as_u64()), (Some("Big"), Some(1)));
    assert_eq!(published["latest"]["payload"]["sql"], "SELECT n FROM t WHERE n > 1");
    let view_entry = t.editor.ok(Method::POST, &lib, Some(json!({ "workbook": wa, "kind": "view", "object": v["id"] }))).await;
    let entry = published["id"].as_str().unwrap().to_string();
    // Everyone in the space reads it; a viewer neither publishes nor copies it in.
    let (_, list) = t.viewer.get(&lib).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(t.viewer.post(&lib, json!({ "workbook": wa, "kind": "query", "object": q["id"] })).await.0, 403);
    assert_eq!(t.viewer.post(&format!("/api/workbooks/{wa}/library"), json!({ "entry": entry })).await.0, 403);
    assert_eq!(t.outsider.get(&lib).await.0, 404);
    // Another workbook of the space takes them in; the viewer runs the query there.
    let wa2 = t.editor.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "wa2", "space": alpha }))).await["id"].as_str().unwrap().to_string();
    t.editor.send_bytes(Method::POST, &format!("/api/workbooks/{wa2}/import?filename=t.csv"), csv()).await;
    let used = t.editor.ok(Method::POST, &format!("/api/workbooks/{wa2}/library"), Some(json!({ "entry": entry }))).await;
    assert_eq!(used["result"]["sql"], "SELECT n FROM t WHERE n > 1");
    t.editor.ok(Method::POST, &format!("/api/workbooks/{wa2}/library"), Some(json!({ "entry": view_entry["id"] }))).await;
    let mut viewer = t.viewer.ws(&wa2).await.unwrap();
    let saved = viewer.ok("saved_queries", json!({})).await;
    assert_eq!(saved[0]["name"], "Big");
    let rows = viewer.ok("query", json!({ "sql": saved[0]["sql"] })).await;
    assert_eq!(rows["rows"].as_array().unwrap().len(), 2, "{rows}");
    assert_eq!(viewer.ok("saved_views", json!({ "table": "t" })).await[0]["name"], "Desc");
    let history = viewer.ok("history", json!({ "after": 0, "limit": 100 })).await;
    let entry_use = history.as_array().unwrap().iter().find(|h| h["op"] == "use_library").unwrap().clone();
    assert_eq!(entry_use["actor"], format!("user:{}", t.editor.user_id()).as_str());
    // A new version; old versions stay usable.
    ed.ok("save_query", json!({ "saved": q["id"], "name": "Big", "sql": "SELECT n FROM t WHERE n > 2" })).await;
    let v2 = t.editor.ok(Method::POST, &lib, Some(json!({ "workbook": wa, "kind": "query", "object": q["id"] }))).await;
    assert_eq!((v2["id"].as_str(), v2["latest"]["version"].as_u64()), (Some(entry.as_str()), Some(2)));
    let (_, detail) = t.viewer.get(&format!("{lib}/{entry}")).await;
    assert_eq!(detail["versions"].as_array().unwrap().iter().map(|v| v["payload"]["sql"].as_str().unwrap()).collect::<Vec<_>>(), vec!["SELECT n FROM t WHERE n > 1", "SELECT n FROM t WHERE n > 2"]);
    let old = t.editor.ok(Method::POST, &format!("/api/workbooks/{wa2}/library"), Some(json!({ "entry": entry, "version": 1, "name": "Big v1" }))).await;
    assert_eq!(old["result"]["sql"], "SELECT n FROM t WHERE n > 1");
    // Publishing kept to owners: the editor's open connection follows at once.
    t.owner.ok(Method::PATCH, &format!("/api/spaces/{alpha}"), Some(json!({ "publish_role": "owner" }))).await;
    assert_eq!(t.editor.post(&lib, json!({ "workbook": wa, "kind": "query", "object": q["id"] })).await.0, 403);
    let fdef = json!({ "definition": { "name": "TRIPLE", "kind": "formula", "arguments": ["x"], "source": "x*3", "documentation": "", "tests": [] } });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ed.code("publish_function", fdef.clone()).await.as_deref() != Some("forbidden") {
        assert!(std::time::Instant::now() < deadline, "the editor's connection kept publishing");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ed.ok("save_query", json!({ "name": "Still editing", "sql": "SELECT 1" })).await;
    let mut owner = t.owner.ws(&wa).await.unwrap();
    owner.ok("publish_function", fdef.clone()).await;
    // Renaming and deleting follow the publish role too.
    assert_eq!(ed.code("rename_function", json!({ "name": "TRIPLE", "new_name": "THRICE" })).await.as_deref(), Some("forbidden"));
    assert_eq!(ed.code("delete_function", json!({ "name": "TRIPLE" })).await.as_deref(), Some("forbidden"));
    assert_eq!(owner.ok("rename_function", json!({ "name": "TRIPLE", "new_name": "THRICE" })).await["name"], "THRICE");
    owner.ok("delete_function", json!({ "name": "THRICE" })).await;
    owner.ok("publish_function", fdef.clone()).await;
    let f = t.owner.ok(Method::POST, &lib, Some(json!({ "workbook": wa, "kind": "function", "object": "TRIPLE" }))).await;
    assert_eq!(f["latest"]["payload"]["definition"]["source"], "x*3");
    assert_eq!(t.editor.post(&format!("/api/workbooks/{wa2}/library"), json!({ "entry": f["id"] })).await.0, 403, "a function becomes a published version");
    t.owner.ok(Method::POST, &format!("/api/workbooks/{wa2}/library"), Some(json!({ "entry": f["id"] }))).await;
    assert_eq!(viewer.ok("functions", json!({})).await[0]["name"], "TRIPLE");
    // Changing entries: their publisher or an owner.
    assert_eq!(t.viewer.send(Method::PATCH, &format!("{lib}/{entry}"), Some(json!({ "name": "Mine" }))).await.0, 403);
    t.editor.ok(Method::PATCH, &format!("{lib}/{entry}"), Some(json!({ "name": "Bigger" }))).await;
    t.owner.ok(Method::PATCH, &format!("{lib}/{}", view_entry["id"].as_str().unwrap()), Some(json!({ "retired": true }))).await;
    let names: Vec<String> = t.viewer.get(&lib).await.1.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, vec!["TRIPLE", "Bigger"]);
    assert_eq!(t.editor.post(&format!("/api/workbooks/{wa2}/library"), json!({ "entry": view_entry["id"] })).await.0, 400, "retired");
    // Libraries do not cross spaces.
    let (s, v) = t.admin.post(&lib, json!({ "workbook": t.wb, "kind": "query", "object": "x" })).await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(t.admin.post(&format!("/api/workbooks/{}/library", t.wb), json!({ "entry": entry })).await.0, 404);
    t.server.state.auth.flush_audit();
    let events = t.server.state.auth.store.audit_events(Some(&t.org), None, None, 1000).unwrap();
    for action in ["library_published", "library_used", "library_changed", "space_publish_role_changed"] {
        assert!(events.iter().any(|e| e.action == action), "{action}");
    }
    for w in [ed, viewer, owner] {
        w.close().await;
    }
    t.server.stop().await;
}

/// A service token made as `editor` before tokens became read-only, written straight into the
/// store (the API no longer makes one).
fn old_editor_token(t: &Team, id: &str) -> Session {
    let secret = format!("{id}-secret");
    let h = t.server.state.auth.store.hash(&secret);
    t.server.state.auth.store.create_token(id, &h, "old ci", &t.alpha, alephgrid_server::auth::SpaceRole::Editor, "test", alephgrid_server::auth::now_ms() + 86_400_000).unwrap();
    t.server.bearer(&format!("agt_{id}_{secret}"))
}

/// EA.2: service tokens only read, and only people decide on what agents propose. A token
/// made as `editor` earlier acts as a viewer on every path: HTTP, WebSocket and the decide
/// endpoint. Other `Authorization` schemes are refused instead of falling back to the cookie.
#[tokio::test(flavor = "multi_thread")]
async fn service_tokens_never_write_and_only_people_decide() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let alpha = t.alpha.clone();
    let (s, v) = t.owner.post(&format!("/api/spaces/{alpha}/tokens"), json!({ "name": "ci", "role": "editor", "days": 1 })).await;
    assert_eq!(s, 400, "the API makes only read-only tokens: {v}");
    let token = old_editor_token(&t, "feedface00000000");
    assert_eq!(token.get("/api/me").await.1["token"]["role"], "viewer");
    let (_, list) = t.owner.get(&format!("/api/spaces/{alpha}/tokens")).await;
    let listed = list.as_array().unwrap().iter().find(|x| x["id"] == "feedface00000000").cloned().unwrap();
    assert_eq!(listed["role"], "viewer", "listed with the role it acts with: {listed}");
    // Reads still work; writes are refused over the WebSocket and over HTTP.
    assert_eq!(token.get(&format!("/api/workbooks/{}", t.wa)).await.0, 200);
    let mut ws = token.ws(&t.wa).await.unwrap();
    assert_eq!(ws.hello["role"], "viewer");
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    assert_eq!(ws.code("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "q" }] })).await.as_deref(), Some("forbidden"));
    assert_eq!(token.send(Method::DELETE, &format!("/api/workbooks/{}", t.wa), None).await.0, 403);
    // Deciding needs a person: a token is refused before anything is looked up.
    let (s, v) = token.post("/api/agents/none/proposals/none", json!({ "approve": true })).await;
    assert_eq!(s, 403, "{v}");
    // The scheme is case-insensitive; any other scheme is refused, never answered from the cookie.
    let lower = t.server.bearer("unused");
    let res = lower.http.get(lower.url("/api/me")).header("authorization", "bearer agt_feedface00000000_feedface00000000-secret").send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let cookie = t.owner.cookie.clone().unwrap();
    let res = lower
        .http
        .get(lower.url("/api/me"))
        .header("cookie", format!("{}={cookie}", alephgrid_server::auth::SESSION_COOKIE))
        .header("authorization", "Basic b3duZXI6cGFzc3dvcmQ=")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 401, "a Basic header does not fall back to the session cookie");
    t.server.stop().await;
}

/// EA.2, `--legacy-writing-tokens`: tokens made as `editor` keep writing for one release, and
/// each change is recorded as unreviewed automation. They still cannot decide.
#[tokio::test(flavor = "multi_thread")]
async fn legacy_writing_tokens_write_as_labelled_unreviewed_automation() {
    let dir = tempfile::tempdir().unwrap();
    let t = team_with(dir.path(), |c| c.auth.legacy_writing_tokens = true).await;
    let made = t.owner.ok(Method::POST, &format!("/api/spaces/{}/tokens", t.alpha), Some(json!({ "name": "ci", "role": "editor", "days": 1 }))).await;
    let token = t.server.bearer(made["secret"].as_str().unwrap());
    let mut ws = token.ws(&t.wa).await.unwrap();
    assert_eq!(ws.hello["role"], "editor");
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    ws.ok("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "q" }] })).await;
    let (s, _) = token.post("/api/agents/none/proposals/none", json!({ "approve": true })).await;
    assert_eq!(s, 403, "even a writing token never decides");
    t.server.state.auth.flush_audit();
    let events = t.server.state.auth.store.audit_events(Some(&t.org), None, None, 1000).unwrap();
    let change = events.iter().find(|e| e.action == "workbook_changed" && e.actor.starts_with("token:")).unwrap_or_else(|| panic!("no token change in {events:?}"));
    assert_eq!(change.detail["unreviewed_automation"], true, "{:?}", change.detail);
    let person = events.iter().find(|e| e.action == "workbook_changed" && e.actor.starts_with("user:"));
    assert!(person.is_none_or(|e| e.detail.get("unreviewed_automation").is_none()));
    t.server.stop().await;
}

/// EA.2.4–2.5, gate G-K: with `--auth local`, only the holder of the local session changes
/// data or decides; other loopback clients read. A launch ticket works once.
#[tokio::test(flavor = "multi_thread")]
async fn local_mode_changes_need_the_local_session() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("w").await;
    let (s, v) = server.upload(&wb, "t.csv", csv()).await;
    assert_eq!(s, 200, "{v}");
    let reader = server.anonymous();
    assert_eq!(reader.get("/api/me").await.1["kind"], "local_reader");
    assert_eq!(reader.get(&format!("/api/workbooks/{wb}")).await.0, 200, "reads stay open on loopback");
    assert_eq!(reader.post("/api/workbooks", json!({ "name": "x" })).await.0, 403);
    assert_eq!(reader.send(Method::DELETE, &format!("/api/workbooks/{wb}"), None).await.0, 403);
    assert_eq!(reader.post("/api/agents", json!({ "name": "a", "days": 1 })).await.0, 403, "no agent connections without the session");
    let spaces = reader.get("/api/spaces").await.1;
    assert_eq!(reader.post("/api/spaces", json!({ "name": "probe" })).await.0, 403, "no spaces without the session");
    assert_eq!(reader.get("/api/spaces").await.1, spaces);
    assert_eq!(server.send(Method::POST, "/api/spaces", Some(json!({ "name": "Mine" }))).await.0, 200, "the session holder may");
    let (s, _) = reader.post("/api/agents/none/proposals/none", json!({ "approve": true })).await;
    assert_eq!(s, 403, "no decisions without the session");
    let mut ws = reader.ws(&wb).await.unwrap();
    assert_eq!(ws.hello["role"], "viewer");
    let view = ws.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    assert_eq!(ws.code("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "q" }] })).await.as_deref(), Some("forbidden"));
    // The session holder writes, over HTTP and the WebSocket.
    let mut owner = server.ws(&wb).await;
    assert_eq!(owner.hello["role"], "owner");
    let view = owner.ok("open_view", json!({ "spec": { "table": "t" } })).await["view_id"].as_u64().unwrap();
    owner.ok("edit", json!({ "view_id": view, "edits": [{ "row": 0, "column": "s", "value": "q" }] })).await;
    // A ticket redeems once; a forged one never.
    let local = server.state.auth.local.as_ref().unwrap();
    let ticket = local.mint();
    let (s, v) = reader.post("/api/auth/local/redeem", json!({ "ticket": ticket })).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["secret"].is_string());
    assert_eq!(reader.post("/api/auth/local/redeem", json!({ "ticket": ticket })).await.0, 403);
    assert_eq!(reader.post("/api/auth/local/redeem", json!({ "ticket": "1.2.3" })).await.0, 403);
    server.stop().await;
}

/// Track D2: an auditor reads a space's workbooks, history, changesets, checks, locks and rules,
/// and exports an evidence pack that verifies offline; it changes, decides and configures
/// nothing, and other spaces stay not found. Viewers and editors do not export evidence.
#[tokio::test(flavor = "multi_thread")]
async fn auditors_read_and_export_evidence_but_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (wa, wb, alpha, beta, org) = (t.wa.clone(), t.wb.clone(), t.alpha.clone(), t.beta.clone(), t.org.clone());
    let code = t.admin.invite(&org, "auditor@example.com", Some(&alpha), Some("auditor")).await;
    let auditor = t.server.accept(&code, "auditor", PASSWORD).await;
    let (_, list) = auditor.get("/api/workbooks").await;
    assert_eq!(list.as_array().unwrap().iter().map(|w| w["role"].clone()).collect::<Vec<_>>(), vec![json!("auditor")]);
    for path in [
        format!("/api/workbooks/{wa}"),
        format!("/api/workbooks/{wa}/changesets"),
        format!("/api/workbooks/{wa}/checks"),
        format!("/api/workbooks/{wa}/locks"),
        format!("/api/spaces/{alpha}/members"),
        format!("/api/spaces/{alpha}/policy"),
    ] {
        let (s, v) = auditor.get(&path).await;
        assert_eq!(s, 200, "an auditor reads {path}: {v}");
    }
    let refused: Vec<(Method, String, Option<Value>)> = vec![
        (Method::PATCH, format!("/api/workbooks/{wa}"), Some(json!({ "name": "renamed" }))),
        (Method::DELETE, format!("/api/workbooks/{wa}"), None),
        (Method::POST, format!("/api/workbooks/{wa}/duplicate"), None),
        (Method::POST, "/api/workbooks".into(), Some(json!({ "name": "new", "space": alpha }))),
        (Method::PUT, format!("/api/workbooks/{wa}/descriptions"), Some(json!([]))),
        (Method::POST, format!("/api/workbooks/{wa}/checks"), Some(json!({ "name": "c", "sql": "SELECT true AS ok" }))),
        (Method::POST, format!("/api/workbooks/{wa}/locks"), Some(json!({ "table": "t", "date_column": "n", "through": "2024-01-31" }))),
        (Method::PUT, format!("/api/spaces/{alpha}/policy"), Some(json!({ "rules": [] }))),
        (Method::POST, format!("/api/workbooks/{wa}/changesets/none/decide"), Some(json!({ "approve": true }))),
        (Method::POST, format!("/api/workbooks/{wa}/changesets/none/revert"), None),
        (Method::POST, "/api/agents".into(), Some(json!({ "name": "agent", "days": 1, "space": alpha }))),
        (Method::POST, format!("/api/spaces/{alpha}/tokens"), Some(json!({ "name": "t", "role": "viewer", "days": 1 }))),
        (Method::PUT, format!("/api/spaces/{alpha}/members"), Some(json!({ "kind": "group", "principal": "analysts", "role": "viewer" }))),
        (Method::PATCH, format!("/api/spaces/{alpha}"), Some(json!({ "name": "Renamed" }))),
        (Method::GET, "/api/admin/controls".into(), None),
        (Method::GET, format!("/api/orgs/{org}/controls"), None),
    ];
    for (method, path, body) in refused {
        let (s, v) = auditor.send(method.clone(), &path, body).await;
        assert_eq!(s, 403, "an auditor may not {method} {path}: {v}");
    }
    for path in [format!("/api/workbooks/{wb}"), format!("/api/workbooks/{wb}/evidence"), format!("/api/spaces/{beta}/evidence")] {
        let (s, v) = auditor.get(&path).await;
        assert_eq!(s, 404, "another space's {path} is not found: {v}");
    }
    for (who, s) in [("viewer", &t.viewer), ("editor", &t.editor)] {
        assert_eq!(s.get(&format!("/api/workbooks/{wa}/evidence")).await.0, 403, "a {who} does not export evidence");
    }
    // The owner cannot make the auditor a deciding role, an approval rule's role or a token role.
    assert_eq!(t.owner.send(Method::PATCH, &format!("/api/spaces/{alpha}"), Some(json!({ "decide_role": "auditor" }))).await.0, 400);
    assert_eq!(t.owner.send(Method::POST, &format!("/api/spaces/{alpha}/tokens"), Some(json!({ "name": "t", "role": "auditor", "days": 1 }))).await.0, 400);
    // Over the WebSocket, reads work and changes are refused.
    let mut ws = auditor.ws(&wa).await.unwrap();
    assert!(ws.call("tables", json!({})).await.is_ok());
    let e = ws.call("sheet_create", json!({ "name": "Nope" })).await.unwrap_err();
    assert!(e.contains("permission"), "{e}");
    ws.close().await;

    // Receipts in the period, so the pack's run of receipts must rebuild the log's root (their
    // leaves are v2, with salted ids).
    for actor in ["user:u1", "agent:a1"] {
        let r = t.server.state.auth.receipt("change", Some(&alpha), Some(&wa), actor, json!({ "changeset": "cs_pack", "state": "applied" })).unwrap();
        assert!(r.id_salt.is_some());
    }

    // The space's pack downloads and verifies offline; a changed file is caught.
    let res = auditor
        .http
        .get(auditor.url(&format!("/api/spaces/{alpha}/evidence")))
        .header("Cookie", format!("alephgrid_session={}", auditor.cookie.clone().unwrap()))
        .header("Origin", format!("http://{}", auditor.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(res.headers()["content-type"], "application/zip");
    assert!(res.headers().contains_key("x-alephgrid-receipt"), "exporting leaves a receipt");
    let pack = dir.path().join("pack.zip");
    std::fs::write(&pack, res.bytes().await.unwrap()).unwrap();
    let report = alephgrid_server::governance::evidence::verify_pack(&pack, None).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(report.files >= 8, "{report:?}");
    let unzipped = dir.path().join("pack");
    zip::ZipArchive::new(std::fs::File::open(&pack).unwrap()).unwrap().extract(&unzipped).unwrap();
    for f in ["README.md", "manifest.json", "manifest.sig.json", "keys/receipts.pub.json", "decisions.json", "policy/approval_rules.json", "verify_receipts.py"] {
        assert!(unzipped.join(f).is_file(), "the pack holds {f}");
    }
    assert!(unzipped.join("changesets").join(format!("{wa}.json")).is_file());
    assert!(!unzipped.join("changesets").join(format!("{wb}.json")).exists(), "nothing of another space");
    // The pack's own Python checker agrees, the receipt log included (v2 leaves, salted ids).
    if let Ok(out) = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" }).arg("verify_receipts.py").current_dir(&unzipped).output() {
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "verify_receipts.py: {text}{}", String::from_utf8_lossy(&out.stderr));
        assert!(text.contains("the log's checkpoint rebuilt from them"), "{text}");
    } else {
        eprintln!("skipped verify_receipts.py: python3 is not installed");
    }
    std::fs::write(unzipped.join("decisions.json"), b"{}").unwrap();
    let tampered = alephgrid_server::governance::evidence::verify_pack(&unzipped, None).unwrap();
    assert!(tampered.problems.iter().any(|p| p.contains("decisions.json")), "{:?}", tampered.problems);
    // Exporting is audited for the organization's admins.
    let (_, audit) = t.admin.get(&format!("/api/orgs/{org}/audit?limit=20")).await;
    assert!(audit.as_array().unwrap().iter().any(|e| e["action"] == "evidence_exported"), "{audit}");
    t.server.stop().await;
}

/// The assurance report is for the space's owners and auditors: anyone else, members of the
/// space included, gets "not found". It downloads as signed HTML that verifies offline, and
/// making it leaves a receipt.
#[tokio::test(flavor = "multi_thread")]
async fn assurance_report_is_for_owners_and_auditors() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (alpha, beta, org) = (t.alpha.clone(), t.beta.clone(), t.org.clone());
    let code = t.admin.invite(&org, "auditor@example.com", Some(&alpha), Some("auditor")).await;
    let auditor = t.server.accept(&code, "auditor", PASSWORD).await;
    let path = format!("/api/spaces/{alpha}/assurance");
    for (who, s) in [("viewer", &t.viewer), ("editor", &t.editor)] {
        assert_eq!(s.get(&path).await.0, 404, "a {who} gets not found");
    }
    assert_eq!(auditor.get(&format!("/api/spaces/{beta}/assurance")).await.0, 404, "another space is not found");
    assert_eq!(auditor.get("/api/spaces/sp_none/assurance").await.0, 404);
    let res = auditor
        .http
        .get(auditor.url(&format!("{path}?origin=https://grid.example.com")))
        .header("Cookie", format!("alephgrid_session={}", auditor.cookie.clone().unwrap()))
        .header("Origin", format!("http://{}", auditor.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(res.headers()["content-type"], "text/html; charset=utf-8");
    assert!(res.headers()["content-disposition"].to_str().unwrap().starts_with("attachment"));
    assert!(res.headers().contains_key("x-alephgrid-receipt"), "making it leaves a receipt");
    let html = res.text().await.unwrap();
    let c = alephgrid_server::governance::assurance::verify_html(&html, None).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!((c.signatures, c.space.as_str()), (2, alpha.as_str()));
    let (_, key) = t.owner.get("/.well-known/alephgrid/evidence.pub").await;
    assert!(alephgrid_server::governance::assurance::verify_html(&html, Some(&key)).unwrap().problems.is_empty());
    assert_eq!(t.owner.get(&format!("{path}?from=10&to=5")).await.0, 400);
    t.server.stop().await;
}

/// `alephgrid assurance report --data-dir`: the same report from a stopped server's data
/// directory, signed with the same evidence key, and recorded. While the server runs, it is
/// refused and nothing is opened.
#[tokio::test(flavor = "multi_thread")]
async fn assurance_report_from_a_stopped_servers_data_directory() {
    use alephgrid_server::governance::assurance;
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let alpha = t.alpha.clone();
    let (_, key) = t.owner.get("/.well-known/alephgrid/evidence.pub").await;
    let config = || {
        let mut c = alephgrid_server::state::Config::new(dir.path());
        c.auth.mode = alephgrid_server::auth::AuthMode::Accounts;
        c.memory_budget = Some(1 << 30);
        c.threads = Some(2);
        c.temp_budget = Some(4 << 30);
        c.disk_reserve = 0;
        c
    };
    let (from, to) = (0, 4_000_000_000_000);
    let e = assurance::report_offline(config(), &alpha, from, to, None).await.err().expect("refused while the server runs");
    assert!(format!("{e:#}").contains("a server is running"), "{e:#}");
    t.server.stop().await;

    let e = assurance::report_offline(config(), "sp_none", from, to, None).await.err().expect("an unknown space");
    assert!(format!("{e:#}").contains("not found"), "{e:#}");
    let made = assurance::report_offline(config(), &alpha, from, to, Some("https://grid.example.com".into())).await.unwrap();
    assert!(made.receipt.is_some(), "making it leaves a receipt");
    let c = assurance::verify_html(&made.html, Some(&key)).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!((c.signatures, c.space.as_str(), c.self_keyed), (2, alpha.as_str(), false));
    assert!(made.html.contains("Witnesses: not configured.") && made.html.contains("Anchors: not configured."));
    assert!(!made.html.contains("href=\"/verify/r/"), "links carry the given origin");
}

/// ADBC: off without the operator's list; then only an administrator adds a connection, no
/// request carries a path, and the address rule and the "not found" rule hold.
#[tokio::test(flavor = "multi_thread")]
async fn adbc_connections_need_an_allowed_driver_and_an_administrator() {
    use alephgrid_server::governance::adbc;
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let admin = &t.admin;
    let settings = |driver: &str, host: &str| json!({ "name": "wh", "config": { "kind": "adbc", "driver": driver, "host": host, "database": "d", "user": "u" }, "secret": { "secret": "hunter2-hunter2" } });
    let made = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Admin space" }))).await;
    let space = made["id"].as_str().unwrap().to_string();
    let (create, test) = (format!("/api/spaces/{space}/lake"), format!("/api/spaces/{space}/lake/test"));

    let (_, config) = admin.get("/api/config").await;
    assert_eq!(config["adbc_drivers"], json!([]));
    assert!(!config["features"].to_string().contains("adbc"));
    let (status, v) = admin.post(&create, settings("main", "db.example.com")).await;
    assert_eq!(status, 400, "off by default: {v}");

    let library = dir.path().join("libdriver.so");
    std::fs::write(&library, "").unwrap();
    adbc::allow(adbc::parse_drivers(&[format!("main=postgresql:{}", library.display())]).unwrap());
    let (_, config) = admin.get("/api/config").await;
    assert_eq!(config["adbc_drivers"], json!([{ "name": "main", "protocol": "postgresql" }]));
    assert!(!config.to_string().contains("libdriver"), "the path is not announced");

    for path in [format!("/api/spaces/{}/lake", t.alpha), format!("/api/spaces/{}/lake/test", t.alpha)] {
        assert_eq!(t.outsider.post(&path, settings("main", "db.example.com")).await.0, 404);
        assert_eq!(t.editor.post(&path, settings("main", "db.example.com")).await.0, 403);
        let (status, v) = t.owner.post(&path, settings("main", "db.example.com")).await;
        assert_eq!(status, 403, "an owner who is not an administrator: {v}");
    }
    for path in [&create, &test] {
        let (status, v) = admin.post(path, settings(&library.to_string_lossy(), "db.example.com")).await;
        assert_eq!(status, 400, "a path is not a driver's name: {v}");
        for host in ["127.0.0.1", "10.0.0.5", "169.254.169.254"] {
            let (status, v) = admin.post(path, settings("main", host)).await;
            assert!(status == 400 && v.to_string().contains("private, loopback or link-local"), "{host}: {v}");
            assert!(!v.to_string().contains("hunter2"), "{v}");
        }
    }
    assert_eq!(admin.get(&create).await.1, json!([]), "nothing was stored");
    adbc::allow(vec![]);
}

/// Trying a connection's settings and previewing a source: owners and editors only, people
/// only, nothing stored, and no address of a private network from a server with accounts.
#[tokio::test(flavor = "multi_thread")]
async fn testing_and_previewing_a_source_need_their_roles_and_reach_no_private_address() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let path = format!("/api/spaces/{}/lake/test", t.alpha);
    let settings = |host: &str| json!({ "config": { "kind": "postgres", "host": host, "database": "d", "user": "u" }, "secret": { "secret": "hunter2-hunter2" } });
    assert_eq!(t.outsider.post(&path, settings("127.0.0.1")).await.0, 404, "a space one cannot see is not there");
    for who in [&t.viewer, &t.editor] {
        assert_eq!(who.post(&path, settings("127.0.0.1")).await.0, 403);
    }
    for host in ["127.0.0.1", "localhost", "::1", "10.0.0.5", "169.254.169.254", "::ffff:127.0.0.1"] {
        let (status, v) = t.owner.post(&path, settings(host)).await;
        assert_eq!(status, 400, "{host}: {v}");
        assert!(v.to_string().contains("private, loopback or link-local"), "{host}: {v}");
        assert!(!v.to_string().contains("hunter2"), "{v}");
    }
    let (status, _) = t.owner.post(&path, settings("postgres://db.example.com")).await;
    assert_eq!(status, 400, "structured fields only");
    // Another person, so that the limit per minute is not what refuses.
    for kind in ["mysql", "redshift"] {
        for host in ["127.0.0.1", "10.0.0.5", "169.254.169.254", "::ffff:127.0.0.1"] {
            let body = json!({ "config": { "kind": kind, "host": host, "database": "d", "user": "u" }, "secret": { "secret": "hunter2-hunter2" } });
            let (status, v) = t.admin.post(&path, body).await;
            assert_eq!(status, 400, "{kind} {host}: {v}");
            assert!(v.to_string().contains("private, loopback or link-local"), "{kind} {host}: {v}");
            assert!(!v.to_string().contains("hunter2"), "{v}");
        }
    }
    assert_eq!(t.owner.get(&format!("/api/spaces/{}/lake", t.alpha)).await.1, json!([]), "nothing was stored");

    let preview = format!("/api/workbooks/{}/sources/preview", t.wa);
    let body = json!({ "connection": "nope", "schema": "public", "table": "orders" });
    assert_eq!(t.outsider.post(&preview, body.clone()).await.0, 404);
    assert_eq!(t.viewer.post(&preview, body.clone()).await.0, 403);
    assert_eq!(t.editor.post(&preview, body).await.0, 404, "no such connection in this space");
    for bad in [json!({ "connection": "nope", "schema": "public" }), json!({ "connection": "nope", "schema": "public", "table": "t", "query": "SELECT 1" })] {
        assert_eq!(t.editor.post(&preview, bad).await.0, 400, "a table or a query, not both or neither");
    }
}

/// A connection that reads with the server's own AWS identity or from its disk: nobody without
/// the operator's flag, and then only an administrator of the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_does_not_borrow_the_servers_identity() {
    use alephgrid_server::governance::lake::ALLOW_SERVER_IDENTITY;
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (create, test) = (format!("/api/spaces/{}/lake", t.alpha), format!("/api/spaces/{}/lake/test", t.alpha));
    let configs = [
        json!({ "kind": "s3", "region": "us-east-1", "bucket": "b", "prefix": "", "auth": "credential_chain" }),
        json!({ "kind": "iceberg_rest", "uri": "https://c.example.com", "warehouse": "w", "region": "us-east-1", "auth": "credential_chain" }),
        json!({ "kind": "iceberg_rest", "uri": "https://c.example.com", "warehouse": "w", "region": "us-east-1", "auth": "token", "endpoint_type": "glue" }),
        json!({ "kind": "lance", "uri": "s3://b/x", "region": "us-east-1", "auth": "credential_chain" }),
        json!({ "kind": "lance", "uri": "/etc", "region": "", "auth": "static" }),
        json!({ "kind": "athena", "region": "us-east-1", "workgroup": "w", "catalog": "c", "database": "d", "auth": "credential_chain" }),
    ];
    let body = |c: &Value| json!({ "name": "x", "config": c });
    for c in &configs {
        for path in [&create, &test] {
            let (s, v) = t.owner.post(path, body(c)).await;
            assert!(s == 403 && v.to_string().contains("administrator of this server"), "{c}: {s} {v}");
        }
        let (s, v) = t.admin.post(&create, body(c)).await;
        assert!(s == 403 && v.to_string().contains("--allow-lake-server-identity"), "{c}: {s} {v}");
    }
    assert_eq!(t.owner.get(&create).await.1, json!([]), "nothing was stored");
    ALLOW_SERVER_IDENTITY.store(true, std::sync::atomic::Ordering::Relaxed);
    let (owner, admin) = (t.owner.post(&create, body(&configs[0])).await, t.admin.post(&create, body(&configs[0])).await);
    ALLOW_SERVER_IDENTITY.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(owner.0, 403, "{}", owner.1);
    assert_eq!(admin.0, 200, "{}", admin.1);
    // With the flag gone, the stored one reads nothing.
    let (s, v) = t.admin.post(&format!("{create}/{}/test", admin.1["id"].as_str().unwrap()), json!({})).await;
    assert_eq!(s, 403, "{v}");
}

/// One person cannot make the server call many names in a row.
#[tokio::test(flavor = "multi_thread")]
async fn trying_connections_is_limited_per_person() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let path = format!("/api/spaces/{}/lake/test", t.alpha);
    let body = json!({ "config": { "kind": "postgres", "host": "127.0.0.1", "database": "d", "user": "u" }, "secret": { "secret": "x" } });
    for _ in 0..10 {
        assert_eq!(t.owner.post(&path, body.clone()).await.0, 400);
    }
    let (s, v) = t.owner.post(&path, body.clone()).await;
    assert!(s == 429 && v["error"].as_str().unwrap().contains("Try again in"), "{s} {v}");
    assert_eq!(t.admin.post(&path, body).await.0, 400, "another person has their own count");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_says_which_groups_of_screens_to_show() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    assert_eq!(server.get("/api/config").await.1["features"], json!([]), "none unless the operator asks");
    let dir = tempfile::tempdir().unwrap();
    let on = alephgrid_server::state::parse_features(&["Review".into(), " warehouses ".into()]).unwrap();
    let server = TestServer::start_with(dir.path(), |c| c.features = on).await;
    assert_eq!(server.get("/api/config").await.1["features"], json!(["review", "warehouses"]));
    assert_eq!(alephgrid_server::state::parse_features(&["all".into()]).unwrap(), ["review", "governance", "warehouses", "teams"]);
    assert!(alephgrid_server::state::parse_features(&["reviews".into()]).unwrap_err().to_string().contains("reviews"));
}

/// A lock is the owner's to take off. An editor cannot carry the workbook into a space of
/// their own to do it there: taking a workbook out of a space is for its owners.
#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_moves_a_workbook_out_of_a_space() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (wa, alpha) = (t.wa.clone(), t.alpha.clone());
    let path = format!("/api/workbooks/{wa}");
    let mut ws = t.owner.ws(&wa).await.unwrap();
    ws.ok("create_table_from_query", json!({ "name": "days", "sql": "SELECT DATE '2024-01-01' + i::INTEGER AS d, i AS n FROM range(40) r(i)" })).await;
    let lock = t.owner.ok(Method::POST, &format!("{path}/locks"), Some(json!({ "table": "days", "date_column": "d", "through": "2024-01-31" }))).await;
    let lock_path = format!("{path}/locks/{}", lock["id"].as_str().unwrap());
    assert_eq!(t.editor.send(Method::DELETE, &lock_path, None).await.0, 403);

    // The editor owns a space, which any member of the organization can make.
    let own = t.editor.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Mine" }))).await["id"].as_str().unwrap().to_string();
    let (s, v) = t.editor.send(Method::PATCH, &path, Some(json!({ "name": "taken", "space": own }))).await;
    assert_eq!(s, 403, "{v}");
    let meta = t.owner.ok(Method::GET, &path, None).await;
    assert_eq!((&meta["workbook"]["space"], &meta["workbook"]["name"]), (&json!(alpha), &json!("wa")), "nothing of a refused change is kept");
    assert_eq!(t.editor.send(Method::DELETE, &lock_path, None).await.0, 403);

    // What an editor may do stays: rename in place, and move out of a space they own.
    t.editor.ok(Method::PATCH, &path, Some(json!({ "name": "renamed", "space": alpha }))).await;
    let mine = t.editor.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "mine", "space": own }))).await["id"].as_str().unwrap().to_string();
    t.editor.ok(Method::PATCH, &format!("/api/workbooks/{mine}"), Some(json!({ "space": alpha }))).await;

    // An owner moves it, with its lock, to where they may add workbooks.
    let other = t.owner.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Archive" }))).await["id"].as_str().unwrap().to_string();
    t.owner.ok(Method::PATCH, &path, Some(json!({ "space": other }))).await;
    assert_eq!(t.owner.ok(Method::GET, &format!("{path}/locks"), None).await[0]["id"], lock["id"]);
    t.server.stop().await;
}

/// A publish proposal uses the lake connection of the space it was made in. Once the workbook
/// is in another space, nobody there can spend that space's credential by deciding on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_publish_proposal_does_not_follow_a_workbook_to_another_space() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let config = json!({ "kind": "iceberg_rest", "uri": "https://9.9.9.9", "warehouse": "main", "auth": "token" });
    let lake = t.owner.ok(Method::POST, &format!("/api/spaces/{}/lake", t.alpha), Some(json!({ "name": "lake", "config": config, "secret": { "token": "dummy" } }))).await;
    t.owner.ok(Method::POST, "/api/agents", Some(json!({ "name": "agent", "days": 1, "space": t.alpha }))).await;
    let agent = t.owner.ok(Method::GET, "/api/agents", None).await[0]["id"].as_str().unwrap().to_string();
    let conn = t.server.state.auth.store.agent(&agent).unwrap().unwrap().0;
    let made = alephgrid_server::governance::publish::propose(&t.server.state, &conn, &t.wa, "t", lake["id"].as_str().unwrap(), "staging.t", "main.t", "Publish t").await.unwrap();
    let path = format!("/api/publish/{}", made["proposal"].as_str().unwrap());
    // Promoting before staging is a conflict: it got past every check of who may decide, and
    // no job runs.
    let promote = json!({ "action": "promote" });
    assert_eq!(t.owner.post(&path, promote.clone()).await.0, 409);

    // The person who moves it owns both spaces, and still cannot decide on it there.
    let other = t.owner.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Other" }))).await["id"].as_str().unwrap().to_string();
    let workbook = format!("/api/workbooks/{}", t.wa);
    t.owner.ok(Method::PATCH, &workbook, Some(json!({ "space": other }))).await;
    for action in ["promote", "approve", "reject"] {
        let (s, v) = t.owner.post(&path, json!({ "action": action })).await;
        assert_eq!(s, 404, "{action}: {v}");
    }
    // Back where the connection is, it can be decided again.
    t.owner.ok(Method::PATCH, &workbook, Some(json!({ "space": t.alpha }))).await;
    assert_eq!(t.owner.post(&path, promote).await.0, 409);
    assert_eq!(t.owner.ok(Method::POST, &path, Some(json!({ "action": "reject" }))).await["state"], "rejected");
    t.server.stop().await;
}

/// A person's exposure budgets belong to the space whose owner set them: the owner of another
/// space neither sees nor removes them. Budgets kept before spaces were part of the key stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_persons_budgets_belong_to_the_space_that_set_them() {
    use alephgrid_server::governance::exposure;
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let person = t.owner.user_id();
    let at = |space: &str| format!("/api/spaces/{space}/people/{person}/exposure");
    let budget = |id: &str, workbook: &str| json!({ "budgets": [{ "id": id, "name": "Added", "workbook": workbook, "kind": "total", "table": "t",
        "expr": "sum(coalesce(new.n, 0) - coalesce(old.n, 0))", "direction": "increase", "limit": 10, "window_days": 7, "action": "refuse" }] });
    t.owner.ok(Method::PUT, &at(&t.alpha), Some(budget("b1", &t.wa))).await;
    t.owner.ok(Method::POST, "/api/agents", Some(json!({ "name": "agent", "days": 1, "space": t.alpha }))).await;
    let agent = t.owner.ok(Method::GET, "/api/agents", None).await[0]["id"].as_str().unwrap().to_string();
    let held = |server: &TestServer| {
        let store = &server.state.auth.store;
        let conn = store.agent(&agent).unwrap().unwrap().0;
        assert_eq!(conn.on_behalf_of.as_deref(), Some(person.as_str()));
        exposure::budgets_of(store, &exposure::owners(&conn)).unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>()
    };
    assert_eq!(held(&t.server), ["b1"]);
    // Something the person's agents used of it, as a proposal records it.
    let used = |owner: &str| format!("INSERT INTO exposure_usage (budget_id, connection_id, workbook, changeset, amount, at_ms, state) VALUES ('b1', '{owner}', '{}', 'cs1', 4, {}, 'applied')", t.wa, alephgrid_server::auth::now_ms());

    // An editor of Alpha who owns another space.
    let own = t.editor.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Mine" }))).await["id"].as_str().unwrap().to_string();
    let mine = t.editor.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "mine", "space": own }))).await["id"].as_str().unwrap().to_string();
    t.editor.send_bytes(Method::POST, &format!("/api/workbooks/{mine}/import?filename=t.csv"), csv()).await;
    assert_eq!(t.editor.get(&at(&t.alpha)).await.0, 403);
    assert_eq!(t.editor.ok(Method::GET, &at(&own), None).await["budgets"], json!([]), "another space's budgets are not shown");
    t.editor.ok(Method::PUT, &at(&own), Some(json!({ "budgets": [] }))).await;
    assert_eq!(held(&t.server), ["b1"], "nor removed");
    // The same id in both spaces is two budgets.
    t.editor.ok(Method::PUT, &at(&own), Some(budget("b1", &mine))).await;
    assert_eq!(t.owner.ok(Method::GET, &at(&t.alpha), None).await["budgets"][0]["budget"]["workbook"], json!(t.wa));
    t.editor.ok(Method::PUT, &at(&own), Some(json!({ "budgets": [] }))).await;

    // A control database written before: the key named the person only.
    t.server.stop().await;
    {
        let c = duckdb::Connection::open(dir.path().join(".control").join("control.duckdb")).unwrap();
        let old = format!("person:{person}");
        assert_eq!(c.execute("UPDATE exposure_budgets SET connection_id = ?", duckdb::params![old]).unwrap(), 1);
        c.execute_batch(&used(&old)).unwrap();
    }
    for _ in 0..2 {
        let server = TestServer::start_accounts(dir.path(), |_| {}).await;
        assert_eq!(held(&server), ["b1"]);
        let owner = server.login("owner@example.com", PASSWORD).await.unwrap();
        let now = owner.ok(Method::GET, &at(&t.alpha), None).await;
        assert_eq!((now["budgets"].as_array().unwrap().len(), &now["budgets"][0]["used"]), (1, &json!(4.0)), "{now}");
        server.stop().await;
    }
}

/// The current password asked for by a password change counts as a sign-in attempt: a held
/// session cannot be used to guess it.
#[tokio::test(flavor = "multi_thread")]
async fn password_change_is_under_the_sign_in_lockout() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let here = server.admin().await;
    // A right answer clears the count, also when the new password is refused.
    assert_eq!(here.post("/api/me/password", json!({ "current": "wrong", "new": "short" })).await.0, 403);
    assert_eq!(here.post("/api/me/password", json!({ "current": ADMIN_PASSWORD, "new": "short" })).await.0, 400);
    for _ in 0..alephgrid_server::auth::MAX_FAILURES {
        let (s, v) = here.post("/api/me/password", json!({ "current": "wrong", "new": "short" })).await;
        assert_eq!((s, v["error"].as_str().unwrap().to_lowercase().contains("current password is wrong")), (403, true), "{v}");
    }
    let (s, v) = here.post("/api/me/password", json!({ "current": ADMIN_PASSWORD, "new": "another long password" })).await;
    assert_eq!(s, 403, "{v}");
    assert!(v["error"].as_str().unwrap().to_lowercase().contains("too many failed sign-ins"), "{v}");
    assert!(server.login(ADMIN_EMAIL, ADMIN_PASSWORD).await.is_err(), "one count for sign-in and password change");
    let audit = server.state.auth.store.audit_events(None, None, None, 100).unwrap();
    assert_eq!(audit.iter().filter(|e| e.action == "password_change_failed").count(), alephgrid_server::auth::MAX_FAILURES as usize + 2);
    server.stop().await;
}

/// A single sign-on for which the provider asked the person nothing is no fresh proof of who
/// they are: the session counts as authenticated when the provider says they last were.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_single_sign_on_is_no_step_up() {
    let idp = Idp::start().await;
    let dir = tempfile::tempdir().unwrap();
    let issuer = idp.issuer.clone();
    let s = TestServer::start_accounts(dir.path(), move |c| {
        c.auth.oidc = Some(alephgrid_server::auth::oidc::OidcConfig {
            issuer,
            client_id: CLIENT_ID.into(),
            client_secret: Some(CLIENT_SECRET.into()),
            scopes: "openid email profile".into(),
            groups_claim: "groups".into(),
            label: "SSO".into(),
            join: alephgrid_server::auth::oidc::OidcJoin::Any,
            redirect_uri: "http://127.0.0.1/api/auth/oidc/callback".into(),
        });
    })
    .await;
    let now = alephgrid_server::auth::now_ms() / 1000;
    let passkey = json!({ "challenge": "x", "credential_id": "x", "public_key": "x", "alg": -7, "authenticator_data": "x", "client_data_json": "x" });
    for (what, auth_time, fresh) in [
        ("signed in just now", Some(now), true),
        ("two hours ago", Some(now - 7200), false),
        ("the provider does not say", None, false),
    ] {
        let mut c = claims(&idp, "sub-1", "sam@example.com", &[]);
        if let Some(t) = auth_time {
            c["auth_time"] = json!(t);
        }
        let (_, to, cookie) = sso(&s, &idp, c, "idp").await;
        assert!(cookie.is_some(), "{what}: {to}");
        let sam = Session { cookie, ..s.anonymous() };
        assert_eq!(sam.get("/api/me").await.0, 200, "{what}: signed in either way");
        let (_, v) = sam.post("/api/passkeys/register/finish", passkey.clone()).await;
        // Past the check, the dummy passkey is refused for its unknown challenge.
        assert!(v["error"].as_str().unwrap().contains(if fresh { "request expired" } else { "Confirm it is you" }), "{what}: {v}");
        // A step-up at the provider makes the session fresh.
        if !fresh {
            let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
            let r = http.get(s.url("/api/auth/oidc/start?reauth=1&next=/")).send().await.unwrap();
            let flow = r.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
            let q: HashMap<String, String> = reqwest::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap().query_pairs().into_owned().collect();
            assert_eq!((q["prompt"].as_str(), q["max_age"].as_str()), ("login", "0"));
            let mut c = claims(&idp, "sub-1", "sam@example.com", &[]);
            c["auth_time"] = json!(alephgrid_server::auth::now_ms() / 1000);
            let code = grant(&idp, &q, c, "idp");
            let (_, to, _) = callback(&s, &code, &q["state"], Some(&format!("{flow}; alephgrid_session={}", sam.cookie.as_ref().unwrap()))).await;
            assert_eq!(to, "/", "{what}");
            let (_, v) = sam.post("/api/passkeys/register/finish", passkey.clone()).await;
            assert!(v["error"].as_str().unwrap().contains("request expired"), "{what}: {v}");
        }
    }
    idp.task.abort();
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn comments_name_only_people_who_can_open_the_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let id = |s: &Session| format!("user:{}", s.user_id());
    let mut ws = t.editor.ws(&t.wa).await.unwrap();
    ws.ok("sheet_create", json!({ "name": "S" })).await;
    let people = ws.ok("comment_people", json!({})).await;
    let ids: Vec<&str> = people.as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&id(&t.viewer).as_str()) && ids.contains(&id(&t.editor).as_str()), "{people}");
    assert!(!ids.contains(&id(&t.outsider).as_str()), "a person without the space is not listed: {people}");

    // Naming somebody who cannot open it answers as if there were no such person.
    let comment = |to: &str| json!({ "sheet": 0, "row": 0, "column": 0, "text": "@somebody look", "mentions": [to] });
    for who in [id(&t.outsider), "user:nobody".to_string()] {
        let e = ws.call("add_comment", comment(&who)).await.unwrap_err();
        assert!(e.contains("not found"), "{e}");
    }
    let made = ws.ok("add_comment", comment(&id(&t.viewer))).await;
    let mut got = json!([]);
    for _ in 0..100 {
        got = t.viewer.get("/api/mentions").await.1;
        if got.as_array().is_some_and(|l| !l.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!((&got[0]["comment"], &got[0]["seen"]), (&made["id"], &json!(false)), "{got}");
    assert_eq!(got[0]["author"], json!("editor"));
    // The administrator made the space and is an owner in it, so the others see that name. Taken
    // out of the space they can still open it, as administrators do, but nobody there is told who
    // they are: not by the list, not by a refusal, not by a notice.
    let seen = |people: &Value, who: &str| people.as_array().unwrap().iter().any(|p| p["id"] == who);
    let boss = id(&t.admin);
    let mut looks = t.viewer.ws(&t.wa).await.unwrap();
    assert!(seen(&looks.ok("comment_people", json!({})).await, &boss));
    t.owner.ok(Method::DELETE, &format!("/api/spaces/{}/members/user/{}", t.alpha, t.admin.user_id()), None).await;
    for who in [&mut looks, &mut ws] {
        assert!(!seen(&who.ok("comment_people", json!({})).await, &boss));
    }
    assert!(ws.call("add_comment", comment(&boss)).await.unwrap_err().contains("not found"));
    let mut admin = t.admin.ws(&t.wa).await.unwrap();
    admin.ok("add_comment", comment(&id(&t.viewer))).await;
    for _ in 0..100 {
        got = t.viewer.get("/api/mentions").await.1;
        if got.as_array().is_some_and(|l| l.len() == 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let from: Vec<&str> = got.as_array().unwrap().iter().map(|n| n["author"].as_str().unwrap()).collect();
    assert!(from.contains(&"Someone") && from.contains(&"editor"), "{got}");
    assert!(!got.to_string().contains(&t.admin.user_id()) && !got.to_string().contains("Administrator"), "{got}");
    assert_eq!(t.outsider.get("/api/mentions").await.1, json!([]));
    t.viewer.post("/api/mentions/seen", json!({})).await;
    assert_eq!(t.viewer.get("/api/mentions").await.1[0]["seen"], json!(true));

    // Assigning follows the same rule, and a viewer cannot assign.
    let assign = |to: &str| json!({ "sheet": 0, "comment": made["id"], "to": to });
    assert!(ws.call("assign_comment", assign(&id(&t.outsider))).await.is_err());
    assert_eq!(ws.ok("assign_comment", assign(&id(&t.owner))).await["assignee"], json!(id(&t.owner)));
    assert!(looks.call("assign_comment", assign(&id(&t.viewer))).await.is_err());
    t.server.stop().await;
}

/// Make the sessions of `who` as old as a sign-in past the step-up limit.
fn age_sessions(t: &Team, who: &Session) {
    let id = who.user_id();
    t.server
        .state
        .auth
        .store
        .txn(|c| {
            c.execute("UPDATE sessions SET auth_time = 0 WHERE user_id = ?", duckdb::params![id])?;
            Ok(())
        })
        .unwrap();
}

/// A session past the step-up limit cannot make, promote or bring back someone who could then
/// decide with a fresh sign-in; confirming the password lets it. Ordinary invitations still work.
#[tokio::test(flavor = "multi_thread")]
async fn granting_roles_needs_a_recent_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let (org, alpha) = (t.org.clone(), t.alpha.clone());
    let (editor, outsider) = (t.editor.user_id(), t.outsider.user_id());
    let invite = |email: &str, org_role: &str, role: Option<&str>| json!({ "email": email, "org_role": org_role, "space": role.map(|_| alpha.clone()), "space_role": role });
    age_sessions(&t, &t.admin);
    let invites = format!("/api/orgs/{org}/invites");
    let members = format!("/api/spaces/{alpha}/members");
    let guarded = [
        (Method::POST, invites.clone(), Some(invite("a@example.com", "admin", None))),
        (Method::POST, invites.clone(), Some(invite("b@example.com", "member", Some("owner")))),
        (Method::PATCH, format!("/api/orgs/{org}/members/{outsider}"), Some(json!({ "role": "admin" }))),
        (Method::PUT, members.clone(), Some(json!({ "kind": "user", "principal": outsider, "role": "owner" }))),
        (Method::PUT, members.clone(), Some(json!({ "kind": "group", "principal": "staff", "role": "owner" }))),
        (Method::PATCH, format!("/api/spaces/{alpha}"), Some(json!({ "decide_role": "editor" }))),
        (Method::PATCH, format!("/api/users/{outsider}"), Some(json!({ "disabled": true }))),
        (Method::PATCH, format!("/api/users/{outsider}"), Some(json!({ "disabled": false }))),
        (Method::DELETE, format!("{members}/user/{editor}"), None),
        (Method::DELETE, format!("/api/orgs/{org}/members/{outsider}"), None),
    ];
    for (method, path, body) in &guarded {
        let (s, v) = t.admin.send(method.clone(), path, body.clone()).await;
        assert_eq!(s, 403, "{method} {path}: {v}");
        assert!(v["error"].as_str().unwrap().to_lowercase().contains("confirm it is you"), "{method} {path}: {v}");
    }
    // An invitation that lets nobody decide needs no confirmation, until editors decide here.
    t.admin.ok(Method::POST, &invites, Some(invite("c@example.com", "member", Some("editor")))).await;
    t.server.state.auth.store.set_space_decisions(&alpha, Some(alephgrid_server::auth::SpaceRole::Editor), None).unwrap();
    assert_eq!(t.admin.post(&invites, invite("d@example.com", "member", Some("editor"))).await.0, 403);
    // Someone without the right hears that, not a question about their sign-in.
    age_sessions(&t, &t.editor);
    let (s, v) = t.editor.post(&invites, invite("e@example.com", "admin", None)).await;
    assert!(s == 403 && !v["error"].as_str().unwrap().contains("onfirm it is you"), "{s} {v}");
    // With the password confirmed, each goes through.
    assert_eq!(t.admin.post("/api/auth/reauth", json!({ "password": ADMIN_PASSWORD })).await.0, 204);
    for (method, path, body) in guarded {
        t.admin.ok(method, &path, body).await;
    }
    t.server.stop().await;
}

/// The service tokens a person made are refused while the person is disabled, on open
/// connections too, and are marked in the space's list; they work again when the person does.
#[tokio::test(flavor = "multi_thread")]
async fn service_tokens_stop_while_their_maker_is_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let tokens = format!("/api/spaces/{}/tokens", t.alpha);
    let make = json!({ "name": "nightly", "role": "viewer", "days": 30 });
    let of_owner = t.server.bearer(t.owner.ok(Method::POST, &tokens, Some(make.clone())).await["secret"].as_str().unwrap());
    let of_admin = t.server.bearer(t.admin.ok(Method::POST, &tokens, Some(make)).await["secret"].as_str().unwrap());
    let wa = format!("/api/workbooks/{}", t.wa);
    assert_eq!((of_owner.get(&wa).await.0, of_admin.get(&wa).await.0), (200, 200));
    let mut ws = of_owner.ws(&t.wa).await.unwrap();
    let user = format!("/api/users/{}", t.owner.user_id());
    t.admin.ok(Method::PATCH, &user, Some(json!({ "disabled": true }))).await;
    assert_eq!(ws.event("access_revoked").await.unwrap()["reason"], "signed_out");
    assert_eq!((of_owner.get(&wa).await.0, of_admin.get(&wa).await.0), (401, 200));
    let marks = |list: Value| -> Vec<bool> { list.as_array().unwrap().iter().map(|x| x["creator_disabled"].as_bool().unwrap()).collect() };
    let mut listed = marks(t.admin.get(&tokens).await.1);
    listed.sort();
    assert_eq!(listed, [false, true]);
    t.admin.ok(Method::PATCH, &user, Some(json!({ "disabled": false }))).await;
    assert_eq!(of_owner.get(&wa).await.0, 200);
    assert_eq!(marks(t.admin.get(&tokens).await.1), [false, false]);
    t.server.stop().await;
}

/// Deactivation through SCIM takes effect in every form providers send; a form that is not
/// understood is an error, never a 200 that changes nothing; leaving `active` out enables nobody.
#[tokio::test(flavor = "multi_thread")]
async fn scim_deactivation_takes_effect_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let token = t.admin.ok(Method::POST, "/api/admin/scim/token", None).await["token"].as_str().unwrap().to_string();
    let scim = t.server.bearer(&token);
    let id = t.viewer.user_id();
    let user = format!("/scim/v2/Users/{id}");
    let store = &t.server.state.auth.store;
    let patch = |ops: Value| (Method::PATCH, json!({ "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": ops }));
    let put = |active: Option<Value>| {
        let mut v = json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": "viewer@example.com" });
        if let Some(a) = active {
            v["active"] = a;
        }
        (Method::PUT, v)
    };
    for (method, body) in [
        patch(json!([{ "op": "replace", "path": "active", "value": false }])),
        patch(json!([{ "op": "Replace", "path": "active", "value": "False" }])),
        patch(json!([{ "op": "replace", "path": "urn:ietf:params:scim:schemas:core:2.0:User:active", "value": "false" }])),
        patch(json!([{ "op": "replace", "value": { "active": false } }])),
        patch(json!([{ "op": "replace", "value": { "active": "False" } }])),
        put(Some(json!(false))),
        put(Some(json!("FALSE"))),
    ] {
        store.set_disabled(&id, false).unwrap();
        let (s, v) = scim.send(method, &user, Some(body.clone())).await;
        assert_eq!((s, &v["active"]), (200, &json!(false)), "{body}: {v}");
        assert!(store.user(&id).unwrap().unwrap().disabled, "{body}");
    }
    // Not understood: refused, and nothing of the request is applied.
    store.set_disabled(&id, false).unwrap();
    for (method, body) in [
        patch(json!([{ "op": "replace", "path": "active", "value": 0 }])),
        patch(json!([{ "op": "replace", "path": "active", "value": "disabled" }])),
        patch(json!([{ "op": "replace", "path": "active" }])),
        patch(json!([{ "op": "remove", "path": "active" }])),
        patch(json!([{ "op": "replace", "path": "active.value", "value": false }])),
        patch(json!([{ "op": "deactivate" }])),
        patch(json!([{ "op": "replace", "path": "displayName", "value": "Changed" }, { "op": "replace", "value": { "active": 0 } }])),
        patch(json!([{ "op": "replace", "value": "active=false" }])),
        patch(json!([])),
        put(Some(json!(0))),
        put(Some(Value::Null)),
    ] {
        let (s, v) = scim.send(method, &user, Some(body.clone())).await;
        assert_eq!(s, 400, "{body}: {v}");
        let u = store.user(&id).unwrap().unwrap();
        assert!(!u.disabled && u.name != "Changed", "{body}");
    }
    // A disabled person stays so until the provider says otherwise.
    store.set_disabled(&id, true).unwrap();
    for (method, body) in [put(None), patch(json!([{ "op": "replace", "path": "displayName", "value": "Vera" }]))] {
        assert_eq!(scim.send(method, &user, Some(body.clone())).await.0, 200);
        assert!(store.user(&id).unwrap().unwrap().disabled, "{body}");
    }
    let (method, body) = put(Some(json!("True")));
    assert_eq!(scim.send(method, &user, Some(body)).await.0, 200);
    assert!(!store.user(&id).unwrap().unwrap().disabled);
    // Made inactive from the start.
    let (s, v) = scim.post("/scim/v2/Users", json!({ "userName": "new@example.com", "active": "False" })).await;
    assert_eq!((s, &v["active"]), (201, &json!(false)), "{v}");
    assert_eq!(scim.post("/scim/v2/Users", json!({ "userName": "odd@example.com", "active": 1 })).await.0, 400);
    assert!(store.user_by_email("odd@example.com").unwrap().is_none());
    t.server.stop().await;
}

/// Sign-in attempts by anyone leave little behind: nothing for what is not an email address,
/// one audit event for the refusals of a lockout, and no row once its window has passed.
#[tokio::test(flavor = "multi_thread")]
async fn anonymous_sign_ins_leave_bounded_rows() {
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let store = &server.state.auth.store;
    let count = |sql: &str| store.txn(|c| Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))?)).unwrap();
    let rows = || (count("SELECT count(*) FROM signin_throttle"), count("SELECT count(*) FROM audit WHERE action = 'sign_in_failed'"));
    let long = "x".repeat(1_000_000);
    for email in [long.clone(), format!("{long}@example.com"), "no address".into(), String::new()] {
        let (s, v) = server.login(&email, "not the password").await.err().unwrap();
        assert_eq!((s, v["error"].as_str().unwrap().to_lowercase()), (403, "the email or password is wrong".to_string()));
    }
    assert_eq!(rows(), (0, 0));
    let max = alephgrid_server::auth::MAX_FAILURES as i64;
    for _ in 0..max + 4 {
        assert!(server.login("someone@example.com", "not the password").await.is_err());
    }
    assert_eq!(rows(), (1, max + 1), "the failures and the first refusal");
    // Past its window, a row goes when another is made.
    store.txn(|c| Ok(c.execute("UPDATE signin_throttle SET window_start = 0", [])?)).unwrap();
    assert!(server.login("another@example.com", "not the password").await.is_err());
    assert_eq!(rows().0, 1);
    // A long key from any other caller is kept as its hash.
    store.throttle_attempt(&long, 1, 60_000).unwrap().unwrap();
    assert!(store.throttle_attempt(&long, 1, 60_000).unwrap().unwrap_err().first);
    assert!(!store.throttle_attempt(&long, 1, 60_000).unwrap().unwrap_err().first);
    assert!(count("SELECT max(length(key)) FROM signin_throttle") < 100);
    store.throttle_clear(&long).unwrap();
    assert!(store.throttle_attempt(&long, 1, 60_000).unwrap().is_ok());
    server.stop().await;
}

/// A space's evidence pack, unzipped into `to`.
async fn unzip_pack(who: &Session, space: &str, to: &std::path::Path) {
    let res = who
        .http
        .get(who.url(&format!("/api/spaces/{space}/evidence")))
        .header("Cookie", format!("alephgrid_session={}", who.cookie.clone().unwrap()))
        .header("Origin", format!("http://{}", who.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let bytes = std::io::Cursor::new(res.bytes().await.unwrap());
    zip::ZipArchive::new(bytes).unwrap().extract(to).unwrap();
}

fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// Sign the pack in `dir` again after changing its files, as a forger with their own evidence
/// key would.
fn sign_again(dir: &std::path::Path, key: &ed25519_dalek::SigningKey) {
    use alephgrid_auth::{hex, merkle};
    use ed25519_dalek::Signer;
    let public = hex(key.verifying_key().as_bytes());
    std::fs::write(dir.join("keys/evidence.pub.json"), json!({ "alg": "Ed25519", "kid": "evid-forged", "public_key": public }).to_string()).unwrap();
    let mut manifest = read_json(&dir.join("manifest.json"));
    let mut entries = Vec::new();
    for f in manifest["files"].as_array_mut().unwrap() {
        let name = f["path"].as_str().unwrap().to_string();
        let (root, sha, n) = merkle::file_root(&std::fs::read(dir.join(&name)).unwrap()[..]).unwrap();
        (f["sha256"], f["root"]) = (json!(hex(&sha)), json!(hex(&root)));
        entries.push(merkle::file_entry(&name, n, &root));
    }
    manifest["content_id"] = json!(hex(&merkle::content_id(&entries).0));
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let statement = format!("alephgrid-evidence\n{}", hex(&Sha256::digest(&bytes)));
    // The genuine receipt key's signature is kept: it is over the genuine manifest.
    let mut sig = read_json(&dir.join("manifest.sig.json"));
    sig["statement"] = json!(statement);
    sig["sig"] = json!(hex(&key.sign(statement.as_bytes()).to_bytes()));
    sig.as_object_mut().unwrap().remove("pq_sig");
    std::fs::write(dir.join("manifest.json"), bytes).unwrap();
    std::fs::write(dir.join("manifest.sig.json"), sig.to_string()).unwrap();
    for f in ["manifest.cose", "manifest.mldsa.cose"] {
        std::fs::remove_file(dir.join(f)).unwrap();
    }
}

/// `evidence verify --public-key`: the key given is what the pack's other keys rest on. A pack
/// signed again with an evidence key the forger put in it is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_given_key_vouches_for_the_other_keys_of_an_evidence_pack() {
    use alephgrid_server::governance::evidence::verify_pack;
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    t.server.state.auth.receipt("change", Some(&t.alpha), Some(&t.wa), "user:u1", json!({ "changeset": "cs", "state": "applied" })).unwrap();
    let pack = dir.path().join("pack");
    unzip_pack(&t.owner, &t.alpha, &pack).await;
    let ledger = t.server.state.auth.ledger.as_ref().unwrap();
    let (receipts, evidence) = (ledger.public(), ledger.evidence_public());
    let hex_of = |d: &Value| d["public_key"].as_str().unwrap().to_string();
    let file = dir.path().join("receipts.pub");
    std::fs::write(&file, receipts.to_string()).unwrap();
    let keys = [hex_of(&receipts), file.to_str().unwrap().to_string(), hex_of(&evidence)];
    for key in &keys {
        let r = verify_pack(&pack, Some(key)).unwrap();
        assert!(r.problems.is_empty(), "{key}: {:?}", r.problems);
    }
    // Another key of the server proves nothing here.
    let log = ledger.log_public();
    let log_hex = log["ed25519"]["public_key"].as_str().or(log["public_key"].as_str()).unwrap();
    assert!(!verify_pack(&pack, Some(log_hex)).unwrap().problems.is_empty());

    std::fs::write(pack.join("decisions.json"), b"{}").unwrap();
    sign_again(&pack, &ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]));
    let own = verify_pack(&pack, None).unwrap();
    assert!(own.problems.is_empty(), "with its own keys the forgery is whole: {:?}", own.problems);
    for key in &keys {
        let r = verify_pack(&pack, Some(key)).unwrap();
        assert!(r.problems.iter().any(|p| p.contains("the key you gave did not sign this pack")), "{key}: {:?}", r.problems);
    }
    t.server.stop().await;
}

/// The root key's signature on a key rotation is checked by the server's self-verification and
/// when an evidence pack is verified.
#[tokio::test(flavor = "multi_thread")]
async fn key_rotations_are_checked_against_the_root_key() {
    use alephgrid_server::governance::{evidence::verify_pack_with, signing};
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let alpha = t.alpha.clone();
    t.server.stop().await;
    let control = dir.path().join(".control");
    {
        let store = alephgrid_server::auth::Store::open(&control.join("control.duckdb")).unwrap();
        signing::rotate(&control, &store, "receipts").unwrap();
    }
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let checked = admin.ok(Method::POST, "/api/admin/log/verify", None).await;
    assert_eq!(checked["ok"], true, "{checked}");
    let pack = dir.path().join("pack");
    unzip_pack(&admin, &alpha, &pack).await;
    let list = read_json(&pack.join("keys/signing-keys.json"));
    let r = verify_pack_with(&pack, None, Some(&list), None).unwrap();
    assert!(r.problems.is_empty(), "{:?}", r.problems);
    // A list with another root: the rotation in the pack was not signed by it.
    let mut other = list.clone();
    other["root"]["kid"] = json!("root-slh-other");
    let r = verify_pack_with(&pack, None, Some(&other), None).unwrap();
    assert!(r.problems.iter().any(|p| p.contains("not among the root keys known")), "{:?}", r.problems);
    // Whoever holds the receipt key alone cannot record a rotation.
    let auth = &server.state.auth;
    let rotation = auth.ledger.as_ref().unwrap();
    let receipts = alephgrid_server::governance::ledger::entries(&auth.store, 0, 10_000).unwrap();
    let mut body: Value = serde_json::from_str(&receipts.iter().find(|r| r.kind == "key").unwrap().body).unwrap();
    body["new"]["kid"] = json!("rcpt-forged");
    rotation.append(&auth.store, "key", None, None, "server", &body).unwrap();
    let checked = admin.ok(Method::POST, "/api/admin/log/verify", None).await;
    assert_eq!(checked["ok"], false);
    assert!(checked["problems"].to_string().contains("the root signature over the rotation does not verify"), "{checked}");
    server.stop().await;
}

/// An integration's address is looked up only for who may set it: others get the refusal of
/// their role, and nobody is told which private address a name has.
#[tokio::test(flavor = "multi_thread")]
async fn an_integration_address_is_checked_after_the_role() {
    let dir = tempfile::tempdir().unwrap();
    let t = team(dir.path()).await;
    let feed = json!({ "name": "tool", "space": t.alpha, "url": "https://localhost/hook" });
    let approvals = format!("/api/spaces/{}/approvals", t.alpha);
    let slack = json!({ "slack_url": "https://localhost/hook", "email": false, "push": false });
    for (who, status) in [(&t.viewer, 403), (&t.editor, 403), (&t.outsider, 404)] {
        for (method, path, body) in [(Method::POST, "/api/receipt-feeds", &feed), (Method::PUT, approvals.as_str(), &slack)] {
            let (s, v) = who.send(method, path, Some(body.clone())).await;
            assert_eq!(s, status, "{path}: {v}");
            assert!(!v.to_string().contains("private"), "{path}: {v}");
        }
    }
    for (method, path, body) in [(Method::POST, "/api/receipt-feeds", &feed), (Method::PUT, approvals.as_str(), &slack)] {
        let (s, v) = t.owner.send(method, path, Some(body.clone())).await;
        assert_eq!(s, 400, "{path}: {v}");
        assert!(!v.to_string().contains("127.0.0.1") && !v.to_string().contains("::1"), "{path}: {v}");
    }
}

#[path = "teams/sharing.rs"]
mod sharing;
