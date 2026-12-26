//! Protected sheets, hidden formulas, links to a workbook, versions and templates, by role.

use super::*;

/// A server that waits for itself fails the test, and does not hold it.
async fn in_time(test: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(std::time::Duration::from_secs(120), test).await.expect("the test took over two minutes");
}

const KEY: &str = "=A1*21";

/// A sheet with a formula in A2, protected and hidden there, and its password.
async fn protected(t: &Team) -> u64 {
    let mut owner = t.owner.ws(&t.wa).await.unwrap();
    let sheet = owner.ok("sheet_create", json!({ "name": "Kept" })).await["index"].as_u64().unwrap();
    owner.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 0, "value": "2" }, { "row": 1, "column": 0, "value": KEY }] })).await;
    owner
        .ok("set_sheet_locks", json!({ "sheet": sheet, "password": "open sesame", "locks": { "sheet": true, "hidden": [{ "row": 1, "column": 0, "rows": 1, "columns": 1 }] } }))
        .await;
    owner.close().await;
    sheet
}

fn type_in(sheet: u64, row: u32, value: &str) -> Value {
    json!({ "sheet": sheet, "inputs": [{ "row": row, "column": 0, "value": value }] })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_protected_sheet_opens_by_role_and_not_by_password_alone() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
        let mut editor = t.editor.ws(&t.wa).await.unwrap();
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        // Nobody types into it, and a viewer does not unprotect it even with the password.
        assert!(owner.call("sheet_set", type_in(sheet, 5, "x")).await.is_err());
        assert_eq!(viewer.code("unprotect_sheet", json!({ "sheet": sheet, "password": "open sesame" })).await.as_deref(), Some("forbidden"));
        // The password's hash goes to nobody, and is no plain hash in the control database.
        let seen = owner.ok("sheet_locks", json!({})).await;
        assert_eq!(seen[0]["locks"]["has_password"], true);
        assert!(seen[0]["locks"].get("password").is_none(), "{seen}");
        // An editor needs the password; wrong ones are few.
        for p in [json!({ "sheet": sheet }), json!({ "sheet": sheet, "password": "wrong" })] {
            assert_eq!(editor.code("unprotect_sheet", p).await.as_deref(), Some("forbidden"));
        }
        editor.ok("unprotect_sheet", json!({ "sheet": sheet, "password": "open sesame" })).await;
        editor.ok("sheet_set", type_in(sheet, 5, "x")).await;
        // Protected again: after five wrong passwords the right one waits too; an owner needs none.
        owner.ok("set_sheet_locks", json!({ "sheet": sheet, "password": "again", "locks": { "sheet": true } })).await;
        for _ in 0..5 {
            assert!(editor.call("unprotect_sheet", json!({ "sheet": sheet, "password": "no" })).await.is_err());
        }
        let why = editor.call("unprotect_sheet", json!({ "sheet": sheet, "password": "again" })).await.unwrap_err();
        assert!(why.contains("too many"), "{why}");
        owner.ok("unprotect_sheet", json!({ "sheet": sheet })).await;
        // The sheets themselves: an owner's to protect.
        assert_eq!(editor.code("set_workbook_structure", json!({ "on": true })).await.as_deref(), Some("forbidden"));
        owner.ok("set_workbook_structure", json!({ "on": true })).await;
        assert_eq!(viewer.ok("workbook_structure", json!({})).await, true);
        assert!(editor.call("sheet_create", json!({ "name": "More" })).await.is_err());
        assert!(owner.call("sheet_delete", json!({ "sheet": sheet })).await.is_err());
        for ws in [viewer, editor, owner] {
            ws.close().await;
        }
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ranges_open_to_people_who_can_open_the_workbook() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        let mut editor = t.editor.ws(&t.wa).await.unwrap();
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        let locks = |id: &str| json!({ "sheet": sheet, "locks": { "sheet": true, "editable": [{ "area": { "row": 5, "column": 0, "rows": 2, "columns": 1 }, "people": [id] }] } });
        let why = owner.call("set_sheet_locks", locks(&t.outsider.user_id())).await.unwrap_err();
        assert!(why.contains("cannot open"), "{why}");
        owner.ok("set_sheet_locks", locks(&t.editor.user_id())).await;
        editor.ok("sheet_set", type_in(sheet, 5, "mine")).await;
        assert!(editor.call("sheet_set", type_in(sheet, 7, "not mine")).await.is_err());
        assert!(owner.call("sheet_set", type_in(sheet, 5, "nor the owner's")).await.is_err());
        // Who else a range is open to is the owner's to know.
        let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
        let seen = viewer.ok("sheet_locks", json!({})).await.to_string();
        assert!(!seen.contains(&t.editor.user_id()), "{seen}");
        for ws in [viewer, editor, owner] {
            ws.close().await;
        }
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_formula_is_in_no_reply_to_a_viewer() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
        let mut editor = t.editor.ws(&t.wa).await.unwrap();
        let cell = json!({ "sheet": sheet, "row": 1, "column": 0 });
        assert_eq!(editor.ok("sheet_cell_detail", cell.clone()).await["input"], KEY);
        assert_eq!(viewer.ok("sheet_cell_detail", cell).await["display"], "42");
        // Every operation a viewer may send, about that cell where it names one.
        for (op, mut params) in common::operation_script() {
            if !VIEWER_OPS.contains(&op) {
                continue;
            }
            for (k, v) in [("sheet", json!(sheet)), ("row", json!(1)), ("column", json!(0)), ("query", json!("A1*21")), ("area", json!({ "row": 0, "column": 0, "rows": 3, "columns": 2 }))] {
                if !params[k].is_null() {
                    params[k] = v;
                }
            }
            let id = viewer.send(op, params).await;
            let reply = viewer.reply(id).await.map(|r| r.to_string()).unwrap_or_default();
            assert!(!reply.contains("A1*21"), "{op}: {reply}");
        }
        for ext in ["xlsx", "ods"] {
            for (who, sees) in [(&t.viewer, false), (&t.editor, true)] {
                let (status, all) = exported(who, &t.wa, ext).await;
                assert_eq!(status, 200);
                let found = all.contains("A1*21") || all.contains("[.A1]*21");
                assert_eq!(found, sees, "{ext}");
            }
        }
        viewer.close().await;
        editor.close().await;
        t.server.stop().await;
    })
    .await;
}

