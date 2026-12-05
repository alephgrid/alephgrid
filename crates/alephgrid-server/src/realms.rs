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

/// Whether `slug` can name a realm: 2 to 32 of `a-z 0-9 -`, starting with a letter or digit.
pub fn valid_slug(slug: &str) -> bool {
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
        if root.control_db.is_some() {
            bail!("realms are not yet available with a shared control database (--control-db)");
        }
        let dir = realm_dir(&self.root, slug);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let config = root.for_realm(dir, format!("{}/realms/{slug}", base.trim_end_matches('/')));
        let state = AppState::new(config).with_context(|| format!("opening realm {slug}"))?;
        let janitor = crate::state::start_janitor(&state);
        let router = crate::http::router(state.clone(), self.web_dir.clone());
        Ok(Arc::new(Live { state, router, _janitor: janitor }))
    }

    fn get(&self, slug: &str) -> Option<Arc<Live>> {
        self.live.read().unwrap().get(slug).cloned()
    }
}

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
    let Some(live) = realms.get(slug) else { return (StatusCode::NOT_FOUND, Json(json!({ "error": "no such realm" }))).into_response() };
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
    if !valid_slug(&slug) {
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
            bail!(crate::auth::bad_request("a realm's slug is 2 to 32 lower-case letters, digits and hyphens, and not a reserved word"));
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
