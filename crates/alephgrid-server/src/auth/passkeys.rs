//! Passkeys and signed approvals (docs/AUTH_ARCHITECTURE.md §12.5, backlog EA.11; decisions
//! 0001 S7, S8, Q9).
//!
//! A person registers passkeys (public keys only; private keys never leave their device).
//! From then on, **every decision they make on a changeset needs a passkey assertion** over a
//! challenge bound to that changeset's effect digest and the decision: the decision receipt
//! carries the assertion, so anyone holding the registration receipt (with the public key) can
//! verify offline that this person approved exactly this diff. People without a passkey fall
//! back to the step-up time window.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::{Extension, Json};
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Principal;
use crate::http::{blocking, ApiResult};
use crate::state::Shared;
use alephgrid_auth::webauthn;

pub const DDL: &str = "";

/// A registered passkey as listed.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct Passkey {
    pub id: String,
    pub label: String,
    pub alg: i64,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(optional, type = "number")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
}

/// An assertion as the browser returns it (all base64url).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assertion {
    pub credential_id: String,
    pub authenticator_data: String,
    pub client_data_json: String,
    pub signature: String,
}

fn challenges() -> &'static Mutex<HashMap<String, (String, u64)>> {
    static C: OnceLock<Mutex<HashMap<String, (String, u64)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The relying party: the public URL's host and origin, or this machine.
fn rp(state: &Shared, headers: &HeaderMap) -> Result<(String, String)> {
    if let Some(u) = &state.auth.config.public_url {
        let host = u.split("://").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("").to_string();
        return Ok((host, u.trim_end_matches('/').to_string()));
    }
    let origin = headers.get(axum::http::header::ORIGIN).and_then(|v| v.to_str().ok()).ok_or_else(|| anyhow!(super::Denied::BadRequest("passkeys need the page's origin".into())))?;
    let host = origin.split("://").nth(1).unwrap_or("").split(':').next().unwrap_or("").to_string();
    if !matches!(host.as_str(), "localhost" | "127.0.0.1") {
        bail!(super::Denied::BadRequest("passkeys need --public-url on this server".into()));
    }
    Ok(("localhost".into(), origin.to_string()))
}

fn owner(p: &Principal) -> Result<String> {
    match p {
        Principal::User { user, .. } => Ok(user.id.clone()),
        Principal::Local => Ok("local".into()),
        _ => bail!(super::forbidden("use passkeys with a token")),
    }
}

fn new_challenge(owner: &str, purpose: &str) -> String {
    let c = webauthn::b64(super::secret().as_bytes());
    let mut m = challenges().lock().unwrap();
    let now = super::now_ms();
    m.retain(|_, (_, e)| *e > now);
    m.insert(format!("{owner}|{purpose}|{c}"), (c.clone(), now + 120_000));
    c
}

fn take_challenge(owner: &str, purpose: &str, c: &str) -> bool {
    challenges().lock().unwrap().remove(&format!("{owner}|{purpose}|{c}")).is_some_and(|(_, e)| e > super::now_ms())
}

/// Whether this person has a passkey (then every decision needs one).
pub fn has_passkey(state: &Shared, p: &Principal) -> Result<bool> {
    let Ok(o) = owner(p) else { return Ok(false) };
    state.auth.store.txn(|c| Ok(c.query_row("SELECT count(*) FROM webauthn_credentials WHERE user_id = ? AND revoked_at IS NULL", params![o], |r| r.get::<_, i64>(0))? > 0))
}

/// `POST /api/passkeys/register/start`
pub async fn register_start(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let o = owner(&p)?;
    let (rp_id, _) = rp(&state, &headers)?;
    let name = match &p {
        Principal::User { user, .. } => user.email.clone(),
        _ => "local".into(),
    };
    Ok(Json(json!({ "challenge": new_challenge(&o, "register"), "rp_id": rp_id, "user_id": webauthn::b64(o.as_bytes()), "user_name": name })))
}

#[derive(Deserialize)]
pub struct RegisterBody {
    challenge: String,
    credential_id: String,
    /// SPKI DER of the public key (`getPublicKey()`), base64url.
    public_key: String,
    alg: i64,
    authenticator_data: String,
    client_data_json: String,
    #[serde(default)]
    label: String,
}

