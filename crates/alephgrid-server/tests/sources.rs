//! Connected Tables against a real Postgres, when `ALEPHGRID_TEST_POSTGRES_URL` names one
//! (`postgres://user:password@127.0.0.1:5432/db`, a user that may create tables; test only):
//! refresh and its events, schedules, read-only on the server, write-back of a person's own
//! edits, a conflict, and an agent that may do none of it.
//!
//! And against a real MySQL or MariaDB, when `ALEPHGRID_TEST_MYSQL_URL` names one
//! (`mysql://user:password@127.0.0.1:3306/db`, a user that may create tables; test only).

mod common;

use common::*;
use reqwest::Method;
use serde_json::{json, Value};

struct Pg {
    client: tokio_postgres::Client,
    config: Value,
    user: String,
    password: String,
}

impl Pg {
    async fn open(table: &str) -> Option<Pg> {
        let url = std::env::var("ALEPHGRID_TEST_POSTGRES_URL").ok()?;
        let (auth, place) = url.split_once("://")?.1.split_once('@')?;
        let (user, password) = auth.split_once(':').unwrap_or((auth, ""));
        let (hostport, db) = place.split_once('/')?;
        let (host, port) = hostport.split_once(':').unwrap_or((hostport, "5432"));
        let db = db.split('?').next()?;
        let mut c = tokio_postgres::Config::new();
        c.host(host).port(port.parse().ok()?).user(user).password(password).dbname(db);
        let stream = tokio::net::TcpStream::connect((host, port.parse::<u16>().ok()?)).await.expect("connect");
        let (client, conn) = c.connect_raw(stream, tokio_postgres::NoTls).await.expect("sign in");
        tokio::spawn(conn);
        client
            .batch_execute(&format!(
                "DROP TABLE IF EXISTS public.{table};
                 CREATE TABLE public.{table} (id bigint PRIMARY KEY, city text, amount numeric(12,2));
                 INSERT INTO public.{table} SELECT g, 'c' || g, g * 1.5 FROM generate_series(1, 50) g;"
            ))
            .await
            .unwrap();
        let config = json!({ "kind": "postgres", "host": host, "port": port.parse::<u16>().ok()?, "database": db, "user": user, "sslmode": "disable" });
        Some(Pg { client, config, user: user.into(), password: password.into() })
    }

    async fn run(&self, sql: &str) {
        self.client.batch_execute(sql).await.unwrap();
    }

