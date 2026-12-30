//! Realms beyond `default` (docs/AUTH_ARCHITECTURE.md §6; backlog EA.8). Paid module:
//! compiled only with the cargo feature `realms` (decision 0001 Q7).
//!
//! A realm is an identity boundary for an unrelated tenant on the same server: its own users,
//! organizations, sessions, invitations, agent grants, OAuth clients and tokens, passkeys,
//! receipts and workbooks, and its own issuer `{public_url}/realms/{slug}`.
//!
//! **How isolation is built.** Each realm runs as its own server state under
//! `<data dir>/.realms/<slug>/`: its own control database, its own master key (so its keys
//! rotate on their own and a leak of one realm's key forges nothing in another), its own
//! receipt chain and its own workbook runtime. Rows of one realm cannot be found from another
//! because they are in another database; the `realm_id` filter of the store stays as a second
//! wall. Requests reach a realm through one dispatcher at `/realms/{slug}/…`, which:
//!
//! * strips the prefix, so the realm sees ordinary paths;
//! * passes only the realm's own cookies, renamed (`__Host-alephgrid_session_<slug>` becomes
//!   `__Host-alephgrid_session`), and renames the cookies it sets the other way, so a session
//!   of one realm is never presented to another (EA.8.2: `session.realm == request.realm`);
//! * puts the prefix back on redirects within the server.
//!
//! The well-known documents of a realm's issuer are also served at the RFC 8414 and RFC 9728
//! locations (`/.well-known/oauth-authorization-server/realms/{slug}` and
//! `/.well-known/oauth-protected-resource/realms/{slug}/mcp`).
//!
//! The default realm's instance admins create, list, disable and enable realms
//! (`/api/admin/realms`). A new realm starts empty with a one-time setup code, which its first
//! admin enters at `/realms/{slug}/setup`; from then on that realm's own admins run it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use duckdb::params;
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::auth::Principal;
use crate::http::ApiResult;
use crate::state::{AppState, Shared};

/// Cookies a realm may see, by their name inside the realm.
const REALM_COOKIES: &[&str] = &[crate::auth::SECURE_SESSION_COOKIE, crate::auth::SESSION_COOKIE, crate::auth::oidc::FLOW_COOKIE];

/// Slugs that would collide with something.
const RESERVED: &[&str] = &["default", "api", "admin", "assets", "static", "well-known", "oauth", "mcp", "ws", "realms"];

struct Live {
    state: Shared,
    router: axum::Router,
    _janitor: tokio::task::JoinHandle<()>,
}

/// The realms of this server (besides `default`).
pub struct Realms {
    root: Shared,
    web_dir: Option<PathBuf>,
    live: RwLock<HashMap<String, Arc<Live>>>,
}

static REALMS: OnceLock<Arc<Realms>> = OnceLock::new();

/// Whether `slug` can name a new realm: a plain name that is not a device's name on Windows,
/// because the realm's directory gets it too.
pub fn valid_slug(slug: &str) -> bool {
    plain_slug(slug) && !crate::names::is_device(slug)
}

/// Whether `slug` can be a realm's name: 2 to 32 of `a-z 0-9 -`, starting with a letter or digit.
fn plain_slug(slug: &str) -> bool {
    let ok_len = (2..=32).contains(&slug.len());
    let ok_chars = slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok_len && ok_chars && !slug.starts_with('-') && !slug.ends_with('-') && !RESERVED.contains(&slug)
}

fn realm_dir(root: &Shared, slug: &str) -> PathBuf {
    root.config.data_dir.join(".realms").join(slug)
}