/// A workbook as a file: the status, and all the text in it.
async fn exported(who: &Session, id: &str, ext: &str) -> (u16, String) {
    let res = who.http.get(who.url(&format!("/api/workbooks/{id}/export.{ext}"))).header("Cookie", format!("alephgrid_session={}", who.cookie.as_deref().unwrap())).send().await.unwrap();
    let status = res.status().as_u16();
    let bytes = res.bytes().await.unwrap().to_vec();
    let mut all = String::new();
    match zip::ZipArchive::new(std::io::Cursor::new(&bytes)) {
        Ok(mut zip) => (0..zip.len()).for_each(|i| { let _ = std::io::Read::read_to_string(&mut zip.by_index(i).unwrap(), &mut all); }),
        Err(_) => all = String::from_utf8_lossy(&bytes).into(),
    }
    (status, all)
}

/// Open a link as someone with no account: the headers its holder sends from then on.
async fn opened(t: &Team, path: &str) -> Result<Vec<(String, String)>, u16> {
    let (wb, link) = path.strip_prefix("/share#").unwrap().split_once('/').unwrap();
    let a = t.server.anonymous();
    let res = a.http.post(a.url(&format!("/api/workbooks/{wb}/links/open"))).header("Origin", format!("http://{}", a.addr)).json(&json!({ "link": link })).send().await.unwrap();
    if !res.status().is_success() {
        return Err(res.status().as_u16());
    }
    let set = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"), "{set}");
    Ok(vec![("Origin".into(), format!("http://{}", a.addr)), ("Cookie".into(), set.split(';').next().unwrap().to_string())])
}

