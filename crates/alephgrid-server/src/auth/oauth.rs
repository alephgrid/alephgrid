//! The built-in OAuth 2.1 authorization server for remote MCP clients (docs/AUTH_ARCHITECTURE.md
//! §12.6–12.10, backlog EA.5, EA.6, E7).
//!
//! * Metadata: `/.well-known/oauth-authorization-server` (RFC 8414) and
//!   `/.well-known/oauth-protected-resource[/mcp]` (RFC 9728). The issuer is the server's root.
//! * Clients are identified by a **client ID metadata document**: the `client_id` is an https
//!   URL whose JSON names the client and its redirect URIs. It is fetched by [`safe_fetch`]
//!   (https on port 443 only, no proxy, no redirects, private and metadata addresses refused,
//!   5 s, 64 KiB). There is no dynamic registration. Public clients only, PKCE S256 required.
//! * `/oauth/authorize` checks the request and hands the person to the consent page in the web
//!   client (`/oauth/consent?request=…`), which shows the client, its redirect host, the space,
//!   the scopes and "never approves", and posts the decision to `/api/oauth/consent`.
//! * `/oauth/token` redeems a code (with the PKCE verifier and the same redirect URI and
//!   resource) for an opaque access token `ago_` (1 hour) and a rotating refresh token `agr_`
//!   (30 days idle). Each redemption creates its own agent connection (kind `oauth`), acting for
//!   the person who consented, with the scopes they chose: one revocation surface. Refresh
//!   never widens scope or resource; reusing a rotated refresh token revokes the whole family.
//! * `/oauth/revoke` (RFC 7009). Access tokens are checked against the database on every call,
//!   so revocation is immediate.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use axum::extract::{Form, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Json};
use duckdb::{params, OptionalExt};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::Principal;
use crate::http::ApiResult;
use crate::state::Shared;

pub const ACCESS_PREFIX: &str = "ago_";
pub const REFRESH_PREFIX: &str = "agr_";
pub const ACCESS_MS: u64 = 3600 * 1000;
const REFRESH_IDLE_MS: u64 = 30 * 86_400_000;
const CODE_MS: u64 = 60 * 1000;
const REQUEST_MS: u64 = 10 * 60 * 1000;
const GRANT_DAYS: u64 = 90;
/// Authorization requests waiting for a person at most, and codes waiting to be redeemed.
/// Anyone may start a request, so the oldest
/// makes room for a new one when this is reached.
const MAX_REQUESTS: usize = 1000;
/// Longest client id, redirect URI and `state` of an authorization request, in bytes.
const MAX_URI: usize = 2048;
const MAX_STATE: usize = 4096;

pub const DDL: &str = "
CREATE TABLE IF NOT EXISTS oauth_tokens(
    hash VARCHAR PRIMARY KEY, id VARCHAR UNIQUE, kind VARCHAR NOT NULL, family_id VARCHAR NOT NULL, connection_id VARCHAR NOT NULL,
    client_id VARCHAR NOT NULL, scopes VARCHAR NOT NULL, resource VARCHAR NOT NULL, expires_at BIGINT NOT NULL,
    rotated_to VARCHAR, used_at BIGINT, revoked_at BIGINT);
";

fn base(state: &Shared) -> Result<String> {
    state.auth.config.public_url.clone().ok_or_else(|| anyhow!(super::Denied::BadRequest("remote agents need --public-url (https) so clients know this server's address".into())))
}

fn resource(state: &Shared) -> Result<String> {
    Ok(format!("{}/mcp", base(state)?))
}

// ------------------------------------------------------------------ metadata

/// `/.well-known/oauth-authorization-server`
pub async fn as_metadata(State(state): State<Shared>) -> ApiResult<Json<Value>> {
    let b = base(&state)?;
    Ok(Json(json!({
        "issuer": b,
        "authorization_endpoint": format!("{b}/oauth/authorize"),
        "token_endpoint": format!("{b}/oauth/token"),
        "revocation_endpoint": format!("{b}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials", crate::integrations::issuers::GRANT, crate::integrations::approvals::CIBA_GRANT],
        // Push approval (OpenID CIBA, poll mode): an agent asks a named person to decide.
        "backchannel_authentication_endpoint": format!("{b}/oauth/bc-authorize"),
        "backchannel_token_delivery_modes_supported": ["poll"],
        "backchannel_user_code_parameter_supported": false,
        "code_challenge_methods_supported": ["S256"],
        // `private_key_jwt` for headless key clients only (EA.15).
        "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"],
        "token_endpoint_auth_signing_alg_values_supported": ["EdDSA", "ES256"],
        "scopes_supported": ["read", "propose"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
        // Optional sender-constrained tokens (RFC 9449, EA.14.9).
        "dpop_signing_alg_values_supported": super::dpop::ALGS,
        // Narrower agent tokens and changesets as authorization details (RFC 9396).
        "authorization_details_types_supported": [crate::integrations::authz::TYPE],
    })))
}