/// Open every enabled realm (at start). Realms need multi-user mode and `--public-url`.
pub fn start(root: &Shared, web_dir: Option<PathBuf>) -> Result<Arc<Realms>> {
    let realms = Arc::new(Realms { root: root.clone(), web_dir, live: RwLock::new(HashMap::new()) });
    let rows: Vec<String> = root.auth.store.txn(|c| {
        let mut s = c.prepare("SELECT slug FROM realms WHERE id <> 'default' AND disabled_at IS NULL ORDER BY created_at")?;
        let rows = s.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    for slug in rows {
        match realms.open(&slug) {
            Ok(live) => {
                realms.live.write().unwrap().insert(slug.clone(), live);
                tracing::info!("realm {slug} is open at /realms/{slug}");
            }
            Err(e) => tracing::error!("realm {slug} could not open: {e:#}"),
        }
    }
    let _ = REALMS.set(realms.clone());
    Ok(realms)
}

/// Checkpoint and close every realm (shutdown).
pub fn checkpoint_all() {
    if let Some(r) = REALMS.get() {
        for live in r.live.read().unwrap().values() {
            live.state.checkpoint_all();
        }
    }
}

impl Realms {
    fn open(&self, slug: &str) -> Result<Arc<Live>> {
        let root = &self.root.config;
        if root.auth.mode == crate::auth::AuthMode::Local {
            bail!("realms need --auth with people signing in, not local mode");
        }
        let base = root.auth.public_url.as_deref().ok_or_else(|| anyhow!("realms need --public-url"))?;
        // The slug names a directory and comes from the control database, which can come from
        // an archive: never build a path from one that is not a plain name (SEC.02).
        // A realm made before devices were refused still opens where it can.
        if !plain_slug(slug) || (cfg!(windows) && !valid_slug(slug)) {
            bail!("realm {slug:?} has a name that is not valid; it is not opened");
        }
        let dir = realm_dir(&self.root, slug);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        // In a cluster, a realm's nodes sign their messages with this node's ticket key, which
        // the peers already trust (--cluster-trust).
        if root.cluster.is_some() {
            let (from, to) = (root.data_dir.join(".control").join("keys").join("ticket.key"), dir.join(".control").join("keys").join("ticket.key"));
            if from.exists() && !to.exists() {
                std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
                // A copy keeps the mode on Unix; Windows gives it the folder's access list instead.
                #[cfg(windows)]
                std::io::Write::write_all(&mut alephgrid_auth::private::open_new(&std::fs::OpenOptions::new(), &to)?, &zeroize::Zeroizing::new(std::fs::read(&from)?))?;
                #[cfg(not(windows))]
                std::fs::copy(&from, &to).with_context(|| format!("giving realm {slug} this node's ticket key"))?;
            }
        }
        let config = root.for_realm(slug, dir, format!("{}/realms/{slug}", base.trim_end_matches('/')));
        let state = AppState::new(config).with_context(|| format!("opening realm {slug}"))?;
        let janitor = crate::state::start_janitor(&state);
        if let Err(e) = crate::cluster::start(&state) {
            tracing::warn!("realm {slug}: cluster messages are off: {e:#}");
        }
        let router = crate::http::router(state.clone(), self.web_dir.clone());
        Ok(Arc::new(Live { state, router, _janitor: janitor }))
    }

    fn get(&self, slug: &str) -> Option<Arc<Live>> {
        self.live.read().unwrap().get(slug).cloned()
    }

    /// A realm another node of the cluster created since this one started: open it here on
    /// its first request, if the shared registry has it and it is enabled.
    fn get_or_open(&self, slug: &str) -> Option<Arc<Live>> {
        if let Some(l) = self.get(slug) {
            return Some(l);
        }
        self.root.config.control_db.as_ref()?;
        let enabled: i64 = self.root.auth.store.txn(|c| Ok(c.query_row("SELECT count(*) FROM realms WHERE slug = ? AND id <> 'default' AND disabled_at IS NULL", params![slug], |r| r.get(0))?)).ok()?;
        if enabled == 0 {
            return None;
        }
        let _one = OPENING.lock().unwrap();
        if let Some(l) = self.get(slug) {
            return Some(l);
        }
        match self.open(slug) {
            Ok(live) => {
                self.live.write().unwrap().insert(slug.to_string(), live.clone());
                tracing::info!("realm {slug} (made on another node) is open here");
                Some(live)
            }
            Err(e) => {
                tracing::error!("realm {slug} could not open: {e:#}");
                None
            }
        }
    }
}

/// One realm opened lazily at a time.
static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());

// ------------------------------------------------------------------ dispatcher

/// Rename the realm's own cookies to their names inside it; drop every other cookie.
fn realm_cookies(header: &str, slug: &str) -> String {
    header
        .split(';')
        .filter_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            let inner = k.strip_suffix(&format!("_{slug}"))?;
            REALM_COOKIES.contains(&inner).then(|| format!("{inner}={v}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A `Set-Cookie` from the realm, renamed and scoped for the browser.
fn outer_cookie(value: &str, slug: &str) -> String {
    let (pair, attrs) = value.split_once(';').unwrap_or((value, ""));
    let Some((name, v)) = pair.split_once('=') else { return value.to_string() };
    let name = name.trim();
    let renamed = if REALM_COOKIES.contains(&name) { format!("{name}_{slug}") } else { name.to_string() };
    // A cookie scoped to a path inside the realm gets the realm's prefix.
    let attrs = attrs
        .split(';')
        .map(|a| {
            let t = a.trim();
            match t.strip_prefix("Path=") {
                Some(p) if p != "/" => format!(" Path=/realms/{slug}{p}"),
                _ => a.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(";");
    format!("{renamed}={v}{}{attrs}", if attrs.is_empty() { "" } else { ";" })
}

async fn forward(slug: &str, inner_path: &str, mut req: Request) -> Response {
    let Some(realms) = REALMS.get() else { return StatusCode::NOT_FOUND.into_response() };
    let r = realms.clone();
    let s = slug.to_string();
    let found = tokio::task::spawn_blocking(move || r.get_or_open(&s)).await.ok().flatten();
    let Some(live) = found else { return (StatusCode::NOT_FOUND, Json(json!({ "error": "no such realm" }))).into_response() };
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let Ok(uri) = format!("{inner_path}{query}").parse() else { return StatusCode::BAD_REQUEST.into_response() };
    *req.uri_mut() = uri;
    let cookies: Vec<String> = req.headers().get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).map(|v| realm_cookies(v, slug)).filter(|v| !v.is_empty()).collect();
    req.headers_mut().remove(header::COOKIE);
    if !cookies.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&cookies.join("; ")) {
            req.headers_mut().insert(header::COOKIE, v);
        }
    }
    let mut res = match live.router.clone().oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    // Cookies and redirects back to the browser.
    let set: Vec<HeaderValue> = res.headers().get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).filter_map(|v| HeaderValue::from_str(&outer_cookie(v, slug)).ok()).collect();
    res.headers_mut().remove(header::SET_COOKIE);
    for v in set {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    if let Some(loc) = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).filter(|l| l.starts_with('/') && !l.starts_with("//")).map(str::to_string) {
        if let Ok(v) = HeaderValue::from_str(&format!("/realms/{slug}{loc}")) {
            res.headers_mut().insert(header::LOCATION, v);
        }
    }
    res
}

/// `/realms/{slug}` and `/realms/{slug}/{*rest}`.
pub async fn dispatch(Path(params): Path<HashMap<String, String>>, req: Request) -> Response {
    let slug = params.get("slug").cloned().unwrap_or_default();
    if !plain_slug(&slug) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let rest = params.get("rest").map(|r| format!("/{r}")).unwrap_or_else(|| "/".to_string());
    forward(&slug, &rest, req).await
}

/// `/.well-known/oauth-authorization-server/realms/{slug}` (RFC 8414 §3.1).
pub async fn as_metadata(Path(slug): Path<String>, req: Request) -> Response {
    forward(&slug, "/.well-known/oauth-authorization-server", req).await
}

/// `/.well-known/oauth-protected-resource/realms/{slug}/mcp` (RFC 9728 §3.1).
pub async fn resource_metadata(Path(slug): Path<String>, req: Request) -> Response {
    forward(&slug, "/.well-known/oauth-protected-resource/mcp", req).await
}

// --------------------------------------------------------------- administration

fn require_admin(state: &Shared, p: &Principal) -> Result<()> {
    if !p.is_instance_admin() {
        bail!(crate::auth::not_found("not found"));
    }
    state.auth.require_recent_auth(p, "managing realms")
}

fn listing(state: &Shared) -> Result<Vec<Value>> {
    let rows: Vec<(String, String, Option<String>, i64, Option<i64>)> = state.auth.store.txn(|c| {
        let mut s = c.prepare("SELECT id, slug, name, created_at, disabled_at FROM realms WHERE id <> 'default' ORDER BY created_at")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    let live = REALMS.get();
    Ok(rows
        .into_iter()
        .map(|(id, slug, name, created_at, disabled_at)| {
            let open = live.and_then(|r| r.get(&slug));
            json!({
                "id": id, "slug": slug, "name": name, "created_at": created_at, "disabled_at": disabled_at,
                "issuer": format!("{}/realms/{slug}", base.trim_end_matches('/')),
                "open": open.is_some(),
                "needs_setup": open.as_ref().is_some_and(|l| l.state.auth.needs_setup()),
            })
        })
        .collect())
}

/// `GET /api/admin/realms`
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::http::blocking(move || {
        if !p.is_instance_admin() {
            bail!(crate::auth::not_found("not found"));
        }
        Ok(json!(listing(&state)?))
    })
    .await?))
}

#[derive(Deserialize)]
pub struct CreateBody {
    slug: String,
    name: String,
}

/// `POST /api/admin/realms {slug, name}`: a new, empty realm. Returns its setup address and
/// one-time setup code for its first admin.
pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::http::blocking(move || {
        require_admin(&state, &p)?;
        let realms = REALMS.get().ok_or_else(|| anyhow!("realms are not running on this server"))?;
        let slug = b.slug.trim().to_ascii_lowercase();
        if !valid_slug(&slug) {
            bail!(crate::auth::bad_request("a realm's slug is 2 to 32 lower-case letters, digits and hyphens, and not a reserved word or a device on Windows, such as con"));
        }
        let name = b.name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            bail!(crate::auth::bad_request("give the realm a name of 1 to 100 characters"));
        }
        let id = crate::auth::random_id();
        let inserted = state.auth.store.txn(|c| {
            let taken: i64 = c.query_row("SELECT count(*) FROM realms WHERE slug = ?", params![slug], |r| r.get(0))?;
            if taken > 0 {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO realms (id, slug, issuer_path, created_at, name, created_by) VALUES (?, ?, ?, ?, ?, ?)",
                params![id, slug, format!("/realms/{slug}"), crate::auth::now_ms() as i64, name, p.actor()],
            )?;
            Ok(true)
        })?;
        if !inserted {
            bail!(crate::auth::conflict(format!("a realm named {slug} already exists")));
        }
        let live = match realms.open(&slug) {
            Ok(l) => l,
            Err(e) => {
                let _ = state.auth.store.txn(|c| Ok(c.execute("DELETE FROM realms WHERE id = ?", params![id])?));
                return Err(e);
            }
        };
        let code = live.state.auth.setup_code();
        realms.live.write().unwrap().insert(slug.clone(), live);
        state.auth.audit(&p, "realm_created", None, None, None, json!({ "realm": id, "slug": slug }));
        let base = state.auth.config.public_url.clone().unwrap_or_default();
        Ok(json!({ "id": id, "slug": slug, "issuer": format!("{}/realms/{slug}", base.trim_end_matches('/')), "setup_url": format!("{}/realms/{slug}/setup", base.trim_end_matches('/')), "setup_code": code }))
    })
    .await?))
}

