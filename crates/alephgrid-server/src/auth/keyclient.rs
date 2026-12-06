//! Headless agents: key clients (docs/AUTH_ARCHITECTURE.md §12.11; backlog EA.15).
//!
//! For agents with no browser (CI jobs, workers) on a remote server. A person binds the
//! client's public key (a JWK, Ed25519 or P-256) to a grant: a space, workbooks, scopes and a
//! lifetime. The client then asks `/oauth/token` for a 1-hour `ago_` access token with
//! `grant_type=client_credentials` and a signed assertion (`private_key_jwt`). No shared
//! secret exists; the server never holds the private key and never fetches key URLs.
//!
//! The assertion: header `alg` equal to the algorithm pinned from the key type, `typ` absent
//! or `JWT`; claims `iss = sub = client_id`, `aud` = our issuer as a single string, `exp` at
//! most 5 minutes after `iat`, and a `jti` used once (kept until `exp`, in the control
//! database). A client created with `dpop: true` must also send a DPoP proof, and its tokens
//! are bound to that key (RFC 9449).

use anyhow::{bail, Result};
use duckdb::{params, OptionalExt};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Denied, Principal};
use crate::state::Shared;

pub const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
/// Prefix of a key client's id.
pub const CLIENT_PREFIX: &str = "kc_";
/// Longest an assertion may live.
const MAX_ASSERTION_SECS: u64 = 300;
const LEEWAY_SECS: u64 = 60;

fn unb64(s: &str) -> Option<Vec<u8>> {
    alephgrid_auth::webauthn::unb64(s).ok()
}

/// A public key a person pasted, checked: `(alg, normalized JWK)`.
pub fn parse_jwk(jwk: &Value) -> Result<(&'static str, Value)> {
    let bad = |m: &str| anyhow::Error::new(Denied::BadRequest(format!("the public key {m}")));
    if jwk.get("d").is_some() {
        return Err(bad("is a private key: paste only the public part (no \"d\")"));
    }
    let b = |k: &str| jwk[k].as_str().and_then(unb64).ok_or_else(|| bad(&format!("has no valid \"{k}\"")));
    match (jwk["kty"].as_str(), jwk["crv"].as_str()) {
        (Some("OKP"), Some("Ed25519")) => {
            let x = b("x")?;
            let arr: [u8; 32] = x.try_into().map_err(|_| bad("is not a 32-byte Ed25519 key"))?;
            ed25519_dalek::VerifyingKey::from_bytes(&arr).map_err(|_| bad("is not a valid Ed25519 key"))?;
            Ok(("EdDSA", json!({ "kty": "OKP", "crv": "Ed25519", "x": jwk["x"] })))
        }
        (Some("EC"), Some("P-256")) => {
            let (x, y) = (b("x")?, b("y")?);
            if x.len() != 32 || y.len() != 32 {
                return Err(bad("is not a P-256 key"));
            }
            let mut sec1 = vec![4u8];
            sec1.extend_from_slice(&x);
            sec1.extend_from_slice(&y);
            p256::ecdsa::VerifyingKey::from_sec1_bytes(&sec1).map_err(|_| bad("is not a valid P-256 key"))?;
            Ok(("ES256", json!({ "kty": "EC", "crv": "P-256", "x": jwk["x"], "y": jwk["y"] })))
        }
        _ => Err(bad("must be Ed25519 (kty OKP) or P-256 (kty EC); RSA is not accepted")),
    }
}

pub(crate) fn verify_signature(alg: &str, jwk: &Value, input: &[u8], sig: &[u8]) -> bool {
    let un = |k: &str| jwk[k].as_str().and_then(unb64);
    match alg {
        "EdDSA" => {
            let (Some(x), Ok(sig)) = (un("x"), ed25519_dalek::Signature::from_slice(sig)) else { return false };
            let Ok(arr) = <[u8; 32]>::try_from(x) else { return false };
            let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(&arr) else { return false };
            key.verify_strict(input, &sig).is_ok()
        }
        "ES256" => {
            use p256::ecdsa::signature::Verifier;
            let (Some(x), Some(y)) = (un("x"), un("y")) else { return false };
            let mut sec1 = vec![4u8];
            sec1.extend_from_slice(&x);
            sec1.extend_from_slice(&y);
            let (Ok(key), Ok(sig)) = (p256::ecdsa::VerifyingKey::from_sec1_bytes(&sec1), p256::ecdsa::Signature::from_slice(sig)) else { return false };
            key.verify(input, &sig).is_ok()
        }
        _ => false,
    }
}