async fn get(t: &Team, headers: &[(String, String)], path: &str) -> u16 {
    let a = t.server.anonymous();
    let mut req = a.http.get(a.url(path));
    for (k, v) in headers {
        req = req.header(k, v);
    }
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_opens_one_workbook_as_far_as_it_says() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        let links = format!("/api/workbooks/{}/links", t.wa);
        let make = |role: &'static str| t.owner.ok(Method::POST, &links, Some(json!({ "role": role, "days": 7 })));
        assert_eq!(t.owner.post(&links, json!({ "role": "owner", "days": 7 })).await.0, 400);
        let view = make("viewer").await;
        let path = view["path"].as_str().unwrap().to_string();
        let holder = opened(&t, &path).await.unwrap();
        let mut ws = Ws::try_connect_with(t.server.anonymous().addr, &t.wa, &holder).await.unwrap();
        assert_eq!(ws.hello["role"], "viewer");
        assert_eq!(ws.ok("sheet_cell_detail", json!({ "sheet": sheet, "row": 1, "column": 0 })).await["input"], "42", "a hidden formula stays hidden");
        // It cannot edit, comment, run SQL, or see who works here.
        for (op, params) in [
            ("sheet_set", type_in(0, 5, "x")),
            ("add_comment", json!({ "sheet": 0, "row": 0, "column": 0, "text": "hi" })),
            ("unprotect_sheet", json!({ "sheet": sheet, "password": "open sesame" })),
            ("export_query", json!({ "sql": "SELECT 1", "format": "csv" })),
            ("history", json!({ "after": 0 })),
            ("comment_people", json!({})),
            ("agent_feed", json!({})),
            ("assistant_state", json!({})),
        ] {
            assert_eq!(ws.code(op, params).await.as_deref(), Some("forbidden"), "{op}");
        }
        // Its own workbook only, and no other route.
        assert_eq!(get(&t, &holder, &format!("/api/workbooks/{}", t.wa)).await, 200);
        assert_eq!(get(&t, &holder, &format!("/api/workbooks/{}", t.wb)).await, 401);
        for other in ["/api/workbooks", "/api/me", "/api/spaces", &links, &format!("/api/workbooks/{}/versions", t.wa), &format!("/api/workbooks/{}/shareable", t.wa)] {
            assert_eq!(get(&t, &holder, other).await, 401, "{other}");
        }
        // A comment link comments and does not edit; an edit link edits and does not own.
        let commenter = opened(&t, make("commenter").await["path"].as_str().unwrap()).await.unwrap();
        let mut c = Ws::try_connect_with(t.server.anonymous().addr, &t.wa, &commenter).await.unwrap();
        c.ok("add_comment", json!({ "sheet": sheet, "row": 0, "column": 0, "text": "hi" })).await;
        assert_eq!(c.code("sheet_set", type_in(0, 5, "x")).await.as_deref(), Some("forbidden"));
        let editor = opened(&t, make("editor").await["path"].as_str().unwrap()).await.unwrap();
        let mut e = Ws::try_connect_with(t.server.anonymous().addr, &t.wa, &editor).await.unwrap();
        e.ok("sheet_create", json!({ "name": "By link" })).await;
        assert_eq!(e.code("set_workbook_structure", json!({ "on": true })).await.as_deref(), Some("forbidden"));
        // Stopped: out at once, and "not found" like a link that never was.
        t.owner.ok(Method::DELETE, &format!("{links}/{}", view["id"].as_str().unwrap()), None).await;
        assert!(ws.closed().await);
        assert_eq!(opened(&t, &path).await.unwrap_err(), 404);
        assert_ne!(get(&t, &holder, &format!("/api/workbooks/{}", t.wa)).await, 200);
        // The workbook moves to another space: its other links stop too.
        t.admin.ok(Method::PATCH, &format!("/api/workbooks/{}", t.wa), Some(json!({ "space": t.beta }))).await;
        assert_ne!(get(&t, &editor, &format!("/api/workbooks/{}", t.wa)).await, 200);
        // Made, opened and stopped: all in the audit log, and the secret in none of it.
        let audit = t.admin.ok(Method::GET, &format!("/api/orgs/{}/audit", t.org), None).await.to_string();
        for event in ["share_link_created", "share_link_opened", "share_link_stopped"] {
            assert!(audit.contains(event), "{event}");
        }
        // The key may hold underscores itself: the first one ends the id of the link.
        let key = path.split_once('_').unwrap().1;
        assert!(key.len() >= 40, "the whole key: {}", key.len());
        assert!(!audit.contains(key));
        c.close().await;
        e.close().await;
        t.server.stop().await;
    })
    .await;
}

/// Whoever holds a link undoes their own changes, and learns from no read who else works here.
#[tokio::test(flavor = "multi_thread")]
async fn a_link_tells_nobody_who_works_here() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        let sheet = owner.ok("sheet_create", json!({ "name": "Open" })).await["index"].as_u64().unwrap();
        owner.ok("sheet_set", type_in(sheet, 0, "a member's")).await;
        owner.ok("agent_writing_set", json!({ "writing": { "mode": "direct", "limit": 500 } })).await;
        let me = t.owner.user_id();
        let to = format!("user:{}", t.editor.user_id());
        let note = owner.ok("add_comment", json!({ "sheet": sheet, "row": 0, "column": 0, "text": "look here", "mentions": [to] })).await;
        owner.ok("assign_comment", json!({ "sheet": sheet, "comment": note["id"], "to": to })).await;
        let links = format!("/api/workbooks/{}/links", t.wa);
        let mut held = Vec::new();
        for role in ["viewer", "editor"] {
            let made = t.owner.ok(Method::POST, &links, Some(json!({ "role": role, "days": 7 }))).await;
            let headers = opened(&t, made["path"].as_str().unwrap()).await.unwrap();
            held.push((made["id"].as_str().unwrap().to_string(), Ws::try_connect_with(t.server.anonymous().addr, &t.wa, &headers).await.unwrap()));
        }
        // An agent at work, while the links are open.
        let made = t.owner.ok(Method::POST, "/api/agents", Some(json!({ "name": "Robin the robot", "days": 1, "workbooks": [t.wa] }))).await;
        let agent = t.owner.ok(Method::GET, "/api/agents", None).await[0]["id"].as_str().unwrap().to_string();
        let r = t.owner.http.post(t.owner.url("/mcp")).bearer_auth(made["secret"].as_str().unwrap())
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "write_cells", "arguments": { "workbook": t.wa, "sheet": "Open", "start": "A5", "values": [["by an agent"]], "operation_id": "one", "label": "a note" } } }))
            .send().await.unwrap().text().await.unwrap();
        let all = owner.ok("steps", json!({ "limit": 1000 })).await.to_string();
        assert!(all.contains(&me) && all.contains("Robin the robot"), "the agent wrote: {r}\n{all}");
        let names = [me.as_str(), &t.editor.user_id(), &agent, "Robin the robot"].map(str::to_string);
        let (_, editor) = &mut held[1];
        editor.ok("sheet_set", type_in(sheet, 7, "by link")).await;
        // A link has no name: words, never its id. Whoever wrote reads "You".
        editor.ok("add_comment", json!({ "sheet": sheet, "row": 8, "column": 0, "text": "from outside" })).await;
        for (ws, name) in [(&mut *editor, "You"), (&mut owner, "Someone with a link")] {
            let list = ws.ok("comments", json!({ "sheet": sheet })).await;
            let of = list.as_array().unwrap().iter().find(|c| c["text"] == "from outside").unwrap();
            assert_eq!(of["author"], name);
            assert!(!list.to_string().contains("link:"), "{list}");
        }
        for (id, ws) in &mut held {
            let seen = ws.ok("steps", json!({ "limit": 1000 })).await;
            assert_eq!(seen["steps"], json!([]), "{seen}");
            if ws.hello["role"] == "editor" {
                assert_eq!(seen["undo"]["actor"], format!("link:{id}"), "their own change, to undo");
            } else {
                assert_eq!((&seen["undo"], &seen["redo"]), (&Value::Null, &Value::Null));
            }
            assert!(ws.ok("comments", json!({ "sheet": sheet })).await.to_string().contains("look here"));
            for (op, mut params) in common::operation_script() {
                if !VIEWER_OPS.contains(&op) || op == "cancel" {
                    continue;
                }
                if !params["sheet"].is_null() {
                    params["sheet"] = json!(sheet);
                }
                if op == "steps" {
                    params["limit"] = json!(1000);
                }
                let sent = ws.send(op, params).await;
                let reply = ws.reply(sent).await.map(|r| r.to_string()).unwrap_or_default();
                for name in &names {
                    assert!(!reply.contains(name.as_str()), "{op} names {name}: {reply}");
                }
            }
            // Nor in what it is told as things happen.
            while let Ok(Some(ev)) = tokio::time::timeout(std::time::Duration::from_millis(300), ws.event_any()).await {
                let ev = ev.to_string();
                assert!(!ev.contains("agent") && names.iter().all(|n| !ev.contains(n.as_str())), "{ev}");
            }
        }
        for (_, ws) in held {
            ws.close().await;
        }
        owner.close().await;
        t.server.stop().await;
    })
    .await;
}