#[derive(Deserialize)]
pub struct StateBody {
    enabled: bool,
}

/// `POST /api/admin/realms/{slug}/state {enabled}`: stop serving a realm (its data stays), or
/// serve it again. Disabling ends nothing in its database; nobody can reach it meanwhile.
pub async fn set_state(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(slug): Path<String>, Json(b): Json<StateBody>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::http::blocking(move || {
        require_admin(&state, &p)?;
        let realms = REALMS.get().ok_or_else(|| anyhow!("realms are not running on this server"))?;
        let n = state.auth.store.txn(|c| {
            Ok(c.execute("UPDATE realms SET disabled_at = ? WHERE slug = ? AND id <> 'default'", params![if b.enabled { None } else { Some(crate::auth::now_ms() as i64) }, slug])?)
        })?;
        if n == 0 {
            bail!(crate::auth::not_found("no such realm"));
        }
        if b.enabled {
            if realms.get(&slug).is_none() {
                let live = realms.open(&slug)?;
                realms.live.write().unwrap().insert(slug.clone(), live);
            }
        } else if let Some(live) = realms.live.write().unwrap().remove(&slug) {
            let s = live.state.clone();
            std::thread::spawn(move || s.checkpoint_all());
        }
        state.auth.audit(&p, if b.enabled { "realm_enabled" } else { "realm_disabled" }, None, None, None, json!({ "slug": slug }));
        Ok(json!(listing(&state)?))
    })
    .await?))
}