/// The key client an assertion proves, or why not: `(client_id, connection_id)`.
pub fn check_assertion(state: &Shared, assertion: &str, issuer: &str) -> std::result::Result<(String, String), String> {
    let mut parts = assertion.split('.');
    let (Some(h), Some(c), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err("the assertion is not a JWT".into()) };
    let un = |p: &str| unb64(p).ok_or_else(|| "the assertion is not base64url".to_string());
    let header: Value = serde_json::from_slice(&un(h)?).map_err(|_| "the assertion header is not JSON".to_string())?;
    let claims: Value = serde_json::from_slice(&un(c)?).map_err(|_| "the assertion claims are not JSON".to_string())?;
    let sig = un(s)?;
    if header["typ"].as_str().is_some_and(|t| !t.eq_ignore_ascii_case("JWT")) {
        return Err("the assertion's typ must be JWT".into());
    }
    let client = claims["iss"].as_str().ok_or("the assertion has no iss")?.to_string();
    if claims["sub"].as_str() != Some(client.as_str()) || !client.starts_with(CLIENT_PREFIX) {
        return Err("iss and sub must both be the client id".into());
    }
    // A single string, exactly our issuer: arrays are refused.
    if claims["aud"].as_str() != Some(issuer) {
        return Err("aud must be this server's issuer, as one string".into());
    }
    let now = super::now_ms() / 1000;
    let exp = claims["exp"].as_u64().ok_or("the assertion has no exp")?;
    let iat = claims["iat"].as_u64().unwrap_or(now);
    if exp + LEEWAY_SECS < now || exp > now + MAX_ASSERTION_SECS + LEEWAY_SECS || exp.saturating_sub(iat) > MAX_ASSERTION_SECS || iat > now + LEEWAY_SECS {
        return Err("the assertion is expired or lives longer than 5 minutes".into());
    }
    let jti = claims["jti"].as_str().filter(|j| !j.is_empty() && j.len() <= 256).ok_or("the assertion has no jti")?;
    let row: Option<(String, String, String, Option<i64>)> = state
        .auth
        .store
        .txn(|c| Ok(c.query_row("SELECT jwk, alg, connection_id, revoked_at FROM oauth_clients WHERE id = ? AND kind = 'key'", params![client], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?))
        .map_err(|_| "the client could not be checked".to_string())?;
    let Some((jwk, alg, connection, revoked)) = row else { return Err("unknown client".into()) };
    if revoked.is_some() {
        return Err("this client was revoked".into());
    }
    // The pinned algorithm only: a key never verifies under another.
    if header["alg"].as_str() != Some(alg.as_str()) {
        return Err(format!("this client signs with {alg}"));
    }
    let jwk: Value = serde_json::from_str(&jwk).map_err(|_| "the stored key is unreadable".to_string())?;
    if !verify_signature(&alg, &jwk, format!("{h}.{c}").as_bytes(), &sig) {
        return Err("the assertion's signature does not verify".into());
    }
    // Used once, across every node that shares the control database (E11.1.4).
    match state.auth.store.use_once("key_client", &format!("{client} {jti}"), (exp + LEEWAY_SECS) * 1000) {
        Ok(true) => {}
        Ok(false) => return Err("this assertion was already used".into()),
        Err(_) => return Err("the assertion could not be checked".into()),
    }
    Ok((client, connection))
}

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    space: String,
    #[serde(default)]
    workbooks: Option<Vec<String>>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    days: Option<u64>,
    jwk: Value,
    /// Require DPoP-bound tokens (RFC 9449) for this client.
    #[serde(default)]
    dpop: bool,
}

/// `POST /api/agents/key-clients`: bind a headless agent's public key to a grant (space
/// owners, recent sign-in). Returns the `client_id` and the connection.
pub async fn create(axum::extract::State(state): axum::extract::State<Shared>, axum::Extension(p): axum::Extension<Principal>, axum::Json(b): axum::Json<CreateBody>) -> crate::http::ApiResult<axum::Json<Value>> {
    let out = crate::http::blocking(move || {
        let Principal::User { user, .. } = &p else { bail!(Denied::Forbidden("create a headless agent without signing in as a person".into())) };
        state.auth.require_space(&p, &b.space, super::Cap::ManageMembers)?;
        state.auth.require_recent_auth(&p, "creating a headless agent")?;
        let name = b.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            bail!(Denied::BadRequest("give the agent a name of 1 to 80 characters".into()));
        }
        let (alg, jwk) = parse_jwk(&b.jwk)?;
        let scopes: Vec<String> = b.scopes.clone().unwrap_or_else(|| vec!["read".into()]);
        if scopes.iter().any(|s| s != "read" && s != "propose") || !scopes.iter().any(|s| s == "read") {
            bail!(Denied::BadRequest("scopes are read, and optionally propose".into()));
        }
        if let Some(w) = &b.workbooks {
            for id in w {
                state.require_workbook(&p, id, super::Cap::View)?;
            }
        }
        let days = b.days.unwrap_or(90).clamp(1, 366);
        let conn_id = super::random_id();
        let client_id = format!("{CLIENT_PREFIX}{}", super::random_id());
        let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let conn = state.auth.store.create_agent_scoped(&conn_id, "", name, &b.space, b.workbooks.as_deref(), &format!("user:{}", user.id), super::now_ms() + days * 86_400_000, &scope_refs)?;
        state.auth.store.txn(|c| {
            c.execute("UPDATE agent_connections SET kind = 'key' WHERE id = ?", params![conn_id])?;
            c.execute(
                "INSERT INTO oauth_clients (id, kind, jwk, alg, connection_id, created_by, created_at, dpop_required) VALUES (?, 'key', ?, ?, ?, ?, ?, ?)",
                params![client_id, jwk.to_string(), alg, conn_id, user.id, super::now_ms() as i64, b.dpop],
            )?;
            Ok(())
        })?;
        let org = state.auth.store.space(&b.space)?.map(|s| s.org_id);
        state.auth.audit(&p, "key_client_created", org.as_deref(), Some(&b.space), None, json!({ "client": client_id, "connection": conn_id, "alg": alg, "scopes": scopes, "dpop": b.dpop }));
        Ok(json!({ "client_id": client_id, "alg": alg, "connection": conn, "token_endpoint": "/oauth/token", "dpop": b.dpop }))
    })
    .await?;
    Ok(axum::Json(out))
}