/// A signed-in person writes under their own name by a link: not once they are disabled.
#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_person_loses_the_link_they_had_open() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let made = t.owner.ok(Method::POST, &format!("/api/workbooks/{}/links", t.wa), Some(json!({ "role": "editor", "days": 7 }))).await;
        let mut headers = opened(&t, made["path"].as_str().unwrap()).await.unwrap();
        headers[1].1 += &format!("; alephgrid_session={}", t.outsider.cookie.as_deref().unwrap());
        let addr = t.server.anonymous().addr;
        let mut ws = Ws::try_connect_with(addr, &t.wa, &headers).await.unwrap();
        ws.ok("sheet_create", json!({ "name": "Mine" })).await;
        assert_eq!(ws.ok("steps", json!({ "limit": 5 })).await["undo"]["actor"], format!("user:{}", t.outsider.user_id()));
        t.admin.ok(Method::PATCH, &format!("/api/users/{}", t.outsider.user_id()), Some(json!({ "disabled": true }))).await;
        assert!(ws.closed().await);
        // The link is open to anyone, so also to them, under no name.
        let mut again = Ws::try_connect_with(addr, &t.wa, &headers).await.unwrap();
        assert_eq!(again.ok("steps", json!({ "limit": 5 })).await["undo"], Value::Null);
        again.close().await;
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_link_is_not_found() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let links = format!("/api/workbooks/{}/links", t.wa);
        let made = t.owner.ok(Method::POST, &links, Some(json!({ "role": "viewer", "days": 1 }))).await;
        let path = made["path"].as_str().unwrap();
        let holder = opened(&t, path).await.unwrap();
        t.server.state.auth.store.txn(|c| Ok(c.execute("UPDATE share_links SET expires_at = 1", [])?)).unwrap();
        assert_eq!(opened(&t, path).await.unwrap_err(), 404);
        assert_ne!(get(&t, &holder, &format!("/api/workbooks/{}", t.wa)).await, 200);
        // One whose maker no longer owns the space.
        let made = t.owner.ok(Method::POST, &links, Some(json!({ "role": "viewer", "days": 1 }))).await;
        t.admin.ok(Method::PUT, &format!("/api/spaces/{}/members", t.alpha), Some(json!({ "kind": "user", "principal": t.owner.user_id(), "role": "editor" }))).await;
        assert_eq!(opened(&t, made["path"].as_str().unwrap()).await.unwrap_err(), 404);
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_are_read_only_and_restored_as_one_step() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let base = format!("/api/workbooks/{}/versions", t.wa);
        let mut editor = t.editor.ws(&t.wa).await.unwrap();
        editor.ok("sheet_create", json!({ "name": "Plan" })).await;
        let sheet = editor.ok("sheets", json!({})).await.as_array().unwrap().iter().find(|s| s["name"] == "Plan").unwrap()["index"].as_u64().unwrap();
        editor.ok("sheet_set", type_in(sheet, 0, "before")).await;
        let v = t.editor.ok(Method::POST, &base, Some(json!({ "name": "First", "note": "as agreed" }))).await["id"].as_str().unwrap().to_string();
        editor.ok("sheet_set", type_in(sheet, 0, "after")).await;
        // Seen by who sees the workbook, in no list, and changed by nobody.
        let list = t.viewer.ok(Method::GET, &base, None).await;
        assert_eq!((list["versions"][0]["name"].as_str(), list["versions"][0]["note"].as_str()), (Some("First"), Some("as agreed")));
        assert!(!t.owner.ok(Method::GET, "/api/workbooks", None).await.to_string().contains(&v));
        assert_eq!(t.outsider.get(&format!("/api/workbooks/{v}")).await.0, 404);
        let mut old = t.owner.ws(&v).await.unwrap();
        assert_eq!(old.hello["role"], "viewer");
        assert_eq!(old.ok("sheet_cell_detail", json!({ "sheet": sheet, "row": 0, "column": 0 })).await["input"], "before");
        assert_eq!(old.code("sheet_set", type_in(sheet, 0, "x")).await.as_deref(), Some("forbidden"));
        assert_eq!(t.owner.send(Method::DELETE, &format!("/api/workbooks/{v}"), None).await.0, 403);
        // A viewer does not restore; an editor does, and undo takes it back.
        let restore = format!("{base}/{v}/restore");
        assert_eq!(t.viewer.post(&restore, json!({})).await.0, 403);
        t.editor.ok(Method::POST, &restore, None).await;
        let cell = json!({ "sheet": sheet, "row": 0, "column": 0 });
        assert_eq!(editor.ok("sheet_cell_detail", cell.clone()).await["input"], "before");
        assert_eq!(editor.ok("step_undo", json!({})).await["label"], "version restore");
        assert_eq!(editor.ok("sheet_cell_detail", cell).await["input"], "after");
        // Not past a lock.
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        owner.ok("set_sheet_locks", json!({ "sheet": sheet, "locks": { "sheet": true } })).await;
        assert_ne!(t.editor.post(&restore, json!({})).await.0, 200);
        owner.ok("unprotect_sheet", json!({ "sheet": sheet })).await;
        // It goes with its workbook.
        old.close().await;
        editor.close().await;
        owner.close().await;
        t.owner.ok(Method::DELETE, &format!("/api/workbooks/{}", t.wa), None).await;
        assert_eq!(t.owner.get(&format!("/api/workbooks/{v}")).await.0, 404);
        t.owner.ok(Method::DELETE, &format!("/api/trash/{}", t.wa), None).await;
        assert!(!dir.path().join(&v).exists());
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn templates_are_ones_own() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let list = t.viewer.ok(Method::GET, "/api/templates", None).await;
        assert_eq!(list["built_in"].as_array().unwrap().len(), 7);
        assert_eq!(t.viewer.post("/api/templates/budget", json!({ "space": t.alpha })).await.0, 403);
        let made = t.editor.ok(Method::POST, "/api/templates/budget", Some(json!({ "space": t.alpha }))).await["id"].as_str().unwrap().to_string();
        let own = t.editor.ok(Method::POST, &format!("/api/workbooks/{made}/template"), Some(json!({ "name": "Ours" }))).await["id"].as_str().unwrap().to_string();
        assert_eq!(t.editor.ok(Method::GET, "/api/templates", None).await["own"][0]["name"], "Ours");
        // Nobody else sees it, an owner of the space included.
        assert_eq!(t.owner.ok(Method::GET, "/api/templates", None).await["own"], json!([]));
        assert_eq!(t.owner.get(&format!("/api/workbooks/{own}")).await.0, 404);
        assert_eq!(t.owner.post(&format!("/api/templates/{own}"), json!({ "space": t.alpha })).await.0, 404);
        let copy = t.editor.ok(Method::POST, &format!("/api/templates/{own}"), Some(json!({ "space": t.alpha }))).await;
        assert_eq!(copy["name"], "Ours");
        let mut ws = t.editor.ws(copy["id"].as_str().unwrap()).await.unwrap();
        ws.ok("sheet_set", type_in(0, 3, "Rent and rates")).await;
        ws.close().await;
        t.editor.ok(Method::DELETE, &format!("/api/templates/{own}"), None).await;
        assert_eq!(t.editor.ok(Method::GET, "/api/templates", None).await["own"], json!([]));
        t.server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_by_link_needs_accounts() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let server = TestServer::start(dir.path()).await;
        let wb = server.create_workbook("w").await;
        let (status, v) = server.send(Method::POST, &format!("/api/workbooks/{wb}/links"), Some(json!({ "role": "viewer", "days": 7 }))).await;
        assert!((400..500).contains(&status) && v.to_string().contains("accounts"), "{status} {v}");
        server.stop().await;
    })
    .await;
}