/// `/.well-known/oauth-protected-resource` and `…/mcp`
pub async fn resource_metadata(State(state): State<Shared>) -> ApiResult<Json<Value>> {
    let b = base(&state)?;
    Ok(Json(json!({ "resource": format!("{b}/mcp"), "authorization_servers": [b], "scopes_supported": ["read", "propose"], "bearer_methods_supported": ["header"], "resource_name": "Alephgrid", "dpop_signing_alg_values_supported": super::dpop::ALGS, "dpop_bound_access_tokens_required": false })))
}

/// The `WWW-Authenticate` challenge `/mcp` sends with a 401.
pub fn challenge(state: &Shared) -> Option<String> {
    let b = state.auth.config.public_url.clone()?;
    Some(format!("Bearer resource_metadata=\"{b}/.well-known/oauth-protected-resource/mcp\", scope=\"read propose\", error=\"invalid_token\""))
}

// ------------------------------------------------------------ safe fetching

/// Whether an address is one a fetch on a client's behalf must never reach.
pub fn forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_documentation() || v.is_multicast()
                || o[0] == 0 || o[0] == 100 && (64..128).contains(&o[1]) || o[0] == 192 && o[1] == 0 && o[2] == 0 || o[0] >= 240
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            v.is_loopback() || v.is_unspecified() || v.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || s[0] == 0x2002 // 6to4
                || s[0] == 0x2001 && s[1] == 0 // Teredo
                || s[0] == 0x64 && s[1] == 0xff9b // NAT64
                || v.to_ipv4_mapped().is_some_and(|m| forbidden_ip(IpAddr::V4(m)))
        }
    }
}

/// GET an https URL on port 443 for a client metadata document: no proxy, no redirects, a
/// public address checked before connecting (and pinned for the connection), 5 s, 64 KiB.
pub async fn safe_fetch(url: &str) -> Result<Value> {
    let rest = url.strip_prefix("https://").ok_or_else(|| anyhow!("a client id is an https URL"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || authority.is_empty() {
        bail!("the client id URL has no plain host");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || authority.starts_with('[') => (h, p.parse::<u16>().map_err(|_| anyhow!("bad port"))?),
        _ => (authority, 443),
    };
    if port != 443 {
        bail!("a client id URL uses port 443");
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 443)).await?.collect();
    let addr = *addrs.first().ok_or_else(|| anyhow!("{host} does not resolve"))?;
    if addrs.iter().any(|a| forbidden_ip(a.ip())) {
        bail!("{host} resolves to an address this server never contacts");
    }
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(5)).resolve(host, addr).build()?;
    let mut res = client.get(url).header(header::ACCEPT, "application/json").send().await?;
    if !res.status().is_success() {
        bail!("the client metadata document answered {}", res.status());
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > 64 * 1024 {
            bail!("the client metadata document is larger than 64 KiB");
        }
    }
    Ok(serde_json::from_slice(&body)?)
}

/// A client from its metadata document: its name and allowed redirect URIs.
pub struct Client {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

async fn client(client_id: &str) -> Result<Client> {
    let doc = safe_fetch(client_id).await?;
    if doc.get("client_id").and_then(Value::as_str) != Some(client_id) {
        bail!("the client metadata document does not name itself");
    }
    let redirect_uris: Vec<String> = doc.get("redirect_uris").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    for r in &redirect_uris {
        if !acceptable_redirect(r) {
            bail!("redirect URIs are https or loopback, without a user name");
        }
    }
    let name = doc.get("client_name").and_then(Value::as_str).unwrap_or(client_id).chars().take(100).collect();
    Ok(Client { id: client_id.into(), name, redirect_uris })
}

/// Whether a parsed address is this computer, by its exact host.
fn is_loopback(u: &reqwest::Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Whether a client may name this redirect URI: https, or http to a loopback address with a
/// port. User information is refused: it makes one host look like another.
fn acceptable_redirect(uri: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(uri) else { return false };
    let plain = u.username().is_empty() && u.password().is_none() && u.host_str().is_some();
    let http = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"].iter().any(|p| uri.starts_with(p)) && is_loopback(&u);
    plain && (uri.starts_with("https://") || http)
}

/// Where the browser goes after consent, in words for the person: the host as a browser reads it.
fn redirect_label(uri: &str) -> String {
    match reqwest::Url::parse(uri) {
        Ok(u) if is_loopback(&u) => "an app on your computer".into(),
        Ok(u) => match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => "an unknown address".into(),
        },
        Err(_) => "an unknown address".into(),
    }
}

// ------------------------------------------------------- requests and codes

#[derive(Clone)]
struct Pending {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    resource: String,
    scopes: Vec<String>,
    expires: u64,
}

#[derive(Clone)]
struct Code {
    pending: Pending,
    user: String,
    space: String,
    workbooks: Option<Vec<String>>,
    scopes: Vec<String>,
    expires: u64,
}

fn requests() -> &'static Mutex<HashMap<String, Pending>> {
    static R: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn codes() -> &'static Mutex<HashMap<String, Code>> {
    static C: OnceLock<Mutex<HashMap<String, Code>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Something kept in memory until a time.
trait Expires {
    fn expires(&self) -> u64;
}

impl Expires for Pending {
    fn expires(&self) -> u64 {
        self.expires
    }
}

impl Expires for Code {
    fn expires(&self) -> u64 {
        self.expires
    }
}

/// Keep a request until the person answers, or a code until the app redeems it. Expired ones
/// go; at [`MAX_REQUESTS`] the oldest goes.
fn remember<T: Expires>(map: &mut HashMap<String, T>, id: String, item: T, now: u64) {
    map.retain(|_, x| x.expires() > now);
    while map.len() >= MAX_REQUESTS {
        let Some(oldest) = map.iter().min_by_key(|(_, x)| x.expires()).map(|(k, _)| k.clone()) else { break };
        map.remove(&oldest);
    }
    map.insert(id, item);
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Deserialize)]
pub struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    state: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    resource: Option<String>,
    scope: Option<String>,
}