    async fn text(&self, sql: &str) -> String {
        self.client.query_one(sql, &[]).await.unwrap().get::<_, Option<String>>(0).unwrap_or_default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_schedule_and_write_back() {
    let Some(pg) = Pg::open("alephgrid_sources_test").await else { return };
    // As the program does for a local window (main.rs): this computer's databases may be named.
    alephgrid_server::governance::lake::ALLOW_OWN_POSTGRES.store(true, std::sync::atomic::Ordering::Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("W").await;
    let ok = |(s, v): (u16, Value)| {
        assert!(s < 300, "{s}: {v}");
        v
    };
    let space = ok(server.get("/api/spaces").await)[0]["id"].as_str().unwrap().to_string();
    let conn = ok(server.send(Method::POST, &format!("/api/spaces/{space}/lake"), Some(json!({ "name": "db", "config": pg.config, "secret": { "secret": pg.password } }))).await);
    let made = ok(server.send(Method::POST, &format!("/api/workbooks/{wb}/sources"), Some(json!({ "connection": conn["id"], "schema": "public", "table": "alephgrid_sources_test", "name": "orders" }))).await);
    let src = format!("/api/workbooks/{wb}/sources/{}", made["link"]["id"].as_str().unwrap());
    let mut ws = server.ws(&wb).await;
    let table = |sheets: &Value| sheets.as_array().unwrap().iter().flat_map(|s| s["tables"].as_array().cloned().unwrap_or_default()).find(|t| t["name"] == "orders").unwrap();
    let t = table(&ws.ok("sheets", json!({})).await);
    let view = t["view_id"].clone();
    let ids = ws.ok("view_records", json!({ "view_id": view, "start": 0, "count": 50 })).await["ids"].clone();
    let one = |row: usize, column: &str, value: &str| json!({ "view_id": view, "edits": [{ "row": row, "column": column, "value": value, "record": ids[row] }] });

    // Read-only on the server.
    for (op, args) in [
        ("edit", one(0, "city", "x")),
        ("insert_rows", json!({ "view_id": view, "at": 0, "count": 1, "view_rev": t["view_rev"] })),
        ("delete_rows", json!({ "view_id": view, "start": 0, "count": 1, "records": [ids[0]] })),
        ("sql_change", json!({ "sql": "UPDATE orders SET city = 'x'" })),
    ] {
        let e = ws.call(op, args).await.unwrap_err();
        assert!(e.contains("connected"), "{op}: {e}");
    }

    // A refresh and its events.
    pg.run("UPDATE public.alephgrid_sources_test SET city = 'Lima' WHERE id = 2; DELETE FROM public.alephgrid_sources_test WHERE id = 50").await;
    let r = ok(server.send(Method::POST, &format!("{src}/refresh"), Some(json!({ "full": true }))).await);
    assert_eq!((r["outcome"]["updated"].as_u64(), r["outcome"]["deleted"].as_u64()), (Some(1), Some(1)), "{r}");
    assert_eq!(ws.event("source_refresh").await.unwrap()["phase"], "started");

    // Schedules.
    let c = ok(server.send(Method::PUT, &format!("{src}/schedule"), Some(json!({ "daily_at": "09:00", "time_zone": "Asia/Kolkata" }))).await);
    assert_eq!(c["next_refresh_at"].as_u64().unwrap() % 86_400_000, (3 * 60 + 30) * 60_000);
    for bad in [json!({ "daily_at": "25:00" }), json!({ "daily_at": "09:00", "time_zone": "Mars/Base" }), json!({ "every_minutes": 4 }), json!({ "every_minutes": 60, "daily_at": "09:00" })] {
        assert_eq!(server.send(Method::PUT, &format!("{src}/schedule"), Some(bad)).await.0, 400);
    }

    // Write-back: what is missing, then on.
    assert_eq!(ok(server.get(&format!("{src}/writeback")).await)["needs"], "credential");
    ok(server.send(Method::PUT, &format!("/api/spaces/{space}/lake/{}/write-credential", conn["id"].as_str().unwrap()), Some(json!({ "user": pg.user, "password": pg.password }))).await);
    if ok(server.get(&format!("{src}/writeback")).await)["needs"] == "marker" {
        ok(server.send(Method::POST, &format!("{src}/marker"), None).await);
    }
    ok(server.send(Method::PUT, &format!("{src}/writeback"), Some(json!({ "enabled": true }))).await);
    ws.ok("edit", one(4, "city", "Oslo")).await;
    ws.ok("delete_rows", json!({ "view_id": view, "start": 9, "count": 1, "records": [ids[9]] })).await;
    ws.ok("edit", json!({ "view_id": view, "view_rev": t["view_rev"], "edits": [{ "row": 49, "column": "id", "value": "100" }, { "row": 49, "column": "city", "value": "New" }] })).await;
    assert_eq!(pg.text("SELECT city FROM public.alephgrid_sources_test WHERE id = 5").await, "c5", "nothing is sent yet");
    let d = ws.ok("source_drafts", json!({ "table": "orders" })).await;
    assert_eq!(d["rows"], 3, "{d}");
    // Only what was reviewed is sent: something typed since is looked at first.
    assert_eq!(server.send(Method::POST, &format!("{src}/send"), None).await.0, 400);
    ws.ok("edit", one(4, "city", "Bergen")).await;
    let (s, v) = server.send(Method::POST, &format!("{src}/send"), Some(json!({ "digest": d["digest"] }))).await;
    assert!(s == 409 && v["error"].as_str().unwrap().contains("changed since"), "{s} {v}");
    assert_eq!(pg.text("SELECT city FROM public.alephgrid_sources_test WHERE id = 5").await, "c5", "nothing was sent");
    ws.ok("edit", one(4, "city", "Oslo")).await;
    let d = ws.ok("source_drafts", json!({ "table": "orders" })).await;
    let r = ok(server.send(Method::POST, &format!("{src}/send"), Some(json!({ "digest": d["digest"] }))).await);
    assert_eq!(r["status"], "sent", "{r}");
    assert_eq!(pg.text("SELECT string_agg(id || city, ',' ORDER BY id) FROM public.alephgrid_sources_test WHERE id IN (5, 10, 100)").await, "5Oslo,100New");

    // A row that moved at the source: nothing is written, and both values are shown.
    ws.ok("edit", one(11, "city", "Mine")).await;
    ws.ok("edit", one(12, "city", "Also mine")).await;
    pg.run("UPDATE public.alephgrid_sources_test SET city = 'Theirs' WHERE id = 12").await;
    let d = ws.ok("source_drafts", json!({ "table": "orders" })).await;
    let r = ok(server.send(Method::POST, &format!("{src}/send"), Some(json!({ "digest": d["digest"] }))).await);
    assert_eq!(r["status"], "conflict", "{r}");
    assert!(r["reason"].as_str().unwrap().contains("id=12"), "{r}");
    assert_eq!(pg.text("SELECT city FROM public.alephgrid_sources_test WHERE id = 13").await, "c13");
    let d = ws.ok("source_drafts", json!({ "table": "orders" })).await;
    assert_eq!(d["conflicts"], 1, "{d}");

    // An agent makes no drafts, and its token opens none of the routes.
    let made = ok(server.send(Method::POST, "/api/agents", Some(json!({ "name": "A", "workbooks": [wb], "days": 7, "scopes": ["read", "propose"] }))).await);
    let token = made["secret"].as_str().unwrap();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "write_cells", "arguments": { "workbook": wb, "sheet": "orders", "start": "B2", "values": [["x"]], "label": "l", "operation_id": "o" } } });
    let v: Value = server.http.post(server.url("/mcp")).bearer_auth(token).json(&body).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["result"]["isError"], true, "{v}");
    let r = server.http.post(server.url(&format!("{src}/send"))).bearer_auth(token).send().await.unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());

    // In the trash, its schedule is gone.
    ok(server.send(Method::DELETE, &format!("/api/workbooks/{wb}"), None).await);
    pg.run("DROP TABLE public.alephgrid_sources_test").await;
}