/// An agent sees a hidden formula in no reply, though it acts for an owner here.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_formula_is_in_no_reply_to_an_agent() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        let key = t.owner.ok(Method::POST, "/api/agents", Some(json!({ "name": "a", "days": 1, "workbooks": [t.wa] }))).await["secret"].as_str().unwrap().to_string();
        let ask = async |name: &str, args: Value| {
            let r = t.owner.http.post(t.owner.url("/mcp")).bearer_auth(&key).json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } })).send().await.unwrap();
            r.text().await.unwrap()
        };
        let wb = &t.wa;
        let seen = ask("read_sheet", json!({ "workbook": wb, "sheet": "Kept", "range": "A1:B5" })).await;
        assert!(seen.contains("42") && !seen.contains("A1*21"), "{seen}");
        for (tool, args) in [
            ("read_range", json!({ "workbook": wb, "sheet": "Kept", "range": "A1:B5" })),
            ("describe_workbook", json!({ "workbook": wb })),
            ("search_catalog", json!({ "query": "Kept" })),
            ("write_cells", json!({ "workbook": wb, "sheet": "Kept", "start": "A2", "values": [["1"]] })),
            ("list_changesets", json!({ "workbook": wb })),
        ] {
            let seen = ask(tool, args).await;
            assert!(!seen.contains("*21"), "{tool}: {seen}");
        }
        let mut owner = t.owner.ws(wb).await.unwrap();
        assert_eq!(owner.ok("sheet_cell_detail", json!({ "sheet": sheet, "row": 1, "column": 0 })).await["input"], KEY, "nothing was written");
        owner.close().await;
        t.server.stop().await;
    })
    .await;
}