fn error_page(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], format!("This authorization request cannot continue: {msg}")).into_response()
}

/// `GET /oauth/authorize`: check the request; send the person to the consent page.
pub async fn authorize(State(state): State<Shared>, Query(q): Query<AuthorizeQuery>) -> Response {
    let (Some(client_id), Some(redirect_uri)) = (q.client_id.clone(), q.redirect_uri.clone()) else { return error_page("client_id and redirect_uri are required") };
    if client_id.len() > MAX_URI || redirect_uri.len() > MAX_URI || q.state.as_ref().is_some_and(|s| s.len() > MAX_STATE) {
        return error_page("client_id, redirect_uri or state is too long");
    }
    // Until the redirect URI is known to belong to the client, errors are shown here, never redirected.
    let c = match client(&client_id).await {
        Ok(c) => c,
        Err(e) => return error_page(&format!("{e:#}")),
    };
    if !c.redirect_uris.contains(&redirect_uri) {
        return error_page("the redirect URI is not one the client lists");
    }
    let back = |err: &str| -> Response {
        let mut u = format!("{redirect_uri}{}error={err}", if redirect_uri.contains('?') { "&" } else { "?" });
        if let Some(s) = &q.state {
            u.push_str(&format!("&state={}", enc(s)));
        }
        Redirect::to(&u).into_response()
    };
    let Ok(our_resource) = resource(&state) else { return error_page("this server has no --public-url") };
    if q.response_type.as_deref() != Some("code") {
        return back("unsupported_response_type");
    }
    if q.code_challenge_method.as_deref() != Some("S256") || q.code_challenge.as_ref().is_none_or(|c| !(43..=128).contains(&c.len())) {
        return back("invalid_request");
    }
    if q.resource.as_deref().is_some_and(|r| r != our_resource) {
        return back("invalid_target");
    }
    let mut scopes: Vec<String> = Vec::new();
    for s in q.scope.as_deref().unwrap_or("read").split_whitespace() {
        if s != "read" && s != "propose" {
            return back("invalid_scope");
        }
        if !scopes.iter().any(|x| x == s) {
            scopes.push(s.to_string());
        }
    }
    let id = super::random_id();
    let now = super::now_ms();
    remember(&mut requests().lock().unwrap(), id.clone(), Pending { client_id, client_name: c.name, redirect_uri, state: q.state.clone(), challenge: q.code_challenge.clone().unwrap_or_default(), resource: our_resource, scopes, expires: now + REQUEST_MS }, now);
    Redirect::to(&format!("/oauth/consent?request={id}")).into_response()
}

/// `GET /api/oauth/requests/{id}`: what the consent page shows.
pub async fn request_info(Extension(p): Extension<Principal>, axum::extract::Path(id): axum::extract::Path<String>) -> ApiResult<Json<Value>> {
    if !matches!(p, Principal::User { .. } | Principal::Local) {
        return Err(super::forbidden("consent with a token").into());
    }
    let r = requests().lock().unwrap().get(&id).cloned().filter(|r| r.expires > super::now_ms()).ok_or_else(|| super::not_found("this request has expired; start again from the app"))?;
    Ok(Json(json!({ "client": r.client_name, "client_id": r.client_id, "redirect_host": redirect_label(&r.redirect_uri), "scopes": r.scopes, "verified": false })))
}