/// Two people typed what waits, and a rule asks for another person: neither of them can approve
/// it, whoever sends it; a third person can.
#[tokio::test(flavor = "multi_thread")]
async fn who_typed_a_change_does_not_approve_it() {
    let Some(pg) = Pg::open("alephgrid_authors_test").await else { return };
    alephgrid_server::governance::lake::ALLOW_PRIVATE_ENDPOINTS.store(true, std::sync::atomic::Ordering::Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start_accounts(dir.path(), |_| {}).await;
    let admin = server.admin().await;
    let org = admin.me["orgs"][0]["org"]["id"].as_str().unwrap().to_string();
    let space = admin.ok(Method::POST, "/api/spaces", Some(json!({ "name": "Alpha" }))).await["id"].as_str().unwrap().to_string();
    let wb = admin.ok(Method::POST, "/api/workbooks", Some(json!({ "name": "w", "space": space }))).await["id"].as_str().unwrap().to_string();
    let mut people = Vec::new();
    for name in ["dana", "erin", "third"] {
        let code = admin.invite(&org, &format!("{name}@example.com"), Some(&space), Some("owner")).await;
        people.push(server.accept(&code, name, "a long enough password").await);
    }
    let (dana, erin, third) = (&people[0], &people[1], &people[2]);
    let conn = dana.ok(Method::POST, &format!("/api/spaces/{space}/lake"), Some(json!({ "name": "db", "config": pg.config, "secret": { "secret": pg.password } }))).await;
    let made = dana.ok(Method::POST, &format!("/api/workbooks/{wb}/sources"), Some(json!({ "connection": conn["id"], "schema": "public", "table": "alephgrid_authors_test", "name": "orders" }))).await;
    let src = format!("/api/workbooks/{wb}/sources/{}", made["link"]["id"].as_str().unwrap());
    dana.ok(Method::PUT, &format!("/api/spaces/{space}/lake/{}/write-credential", conn["id"].as_str().unwrap()), Some(json!({ "user": pg.user, "password": pg.password }))).await;
    if dana.ok(Method::GET, &format!("{src}/writeback"), None).await["needs"] == "marker" {
        dana.ok(Method::POST, &format!("{src}/marker"), None).await;
    }
    dana.ok(Method::PUT, &format!("{src}/writeback"), Some(json!({ "enabled": true }))).await;
    dana.ok(Method::PUT, &format!("/api/spaces/{space}/policy"), Some(json!({ "rules": [{ "name": "Another person", "action": "require", "approvals": 1 }] }))).await;

    let mut ws = erin.ws(&wb).await.unwrap();
    let t = ws.ok("sheets", json!({})).await.as_array().unwrap().iter().flat_map(|s| s["tables"].as_array().cloned().unwrap_or_default()).find(|t| t["name"] == "orders").unwrap();
    let ids = ws.ok("view_records", json!({ "view_id": t["view_id"], "start": 0, "count": 5 })).await["ids"].clone();
    ws.ok("edit", json!({ "view_id": t["view_id"], "edits": [{ "row": 0, "column": "city", "value": "Oslo", "record": ids[0] }] })).await;
    let mut wd = dana.ws(&wb).await.unwrap();
    wd.ok("sheets", json!({})).await;
    wd.ok("edit", json!({ "view_id": t["view_id"], "edits": [{ "row": 1, "column": "city", "value": "Lima", "record": ids[1] }] })).await;
    // Each sees whose the others' are, by name.
    let d = wd.ok("source_drafts", json!({ "table": "orders" })).await;
    let by: Vec<&Value> = d["cells"].as_array().unwrap().iter().map(|c| &c["by"]).collect();
    assert!(by.contains(&&json!("erin")) && by.iter().any(|b| b.is_null()), "{d}");

    let r = dana.ok(Method::POST, &format!("{src}/send"), Some(json!({ "digest": d["digest"] }))).await;
    assert_eq!(r["status"], "waiting", "{r}");
    let decide = format!("/api/workbooks/{wb}/changesets/{}/decide", r["changeset"].as_str().unwrap());
    for who in [erin, dana] {
        let (s, v) = who.post(&decide, json!({ "approve": true })).await;
        assert_eq!(s, 403, "{v}");
    }
    assert_eq!(pg.text("SELECT city FROM public.alephgrid_authors_test WHERE id = 1").await, "c1");
    let (s, v) = third.post(&decide, json!({ "approve": true })).await;
    assert_eq!((s, v["state"].as_str()), (200, Some("applied")), "{v}");
    assert_eq!(pg.text("SELECT string_agg(city, ',' ORDER BY id) FROM public.alephgrid_authors_test WHERE id < 3").await, "Oslo,Lima");

    // Dana turned write-back on. When they may no longer change the workbook, the refresh that
    // catches up with a write-back does not run for them either.
    third.ok(Method::PUT, &format!("/api/spaces/{space}/members"), Some(json!({ "kind": "user", "principal": dana.user_id(), "role": "viewer" }))).await;
    let store = &server.state.auth.store;
    store.txn(|c| Ok(c.execute("UPDATE source_links SET reconcile = true, next_refresh_at = 1, last_error = NULL", [])?)).unwrap();
    let _runner = alephgrid_server::governance::refreshes::start(&server.state);
    let paused = || store.txn(|c| Ok(c.query_row("SELECT coalesce(paused, '') FROM source_links", [], |r| r.get::<_, String>(0))?)).unwrap();
    for _ in 0..90 {
        if !paused().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    assert!(paused().contains("has no access any more"), "{:?}", paused());
    pg.run("DROP TABLE public.alephgrid_authors_test").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mysql_table_is_read_refreshed_and_never_written() {
    use mysql_async::prelude::Queryable;
    let Ok(url) = std::env::var("ALEPHGRID_TEST_MYSQL_URL") else { return };
    let opts = mysql_async::Opts::from_url(&url).expect("a mysql:// address");
    let config = json!({ "kind": "mysql", "host": opts.ip_or_hostname(), "port": opts.tcp_port(), "database": opts.db_name().unwrap(), "user": opts.user().unwrap(), "sslmode": "disable" });
    let (db, password) = (opts.db_name().unwrap().to_string(), opts.pass().unwrap_or("").to_string());
    let mut source = mysql_async::Conn::new(opts).await.unwrap();
    for sql in [
        "DROP TABLE IF EXISTS alephgrid_mysql_test",
        "CREATE TABLE alephgrid_mysql_test (id BIGINT UNSIGNED PRIMARY KEY, amount DECIMAL(12,2), flag BIT(1), at DATETIME(6), note VARCHAR(40)) CHARACTER SET utf8mb4",
        "INSERT INTO alephgrid_mysql_test VALUES (18446744073709551615, 1.50, b'1', '2026-01-02 03:04:05.000006', 'caf\u{e9}'), (2, NULL, b'0', NULL, ''), (3, -0.01, NULL, NULL, NULL)",
    ] {
        source.query_drop(sql).await.unwrap();
    }
    // As the program does for a local window (main.rs): this computer's databases may be named.
    alephgrid_server::governance::lake::ALLOW_OWN_POSTGRES.store(true, std::sync::atomic::Ordering::Relaxed);
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let wb = server.create_workbook("W").await;
    let ok = |(s, v): (u16, Value)| {
        assert!(s < 300, "{s}: {v}");
        v
    };
    let space = ok(server.get("/api/spaces").await)[0]["id"].as_str().unwrap().to_string();
    let lake = format!("/api/spaces/{space}/lake");
    let conn = ok(server.send(Method::POST, &lake, Some(json!({ "name": "db", "config": config, "secret": { "secret": password } }))).await);
    let sources = format!("/api/workbooks/{wb}/sources");
    let link = |body: Value| {
        let mut body = body;
        body["connection"] = conn["id"].clone();
        body
    };

    // Objects outside the connection's database are not found.
    let (s, v) = server.send(Method::POST, &format!("{sources}/preview"), Some(link(json!({ "schema": "mysql", "table": "user" })))).await;
    assert_eq!(s, 404, "{v}");

    let made = ok(server.send(Method::POST, &sources, Some(link(json!({ "schema": db, "table": "alephgrid_mysql_test", "name": "t" })))).await);
    let mut ws = server.ws(&wb).await;
    let rows = ws.ok("query", json!({ "sql": "SELECT id::VARCHAR, amount::VARCHAR, flag, \"at\"::VARCHAR, note FROM t ORDER BY id" })).await["rows"].clone();
    assert_eq!(rows, json!([["2", null, false, null, ""], ["3", "-0.01", null, null, null], ["18446744073709551615", "1.50", true, "2026-01-02 03:04:05.000006", "caf\u{e9}"]]));

    // A refresh merges by the key.
    let src = format!("{sources}/{}", made["link"]["id"].as_str().unwrap());
    for sql in ["UPDATE alephgrid_mysql_test SET amount = 9 WHERE id = 2", "DELETE FROM alephgrid_mysql_test WHERE id = 3", "INSERT INTO alephgrid_mysql_test (id) VALUES (4)"] {
        source.query_drop(sql).await.unwrap();
    }
    let r = ok(server.send(Method::POST, &format!("{src}/refresh"), Some(json!({}))).await);
    assert_eq!((r["outcome"]["inserted"].as_u64(), r["outcome"]["updated"].as_u64(), r["outcome"]["deleted"].as_u64()), (Some(1), Some(1), Some(1)), "{r}");

    // Nothing is written back, and no credential for it is taken.
    for (path, body) in [(format!("{src}/writeback"), json!({ "enabled": true })), (format!("{lake}/{}/write-credential", conn["id"].as_str().unwrap()), json!({ "user": "u", "password": "p" }))] {
        let (s, v) = server.send(Method::PUT, &path, Some(body)).await;
        assert!(s == 400 && v["error"].as_str().unwrap().contains("read only"), "{path}: {s} {v}");
    }
    let e = ws.call("sql_change", json!({ "sql": "UPDATE t SET note = 'x'" })).await.unwrap_err();
    assert!(e.contains("connected"), "{e}");
    source.query_drop("DROP TABLE alephgrid_mysql_test").await.unwrap();
}

/// A Postgres source that signs the server in and then says nothing does not hold up the
/// reconciler: the scheduler that calls it goes on, and another space's intents are asked about.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_source_does_not_hold_up_the_reconciler() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    alephgrid_server::governance::lake::ALLOW_PRIVATE_ENDPOINTS.store(true, std::sync::atomic::Ordering::Relaxed);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = asked.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut b = [0u8; 4096];
                let _ = s.read(&mut b).await;
                // AuthenticationOk, ReadyForQuery; then silence.
                s.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I']).await.unwrap();
                if s.read(&mut b).await.unwrap_or(0) > 0 {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                std::future::pending::<()>().await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let server = TestServer::start(dir.path()).await;
    let (_, spaces) = server.get("/api/spaces").await;
    let space = spaces[0]["id"].as_str().unwrap().to_string();
    let config = json!({ "kind": "postgres", "host": "127.0.0.1", "port": port, "database": "d", "user": "u", "sslmode": "disable" });
    let config: alephgrid_server::governance::lake::LakeConfig = serde_json::from_value(config).unwrap();
    let store = &server.state.auth.store;
    let secret: alephgrid_server::governance::lake::LakeSecret = serde_json::from_value(json!({ "secret": "p" })).unwrap();
    let conn = alephgrid_server::governance::lake::create(store, &space, "db", &config, Some(&secret), "t").unwrap();
    store
        .txn(|c| {
            for attempt in ["a1", "a2"] {
                c.execute(
                    "INSERT INTO source_writebacks (attempt, workbook, changeset, kind, link_id, connection_id, space_id, source_table, actor, status, started_at) VALUES (?, 'w', ?, 'apply', 'l', ?, ?, 'public.t', 'a', 'intent', 1)",
                    duckdb::params![attempt, attempt, conn.id, space],
                )?;
            }
            Ok(())
        })
        .unwrap();
    for _ in 0..2 {
        tokio::time::timeout(std::time::Duration::from_secs(5), alephgrid_server::governance::writeback::settle(&server.state)).await.expect("the scheduler goes on");
    }
    eventually("the source to be asked", || asked.load(std::sync::atomic::Ordering::SeqCst) == 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "one question at a time for a space");
    // Not stopped in order: the question still waits for its answer.
}
