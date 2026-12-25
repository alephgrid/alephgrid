//! The receipt feed (build list item 21): receipts as a timeline of agent actions for backup
//! and recovery tools. Alephgrid decides before a change; a recovery tool restores after one.
//! With the feed, it can tell exactly which rows an agent changed, when, approved by whom,
//! and which changes did not go through Alephgrid at all.
//!
//! * **Pull**: `GET /feeds/receipts?after=SEQ&limit=N` with the feed's token
//!   (`Authorization: Bearer agf_…`) returns the receipts after a sequence number, oldest
//!   first, and the cursor to ask from next. Each receipt carries its own Ed25519 and ML-DSA
//!   signatures (the keys are in the reply and at `/.well-known/alephgrid/receipts.pub`).
//! * **Push**: a feed with a URL gets the same batches by POST, as soon as receipts are
//!   written (and every 15 seconds at most otherwise), signed the Standard Webhooks way
//!   (`webhook-id`, `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256>` over
//!   `id.timestamp.body` with the feed's `whsec_` secret) and with an `Alephgrid-Ticket`
//!   (PASETO v4.public, claim `body_sha256`). Delivery is at least once, in order: the cursor
//!   moves only on a 2xx answer; failures back off up to an hour. With a shared control
//!   database, one node at a time delivers a feed (a lease).
//!
//! A feed of a space carries only that space's receipts (instance-wide entries such as key
//! rotations are left out, so its chain has gaps; each entry still verifies by its
//! signature). Instance admins can make a feed of every receipt.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::Engine;
use duckdb::{params, OptionalExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::auth::{Cap, Principal};
use crate::http::{blocking, ApiResult};
use crate::state::Shared;

pub const TOKEN_PREFIX: &str = "agf_";
const SEAL_PURPOSE: &str = "receipt-feed";
/// Receipts per pull or per delivery.
pub const MAX_BATCH: usize = 500;
/// Receipts looked at per pull of a space's feed before the cursor moves on anyway.
const MAX_SCAN: usize = 20_000;
/// How long a node holds a feed while delivering it.
const LEASE_MS: u64 = 60_000;
/// Longest wait between two delivery attempts of a failing feed.
const MAX_BACKOFF_MS: u64 = 3_600_000;

/// A feed as its managers see it (never its token or secret).
#[derive(Debug, Clone, Serialize, TS)]
pub struct ReceiptFeed {
    pub id: String,
    pub name: String,
    /// Only this space's receipts; absent: every receipt (instance admins).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_id: Option<String>,
    /// Where receipts are pushed, if anywhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The last sequence number delivered (push) or the start (pull-only feeds).
    #[ts(type = "number")]
    pub cursor: u64,
    pub created_by: String,
    #[ts(type = "number")]
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
    pub failures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_pulled: Option<u64>,
}

struct Stored {
    feed: ReceiptFeed,
    token_hash: String,
    secret_sealed: Option<String>,
    revoked: bool,
    next_attempt: u64,
}

const COLS: &str = "id, name, space_id, url, delivered_seq, created_by, created_at, last_attempt, last_error, failures, last_pulled, token_hash, secret_sealed, revoked_at, next_attempt";

fn row(r: &duckdb::Row) -> duckdb::Result<Stored> {
    Ok(Stored {
        feed: ReceiptFeed {
            id: r.get(0)?,
            name: r.get(1)?,
            space_id: r.get(2)?,
            url: r.get(3)?,
            cursor: r.get::<_, i64>(4)?.max(0) as u64,
            created_by: r.get(5)?,
            created_at: r.get::<_, i64>(6)? as u64,
            last_attempt: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
            last_error: r.get(8)?,
            failures: r.get::<_, Option<i64>>(9)?.unwrap_or(0).max(0) as u32,
            last_pulled: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
        },
        token_hash: r.get(11)?,
        secret_sealed: r.get(12)?,
        revoked: r.get::<_, Option<i64>>(13)?.is_some(),
        next_attempt: r.get::<_, Option<i64>>(14)?.unwrap_or(0).max(0) as u64,
    })
}

fn load(state: &Shared, id: &str) -> Result<Option<Stored>> {
    state.auth.store.txn(|c| Ok(c.query_row(&format!("SELECT {COLS} FROM receipt_feeds WHERE id = ?"), params![id], row).optional()?))
}

fn all(state: &Shared) -> Result<Vec<Stored>> {
    state.auth.store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT {COLS} FROM receipt_feeds WHERE revoked_at IS NULL ORDER BY created_at"))?;
        let rows = s.query_map([], row)?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Receipts after `after` for a feed, at most `limit`: `(entries, next cursor, more)`. A
/// space's feed skips other entries, and the cursor moves past them.
pub fn batch(state: &Shared, space: Option<&str>, after: u64, limit: usize) -> Result<(Vec<crate::governance::ledger::Receipt>, u64, bool)> {
    let limit = limit.clamp(1, MAX_BATCH);
    let Some(space) = space else {
        let page = crate::governance::ledger::entries(&state.auth.store, after, limit + 1)?;
        let more = page.len() > limit;
        let page: Vec<_> = page.into_iter().take(limit).collect();
        let next = page.last().map(|r| r.seq).unwrap_or(after);
        return Ok((page, next, more));
    };
    let (mut out, mut cursor, mut scanned) = (Vec::new(), after, 0usize);
    loop {
        let page = crate::governance::ledger::entries(&state.auth.store, cursor, 1000)?;
        if page.is_empty() {
            return Ok((out, cursor, false));
        }
        for r in page {
            cursor = r.seq;
            scanned += 1;
            if r.space_id.as_deref() == Some(space) {
                out.push(r);
                if out.len() >= limit {
                    let more = !crate::governance::ledger::entries(&state.auth.store, cursor, 1)?.is_empty();
                    return Ok((out, cursor, more));
                }
            }
            if scanned >= MAX_SCAN {
                return Ok((out, cursor, true));
            }
        }
    }
}

fn payload(state: &Shared, feed: &str, after: u64, entries: &[crate::governance::ledger::Receipt], next: u64, more: bool) -> Value {
    json!({
        "type": "alephgrid.receipts",
        "feed": feed,
        "server": state.auth.config.public_url.clone().unwrap_or_default(),
        "after": after,
        "next": next,
        "more": more,
        "entries": entries,
        "public_keys": state.auth.ledger.as_ref().map(|l| l.public()),
    })
}

// ------------------------------------------------------------------ pull

#[derive(Deserialize)]
pub struct PullQuery {
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /feeds/receipts?after=SEQ&limit=N` with `Authorization: Bearer agf_…`.
pub async fn pull(State(state): State<Shared>, headers: HeaderMap, Query(q): Query<PullQuery>) -> Response {
    let unauthorized = || (StatusCode::UNAUTHORIZED, Json(json!({ "error": "a receipt feed token is required (Authorization: Bearer agf_…)" }))).into_response();
    let Ok(Some(token)) = crate::auth::bearer(&headers) else { return unauthorized() };
    let token = token.to_string();
    let out = tokio::task::spawn_blocking(move || -> Result<Option<Value>> {
        let Some((id, secret)) = token.strip_prefix(TOKEN_PREFIX).and_then(|r| r.split_once('_')) else { return Ok(None) };
        let Some(f) = load(&state, id)? else { return Ok(None) };
        if f.revoked || !state.auth.store.verify(secret, &f.token_hash) {
            return Ok(None);
        }
        let after = q.after.unwrap_or(f.feed.cursor);
        let (entries, next, more) = batch(&state, f.feed.space_id.as_deref(), after, q.limit.unwrap_or(100))?;
        state.auth.store.txn(|c| {
            c.execute("UPDATE receipt_feeds SET last_pulled = ? WHERE id = ?", params![crate::auth::now_ms() as i64, id])?;
            Ok(())
        })?;
        Ok(Some(payload(&state, id, after, &entries, next, more)))
    })
    .await;
    match out {
        Ok(Ok(Some(v))) => (StatusCode::OK, [(axum::http::header::CACHE_CONTROL, "no-store")], Json(v)).into_response(),
        Ok(Ok(None)) => unauthorized(),
        Ok(Err(e)) => crate::http::ApiError::from(e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

// ------------------------------------------------------------------ push

/// The Standard Webhooks signature of a delivery: `v1,<base64 HMAC-SHA256(key, id.ts.body)>`.
pub fn sign(secret: &str, id: &str, ts: u64, body: &str) -> Result<String> {
    let key = base64::engine::general_purpose::STANDARD.decode(secret.strip_prefix("whsec_").ok_or_else(|| anyhow!("not a webhook secret"))?)?;
    let mac = super::hmac_raw(&key, format!("{id}.{ts}.{body}").as_bytes());
    Ok(format!("v1,{}", base64::engine::general_purpose::STANDARD.encode(mac)))
}

async fn deliver_one(state: &Shared, f: Stored, node: &str) -> Result<()> {
    let Some(url) = f.feed.url.clone() else { return Ok(()) };
    let now = crate::auth::now_ms();
    // One node at a time (shared control database): take the lease or leave it.
    let (s, id, n) = (state.clone(), f.feed.id.clone(), node.to_string());
    let leased = tokio::task::spawn_blocking(move || -> Result<bool> {
        s.auth.store.txn(|c| {
            Ok(c.execute(
                "UPDATE receipt_feeds SET lease_until = ?, lease_node = ? WHERE id = ? AND revoked_at IS NULL AND (lease_until IS NULL OR lease_until < ? OR lease_node = ?)",
                params![(now + LEASE_MS) as i64, n, id, now as i64, n],
            )? == 1)
        })
    })
    .await??;
    if !leased {
        return Ok(());
    }
    let (s, space, after) = (state.clone(), f.feed.space_id.clone(), f.feed.cursor);
    let (entries, next, more) = tokio::task::spawn_blocking(move || batch(&s, space.as_deref(), after, MAX_BATCH)).await??;
    let release = |cursor: u64, error: Option<String>, failures: u32, next_attempt: u64| {
        let (s, id) = (state.clone(), f.feed.id.clone());
        async move {
            let _ = tokio::task::spawn_blocking(move || {
                s.auth.store.txn(|c| {
                    c.execute(
                        "UPDATE receipt_feeds SET delivered_seq = ?, last_attempt = ?, last_error = ?, failures = ?, next_attempt = ?, lease_until = NULL WHERE id = ?",
                        params![cursor as i64, crate::auth::now_ms() as i64, error, failures as i64, next_attempt as i64, id],
                    )?;
                    Ok(())
                })
            })
            .await;
        }
    };
    if entries.is_empty() {
        // Nothing for this feed (a space's feed may skip others' receipts): move the cursor.
        if next != after {
            release(next, f.feed.last_error.clone(), f.failures(), 0).await;
        } else {
            let (s, id) = (state.clone(), f.feed.id.clone());
            let _ = tokio::task::spawn_blocking(move || s.auth.store.txn(|c| Ok(c.execute("UPDATE receipt_feeds SET lease_until = NULL WHERE id = ?", params![id])?))).await;
        }
        return Ok(());
    }
    let body = payload(state, &f.feed.id, after, &entries, next, more).to_string();
    let msg_id = format!("{}-{}-{}", f.feed.id, after, next);
    let ts = now / 1000;
    let mut headers: Vec<(String, String)> = vec![("webhook-id".into(), msg_id.clone()), ("webhook-timestamp".into(), ts.to_string())];
    if let Some(sealed) = &f.secret_sealed {
        let secret = state.auth.store.unseal(SEAL_PURPOSE, sealed)?;
        headers.push(("webhook-signature".into(), sign(&String::from_utf8_lossy(&secret), &msg_id, ts, &body)?));
    }
    if let Some(t) = state.auth.tickets.as_ref() {
        let base = state.auth.config.public_url.clone().unwrap_or_default();
        let digest = alephgrid_auth::hex(&Sha256::digest(body.as_bytes()));
        headers.push(("alephgrid-ticket".into(), t.issue(&base, &url, &format!("feed:{}", f.feed.id), "receipts", 300, json!({ "body_sha256": digest }))));
    }
    match super::net::post_json("the receipt feed URL", &url, &headers, body.as_bytes(), Duration::from_secs(15)).await {
        Ok((status, _)) if (200..300).contains(&status) => release(next, None, 0, 0).await,
        outcome => {
            let why = match outcome {
                Ok((status, _)) => format!("answered {status}"),
                Err(e) => super::one_line(&format!("{e:#}"), 300),
            };
            let failures = f.failures() + 1;
            let backoff = (10_000u64 << failures.min(20)).min(MAX_BACKOFF_MS);
            release(after, Some(why), failures, crate::auth::now_ms() + backoff).await;
        }
    }
    Ok(())
}

impl Stored {
    fn failures(&self) -> u32 {
        self.feed.failures
    }
}

/// Wakes the deliverer when a receipt is written.
pub fn wake() -> &'static tokio::sync::Notify {
    static N: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    N.get_or_init(tokio::sync::Notify::new)
}

/// Deliver push feeds: when receipts are written, and every 15 seconds.
pub fn start(state: &Shared) -> tokio::task::JoinHandle<()> {
    let s = state.clone();
    let node = crate::auth::random_id();
    tokio::spawn(async move {
        loop {
            let st = s.clone();
            if let Ok(Ok(feeds)) = tokio::task::spawn_blocking(move || all(&st)).await {
                let now = crate::auth::now_ms();
                for f in feeds.into_iter().filter(|f| f.feed.url.is_some() && f.next_attempt <= now) {
                    let id = f.feed.id.clone();
                    if let Err(e) = deliver_one(&s, f, &node).await {
                        tracing::warn!("delivering receipt feed {id}: {e:#}");
                    }
                }
            }
            tokio::select! {
                _ = wake().notified() => tokio::time::sleep(Duration::from_millis(500)).await,
                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
            }
        }
    })
}

// ------------------------------------------------------------ managing feeds

#[derive(Deserialize)]
pub struct CreateBody {
    name: String,
    /// Only this space's receipts (its owners); absent: every receipt (instance admins).
    #[serde(default)]
    space: Option<String>,
    /// Push batches here as receipts are written.
    #[serde(default)]
    url: Option<String>,
    /// Start from the first receipt (`start`) or from now (default).
    #[serde(default)]
    from: Option<String>,
}

/// Whether `p` manages a feed of `space` (or every receipt when `None`).
fn may_manage(state: &Shared, p: &Principal, space: Option<&str>) -> Result<()> {
    if !p.is_person() {
        bail!(crate::auth::forbidden("manage receipt feeds with a token"));
    }
    match space {
        Some(s) => state.auth.require_space(p, s, Cap::ManageMembers).map(|_| ()),
        None => state.auth.require_instance_admin(p),
    }
}

/// `GET /api/receipt-feeds`: the feeds the caller manages.
pub async fn list(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Vec<ReceiptFeed>>> {
    Ok(Json(blocking(move || Ok(all(&state)?.into_iter().filter(|f| may_manage(&state, &p, f.feed.space_id.as_deref()).is_ok()).map(|f| f.feed).collect())).await?))
}

/// `POST /api/receipt-feeds` (recent sign-in): the token and the signing secret are shown once.
pub async fn create(State(state): State<Shared>, Extension(p): Extension<Principal>, Json(b): Json<CreateBody>) -> ApiResult<Json<Value>> {
    let (state, p, b) = blocking(move || {
        may_manage(&state, &p, b.space.as_deref())?;
        state.auth.require_recent_auth(&p, "make a receipt feed")?;
        Ok((state, p, b))
    })
    .await?;
    if let Some(u) = &b.url {
        super::net::check("the receipt feed URL", u).await?;
    }
    Ok(Json(
        blocking(move || {
            let name = b.name.trim();
            if name.is_empty() || name.chars().count() > 80 {
                bail!(crate::auth::bad_request("name the feed after the tool that reads it (1 to 80 characters)"));
            }
            let start = match b.from.as_deref() {
                None | Some("now") => crate::governance::ledger::head(&state.auth.store)?.map(|(s, _)| s).unwrap_or(0),
                Some("start") => 0,
                Some(_) => bail!(crate::auth::bad_request("from is now or start")),
            };
            let (id, secret) = (crate::auth::random_id(), crate::auth::secret());
            let signing = b.url.as_ref().map(|_| {
                let mut k = [0u8; 32];
                getrandom::fill(&mut k).expect("the operating system's random source");
                format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(k))
            });
            let sealed = signing.as_ref().map(|s| state.auth.store.seal(SEAL_PURPOSE, s.as_bytes())).transpose()?;
            state.auth.store.txn(|c| {
                c.execute(
                    "INSERT INTO receipt_feeds (id, name, space_id, url, delivered_seq, token_hash, secret_sealed, created_by, created_at, failures) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0)",
                    params![id, name, b.space, b.url, start as i64, state.auth.store.hash(&secret), sealed, p.actor(), crate::auth::now_ms() as i64],
                )?;
                Ok(())
            })?;
            let org = b.space.as_deref().and_then(|s| state.auth.store.space(s).ok().flatten()).map(|s| s.org_id);
            state.auth.audit(&p, "receipt_feed_created", org.as_deref(), b.space.as_deref(), None, json!({ "feed": id, "push": b.url.is_some(), "from": start }));
            wake().notify_waiters();
            let feed = load(&state, &id)?.ok_or_else(|| anyhow!("the feed vanished"))?.feed;
            let mut out = json!({ "feed": feed, "token": format!("{TOKEN_PREFIX}{id}_{secret}"), "pull": "/feeds/receipts" });
            if let Some(s) = signing {
                out["signing_secret"] = json!(s);
            }
            Ok(out)
        })
        .await?,
    ))
}

/// `DELETE /api/receipt-feeds/{id}`.
pub async fn revoke(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    blocking(move || {
        let f = load(&state, &id)?.filter(|f| !f.revoked).ok_or_else(|| crate::auth::not_found("feed not found"))?;
        may_manage(&state, &p, f.feed.space_id.as_deref()).map_err(|_| crate::auth::not_found("feed not found"))?;
        state.auth.store.txn(|c| {
            c.execute("UPDATE receipt_feeds SET revoked_at = ? WHERE id = ?", params![crate::auth::now_ms() as i64, id])?;
            Ok(())
        })?;
        state.auth.audit(&p, "receipt_feed_revoked", None, f.feed.space_id.as_deref(), None, json!({ "feed": id }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deliveries_are_signed_the_standard_webhooks_way() {
        // The Standard Webhooks specification's example.
        let sig = sign("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw", "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, r#"{"test": 2432232314}"#).unwrap();
        assert_eq!(sig, "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
    }
}