/// `POST /api/passkeys/register/finish`
pub async fn register_finish(State(state): State<Shared>, Extension(p): Extension<Principal>, headers: HeaderMap, Json(b): Json<RegisterBody>) -> ApiResult<Json<Value>> {
    let o = owner(&p)?;
    state.auth.require_recent_auth(&p, "add a passkey")?;
    if !take_challenge(&o, "register", &b.challenge) {
        return Err(super::bad_request("the passkey request expired; try again").into());
    }
    let (rp_id, origin) = rp(&state, &headers)?;
    let e = webauthn::Expected { kind: "webauthn.create", origin: &origin, rp_id: &rp_id, challenge: &b.challenge };
    let count = webauthn::verify_registration(&webauthn::unb64(&b.authenticator_data)?, &webauthn::unb64(&b.client_data_json)?, b.alg, &e).map_err(|e| super::bad_request(format!("{e:#}")))?;
    let label = if b.label.trim().is_empty() { "Passkey".to_string() } else { b.label.trim().chars().take(60).collect() };
    let receipt = state.auth.receipt("decision", None, None, &p.actor(), json!({ "event": "passkey_registered", "credential_id": b.credential_id, "public_key": b.public_key, "alg": b.alg, "rp_id": rp_id }));
    let (s, id, pk, alg, l, seq) = (state.clone(), b.credential_id.clone(), b.public_key.clone(), b.alg, label.clone(), receipt.map(|r| r.seq as i64));
    blocking(move || {
        s.auth.store.txn(|c| {
            c.execute(
                "INSERT INTO webauthn_credentials (id, user_id, public_key, alg, sign_count, label, registered_receipt, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![id, o, pk, alg, count as i64, l, seq, super::now_ms() as i64],
            )?;
            Ok(())
        })
    })
    .await?;
    state.auth.audit(&p, "passkey_registered", None, None, None, json!({ "credential": b.credential_id, "label": label }));
    Ok(Json(json!({ "id": b.credential_id, "label": label })))
}

/// `GET /api/passkeys`
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Vec<Passkey>>> {
    let o = owner(&p)?;
    Ok(Json(
        blocking(move || {
            state.auth.store.txn(|c| {
                let mut s = c.prepare("SELECT id, label, alg, created_at, last_used FROM webauthn_credentials WHERE user_id = ? AND revoked_at IS NULL ORDER BY created_at")?;
                let r = s.query_map(params![o], |r| Ok(Passkey { id: r.get(0)?, label: r.get(1)?, alg: r.get(2)?, created_at: r.get::<_, i64>(3)? as u64, last_used: r.get::<_, Option<i64>>(4)?.map(|v| v as u64) }))?;
                Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
            })
        })
        .await?,
    ))
}