// ------------------------------------------------------- moving an organization

/// One move at a time (two stores are locked in a fixed order inside it).
static MOVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A realm's state by slug; `default` is this server's own.
fn state_of(slug: &str) -> Result<Shared> {
    let realms = REALMS.get().ok_or_else(|| anyhow!("realms are not running on this server"))?;
    if slug == "default" {
        return Ok(realms.root.clone());
    }
    realms.get(slug).map(|l| l.state.clone()).ok_or_else(|| crate::auth::not_found(format!("no open realm {slug}")))
}

/// The column names of `table` in the connection's schema.
fn columns(c: &duckdb::Connection, table: &str) -> Result<Vec<String>> {
    let mut s = c.prepare("SELECT column_name FROM information_schema.columns WHERE table_name = ? ORDER BY ordinal_position")?;
    let rows = s.query_map(params![table], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
}

/// Copy the rows of `table` matching `filter` (with `ids` bound to its single `?` list) from
/// `src` to `dst`, by column name (the two databases may have grown columns in another order).
/// `edit` may change a row before it is written (resealing secrets).
fn copy_rows(src: &duckdb::Connection, dst: &duckdb::Connection, table: &str, filter: &str, ids: &[String], edit: &dyn Fn(&[String], &mut Vec<duckdb::types::Value>) -> Result<()>) -> Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let theirs = columns(dst, table)?;
    let cols: Vec<String> = columns(src, table)?.into_iter().filter(|c| theirs.contains(c)).collect();
    let list = vec!["?"; ids.len()].join(", ");
    let select = format!("SELECT {} FROM {table} WHERE {}", cols.join(", "), filter.replace("(?)", &format!("({list})")));
    let mut stmt = src.prepare(&select)?;
    let mut rows = stmt.query(duckdb::params_from_iter(ids.iter()))?;
    let insert = format!("INSERT INTO {table} ({}) VALUES ({})", cols.join(", "), vec!["?"; cols.len()].join(", "));
    let mut n = 0;
    while let Some(r) = rows.next()? {
        let mut values: Vec<duckdb::types::Value> = (0..cols.len()).map(|i| r.get::<_, duckdb::types::Value>(i)).collect::<duckdb::Result<_>>()?;
        edit(&cols, &mut values)?;
        dst.execute(&insert, duckdb::params_from_iter(values.iter()))?;
        n += 1;
    }
    Ok(n)
}