/// Revoke the key clients of a connection (with the connection).
pub fn revoke_for(state: &Shared, connection: &str) -> Result<()> {
    state.auth.store.txn(|c| {
        c.execute("UPDATE oauth_clients SET revoked_at = ? WHERE connection_id = ? AND revoked_at IS NULL", params![super::now_ms() as i64, connection])?;
        c.execute("UPDATE oauth_tokens SET revoked_at = ? WHERE connection_id = ? AND revoked_at IS NULL", params![super::now_ms() as i64, connection])?;
        Ok(())
    })
}

/// `client_credentials` at `/oauth/token`: an `ago_` for a verified key client, no refresh token.
/// `jkt`: the thumbprint of a verified DPoP proof sent with the request, if any.
#[allow(clippy::too_many_arguments)]
pub fn client_credentials(state: &Shared, assertion_type: Option<&str>, assertion: Option<&str>, resource: Option<&str>, scope: Option<&str>, issuer: &str, mcp: &str, jkt: Option<&str>) -> Result<std::result::Result<Value, (&'static str, String)>> {
    if assertion_type != Some(ASSERTION_TYPE) {
        return Ok(Err(("invalid_client", format!("client_credentials needs client_assertion_type={ASSERTION_TYPE}"))));
    }
    let Some(assertion) = assertion else { return Ok(Err(("invalid_client", "no client_assertion".into()))) };
    let (client, connection) = match check_assertion(state, assertion, issuer) {
        Ok(v) => v,
        Err(why) => return Ok(Err(("invalid_client", why))),
    };
    if resource.is_some_and(|r| r != mcp) {
        return Ok(Err(("invalid_target", "the resource is not this server's /mcp".into())));
    }
    let Some((conn, _)) = state.auth.store.agent(&connection)? else { return Ok(Err(("invalid_client", "the grant is gone".into()))) };
    if conn.revoked_at.is_some() || conn.expires_at <= super::now_ms() {
        return Ok(Err(("invalid_grant", "the grant was revoked or expired".into())));
    }
    // The person behind the grant must still have access (suspends the connection if not).
    if crate::governance::scopes::agent_authority(&state.auth, &conn).is_err() {
        return Ok(Err(("invalid_grant", "the person this agent acts for no longer has access".into())));
    }
    let scopes: Vec<String> = match scope {
        Some(asked) => {
            let asked: Vec<String> = asked.split_whitespace().map(str::to_string).collect();
            if asked.iter().any(|a| !conn.scopes.contains(a)) {
                return Ok(Err(("invalid_scope", "a token never widens the grant's scopes".into())));
            }
            asked
        }
        None => conn.scopes.clone(),
    };
    let required: bool = state.auth.store.txn(|c| Ok(c.query_row("SELECT coalesce(dpop_required, false) FROM oauth_clients WHERE id = ?", params![client], |r| r.get(0))?))?;
    if required && jkt.is_none() {
        return Ok(Err(("invalid_dpop_proof", "this client must send a DPoP proof".into())));
    }
    let access = super::oauth::issue_access(state, &connection, &client, &scopes, mcp, jkt)?;
    Ok(Ok(json!({ "access_token": access, "token_type": if jkt.is_some() { "DPoP" } else { "Bearer" }, "expires_in": super::oauth::ACCESS_MS / 1000, "scope": scopes.join(" ") })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_keys_and_rsa_are_refused() {
        assert!(parse_jwk(&json!({ "kty": "OKP", "crv": "Ed25519", "x": "AAAA", "d": "AAAA" })).is_err());
        assert!(parse_jwk(&json!({ "kty": "RSA", "n": "AQAB", "e": "AQAB" })).is_err());
    }

    #[test]
    fn ed25519_signatures_verify_and_tamper_fails() {
        use ed25519_dalek::Signer;
        let sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let x = alephgrid_auth::webauthn::b64(sk.verifying_key().as_bytes());
        let (alg, jwk) = parse_jwk(&json!({ "kty": "OKP", "crv": "Ed25519", "x": x })).unwrap();
        assert_eq!(alg, "EdDSA");
        let sig = sk.sign(b"a.b");
        assert!(verify_signature(alg, &jwk, b"a.b", &sig.to_bytes()));
        assert!(!verify_signature(alg, &jwk, b"a.c", &sig.to_bytes()));
        assert!(!verify_signature("ES256", &jwk, b"a.b", &sig.to_bytes()));
    }
}