#[derive(Deserialize)]
pub struct ConsentBody {
    request: String,
    approve: bool,
    space: Option<String>,
    #[serde(default)]
    workbooks: Option<Vec<String>>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
}

/// `POST /api/oauth/consent`: the person's answer; returns where the browser goes next.
pub async fn consent(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<ConsentBody>) -> ApiResult<Json<Value>> {
    let user = match &p {
        Principal::User { user, .. } => user.id.clone(),
        Principal::Local => "local".into(),
        _ => return Err(super::forbidden("consent with a token").into()),
    };
    let pending = requests().lock().unwrap().remove(&b.request).filter(|r| r.expires > super::now_ms()).ok_or_else(|| super::not_found("this request has expired; start again from the app"))?;
    let sep = if pending.redirect_uri.contains('?') { "&" } else { "?" };
    let iss = enc(&base(&state)?);
    let st = pending.state.as_deref().map(|s| format!("&state={}", enc(s))).unwrap_or_default();
    if !b.approve {
        return Ok(Json(json!({ "redirect": format!("{}{sep}error=access_denied{st}&iss={iss}", pending.redirect_uri) })));
    }
    let space = b.space.clone().ok_or_else(|| super::bad_request("choose a space"))?;
    let scopes: Vec<String> = b.scopes.clone().unwrap_or_else(|| pending.scopes.clone()).into_iter().filter(|s| pending.scopes.contains(s) || s == "read").collect();
    let (s, pp, sp) = (state.clone(), p.clone(), space.clone());
    let needs_propose = scopes.iter().any(|x| x == "propose");
    crate::http::blocking(move || {
        // Consent needs the space's agent-connect role (owner); propose needs at least an editor.
        s.auth.require_space(&pp, &sp, super::Cap::ManageMembers)?;
        let _ = needs_propose;
        Ok(())
    })
    .await?;
    let code = super::secret();
    let now = super::now_ms();
    let granted = Code { pending: pending.clone(), user, space, workbooks: b.workbooks.clone(), scopes, expires: now + CODE_MS };
    remember(&mut codes().lock().unwrap(), super::hash_plain(&code), granted, now);
    state.auth.audit(&p, "oauth_consent_given", None, Some(&b.space.unwrap_or_default()), None, json!({ "client": pending.client_id }));
    Ok(Json(json!({ "redirect": format!("{}{sep}code={code}{st}&iss={iss}", pending.redirect_uri) })))
}

// --------------------------------------------------------------------- tokens

#[derive(Deserialize)]
pub struct TokenForm {
    grant_type: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    client_id: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
    scope: Option<String>,
    client_assertion_type: Option<String>,
    client_assertion: Option<String>,
    /// RFC 9396: what the token may propose (narrows it).
    authorization_details: Option<String>,
    // Token exchange (RFC 8693).
    subject_token: Option<String>,
    subject_token_type: Option<String>,
    actor_token: Option<String>,
    actor_token_type: Option<String>,
    requested_token_type: Option<String>,
    audience: Option<String>,
    /// Push approval (OpenID CIBA): the request being polled.
    auth_req_id: Option<String>,
}

fn token_error(err: &str, desc: &str) -> Response {
    (StatusCode::BAD_REQUEST, [(header::CACHE_CONTROL, "no-store")], Json(json!({ "error": err, "error_description": desc }))).into_response()
}

/// `jkt`: the DPoP key thumbprint the token is bound to (RFC 9449), if any.
#[allow(clippy::too_many_arguments)]
fn issue(state: &Shared, kind: &str, family: &str, connection: &str, client: &str, scopes: &[String], resource: &str, ttl: u64, jkt: Option<&str>) -> Result<String> {
    state.auth.store.txn(|c| issue_in(c, state, kind, family, connection, client, scopes, resource, ttl, jkt))
}

/// [`issue`], inside a transaction of the caller.
#[allow(clippy::too_many_arguments)]
fn issue_in(c: &duckdb::Connection, state: &Shared, kind: &str, family: &str, connection: &str, client: &str, scopes: &[String], resource: &str, ttl: u64, jkt: Option<&str>) -> Result<String> {
    let (id, secret) = (super::random_id(), super::secret());
    let prefix = if kind == "access" { ACCESS_PREFIX } else { REFRESH_PREFIX };
    c.execute(
        "INSERT INTO oauth_tokens (hash, id, kind, family_id, connection_id, client_id, scopes, resource, expires_at, jkt) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![state.auth.store.hash(&secret), id, kind, family, connection, client, serde_json::to_string(scopes)?, resource, (super::now_ms() + ttl) as i64, jkt],
    )?;
    Ok(format!("{prefix}{id}_{secret}"))
}

