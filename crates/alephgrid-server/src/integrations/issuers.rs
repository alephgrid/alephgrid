//! Agent identities from other issuers (build list item 17): an agent that already holds a
//! token from an identity provider (an enterprise directory's agent identities, a workforce
//! identity provider, an agent identity service, or any OAuth/OpenID issuer) exchanges it for
//! an Alephgrid agent token instead of holding a secret of ours.
//!
//! * A space owner **trusts an issuer** (its issuer URL, the audience its tokens must carry for
//!   Alephgrid, its keys found by discovery) and **maps identities** to agent connections: a
//!   mapping names claims and values (`sub`, `oid`, `azp`, `client_id`, …), all of which must
//!   match. The connection's scopes, workbooks, column label and budgets apply as for any
//!   connection; the person it acts for is the owner who made it.
//! * The agent calls `/oauth/token` with `grant_type=urn:ietf:params:oauth:grant-type:token-exchange`
//!   (RFC 8693), its token as `subject_token`, and optionally its own identity as
//!   `actor_token` (delegation). The server checks the token's signature against the issuer's
//!   keys (asymmetric algorithms only), its issuer, audience, expiry and not-before; finds the
//!   one mapping that matches; and issues an `ago_` access token for that connection that lives
//!   at most as long as the subject token and never more than an hour. A `DPoP` proof binds it;
//!   `scope` and `authorization_details` narrow it.
//! * Every exchange is audited and receipted (`token_exchange`): the connection, the issuer,
//!   the subject, the actor and the client, so receipts name the outside identity behind
//!   `agent:<connection>`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use duckdb::params;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::auth::store::AgentConnection;
use crate::auth::{Cap, Principal};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

pub const GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
/// Subject token types accepted (all are JWTs here).
const SUBJECT_TYPES: &[&str] = &["urn:ietf:params:oauth:token-type:jwt", "urn:ietf:params:oauth:token-type:access_token", "urn:ietf:params:oauth:token-type:id_token", "urn:ietf:params:oauth:token-type:id-jag"];
/// Keys are fetched again after this long, or for an unknown key id (at most once a minute).
const KEYS_TTL: Duration = Duration::from_secs(3600);
const REFETCH_EVERY: Duration = Duration::from_secs(60);
/// Most mappings one issuer has.
const MAX_MAPPINGS: usize = 100;

/// One mapping: claims that must all match, and the connection they stand for.
#[derive(Debug, Clone, Serialize, TS)]
pub struct IssuerMapping {
    pub id: String,
    /// Claim name and the value it must have (for a list claim: a value it must hold).
    #[ts(type = "Record<string, string>")]
    pub claims: serde_json::Map<String, Value>,
    pub connection_id: String,
    pub connection_name: String,
}

/// An issuer a space trusts.
#[derive(Debug, Clone, Serialize, TS)]
pub struct TrustedIssuer {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub issuer: String,
    /// The audience its tokens must carry for this server.
    pub audience: String,
    pub jwks_uri: String,
    pub mappings: Vec<IssuerMapping>,
    pub created_by: String,
    #[ts(type = "number")]
    pub created_at: u64,
}