/// Ask as an agent of the workbook's owner.
async fn asked(t: &Team, key: &str, name: &str, args: Value) -> String {
    let r = t.owner.http.post(t.owner.url("/mcp")).bearer_auth(key).json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } })).send().await.unwrap();
    r.text().await.unwrap()
}

async fn agent_key(t: &Team, workbooks: Value) -> String {
    t.owner.ok(Method::POST, "/api/agents", Some(json!({ "name": "a", "days": 1, "workbooks": workbooks }))).await["secret"].as_str().unwrap().to_string()
}

/// A formula on an open sheet that asks for the text of a hidden one gets none, whoever wrote it.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_formula_is_not_told_by_another() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        protected(&t).await;
        let mut editor = t.editor.ws(&t.wa).await.unwrap();
        let open = editor.ok("sheet_create", json!({ "name": "Open" })).await["index"].as_u64().unwrap();
        editor.ok("sheet_set", type_in(open, 0, "=FORMULATEXT(Kept!A2)")).await;
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        owner.ok("agent_writing_set", json!({ "writing": { "mode": "direct", "limit": 500 } })).await;
        let key = agent_key(&t, json!([t.wa])).await;
        let wrote = asked(&t, &key, "write_cells", json!({ "workbook": t.wa, "sheet": "Open", "start": "A2", "values": [["=FORMULATEXT(Kept!A2)"], ["=Kept!A2"]], "operation_id": "one", "label": "a note" })).await;
        let seen = asked(&t, &key, "read_sheet", json!({ "workbook": t.wa, "sheet": "Open", "range": "A1:B5" })).await;
        assert!(seen.contains("42"), "it wrote and reads: {wrote} {seen}");
        assert!(seen.contains("#N/A") && !seen.contains("*21") && !wrote.contains("*21"), "{seen}");
        let mut viewer = t.viewer.ws(&t.wa).await.unwrap();
        for ws in [&mut viewer, &mut editor] {
            for row in 0..2 {
                let cell = ws.ok("sheet_cell_detail", json!({ "sheet": open, "row": row, "column": 0 })).await;
                assert_eq!(cell["display"], "#N/A", "{cell}");
            }
        }
        for ws in [viewer, editor, owner] {
            ws.close().await;
        }
        t.server.stop().await;
    })
    .await;
}