/// A 1-hour access token for a connection (key clients get no refresh token).
pub fn issue_access(state: &Shared, connection: &str, client: &str, scopes: &[String], resource: &str, jkt: Option<&str>) -> Result<String> {
    issue(state, "access", &super::random_id(), connection, client, scopes, resource, ACCESS_MS, jkt)
}

#[allow(clippy::too_many_arguments)]
fn pair_in(c: &duckdb::Connection, state: &Shared, family: &str, connection: &str, client: &str, scopes: &[String], resource: &str, jkt: Option<&str>) -> Result<Value> {
    let access = issue_in(c, state, "access", family, connection, client, scopes, resource, ACCESS_MS, jkt)?;
    let refresh = issue_in(c, state, "refresh", family, connection, client, scopes, resource, REFRESH_IDLE_MS, jkt)?;
    Ok(json!({ "access_token": access, "token_type": if jkt.is_some() { "DPoP" } else { "Bearer" }, "expires_in": ACCESS_MS / 1000, "refresh_token": refresh, "scope": scopes.join(" ") }))
}

/// `POST /oauth/token` (form-encoded). A `DPoP` proof header binds the tokens issued.
pub async fn token(State(state): State<Shared>, headers: HeaderMap, Form(f): Form<TokenForm>) -> Response {
    // An agent identity from another issuer, exchanged for an agent token (RFC 8693).
    if f.grant_type == crate::integrations::issuers::GRANT {
        return exchange(state, headers, f).await;
    }
    // Push approval: the agent polls for the person's decision.
    if f.grant_type == crate::integrations::approvals::CIBA_GRANT {
        return match crate::integrations::approvals::ciba_token(&state, f.auth_req_id.as_deref().unwrap_or("")).await {
            Ok(v) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
            Err((e, d)) => token_error(e, &d),
        };
    }
    let s = state.clone();
    let out = crate::http::blocking(move || -> Result<std::result::Result<Value, (&'static str, String)>> {
        // An optional DPoP proof for this request (RFC 9449 §5).
        let jkt = match super::dpop::proof_header(&headers) {
            Err(why) => return Ok(Err(("invalid_dpop_proof", why))),
            Ok(None) => None,
            Ok(Some(proof)) => match super::dpop::check(&s, proof, "POST", &format!("{}/oauth/token", base(&s)?), None) {
                Ok(jkt) => Some(jkt),
                Err(why) => return Ok(Err(("invalid_dpop_proof", why))),
            },
        };
        match f.grant_type.as_str() {
            "authorization_code" => {
                let code = f.code.unwrap_or_default();
                let Some(c) = codes().lock().unwrap().remove(&super::hash_plain(&code)) else { return Ok(Err(("invalid_grant", "the code is unknown, used or expired".into()))) };
                if c.expires <= super::now_ms() || f.client_id.as_deref() != Some(&c.pending.client_id) || f.redirect_uri.as_deref() != Some(&c.pending.redirect_uri) {
                    return Ok(Err(("invalid_grant", "the code does not match this client or redirect URI".into())));
                }
                if f.resource.as_deref().is_some_and(|r| r != c.pending.resource) {
                    return Ok(Err(("invalid_target", "the resource is not this server's /mcp".into())));
                }
                let verifier = f.code_verifier.unwrap_or_default();
                if verifier.len() < 43 || b64url(&Sha256::digest(verifier.as_bytes())) != c.pending.challenge {
                    return Ok(Err(("invalid_grant", "the PKCE verifier does not match".into())));
                }
                // One connection per redemption, acting for the person who consented.
                let id = super::random_id();
                let by = if c.user == "local" { "local".to_string() } else { format!("user:{}", c.user) };
                let scopes: Vec<&str> = c.scopes.iter().map(String::as_str).collect();
                s.auth.store.create_agent_scoped(&id, "", &c.pending.client_name, &c.space, c.workbooks.as_deref(), &by, super::now_ms() + GRANT_DAYS * 86_400_000, &scopes)?;
                s.auth.store.txn(|cn| {
                    cn.execute("UPDATE agent_connections SET kind = 'oauth' WHERE id = ?", params![id])?;
                    Ok(())
                })?;
                let family = super::random_id();
                Ok(Ok(s.auth.store.txn(|cn| pair_in(cn, &s, &family, &id, &c.pending.client_id, &c.scopes, &c.pending.resource, jkt.as_deref()))?))
            }
            "refresh_token" => {
                let tok = f.refresh_token.unwrap_or_default();
                let Some((id, secret)) = tok.strip_prefix(REFRESH_PREFIX).and_then(|r| r.split_once('_')) else { return Ok(Err(("invalid_grant", "not a refresh token".into()))) };
                #[allow(clippy::type_complexity)]
                let row: Option<(String, String, String, String, String, String, i64, Option<String>, Option<i64>, Option<String>)> = s.auth.store.txn(|c| {
                    Ok(c.query_row(
                        "SELECT hash, family_id, connection_id, client_id, scopes, resource, expires_at, rotated_to, revoked_at, jkt FROM oauth_tokens WHERE id = ? AND kind = 'refresh'",
                        params![id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)),
                    )
                    .optional()?)
                })?;
                let Some((hash, family, conn, client, scopes, res, expires, rotated, revoked, bound)) = row else { return Ok(Err(("invalid_grant", "unknown refresh token".into()))) };
                if !s.auth.store.verify(secret, &hash) || revoked.is_some() || expires as u64 <= super::now_ms() || f.client_id.as_deref().is_some_and(|c| c != client) {
                    return Ok(Err(("invalid_grant", "the refresh token is not valid".into())));
                }
                // A DPoP-bound refresh token needs a proof by the same key (RFC 9449 §5).
                if let Some(b) = &bound {
                    if jkt.as_deref() != Some(b.as_str()) {
                        return Ok(Err(("invalid_dpop_proof", "this refresh token is bound to a DPoP key; send a proof signed by it".into())));
                    }
                }
                let reused = || -> Result<std::result::Result<Value, (&'static str, String)>> {
                    // Reuse of a rotated token: someone else has a copy. End the whole family.
                    s.auth.store.txn_retry(|c| {
                        c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE family_id = ?", params![super::now_ms() as i64, family])?;
                        Ok(())
                    })?;
                    s.auth.bump();
                    Ok(Err(("invalid_grant", "this refresh token was already used; sign in again".into())))
                };
                if rotated.is_some() {
                    return reused();
                }
                let scopes: Vec<String> = serde_json::from_str(&scopes)?;
                if let Some(asked) = &f.scope {
                    if asked.split_whitespace().any(|x| !scopes.iter().any(|s| s == x)) {
                        return Ok(Err(("invalid_scope", "a refresh never widens scope".into())));
                    }
                }
                if f.resource.as_deref().is_some_and(|r| r != res) {
                    return Ok(Err(("invalid_target", "a refresh never changes the resource".into())));
                }
                // Using the token and making its successors is one transaction, and the use counts
                // once: of two requests at the same time, the second is a reuse.
                let out = s.auth.store.txn_retry(|c| {
                    let used = c.execute("UPDATE oauth_tokens SET rotated_to = 'rotated', used_at = ? WHERE id = ? AND rotated_to IS NULL AND revoked_at IS NULL", params![super::now_ms() as i64, id])?;
                    if used != 1 {
                        return Ok(None);
                    }
                    pair_in(c, &s, &family, &conn, &client, &scopes, &res, bound.as_deref().or(jkt.as_deref())).map(Some)
                })?;
                match out {
                    Some(v) => Ok(Ok(v)),
                    None => reused(),
                }
            }
            "client_credentials" => {
                let issuer = base(&s)?;
                let mcp = resource(&s)?;
                // A request signed with the key client's key (RFC 9421) binds the tokens to that
                // key, as a DPoP proof does.
                let jkt = match (jkt, crate::integrations::httpsig::present(&headers)) {
                    (None, true) => {
                        let client = f.client_assertion.as_deref().and_then(assertion_issuer).unwrap_or_default();
                        let Some((alg, jwk)) = crate::integrations::httpsig::key_of_client(&s, &client) else { return Ok(Err(("invalid_client", "the request is signed, but not by a registered key client".into()))) };
                        let target = format!("{issuer}/oauth/token");
                        let req = crate::integrations::httpsig::Request { method: "POST", target_uri: &target, headers: &headers };
                        match crate::integrations::httpsig::verify(&s, &req, &[], (&alg, &jwk), false) {
                            Ok(t) => Some(t),
                            Err(why) => return Ok(Err(("invalid_request", why))),
                        }
                    }
                    (j, _) => j,
                };
                let out = super::keyclient::client_credentials(&s, f.client_assertion_type.as_deref(), f.client_assertion.as_deref(), f.resource.as_deref(), f.scope.as_deref(), &issuer, &mcp, jkt.as_deref())?;
                Ok(match (out, f.authorization_details.as_deref()) {
                    (Ok(v), Some(text)) => narrow(&s, v, text, &mcp)?,
                    (other, _) => other,
                })
            }
            _ => Ok(Err(("unsupported_grant_type", "authorization_code, refresh_token or client_credentials".into()))),
        }
    })
    .await;
    match out {
        Ok(Ok(v)) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        Ok(Err((e, d))) => token_error(e, &d),
        Err(e) => e.into_response(),
    }
}