/// `DELETE /api/passkeys/{id}` (needs a recent sign-in).
pub async fn remove(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let o = owner(&p)?;
    state.auth.require_recent_auth(&p, "remove a passkey")?;
    let (s, i) = (state.clone(), id.clone());
    let n = blocking(move || s.auth.store.txn(|c| Ok(c.execute("UPDATE webauthn_credentials SET revoked_at = ? WHERE id = ? AND user_id = ? AND revoked_at IS NULL", params![super::now_ms() as i64, i, o])?))).await?;
    if n == 0 {
        return Err(super::not_found("passkey not found").into());
    }
    state.auth.audit(&p, "passkey_removed", None, None, None, json!({ "credential": id }));
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct DecisionChallengeBody {
    workbook: String,
    changeset: String,
    approve: bool,
}

/// `POST /api/passkeys/decision-challenge`: a one-time challenge bound to the changeset's
/// effect digest and the decision, and the person's credential ids.
pub async fn decision_challenge(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<DecisionChallengeBody>) -> ApiResult<Json<Value>> {
    let o = owner(&p)?;
    let (w, c) = (b.workbook.clone(), b.changeset.clone());
    let digest = crate::governance::changesets::digest_of(&state, &w, &c).await?;
    let nonce = super::random_id();
    let challenge = webauthn::decision_challenge(&b.workbook, &b.changeset, &digest, b.approve, &nonce);
    challenges().lock().unwrap().insert(format!("{o}|decide|{challenge}"), (nonce.clone(), super::now_ms() + 120_000));
    let (s, oo) = (state.clone(), o.clone());
    let ids: Vec<String> = blocking(move || {
        s.auth.store.txn(|c| {
            let mut st = c.prepare("SELECT id FROM webauthn_credentials WHERE user_id = ? AND revoked_at IS NULL")?;
            let r = st.query_map(params![oo], |r| r.get::<_, String>(0))?;
            Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
        })
    })
    .await?;
    Ok(Json(json!({ "challenge": challenge, "credential_ids": ids })))
}

#[derive(Deserialize)]
pub struct BatchChallengeItem {
    workbook: String,
    changeset: String,
}

#[derive(Deserialize)]
pub struct BatchChallengeBody {
    items: Vec<BatchChallengeItem>,
}

/// `POST /api/passkeys/batch-challenge {items}`: a one-time challenge bound to the list of
/// changesets and their effect digests, for a batch approval (one signature for the list).
pub async fn batch_challenge(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<BatchChallengeBody>) -> ApiResult<Json<Value>> {
    let o = owner(&p)?;
    let items: Vec<(String, String)> = b.items.into_iter().map(|i| (i.workbook, i.changeset)).collect();
    let listed = crate::governance::changesets::batch_digests(&state, &p, &items).await?;
    let list: Vec<(String, String, String)> = listed.into_iter().map(|(w, c, d, _)| (w, c, d)).collect();
    let (key, digest) = crate::governance::changesets::batch_terms(&list);
    let nonce = super::random_id();
    let challenge = webauthn::decision_challenge("batch", &key, &digest, true, &nonce);
    challenges().lock().unwrap().insert(format!("{o}|decide|{challenge}"), (nonce.clone(), super::now_ms() + 120_000));
    let (s, oo) = (state.clone(), o.clone());
    let ids: Vec<String> = blocking(move || {
        s.auth.store.txn(|c| {
            let mut st = c.prepare("SELECT id FROM webauthn_credentials WHERE user_id = ? AND revoked_at IS NULL")?;
            let r = st.query_map(params![oo], |r| r.get::<_, String>(0))?;
            Ok(r.collect::<duckdb::Result<Vec<_>>>()?)
        })
    })
    .await?;
    Ok(Json(json!({ "challenge": challenge, "credential_ids": ids, "batch_key": key, "digest": digest })))
}

/// Check a decision assertion: the challenge was issued for exactly this changeset digest and
/// decision, the key is the person's, the signature verifies. Returns what the receipt keeps.
#[allow(clippy::too_many_arguments)]
pub fn verify_decision(state: &Shared, p: &Principal, origin_headers: &HeaderMap, workbook: &str, changeset: &str, digest: &str, approve: bool, a: &Assertion) -> Result<Value> {
    let o = owner(p)?;
    let cd = webauthn::unb64(&a.client_data_json)?;
    let challenge = serde_json::from_slice::<Value>(&cd)?["challenge"].as_str().unwrap_or("").to_string();
    let nonce = challenges().lock().unwrap().remove(&format!("{o}|decide|{challenge}")).filter(|(_, e)| *e > super::now_ms()).map(|(n, _)| n).ok_or_else(|| anyhow!(super::Denied::BadRequest("the passkey challenge expired; try again".into())))?;
    let expected_challenge = webauthn::decision_challenge(workbook, changeset, digest, approve, &nonce);
    let (rp_id, origin) = rp(state, origin_headers)?;
    let (pk, alg, count): (String, i64, i64) = state.auth.store.txn(|c| {
        Ok(c.query_row("SELECT public_key, alg, sign_count FROM webauthn_credentials WHERE id = ? AND user_id = ? AND revoked_at IS NULL", params![a.credential_id, o], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?)
    }).map_err(|_| anyhow!(super::Denied::BadRequest("that passkey is not registered to you".into())))?;
    let e = webauthn::Expected { kind: "webauthn.get", origin: &origin, rp_id: &rp_id, challenge: &expected_challenge };
    let new_count = webauthn::verify_assertion(&webauthn::unb64(&pk)?, alg, &webauthn::unb64(&a.authenticator_data)?, &cd, &webauthn::unb64(&a.signature)?, count as u32, &e)
        .map_err(|e| anyhow!(super::Denied::Refused(format!("passkey: {e:#}"))))?;
    state.auth.store.txn(|c| {
        c.execute("UPDATE webauthn_credentials SET sign_count = ?, last_used = ? WHERE id = ?", params![new_count as i64, super::now_ms() as i64, a.credential_id])?;
        Ok(())
    })?;
    Ok(json!({ "credential_id": a.credential_id, "alg": alg, "rp_id": rp_id, "authenticator_data": a.authenticator_data, "client_data_json": a.client_data_json, "signature": a.signature, "nonce": nonce, "challenge": expected_challenge }))
}