/// A version was saved before its workbook hid a formula and masked a column.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_shows_no_more_than_its_workbook_does_today() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team_with(dir.path(), |c| c.threads = Some(8)).await;
        let mut owner = t.owner.ws(&t.wa).await.unwrap();
        let sheet = owner.ok("sheet_create", json!({ "name": "Kept" })).await["index"].as_u64().unwrap();
        owner.ok("sheet_set", json!({ "sheet": sheet, "inputs": [{ "row": 0, "column": 0, "value": "2" }, { "row": 1, "column": 0, "value": KEY }] })).await;
        let base = format!("/api/workbooks/{}/versions", t.wa);
        let save = async |name: &str| t.owner.ok(Method::POST, &base, Some(json!({ "name": name }))).await["id"].as_str().unwrap().to_string();
        let plain = save("Before").await;
        owner.ok("sheet_set", type_in(sheet, 2, "=FORMULATEXT(A2)")).await;
        let told = save("With its text").await;
        owner.ok("sheet_set", type_in(sheet, 2, "")).await;
        let a2 = json!({ "sheet": sheet, "row": 1, "column": 0 });

        // Nothing is hidden yet: a viewer sees formulas, there as here.
        let mut old = t.viewer.ws(&plain).await.unwrap();
        assert_eq!(old.ok("sheet_cell_detail", a2.clone()).await["input"], KEY);
        owner.ok("set_sheet_locks", json!({ "sheet": sheet, "locks": { "sheet": true, "hidden": [{ "row": 1, "column": 0, "rows": 1, "columns": 1 }] } })).await;
        // At once, in the session that is open too, and in every read.
        let cell = old.ok("sheet_cell_detail", a2.clone()).await;
        assert!(cell["display"] == "42" && !cell.to_string().contains("*21"), "{cell}");
        for (op, mut params) in common::operation_script() {
            if !VIEWER_OPS.contains(&op) || op == "cancel" {
                continue;
            }
            if !params["sheet"].is_null() {
                params["sheet"] = json!(sheet);
            }
            let sent = old.send(op, params).await;
            let reply = old.reply(sent).await.map(|r| r.to_string()).unwrap_or_default();
            assert!(!reply.contains("*21"), "{op}: {reply}");
        }
        for (id, status) in [(&plain, 200), (&told, 404)] {
            let (s, all) = exported(&t.viewer, id, "xlsx").await;
            assert_eq!(s, status, "a workbook file of a version: {all:.300}");
            assert!(!all.contains("*21"));
        }
        // One whose cells show the text of a formula is not opened for them at all.
        let mut other = t.viewer.ws(&told).await.unwrap();
        for op in ["sheet_cell_detail", "sheets"] {
            assert_eq!(other.code(op, a2.clone()).await.as_deref(), Some("not_found"), "{op}");
        }
        // Who edits the workbook sees its formulas today, and so in its versions.
        let mut editors = t.editor.ws(&plain).await.unwrap();
        assert_eq!(editors.ok("sheet_cell_detail", a2).await["input"], KEY);

        // An agent opens no version: it has the masks of the day it was saved.
        t.owner.ok(Method::PUT, &format!("/api/workbooks/{}/labels", t.wa), Some(json!([{ "table": "t", "column": "s", "label": "restricted" }]))).await;
        for workbooks in [json!([t.wa]), Value::Null, json!([t.wa, plain])] {
            let (s, made) = t.owner.post("/api/agents", json!({ "name": "a", "days": 1, "space": t.alpha, "workbooks": workbooks })).await;
            if s != 200 {
                continue;
            }
            let key = made["secret"].as_str().unwrap();
            let live = asked(&t, key, "run_query", json!({ "workbook": t.wa, "sql": "SELECT count(*) AS n FROM t" })).await;
            assert!(!live.contains("not found"), "{live}");
            for (tool, args) in [("run_query", json!({ "workbook": plain, "sql": "SELECT s FROM t" })), ("describe_workbook", json!({ "workbook": plain })), ("read_sheet", json!({ "workbook": plain, "sheet": "Kept", "range": "A1:B5" }))] {
                let seen = asked(&t, key, tool, args).await;
                assert!(seen.contains("not found"), "{tool}: {seen}");
            }
        }
        // Nor does a copy of it become a workbook without them.
        let (s, v) = t.editor.post(&format!("/api/workbooks/{plain}/duplicate"), json!({})).await;
        assert!((400..500).contains(&s) && v.to_string().contains("hides more since"), "{s} {v}");
        for ws in [owner, old, other, editors] {
            ws.close().await;
        }
        t.server.stop().await;
    })
    .await;
}