fn issuers_of(state: &Shared, space: Option<&str>, issuer: Option<&str>) -> Result<Vec<TrustedIssuer>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(String, String, String, String, String, String, String, i64)> = state.auth.store.txn(|c| {
        let mut sql = "SELECT id, space_id, name, issuer, audience, jwks_uri, created_by, created_at FROM trusted_issuers WHERE revoked_at IS NULL".to_string();
        let mut args: Vec<String> = Vec::new();
        if let Some(s) = space {
            sql.push_str(" AND space_id = ?");
            args.push(s.to_string());
        }
        if let Some(i) = issuer {
            sql.push_str(" AND issuer = ?");
            args.push(i.to_string());
        }
        sql.push_str(" ORDER BY created_at");
        let mut s = c.prepare(&sql)?;
        let rows = s.query_map(duckdb::params_from_iter(args.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut out = Vec::new();
    for (id, space_id, name, issuer, audience, jwks_uri, created_by, created_at) in rows {
        let maps: Vec<(String, String, String)> = state.auth.store.txn(|c| {
            let mut s = c.prepare("SELECT id, claims, connection_id FROM issuer_mappings WHERE issuer_id = ? AND revoked_at IS NULL ORDER BY position, created_at")?;
            let rows = s.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })?;
        let mappings = maps
            .into_iter()
            .map(|(mid, claims, conn)| IssuerMapping {
                id: mid,
                claims: serde_json::from_str(&claims).unwrap_or_default(),
                connection_name: state.auth.store.agent(&conn).ok().flatten().map(|(c, _)| c.name).unwrap_or_default(),
                connection_id: conn,
            })
            .collect();
        out.push(TrustedIssuer { id, space_id, name, issuer, audience, jwks_uri, mappings, created_by, created_at: created_at as u64 });
    }
    Ok(out)
}

// ------------------------------------------------------------------ keys

struct Cached {
    keys: JwkSet,
    fetched: Instant,
    refetched: Option<Instant>,
}

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    static C: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn fetch_keys(uri: &str) -> Result<JwkSet> {
    let v = super::net::get_json("the issuer's keys", uri, Duration::from_secs(5)).await?;
    let keys: JwkSet = serde_json::from_value(v).map_err(|e| anyhow!("the issuer's keys are not a JWK set: {e}"))?;
    Ok(keys)
}

/// The keys at `uri`: cached, fetched again when old or when `kid` is unknown.
async fn keys(uri: &str, kid: Option<&str>) -> Result<JwkSet> {
    let (have, fresh, may_refetch) = {
        let c = cache().lock().unwrap();
        match c.get(uri) {
            Some(x) => (Some(x.keys.clone()), x.fetched.elapsed() < KEYS_TTL, x.refetched.is_none_or(|t| t.elapsed() >= REFETCH_EVERY)),
            None => (None, false, true),
        }
    };
    let known = |k: &JwkSet| kid.is_none_or(|id| k.find(id).is_some());
    if let Some(k) = &have {
        if fresh && (known(k) || !may_refetch) {
            return Ok(k.clone());
        }
    }
    let k = fetch_keys(uri).await?;
    cache().lock().unwrap().insert(uri.to_string(), Cached { keys: k.clone(), fetched: Instant::now(), refetched: Some(Instant::now()) });
    Ok(k)
}

/// Discover an issuer's keys: `jwks_uri` from its OpenID or OAuth metadata, whose `issuer`
/// must be exactly the issuer.
async fn discover(issuer: &str) -> Result<String> {
    let base = issuer.trim_end_matches('/');
    for path in ["/.well-known/openid-configuration", "/.well-known/oauth-authorization-server"] {
        if let Ok(doc) = super::net::get_json("the issuer's metadata", &format!("{base}{path}"), Duration::from_secs(5)).await {
            if doc["issuer"].as_str() != Some(issuer) {
                bail!(crate::auth::bad_request(format!("the issuer's metadata names another issuer ({})", doc["issuer"].as_str().unwrap_or("none"))));
            }
            return doc["jwks_uri"].as_str().map(str::to_string).ok_or_else(|| crate::auth::bad_request("the issuer's metadata has no jwks_uri"));
        }
    }
    bail!(crate::auth::bad_request("the issuer publishes no OpenID or OAuth metadata; give its jwks_uri"))
}

// ------------------------------------------------------------------ verifying

/// The algorithms an outside token may be signed with.
fn accepted(alg: Algorithm) -> bool {
    matches!(alg, Algorithm::RS256 | Algorithm::RS384 | Algorithm::RS512 | Algorithm::PS256 | Algorithm::PS384 | Algorithm::PS512 | Algorithm::ES256 | Algorithm::ES384 | Algorithm::EdDSA)
}

/// The claims of a JWT, unverified (to find its issuer).
fn peek(token: &str) -> Option<Value> {
    use base64::Engine;
    let part = token.split('.').nth(1)?;
    serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?).ok()
}

/// Verify `token` as one issued by `t`: signature, issuer, audience, expiry, not-before.
async fn verify(t: &TrustedIssuer, token: &str) -> Result<Value> {
    let header = jsonwebtoken::decode_header(token).map_err(|e| anyhow!("the token is malformed ({e})"))?;
    if !accepted(header.alg) {
        bail!("the token is signed with {:?}, which is not accepted", header.alg);
    }
    let set = keys(&t.jwks_uri, header.kid.as_deref()).await?;
    let jwk = match &header.kid {
        Some(kid) => set.find(kid),
        None => set.keys.first().filter(|_| set.keys.len() == 1),
    }
    .ok_or_else(|| anyhow!("the token is signed with a key the issuer does not publish"))?;
    if jwk.common.public_key_use.as_ref().is_some_and(|u| *u != jsonwebtoken::jwk::PublicKeyUse::Signature) || jwk.common.key_algorithm.is_some_and(|a| format!("{a:?}") != format!("{:?}", header.alg)) {
        bail!("the token's key is not for this algorithm");
    }
    let key = DecodingKey::from_jwk(jwk).map_err(|e| anyhow!("the issuer's key is unusable ({e})"))?;
    let mut v = Validation::new(header.alg);
    v.set_issuer(&[&t.issuer]);
    v.set_audience(&[&t.audience]);
    v.set_required_spec_claims(&["exp", "iss", "aud"]);
    v.validate_nbf = true;
    v.leeway = 60;
    let data = jsonwebtoken::decode::<Value>(token, &key, &v).map_err(|e| anyhow!("the token is not valid ({e})"))?;
    Ok(data.claims)
}

/// Whether a token's claims match a mapping (every claim; a list claim must hold the value).
pub fn claims_match(want: &serde_json::Map<String, Value>, have: &Value) -> bool {
    !want.is_empty()
        && want.iter().all(|(k, v)| {
            let Some(w) = v.as_str() else { return false };
            match &have[k.as_str()] {
                Value::String(s) => s == w,
                Value::Array(a) => a.iter().any(|x| x.as_str() == Some(w)),
                Value::Number(n) => n.to_string() == w,
                Value::Bool(b) => b.to_string() == w,
                _ => false,
            }
        })
}

/// A token exchange request (the `/oauth/token` form's fields for this grant).
pub struct Exchange {
    pub subject_token: Option<String>,
    pub subject_token_type: Option<String>,
    pub actor_token: Option<String>,
    pub actor_token_type: Option<String>,
    pub requested_token_type: Option<String>,
    pub resource: Option<String>,
    pub audience: Option<String>,
    pub scope: Option<String>,
    pub authorization_details: Option<String>,
}

type Refusal = (&'static str, String);

/// Verify the subject (and actor) and issue an access token: the token response, or the
/// OAuth error. `jkt`: the key of a verified DPoP proof (or signed request) sent with it.
pub async fn exchange(state: &Shared, x: Exchange, jkt: Option<String>) -> std::result::Result<Value, Refusal> {
    let base = state.auth.config.public_url.clone().ok_or(("invalid_request", "token exchange needs the server's --public-url".to_string()))?;
    let base = base.trim_end_matches('/').to_string();
    let mcp = format!("{base}/mcp");
    let subject = x.subject_token.clone().filter(|t| !t.is_empty()).ok_or(("invalid_request", "subject_token is required".to_string()))?;
    if !x.subject_token_type.as_deref().is_some_and(|t| SUBJECT_TYPES.contains(&t)) {
        return Err(("invalid_request", format!("subject_token_type is one of {}", SUBJECT_TYPES.join(", "))));
    }
    if x.requested_token_type.as_deref().is_some_and(|t| t != ACCESS_TYPE) {
        return Err(("invalid_request", format!("this server issues {ACCESS_TYPE} only")));
    }
    if x.resource.as_deref().is_some_and(|r| r != mcp) || x.audience.as_deref().is_some_and(|a| a != mcp && a != base) {
        return Err(("invalid_target", format!("the resource is {mcp}")));
    }
    let iss = peek(&subject).and_then(|c| c["iss"].as_str().map(str::to_string)).ok_or(("invalid_grant", "the subject token is not a JWT with an issuer".to_string()))?;
    let candidates = {
        let (s, i) = (state.clone(), iss.clone());
        tokio::task::spawn_blocking(move || issuers_of(&s, None, Some(&i))).await.map_err(|e| ("server_error", e.to_string()))?.map_err(|e| ("server_error", format!("{e:#}")))?
    };
    if candidates.is_empty() {
        return Err(("invalid_grant", "no space trusts this token's issuer".into()));
    }
    // Every trusted issuer entry it verifies under, and the mappings it matches there.
    let mut matched: Vec<(TrustedIssuer, IssuerMapping, Value)> = Vec::new();
    let mut why = String::new();
    for t in candidates {
        match verify(&t, &subject).await {
            Ok(claims) => match t.mappings.iter().find(|m| claims_match(&m.claims, &claims)) {
                Some(m) => matched.push((t.clone(), m.clone(), claims.clone())),
                None if why.is_empty() => why = "the token is valid, but no mapping of the issuer matches its claims".into(),
                None => {}
            },
            Err(e) => why = format!("{e:#}"),
        }
    }
    let (trusted, mapping, claims) = match matched.len() {
        0 => return Err(("invalid_grant", if why.is_empty() { "the token is not valid here".into() } else { why })),
        1 => matched.remove(0),
        _ => return Err(("invalid_grant", "this identity maps to agents in more than one space; ask the issuer for a token whose audience names one".into())),
    };
    // Delegation: the actor's own token, from an issuer the same space trusts.
    let mut actor = Value::Null;
    if let Some(a) = x.actor_token.as_deref().filter(|a| !a.is_empty()) {
        if !x.actor_token_type.as_deref().is_some_and(|t| SUBJECT_TYPES.contains(&t)) {
            return Err(("invalid_request", "actor_token_type is required with actor_token".into()));
        }
        let aiss = peek(a).and_then(|c| c["iss"].as_str().map(str::to_string)).unwrap_or_default();
        let (s, sp, i) = (state.clone(), trusted.space_id.clone(), aiss);
        let list = tokio::task::spawn_blocking(move || issuers_of(&s, Some(&sp), Some(&i))).await.ok().and_then(|r| r.ok()).unwrap_or_default();
        let mut ok = None;
        for t in &list {
            if let Ok(c) = verify(t, a).await {
                ok = Some(c);
                break;
            }
        }
        let c = ok.ok_or(("invalid_grant", "the actor token is not valid for this space".to_string()))?;
        actor = json!({ "iss": c["iss"], "sub": c["sub"] });
    } else if claims["act"].is_object() {
        actor = claims["act"].clone();
    }
    let now = crate::auth::now_ms();
    let exp_ms = claims["exp"].as_u64().map(|e| e * 1000).unwrap_or(now);
    let (s, conn_id) = (state.clone(), mapping.connection_id.clone());
    let issued = tokio::task::spawn_blocking(move || -> std::result::Result<(Value, AgentConnection), Refusal> {
        let Some((conn, _)) = s.auth.store.agent(&conn_id).map_err(|e| ("server_error", format!("{e:#}")))? else { return Err(("invalid_grant", "the mapped agent connection is gone".into())) };
        if conn.revoked_at.is_some() || conn.expires_at <= now {
            return Err(("invalid_grant", "the mapped agent connection was revoked or expired".into()));
        }
        if crate::governance::scopes::agent_authority(&s.auth, &conn).is_err() {
            return Err(("invalid_grant", "the person this agent acts for no longer has access".into()));
        }
        let scopes: Vec<String> = match x.scope.as_deref() {
            Some(asked) => {
                let asked: Vec<String> = asked.split_whitespace().map(str::to_string).collect();
                if asked.iter().any(|a| !conn.scopes.contains(a)) {
                    return Err(("invalid_scope", "a token never widens the connection's scopes".into()));
                }
                asked
            }
            None => conn.scopes.clone(),
        };
        let details = match x.authorization_details.as_deref() {
            Some(text) => Some(super::authz::parse_request(text, &conn, &format!("{}/mcp", s.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/'))).map_err(|e| ("invalid_authorization_details", e))?),
            None => None,
        };
        let client = format!("issuer:{}", trusted.id);
        let mcp = format!("{}/mcp", s.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/'));
        let token = crate::auth::oauth::issue_access(&s, &conn.id, &client, &scopes, &mcp, jkt.as_deref()).map_err(|e| ("server_error", format!("{e:#}")))?;
        // At most as long as the subject token, never past the connection.
        let until = (now + crate::auth::oauth::ACCESS_MS).min(exp_ms).min(conn.expires_at);
        let who = json!({ "issuer": trusted.issuer, "trusted_issuer": trusted.id, "sub": claims["sub"], "act": actor, "client": claims["azp"].as_str().or(claims["client_id"].as_str()).or(claims["appid"].as_str()).or(claims["cid"].as_str()), "jti": claims["jti"] });
        if let Some(id) = super::authz::token_id(&token) {
            s.auth.store
                .txn(|c| {
                    c.execute("UPDATE oauth_tokens SET expires_at = ?, subject = ? WHERE id = ?", params![until as i64, who.to_string(), id])?;
                    Ok(())
                })
                .map_err(|e| ("server_error", format!("{e:#}")))?;
        }
        if let Some(d) = &details {
            super::authz::attach(&s, &token, d).map_err(|e| ("server_error", format!("{e:#}")))?;
        }
        let principal = Principal::Token { id: format!("agent-{}", conn.id), name: conn.name.clone(), space: conn.space_id.clone(), role: crate::auth::SpaceRole::Viewer, expires_at: conn.expires_at };
        let org = s.auth.store.space(&conn.space_id).ok().flatten().map(|x| x.org_id);
        s.auth.audit(&principal, "agent_token_exchanged", org.as_deref(), Some(&conn.space_id), None, json!({ "connection": conn.id, "mapping": mapping.id, "identity": who }));
        s.auth.receipt("token_exchange", Some(&conn.space_id), None, &format!("agent:{}", conn.id), json!({ "connection": conn.id, "identity": who, "scopes": scopes, "expires_at": until, "bound": jkt.is_some(), "replay": "proof of which outside identity acted as this connection, and until when" }));
        let mut out = json!({ "access_token": token, "issued_token_type": ACCESS_TYPE, "token_type": if jkt.is_some() { "DPoP" } else { "Bearer" }, "expires_in": until.saturating_sub(now) / 1000, "scope": scopes.join(" ") });
        if let Some(d) = details {
            out["authorization_details"] = json!(d);
        }
        Ok((out, conn))
    })
    .await
    .map_err(|e| ("server_error", e.to_string()))??;
    Ok(issued.0)
}

// ------------------------------------------------------------ managing issuers

fn owner_of(state: &Shared, p: &Principal, space: &str) -> Result<crate::auth::Space> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("manage trusted issuers with a token"));
    }
    Ok(state.auth.require_space(p, space, Cap::ManageMembers)?.0)
}

/// `GET /api/spaces/{id}/issuers` (space owners).
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>) -> ApiResult<Json<Vec<TrustedIssuer>>> {
    Ok(Json(
        blocking(move || {
            owner_of(&state, &p, &space)?;
            issuers_of(&state, Some(&space), None)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    issuer: String,
    /// The audience its tokens carry for this server; default this server's `/mcp`.
    #[serde(default)]
    audience: Option<String>,
    /// Where its keys are; default found by discovery.
    #[serde(default)]
    jwks_uri: Option<String>,
}

/// `POST /api/spaces/{id}/issuers` (space owners, recent sign-in): trust an issuer.
pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(space): Path<String>, Json(b): Json<CreateBody>) -> ApiResult<Json<TrustedIssuer>> {
    {
        let (s, pp, sp) = (state.clone(), p.clone(), space.clone());
        blocking(move || {
            owner_of(&s, &pp, &sp)?;
            s.auth.require_recent_auth(&pp, "trust an identity issuer")
        })
        .await?;
    }
    let issuer = b.issuer.trim().to_string();
    super::net::check("the issuer", &issuer).await?;
    let jwks_uri = match b.jwks_uri.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.to_string(),
        None => discover(&issuer).await?,
    };
    // The keys must be reachable and usable now.
    let set = fetch_keys(&jwks_uri).await.map_err(|e| crate::auth::bad_request(format!("{e:#}")))?;
    if set.keys.is_empty() {
        return Err(crate::auth::bad_request("the issuer publishes no keys").into());
    }
    let audience = b.audience.map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).unwrap_or_else(|| format!("{}/mcp", state.auth.config.public_url.clone().unwrap_or_default().trim_end_matches('/')));
    Ok(Json(
        blocking(move || {
            let sp = owner_of(&state, &p, &space)?;
            let name = b.name.trim();
            if name.is_empty() || name.chars().count() > 80 || audience.len() > 512 {
                bail!(crate::auth::bad_request("name the issuer (1 to 80 characters); the audience is at most 512 characters"));
            }
            let id = crate::auth::random_id();
            state.auth.store.txn(|c| {
                c.execute(
                    "INSERT INTO trusted_issuers (id, space_id, name, issuer, audience, jwks_uri, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    params![id, space, name, issuer, audience, jwks_uri, p.actor(), crate::auth::now_ms() as i64],
                )?;
                Ok(())
            })?;
            state.auth.audit(&p, "issuer_trusted", Some(&sp.org_id), Some(&space), None, json!({ "issuer": issuer, "id": id, "audience": audience }));
            issuers_of(&state, Some(&space), None)?.into_iter().find(|t| t.id == id).ok_or_else(|| anyhow!("the issuer vanished"))
        })
        .await?,
    ))
}

/// Revoke the tokens issued through an issuer entry (or one of its mappings' connections).
fn revoke_tokens(state: &Shared, issuer_id: &str, connection: Option<&str>) -> Result<()> {
    state.auth.store.txn(|c| {
        let (now, client) = (crate::auth::now_ms() as i64, format!("issuer:{issuer_id}"));
        match connection {
            Some(conn) => c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE client_id = ? AND revoked_at IS NULL AND connection_id = ?", params![now, client, conn])?,
            None => c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE client_id = ? AND revoked_at IS NULL", params![now, client])?,
        };
        Ok(())
    })?;
    state.auth.bump();
    Ok(())
}

/// `DELETE /api/spaces/{id}/issuers/{issuer}`: stop trusting it; its tokens end at once.
pub async fn revoke(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((space, id)): Path<(String, String)>) -> ApiResult<StatusCode> {
    blocking(move || {
        let sp = owner_of(&state, &p, &space)?;
        let n = state.auth.store.txn(|c| Ok(c.execute("UPDATE trusted_issuers SET revoked_at = ? WHERE id = ? AND space_id = ? AND revoked_at IS NULL", params![crate::auth::now_ms() as i64, id, space])?))?;
        if n == 0 {
            bail!(crate::auth::not_found("issuer not found"));
        }
        revoke_tokens(&state, &id, None)?;
        state.auth.audit(&p, "issuer_untrusted", Some(&sp.org_id), Some(&space), None, json!({ "id": id }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct MappingBody {
    claims: serde_json::Map<String, Value>,
    /// An agent connection of the space; absent: a new one made with `new`.
    #[serde(default)]
    connection: Option<String>,
    #[serde(default)]
    new: Option<NewConnection>,
}

#[derive(Deserialize)]
pub struct NewConnection {
    name: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    workbooks: Option<Vec<String>>,
    #[serde(default)]
    days: Option<u64>,
    #[serde(default)]
    max_label: Option<alephgrid_core::Label>,
}

/// `POST /api/spaces/{id}/issuers/{issuer}/mappings` (space owners, recent sign-in).
pub async fn add_mapping(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((space, id)): Path<(String, String)>, Json(b): Json<MappingBody>) -> ApiResult<Json<TrustedIssuer>> {
    Ok(Json(
        blocking(move || {
            let sp = owner_of(&state, &p, &space)?;
            state.auth.require_recent_auth(&p, "map an outside identity to an agent")?;
            let t = issuers_of(&state, Some(&space), None)?.into_iter().find(|t| t.id == id).ok_or_else(|| crate::auth::not_found("issuer not found"))?;
            if t.mappings.len() >= MAX_MAPPINGS {
                bail!(crate::auth::bad_request(format!("an issuer has at most {MAX_MAPPINGS} mappings")));
            }
            if b.claims.is_empty() || b.claims.len() > 5 || b.claims.iter().any(|(k, v)| k.is_empty() || k.len() > 100 || !v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 500)) {
                bail!(crate::auth::bad_request("a mapping names 1 to 5 claims, each with a text value (for example sub, oid, azp or client_id)"));
            }
            if b.claims.keys().all(|k| matches!(k.as_str(), "iss" | "aud" | "scope" | "scp" | "roles" | "groups")) {
                bail!(crate::auth::bad_request("a mapping names at least one claim that identifies the agent (such as sub, oid, azp or client_id)"));
            }
            let conn_id = match (&b.connection, &b.new) {
                (Some(c), None) => {
                    let conn = crate::mcp::managed_connection(&state, &p, c)?;
                    if conn.space_id != space || conn.revoked_at.is_some() {
                        bail!(crate::auth::not_found("connection not found"));
                    }
                    conn.id
                }
                (None, Some(n)) => {
                    let name = n.name.trim();
                    if name.is_empty() || name.chars().count() > 100 {
                        bail!(crate::auth::bad_request("name the agent (1 to 100 characters)"));
                    }
                    let scopes: Vec<&str> = match &n.scopes {
                        Some(l) if l.iter().any(|s| s != "read" && s != "propose") || !l.iter().any(|s| s == "read") => bail!(crate::auth::bad_request("scopes are read, and optionally propose")),
                        Some(l) if l.iter().any(|s| s == "propose") => vec!["read", "propose"],
                        _ => vec!["read"],
                    };
                    if let Some(w) = &n.workbooks {
                        for wb in w {
                            state.require_workbook(&p, wb, Cap::View)?;
                            if state.workbook_space(wb)? != space {
                                bail!(crate::auth::bad_request("a connection reads workbooks of one space"));
                            }
                        }
                    }
                    let days = n.days.unwrap_or(90).clamp(1, crate::auth::MAX_TOKEN_DAYS);
                    let cid = crate::auth::random_id();
                    let conn = state.auth.store.create_agent_scoped(&cid, "", name, &space, n.workbooks.as_deref(), &p.actor(), crate::auth::now_ms() + days * 86_400_000, &scopes)?;
                    if let Some(l) = n.max_label {
                        state.auth.store.set_agent_limits(&cid, l, conn.read_rows_per_day, conn.read_bytes_per_day)?;
                    }
                    state.auth.store.txn(|c| Ok(c.execute("UPDATE agent_connections SET kind = 'external' WHERE id = ?", params![cid])?))?;
                    state.auth.audit(&p, "agent_connection_created", Some(&sp.org_id), Some(&space), None, json!({ "connection": cid, "name": name, "kind": "external", "issuer": t.issuer }));
                    cid
                }
                _ => bail!(crate::auth::bad_request("name an existing connection, or describe a new one, not both")),
            };
            let mid = crate::auth::random_id();
            state.auth.store.txn(|c| {
                c.execute(
                    "INSERT INTO issuer_mappings (id, issuer_id, position, claims, connection_id, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                    params![mid, id, t.mappings.len() as i64, serde_json::to_string(&b.claims)?, conn_id, p.actor(), crate::auth::now_ms() as i64],
                )?;
                Ok(())
            })?;
            state.auth.audit(&p, "issuer_mapping_added", Some(&sp.org_id), Some(&space), None, json!({ "issuer": id, "mapping": mid, "claims": b.claims, "connection": conn_id }));
            issuers_of(&state, Some(&space), None)?.into_iter().find(|t| t.id == id).ok_or_else(|| anyhow!("the issuer vanished"))
        })
        .await?,
    ))
}

/// `DELETE /api/spaces/{id}/issuers/{issuer}/mappings/{mapping}`: the identity no longer maps;
/// tokens it got end at once (the connection stays; revoke it under Agent connections).
pub async fn remove_mapping(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((space, id, mapping)): Path<(String, String, String)>) -> ApiResult<StatusCode> {
    blocking(move || {
        let sp = owner_of(&state, &p, &space)?;
        let t = issuers_of(&state, Some(&space), None)?.into_iter().find(|t| t.id == id).ok_or_else(|| crate::auth::not_found("issuer not found"))?;
        let m = t.mappings.iter().find(|m| m.id == mapping).ok_or_else(|| crate::auth::not_found("mapping not found"))?;
        state.auth.store.txn(|c| Ok(c.execute("UPDATE issuer_mappings SET revoked_at = ? WHERE id = ?", params![crate::auth::now_ms() as i64, mapping])?))?;
        revoke_tokens(&state, &id, Some(&m.connection_id))?;
        state.auth.audit(&p, "issuer_mapping_removed", Some(&sp.org_id), Some(&space), None, json!({ "issuer": id, "mapping": mapping }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mappings_need_every_claim() {
        let want: serde_json::Map<String, Value> = serde_json::from_value(json!({ "sub": "agent-7", "groups": "finance" })).unwrap();
        assert!(claims_match(&want, &json!({ "sub": "agent-7", "groups": ["ops", "finance"] })));
        assert!(!claims_match(&want, &json!({ "sub": "agent-7", "groups": ["ops"] })));
        assert!(!claims_match(&want, &json!({ "sub": "agent-8", "groups": ["finance"] })));
        assert!(!claims_match(&serde_json::Map::new(), &json!({ "sub": "x" })));
    }

    #[test]
    fn only_asymmetric_algorithms_are_accepted() {
        assert!(accepted(Algorithm::RS256));
        assert!(accepted(Algorithm::EdDSA));
        assert!(!accepted(Algorithm::HS256));
    }

    #[test]
    fn issuers_are_read_from_unverified_claims_only_to_find_keys() {
        use base64::Engine;
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"iss":"https://idp.example","sub":"a"}"#);
        assert_eq!(peek(&format!("e30.{claims}.sig")).unwrap()["iss"], "https://idp.example");
        assert!(peek("not a jwt").is_none());
    }
}