fn strings(c: &duckdb::Connection, sql: &str, ids: &[String]) -> Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = vec!["?"; ids.len()].join(", ");
    let mut s = c.prepare(&sql.replace("(?)", &format!("({list})")))?;
    let rows = s.query_map(duckdb::params_from_iter(ids.iter()), |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
}

#[derive(Deserialize)]
pub struct MoveBody {
    org: String,
    from: String,
    to: String,
}

/// `POST /api/admin/realms/move-org {org, from, to}` (`from`/`to`: a realm's slug, or
/// `default`): move an organization, its spaces, members, passkeys, lake connections,
/// libraries and workbooks to another realm (EA.8.3). In the realm it leaves, every session of
/// its members, every agent grant, service token and invitation of its spaces ends; members
/// left in no organization there are disabled. Receipts stay in the old realm's chain, and
/// each realm records the move in its own.
pub async fn move_org(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<MoveBody>) -> ApiResult<Json<Value>> {
    Ok(Json(crate::http::blocking(move || {
        require_admin(&state, &p)?;
        if b.from == b.to {
            bail!(crate::auth::bad_request("the organization is already in that realm"));
        }
        let _one = MOVING.lock().unwrap();
        let (src, dst) = (state_of(&b.from)?, state_of(&b.to)?);
        let org = b.org.clone();
        // 1. What moves.
        let (spaces, members) = src.auth.store.txn(|c| {
            let n: i64 = c.query_row("SELECT count(*) FROM orgs WHERE id = ?", params![org], |r| r.get(0))?;
            if n == 0 {
                bail!(crate::auth::not_found("no such organization in that realm"));
            }
            Ok((strings(c, "SELECT id FROM spaces WHERE org_id IN (?)", std::slice::from_ref(&org))?, strings(c, "SELECT user_id FROM org_members WHERE org_id IN (?)", std::slice::from_ref(&org))?))
        })?;
        let workbooks: Vec<(String, bool)> = {
            let mut w: Vec<(String, bool)> = src.list()?.into_iter().filter(|x| spaces.contains(&x.meta.space)).map(|x| (x.meta.id, false)).collect();
            w.extend(src.trash()?.into_iter().filter(|x| spaces.contains(&x.meta.space)).map(|x| (x.meta.id, true)));
            w
        };
        // 2. Copy into the target, in one transaction there.
        let one = std::slice::from_ref(&org);
        let copied = src.auth.store.txn(|sc| {
            dst.auth.store.txn(|dc| {
                let clash = strings(dc, "SELECT id FROM orgs WHERE id IN (?)", one)?;
                if !clash.is_empty() {
                    bail!(crate::auth::conflict("the target realm already has an organization with this id"));
                }
                // People: an email already used by another person there stops the move.
                let emails = strings(sc, "SELECT email FROM users WHERE id IN (?)", &members)?;
                let taken = strings(dc, "SELECT email FROM users WHERE email IN (?)", &emails)?;
                let present = strings(dc, "SELECT id FROM users WHERE id IN (?)", &members)?;
                let new_users: Vec<String> = members.iter().filter(|m| !present.contains(m)).cloned().collect();
                let new_emails = strings(sc, "SELECT email FROM users WHERE id IN (?)", &new_users)?;
                if let Some(e) = new_emails.iter().find(|e| taken.contains(e)) {
                    bail!(crate::auth::conflict(format!("the target realm already has a person with the email {e}")));
                }
                let none = |_: &[String], _: &mut Vec<duckdb::types::Value>| -> Result<()> { Ok(()) };
                // Inside each realm's own database every row carries `realm_id = 'default'`;
                // an instance admin of one realm is nobody special in another.
                let realm_label = |cols: &[String], v: &mut Vec<duckdb::types::Value>| -> Result<()> {
                    if let Some(i) = cols.iter().position(|c| c == "realm_id") {
                        v[i] = duckdb::types::Value::Text("default".into());
                    }
                    if let Some(i) = cols.iter().position(|c| c == "instance_admin") {
                        v[i] = duckdb::types::Value::Boolean(false);
                    }
                    Ok(())
                };
                let mut n = 0;
                n += copy_rows(sc, dc, "orgs", "id IN (?)", one, &realm_label)?;
                n += copy_rows(sc, dc, "users", "id IN (?)", &new_users, &realm_label)?;
                n += copy_rows(sc, dc, "webauthn_credentials", "user_id IN (?) AND revoked_at IS NULL", &new_users, &realm_label)?;
                n += copy_rows(sc, dc, "org_members", "org_id IN (?)", one, &none)?;
                n += copy_rows(sc, dc, "spaces", "id IN (?)", &spaces, &none)?;
                n += copy_rows(sc, dc, "space_members", "space_id IN (?)", &spaces, &none)?;
                n += copy_rows(sc, dc, "space_quotas", "space_id IN (?)", &spaces, &none)?;
                n += copy_rows(sc, dc, "space_profiles", "space_id IN (?)", &spaces, &none)?;
                n += copy_rows(sc, dc, "library_entries", "space_id IN (?)", &spaces, &none)?;
                let entries = strings(sc, "SELECT id FROM library_entries WHERE space_id IN (?)", &spaces)?;
                n += copy_rows(sc, dc, "library_versions", "entry_id IN (?)", &entries, &none)?;
                // Lake credentials are sealed under each realm's own key: open, seal again.
                let reseal = |cols: &[String], v: &mut Vec<duckdb::types::Value>| -> Result<()> {
                    for (col, purpose) in [("secret", crate::governance::lake::SEAL_PURPOSE), ("write_secret", crate::governance::lake::WRITE_SEAL_PURPOSE)] {
                        if let Some(i) = cols.iter().position(|c| c == col) {
                            if let duckdb::types::Value::Text(sealed) = &v[i] {
                                let plain = src.auth.store.unseal(purpose, sealed)?;
                                v[i] = duckdb::types::Value::Text(dst.auth.store.seal(purpose, &plain)?);
                            }
                        }
                    }
                    Ok(())
                };
                n += copy_rows(sc, dc, "lake_connections", "space_id IN (?) AND revoked_at IS NULL", &spaces, &reseal)?;
                Ok(n)
            })
        })?;
        // 3. Move the workbook files (each closed first).
        let staging = src.config.data_dir.join(".moving").join(&org);
        let mut moved = 0;
        for (id, trashed) in &workbooks {
            match src.move_workbook_out(id, &staging).and_then(|_| dst.adopt_workbook(&staging.join(id), id, *trashed)) {
                Ok(()) => moved += 1,
                Err(e) => tracing::error!("moving workbook {id} of organization {org}: {e:#} (left in {})", staging.display()),
            }
        }
        let _ = std::fs::remove_dir(&staging);
        // 4. Remove it from the source and end what it held there.
        let now = crate::auth::now_ms() as i64;
        let ended = src.auth.store.txn(|c| {
            let mut ended = 0;
            let list = |ids: &[String]| vec!["?"; ids.len().max(1)].join(", ");
            let exec = |sql: &str, ids: &[String], first: Option<i64>| -> Result<usize> {
                if ids.is_empty() {
                    return Ok(0);
                }
                let sql = sql.replace("(?)", &format!("({})", list(ids)));
                let mut values: Vec<duckdb::types::Value> = first.into_iter().map(duckdb::types::Value::BigInt).collect();
                values.extend(ids.iter().map(|s| duckdb::types::Value::Text(s.clone())));
                Ok(c.execute(&sql, duckdb::params_from_iter(values.iter()))?)
            };
            ended += exec("UPDATE agent_connections SET revoked_at = ? WHERE revoked_at IS NULL AND space_id IN (?)", &spaces, Some(now))?;
            ended += exec("UPDATE tokens SET revoked_at = ? WHERE revoked_at IS NULL AND space_id IN (?)", &spaces, Some(now))?;
            ended += exec("UPDATE invites SET revoked_at = ? WHERE revoked_at IS NULL AND accepted_at IS NULL AND org_id IN (?)", one, Some(now))?;
            ended += exec("UPDATE lake_connections SET revoked_at = ? WHERE revoked_at IS NULL AND space_id IN (?)", &spaces, Some(now))?;
            ended += exec("DELETE FROM sessions WHERE user_id IN (?)", &members, None)?;
            for t in ["space_members", "space_quotas", "space_profiles"] {
                exec(&format!("DELETE FROM {t} WHERE space_id IN (?)"), &spaces, None)?;
            }
            let entries = strings(c, "SELECT id FROM library_entries WHERE space_id IN (?)", &spaces)?;
            exec("DELETE FROM library_versions WHERE entry_id IN (?)", &entries, None)?;
            exec("DELETE FROM library_entries WHERE space_id IN (?)", &spaces, None)?;
            exec("DELETE FROM spaces WHERE id IN (?)", &spaces, None)?;
            exec("DELETE FROM org_members WHERE org_id IN (?)", one, None)?;
            exec("DELETE FROM orgs WHERE id IN (?)", one, None)?;
            // People who belong nowhere here any more cannot sign in to an empty realm.
            let still = strings(c, "SELECT DISTINCT user_id FROM org_members WHERE user_id IN (?)", &members)?;
            let gone: Vec<String> = members.iter().filter(|m| !still.contains(m)).cloned().collect();
            exec("UPDATE users SET disabled = true WHERE id IN (?) AND NOT instance_admin", &gone, None)?;
            Ok(ended)
        })?;
        src.auth.tokens.clear();
        src.auth.bump();
        dst.auth.bump();
        let detail = json!({ "org": org, "from": b.from, "to": b.to, "spaces": spaces.len(), "members": members.len(), "workbooks": moved, "rows": copied, "ended": ended });
        src.auth.receipt("decision", None, None, &p.actor(), json!({ "event": "org_moved_out", "detail": detail }));
        dst.auth.receipt("decision", None, None, &p.actor(), json!({ "event": "org_moved_in", "detail": detail }));
        state.auth.audit(&p, "org_moved", Some(&org), None, None, detail.clone());
        if moved < workbooks.len() {
            bail!(anyhow!("the organization moved, but {} of {} workbooks did not; see the server log", workbooks.len() - moved, workbooks.len()));
        }
        Ok(detail)
    })
    .await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert!(valid_slug("acme"));
        assert!(valid_slug("client-2"));
        assert!(!valid_slug("a"));
        assert!(!valid_slug("Acme"));
        assert!(!valid_slug("-acme"));
        assert!(!valid_slug("default"));
        assert!(!valid_slug("api"));
        assert!(!valid_slug("a_b"));
    }

    /// A realm that has such a name already keeps its address, and opens where it was made.
    #[test]
    fn issue_335_a_realm_that_is_there_keeps_its_name() {
        for slug in ["con", "nul", "com1"] {
            assert!(plain_slug(slug) && !valid_slug(slug), "{slug}");
        }
        for slug in ["api", "a", "-acme", "a_b", "../x"] {
            assert!(!plain_slug(slug), "{slug}");
        }
    }

    /// Issue 335: a realm's folder is named by its slug, and on Windows these names are devices.
    #[test]
    fn issue_335_a_realm_is_not_named_like_a_device() {
        let devices = ["con", "nul", "aux", "prn"].map(String::from).into_iter().chain((1..=9).flat_map(|n| [format!("com{n}"), format!("lpt{n}")]));
        let taken: Vec<String> = devices.filter(|d| valid_slug(d)).collect();
        assert!(taken.is_empty(), "these would name a folder like a device: {taken:?}");
        for ordinary in ["console", "nulls", "aux-1", "com0", "com10", "lpt0", "con-2"] {
            assert!(valid_slug(ordinary), "{ordinary}");
        }
    }

    /// SEC.02: a realm row whose slug is not a plain name (a crafted control database from an
    /// archive) is not opened, and nothing is created outside the data directory.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_realm_with_a_hostile_slug_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::state::Config::new(dir.path().join("data"));
        config.auth.mode = crate::auth::AuthMode::Accounts;
        config.auth.public_url = Some("https://grid.example.com".into());
        let root = AppState::new(config).unwrap();
        let realms = Realms { root, web_dir: None, live: RwLock::new(HashMap::new()) };
        for slug in ["../../escaped", "/tmp/alephgrid-escaped-realm", "Acme"] {
            let err = realms.open(slug).err().expect("a hostile slug is refused");
            assert!(err.to_string().contains("not valid"), "{err:#}");
        }
        assert!(!dir.path().join("escaped").exists());
        assert!(!std::path::Path::new("/tmp/alephgrid-escaped-realm").exists());
    }

    #[test]
    fn a_realm_sees_only_its_own_cookies() {
        let h = "__Host-alephgrid_session=root; __Host-alephgrid_session_acme=mine; alephgrid_sso_acme=flow; __Host-alephgrid_session_other=theirs; x=1";
        assert_eq!(realm_cookies(h, "acme"), "__Host-alephgrid_session=mine; alephgrid_sso=flow");
        assert_eq!(realm_cookies("__Host-alephgrid_session=root", "acme"), "");
    }

    #[test]
    fn cookies_from_a_realm_are_renamed_and_scoped() {
        assert_eq!(outer_cookie("__Host-alephgrid_session=v; Path=/; HttpOnly; Secure", "acme"), "__Host-alephgrid_session_acme=v; Path=/; HttpOnly; Secure");
        assert_eq!(outer_cookie("alephgrid_sso=f; Path=/api/auth/oidc; HttpOnly", "acme"), "alephgrid_sso_acme=f; Path=/realms/acme/api/auth/oidc; HttpOnly");
    }
}