/// A template takes the data of a workbook along: within its organization, by who may copy it
/// now, on record where it came from, and with its protection.
#[tokio::test(flavor = "multi_thread")]
async fn a_template_does_not_carry_data_past_its_space() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let sheet = protected(&t).await;
        t.owner.ok(Method::PUT, &format!("/api/workbooks/{}/labels", t.wa), Some(json!([{ "table": "t", "column": "s", "label": "restricted" }]))).await;
        let saved = t.editor.ok(Method::POST, &format!("/api/workbooks/{}/template", t.wa), Some(json!({ "name": "Ours" }))).await["id"].as_str().unwrap().to_string();
        let using = format!("/api/templates/{saved}");
        // The copy has the labels, the locks and what they hide.
        let made = t.editor.ok(Method::POST, &using, Some(json!({}))).await;
        let copy = made["id"].as_str().unwrap().to_string();
        assert_eq!(made["space"], t.alpha, "without a space: where it came from");
        let labels = t.editor.ok(Method::GET, &format!("/api/workbooks/{copy}/labels"), None).await;
        assert_eq!((labels[0]["column"].as_str(), labels[0]["label"].as_str()), (Some("s"), Some("restricted")), "{labels}");
        let mut viewer = t.viewer.ws(&copy).await.unwrap();
        let cell = viewer.ok("sheet_cell_detail", json!({ "sheet": sheet, "row": 1, "column": 0 })).await;
        assert!(cell["display"] == "42" && !cell.to_string().contains("*21"), "{cell}");
        viewer.close().await;
        let audit = async || t.admin.ok(Method::GET, &format!("/api/orgs/{}/audit?limit=50", t.org), None).await;
        let log = audit().await.to_string();
        assert!(log.contains("template_used"), "{log}");
        let entry = audit().await.as_array().unwrap().iter().find(|e| e["action"] == "template_used").cloned().unwrap();
        assert_eq!(entry["space_id"], t.alpha, "{entry}");
        assert!(entry.to_string().contains(&copy), "{entry}");

        // Not into another organization, also for one who edits there.
        let other = t.admin.ok(Method::POST, "/api/orgs", Some(json!({ "name": "Elsewhere" }))).await["id"].as_str().unwrap().to_string();
        let far = t.admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Far", "org": other }))).await["id"].as_str().unwrap().to_string();
        let code = t.admin.invite(&other, "editor@example.com", Some(&far), Some("owner")).await;
        let (s, v) = t.editor.post("/api/invites/accept", json!({ "code": code })).await;
        assert_eq!(s, 200, "{v}");
        let (s, v) = t.editor.post(&using, json!({ "space": far })).await;
        assert!(s == 400 && v.to_string().contains("organization"), "{s} {v}");
        // Within it, to a space of their own, on record in the space it came from.
        t.admin.ok(Method::PUT, &format!("/api/spaces/{}/members", t.beta), Some(json!({ "kind": "user", "principal": t.editor.user_id(), "role": "editor" }))).await;
        let there = t.editor.ok(Method::POST, &using, Some(json!({ "space": t.beta }))).await["id"].as_str().unwrap().to_string();
        let all = audit().await;
        let entry = all.as_array().unwrap().iter().find(|e| e["action"] == "template_used" && e.to_string().contains(&there)).cloned().unwrap();
        assert_eq!(entry["space_id"], t.alpha, "{entry}");

        // What the workbook masks since is not in it: save it again.
        t.owner.ok(Method::PUT, &format!("/api/workbooks/{}/labels", t.wa), Some(json!([{ "table": "t", "column": "n", "label": "confidential" }]))).await;
        let (s, v) = t.editor.post(&using, json!({ "space": t.beta })).await;
        assert!((400..500).contains(&s) && v.to_string().contains("Save it again"), "{s} {v}");
        let again = t.editor.ok(Method::POST, &format!("/api/workbooks/{}/template", t.wa), Some(json!({ "name": "Ours 2" }))).await["id"].as_str().unwrap().to_string();
        t.editor.ok(Method::POST, &format!("/api/templates/{again}"), Some(json!({}))).await;
        // Not after they lost the role that lets them copy it.
        t.admin.ok(Method::PUT, &format!("/api/spaces/{}/members", t.alpha), Some(json!({ "kind": "user", "principal": t.editor.user_id(), "role": "viewer" }))).await;
        for space in [json!({}), json!({ "space": t.beta })] {
            assert_eq!(t.editor.post(&format!("/api/templates/{again}"), space).await.0, 403);
        }
        t.server.stop().await;
    })
    .await;
}

/// The commenter's role is given wherever a member's role is: by invitation, by hand, to a
/// group and by link. A service token does not have it: it only reads.
#[tokio::test(flavor = "multi_thread")]
async fn a_commenter_is_a_member_like_others() {
    in_time(async {
        let dir = tempfile::tempdir().unwrap();
        let t = team(dir.path()).await;
        let code = t.admin.invite(&t.org, "notes@example.com", Some(&t.alpha), Some("commenter")).await;
        let invited = t.server.accept(&code, "notes", PASSWORD).await;
        let members = format!("/api/spaces/{}/members", t.alpha);
        t.owner.ok(Method::PUT, &members, Some(json!({ "kind": "user", "principal": t.viewer.user_id(), "role": "commenter" }))).await;
        t.owner.ok(Method::PUT, &members, Some(json!({ "kind": "group", "principal": "analysts", "role": "commenter" }))).await;
        assert_eq!(t.owner.ok(Method::GET, &members, None).await.as_array().unwrap().iter().filter(|m| m["role"] == "commenter").count(), 3);
        for who in [&invited, &t.viewer] {
            let mut ws = who.ws(&t.wa).await.unwrap();
            assert_eq!(ws.hello["role"], "commenter");
            assert_eq!(ws.code("sheet_create", json!({ "name": "no" })).await.as_deref(), Some("forbidden"));
            ws.close().await;
        }
        t.owner.ok(Method::POST, &format!("/api/workbooks/{}/links", t.wa), Some(json!({ "role": "commenter", "days": 1 }))).await;
        let (s, v) = t.owner.post(&format!("/api/spaces/{}/tokens", t.alpha), json!({ "name": "t", "role": "commenter", "days": 1 })).await;
        assert!(s == 400 && v.to_string().contains("role for people"), "{s} {v}");
        t.server.stop().await;
    })
    .await;
}