/// The token exchange grant: an optional DPoP proof binds the token issued.
async fn exchange(state: Shared, headers: HeaderMap, f: TokenForm) -> Response {
    let (s, h) = (state.clone(), headers.clone());
    let jkt = tokio::task::spawn_blocking(move || -> std::result::Result<Option<String>, String> {
        match super::dpop::proof_header(&h)? {
            None => Ok(None),
            Some(proof) => {
                let url = format!("{}/oauth/token", base(&s).map_err(|e| format!("{e:#}"))?);
                super::dpop::check(&s, proof, "POST", &url, None).map(Some)
            }
        }
    })
    .await;
    let jkt = match jkt {
        Ok(Ok(j)) => j,
        Ok(Err(why)) => return token_error("invalid_dpop_proof", &why),
        Err(e) => return token_error("server_error", &e.to_string()),
    };
    let x = crate::integrations::issuers::Exchange {
        subject_token: f.subject_token,
        subject_token_type: f.subject_token_type,
        actor_token: f.actor_token,
        actor_token_type: f.actor_token_type,
        requested_token_type: f.requested_token_type,
        resource: f.resource,
        audience: f.audience,
        scope: f.scope,
        authorization_details: f.authorization_details,
    };
    match crate::integrations::issuers::exchange(&state, x, jkt).await {
        Ok(v) => (StatusCode::OK, [(header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        Err((e, d)) => token_error(e, &d),
    }
}

/// The `iss` of a client assertion, unverified (to find the key that signed the request; the
/// assertion itself is verified after).
fn assertion_issuer(assertion: &str) -> Option<String> {
    let claims = assertion.split('.').nth(1)?;
    let raw = alephgrid_auth::webauthn::unb64(claims).ok()?;
    serde_json::from_slice::<Value>(&raw).ok()?.get("iss").and_then(Value::as_str).map(str::to_string)
}

/// Narrow a just-issued access token with RFC 9396 `authorization_details`, or revoke it and
/// refuse when they ask for more than its connection may do.
fn narrow(state: &Shared, mut v: Value, text: &str, mcp: &str) -> Result<std::result::Result<Value, (&'static str, String)>> {
    let token = v["access_token"].as_str().unwrap_or("").to_string();
    let id = crate::integrations::authz::token_id(&token).ok_or_else(|| anyhow!("not an access token"))?;
    let conn: Option<String> = state.auth.store.txn(|c| Ok(c.query_row("SELECT connection_id FROM oauth_tokens WHERE id = ?", params![id], |r| r.get(0)).optional()?))?;
    let Some((conn, _)) = conn.and_then(|c| state.auth.store.agent(&c).ok().flatten()) else { return Ok(Err(("invalid_grant", "the grant is gone".into()))) };
    match crate::integrations::authz::parse_request(text, &conn, mcp) {
        Ok(d) => {
            crate::integrations::authz::attach(state, &token, &d)?;
            v["authorization_details"] = json!(d);
            Ok(Ok(v))
        }
        Err(why) => {
            state.auth.store.txn(|c| {
                c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE id = ?", params![super::now_ms() as i64, id])?;
                Ok(())
            })?;
            Ok(Err(("invalid_authorization_details", why)))
        }
    }
}

#[derive(Deserialize)]
pub struct RevokeForm {
    token: String,
}

/// `POST /oauth/revoke` (RFC 7009): always 200.
pub async fn revoke(State(state): State<Shared>, Form(f): Form<RevokeForm>) -> StatusCode {
    let id = f.token.strip_prefix(ACCESS_PREFIX).or_else(|| f.token.strip_prefix(REFRESH_PREFIX)).and_then(|r| r.split_once('_')).map(|(i, s)| (i.to_string(), s.to_string()));
    if let Some((id, secret)) = id {
        let _ = crate::http::blocking(move || {
            let h: Option<(String, String)> = state.auth.store.txn(|c| Ok(c.query_row("SELECT hash, family_id FROM oauth_tokens WHERE id = ?", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))?;
            if let Some((hash, family)) = h {
                if state.auth.store.verify(&secret, &hash) {
                    state.auth.store.txn(|c| {
                        c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE family_id = ?", params![super::now_ms() as i64, family])?;
                        Ok(())
                    })?;
                    state.auth.bump();
                }
            }
            Ok(())
        })
        .await;
    }
    StatusCode::OK
}

/// A valid `ago_` access token: its id, connection, bound key and expiry.
pub struct AccessToken {
    pub id: String,
    pub connection: String,
    pub jkt: Option<String>,
    pub expires_at: u64,
    /// The scopes it was issued with (never more than its connection's).
    pub scopes: Vec<String>,
}

impl AccessToken {
    /// The connection as this token may use it: only the scopes that both have.
    pub fn limit(&self, mut conn: super::store::AgentConnection) -> super::store::AgentConnection {
        conn.scopes.retain(|s| self.scopes.contains(s));
        conn
    }
}

/// The `ago_` access token `token`, if it is valid for `resource`: its id, connection, expiry and
/// the DPoP key thumbprint it is bound to, if any.
pub fn access_token(state: &Shared, token: &str) -> Result<AccessToken> {
    let (id, secret) = token.strip_prefix(ACCESS_PREFIX).and_then(|r| r.split_once('_')).ok_or(super::Denied::Unauthenticated)?;
    #[allow(clippy::type_complexity)]
    let row: Option<(String, String, String, i64, Option<i64>, Option<String>, String)> = state.auth.store.txn(|c| {
        Ok(c.query_row("SELECT hash, connection_id, resource, expires_at, revoked_at, jkt, scopes FROM oauth_tokens WHERE id = ? AND kind = 'access'", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).optional()?)
    })?;
    let Some((hash, conn, res, expires, revoked, jkt, scopes)) = row else { bail!(super::Denied::Unauthenticated) };
    if !state.auth.store.verify(secret, &hash) || revoked.is_some() || expires as u64 <= super::now_ms() || resource(state).ok().as_deref() != Some(res.as_str()) {
        bail!(super::Denied::Unauthenticated);
    }
    Ok(AccessToken { id: id.to_string(), connection: conn, jkt, expires_at: expires as u64, scopes: serde_json::from_str(&scopes)? })
}

/// Clear the error/headers helper used by `/mcp` when it answers 401.
pub fn unauthorized(state: &Shared) -> Response {
    let mut h = HeaderMap::new();
    if let Some(c) = challenge(state).and_then(|c| c.parse().ok()) {
        h.insert(header::WWW_AUTHENTICATE, c);
    }
    (StatusCode::UNAUTHORIZED, h, Json(json!({ "error": "sign in through this server's authorization server" }))).into_response()
}

/// Percent-encode a query value.
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(expires: u64) -> Pending {
        Pending { client_id: "c".into(), client_name: "c".into(), redirect_uri: "https://a.example/cb".into(), state: None, challenge: String::new(), resource: String::new(), scopes: vec![], expires }
    }

    #[test]
    fn waiting_requests_are_bounded_and_the_oldest_goes_first() {
        let mut map = HashMap::new();
        for i in 0..MAX_REQUESTS as u64 + 5 {
            remember(&mut map, format!("r{i}"), pending(1000 + i), 1);
        }
        assert_eq!(map.len(), MAX_REQUESTS);
        assert!(!map.contains_key("r4") && map.contains_key("r5"));
        assert!(map.contains_key(&format!("r{}", MAX_REQUESTS + 4)), "the new one is kept");
        // Expired ones go first.
        remember(&mut map, "late".into(), pending(1_000_000), 100_000);
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn codes_nobody_redeems_are_dropped_and_bounded() {
        let code = |expires| Code { pending: pending(0), user: "u".into(), space: "s".into(), workbooks: None, scopes: vec![], expires };
        let mut map = HashMap::new();
        for i in 0..MAX_REQUESTS as u64 + 5 {
            remember(&mut map, format!("c{i}"), code(CODE_MS + i), 1);
        }
        assert_eq!(map.len(), MAX_REQUESTS);
        assert!(!map.contains_key("c4") && map.contains_key("c5"));
        remember(&mut map, "next".into(), code(10 * CODE_MS), 5 * CODE_MS);
        assert_eq!(map.len(), 1, "expired codes go when another is made");
    }

    #[test]
    fn only_an_exact_loopback_host_is_an_app_on_this_computer() {
        for uri in ["http://127.0.0.1:8123/cb", "http://localhost:1/cb", "http://[::1]:9/cb", "https://localhost/cb"] {
            assert_eq!(redirect_label(uri), "an app on your computer", "{uri}");
            assert!(acceptable_redirect(uri), "{uri}");
        }
        assert_eq!(redirect_label("https://localhost.attacker.example/cb"), "localhost.attacker.example");
        assert_eq!(redirect_label("https://127.0.0.1.attacker.example:8443/cb"), "127.0.0.1.attacker.example:8443");
        assert_eq!(redirect_label("http://127.0.0.1:1@attacker.example/cb"), "attacker.example");
        assert_eq!(redirect_label("https://good.example@attacker.example/cb"), "attacker.example");
        for uri in ["http://127.0.0.1:1@attacker.example/cb", "http://localhost:1@attacker.example/cb", "https://good.example@attacker.example/cb", "http://attacker.example/cb", "http://localhost.attacker.example:80/cb", "javascript:alert(1)"] {
            assert!(!acceptable_redirect(uri), "{uri}");
        }
        assert!(acceptable_redirect("https://app.example/cb"));
    }
}
