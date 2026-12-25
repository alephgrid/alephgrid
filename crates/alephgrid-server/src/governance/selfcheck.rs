//! Scheduled self-verification of the receipts (docs/SECURITY.md, "Self-verification").
//!
//! A tamper-evident record helps only when someone checks it, so the server checks its own,
//! every `--verify-every` (default an hour):
//!
//! * the **chain**: numbers, links, hashes and every signature (Ed25519 and ML-DSA-65, with
//!   retired keys where rotation receipts say), and the root key's signature on each rotation;
//! * the **log**: the leaves rebuilt from the receipts give the root of every checkpoint, the
//!   stored tree gives the same root and a valid consistency proof to the newest one;
//! * **signatures**: of new checkpoints (all three on sealed ones) and of witness cosignatures;
//! * **anchors**: each RFC 3161 token and OpenTimestamps proof against its checkpoint.
//!
//! A run starts where the last one stopped; once a day (and on request) it starts from the
//! first receipt. The outcome is in Administration, `/readyz` (`ledger`), the metrics, and on
//! failure an event goes to `--notify-webhook` (`ledger.verification_failed`: entry numbers
//! and what is wrong, never what a receipt says).

use std::time::Duration;

use anyhow::{anyhow, Result};
use alephgrid_auth::merkle;
use alephgrid_auth::note::Note;
use duckdb::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::governance::ledger::{self, ChainChecker, Keyring};
use crate::governance::tlog;
use crate::state::Shared;

/// A full run (from the first receipt) at least this often.
const FULL_EVERY_MS: u64 = 24 * 3_600_000;
/// Checkpoint signatures a full run checks besides the sealed ones (the newest).
const NEWEST_SIGNED: usize = 1000;

/// What a run found.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ts_rs::TS)]
pub struct Outcome {
    pub ok: bool,
    /// From the first receipt (else from where the last run stopped).
    pub full: bool,
    #[ts(type = "number")]
    pub at_ms: u64,
    #[ts(type = "number")]
    pub duration_ms: u64,
    /// Receipts checked in this run, and the newest one checked.
    #[ts(type = "number")]
    pub receipts: u64,
    #[ts(type = "number")]
    pub head: u64,
    #[ts(type = "number")]
    pub checkpoints: u64,
    #[ts(type = "number")]
    pub signatures: u64,
    #[ts(type = "number")]
    pub cosignatures: u64,
    #[ts(type = "number")]
    pub anchors: u64,
    /// What is wrong (the record does not check out).
    pub problems: Vec<String>,
    /// What needs attention but is not tampering (an anchor that could not be had).
    pub warnings: Vec<String>,
    /// When the last run that found nothing wrong ended.
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub last_ok_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    seq: u64,
    hash: String,
    pq: bool,
    full_ms: u64,
}

fn setting<T: for<'de> Deserialize<'de>>(state: &Shared, key: &str) -> Option<T> {
    state.auth.store.setting(key).ok().flatten().and_then(|s| serde_json::from_str(&s).ok())
}

fn set(state: &Shared, key: &str, v: &impl Serialize) -> Result<()> {
    let s = serde_json::to_string(v)?;
    state.auth.store.txn_retry(|c| crate::auth::Store::set_setting(c, key, &s))
}

/// The last outcome, if a run happened.
pub fn last(state: &Shared) -> Option<Outcome> {
    setting(state, "selfcheck.status")
}

/// Check a checkpoint note against the log keys in `doc` (`log.pub`, with retired keys under
/// `previous`): its Ed25519 signature, and when `sealed` its ML-DSA-65 and SLH-DSA ones.
/// Returns how many signatures were checked.
pub fn verify_checkpoint(note: &Note, doc: &Value, sealed: bool) -> Result<u64> {
    use alephgrid_auth::note::{key_id, pq_key_id, Checkpoint, TYPE_ED25519};
    let cp = Checkpoint::parse(&note.text)?;
    let docs: Vec<&Value> = std::iter::once(doc).chain(doc["previous"].as_array().into_iter().flatten()).collect();
    let key = |d: &Value, path: &[&str]| -> Option<Vec<u8>> {
        let mut v = d;
        for p in path {
            v = &v[*p];
        }
        alephgrid_auth::unhex(v.as_str()?)
    };
    let found = |id: [u8; 4]| note.signatures.iter().find(|s| s.name == cp.origin && s.key_id == id);
    let mut checked = 0;
    let ed_ok = docs.iter().any(|d| {
        let Some(pk) = key(d, &["ed25519", "public_key"]).or_else(|| key(d, &["public_key"])) else { return false };
        let Some(s) = found(key_id(&cp.origin, TYPE_ED25519, &pk)) else { return false };
        let (Ok(pk), Ok(sig)) = (<[u8; 32]>::try_from(pk.as_slice()), ed25519_dalek::Signature::from_slice(&s.data)) else { return false };
        ed25519_dalek::VerifyingKey::from_bytes(&pk).is_ok_and(|k| ed25519_dalek::Verifier::verify(&k, note.text.as_bytes(), &sig).is_ok())
    });
    if !ed_ok {
        anyhow::bail!("checkpoint {}: no valid Ed25519 signature by the log key", cp.size);
    }
    checked += 1;
    if sealed {
        let pq_ok = docs.iter().any(|d| {
            let Some(pk) = key(d, &["pq", "public_key"]) else { return false };
            found(pq_key_id(&cp.origin, ledger::PQ_ALG, &pk)).is_some_and(|s| alephgrid_auth::pq::verify(&pk, ledger::CHECKPOINT_CONTEXT, note.text.as_bytes(), &s.data))
        });
        let slh_ok = docs.iter().any(|d| {
            let Some(pk) = key(d, &["slh", "public_key"]) else { return false };
            found(pq_key_id(&cp.origin, alephgrid_auth::slh::ALG, &pk)).is_some_and(|s| alephgrid_auth::slh::verify(&pk, ledger::CHECKPOINT_CONTEXT, note.text.as_bytes(), &s.data))
        });
        if !pq_ok {
            anyhow::bail!("sealed checkpoint {}: no valid ML-DSA-65 signature by the log key", cp.size);
        }
        if !slh_ok {
            anyhow::bail!("sealed checkpoint {}: no valid SLH-DSA signature by the log key", cp.size);
        }
        checked += 2;
    }
    Ok(checked)
}

/// One run. `full`: from the first receipt whatever the last run did.
pub fn run(state: &Shared, full: bool) -> Result<Outcome> {
    let started = std::time::Instant::now();
    let store = &state.auth.store;
    let l = state.auth.ledger.as_ref().ok_or_else(|| anyhow!("this server keeps no receipts"))?;
    let now = crate::auth::now_ms();
    let cursor: Option<Cursor> = setting(state, "selfcheck.cursor");
    let full = full || cursor.as_ref().is_none_or(|c| now.saturating_sub(c.full_ms) >= FULL_EVERY_MS);
    let mut out = Outcome { full, at_ms: now, last_ok_ms: last(state).and_then(|o| o.last_ok_ms), ..Default::default() };
    let ring = Keyring::from_doc(&l.public())?;
    let log_doc = l.log_public();
    let mut roots: Vec<Value> = std::iter::once(l.root_public()).chain(l.previous("root").iter().cloned()).collect();
    let (mut checker, mut builder) = match (&cursor, full) {
        (Some(c), false) => {
            let left = store.txn(|conn| merkle::cover(0, c.seq).into_iter().map(|(lv, i)| merkle::Nodes::node(&mut tlog::DbNodes(conn), lv, i)).collect::<Result<Vec<_>>>())?;
            (ChainChecker::resume(ring, c.seq, &c.hash, c.pq), merkle::Builder::resume(c.seq, &left)?)
        }
        _ => (ChainChecker::new(ring), merkle::Builder::new()),
    };
    let start = builder.size();
    // Every checkpoint after the start: size, root, sealed (notes are read when checked).
    let cps: Vec<(u64, String, bool)> = store.txn(|c| {
        let mut s = c.prepare("SELECT size, root, sealed FROM log_checkpoints WHERE size > ? ORDER BY size")?;
        let rows = s.query_map(params![start as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut next_cp = 0;
    let mut chain_ok = true;
    let mut pq_seen = cursor.as_ref().is_some_and(|c| c.pq && !full);
    let mut after = start;
    'outer: loop {
        let batch = ledger::entries(store, after, 10_000)?;
        if batch.is_empty() {
            break;
        }
        for e in &batch {
            if chain_ok {
                if let Err(err) = checker.check(e) {
                    out.problems.push(format!("chain: {err:#}"));
                    chain_ok = false;
                }
            }
            if e.kind == "key" {
                if let Err(err) = crate::governance::signing::check_rotation_receipt(e.seq, &e.body, &mut roots) {
                    out.problems.push(format!("chain: {err:#}"));
                }
            }
            pq_seen |= e.pq_sig.is_some();
            builder.push(tlog::leaf_entry(e).as_bytes());
            out.receipts += 1;
            while let Some((size, root, _)) = cps.get(next_cp) {
                if *size != builder.size() {
                    break;
                }
                if alephgrid_auth::hex(&builder.root()) != *root {
                    out.problems.push(format!("log: the receipts do not rebuild the root of checkpoint {size}"));
                }
                out.checkpoints += 1;
                next_cp += 1;
            }
            after = e.seq;
            if out.problems.len() > 50 {
                break 'outer;
            }
        }
    }
    out.head = after;
    if let Some((size, _, _)) = cps.get(next_cp) {
        out.problems.push(format!("log: checkpoint {size} covers more receipts than exist ({after})"));
    }
    // Checkpoint signatures: every new one on an incremental run; sealed ones and the newest on
    // a full run. Then each one's stored cosignatures.
    let witnesses: Vec<(String, alephgrid_auth::note::NoteVerifier)> = state.config.witnesses.iter().filter_map(|w| w.verifier().ok().map(|v| (w.name.clone(), v))).collect();
    let newest_from = cps.len().saturating_sub(NEWEST_SIGNED);
    let to_sign: Vec<u64> = cps.iter().enumerate().filter(|(i, (_, _, sealed))| !full || *sealed || *i >= newest_from).map(|(_, (s, _, _))| *s).collect();
    for size in to_sign {
        let Some(row) = tlog::at(store, size)? else { continue };
        match Note::parse(&row.note).and_then(|n| verify_checkpoint(&n, &log_doc, row.sealed).map(|k| (n, k))) {
            Ok((n, k)) => {
                out.signatures += k;
                for c in &row.cosignatures {
                    match (witnesses.iter().find(|(name, _)| *name == c.witness), alephgrid_auth::note::Signature::parse(c.line.trim_end())) {
                        (Some((_, v)), Ok(sig)) if v.verify(&n.text, &sig).is_some() => out.cosignatures += 1,
                        (Some(_), _) => out.problems.push(format!("checkpoint {size}: the cosignature of witness {} does not verify", c.witness)),
                        (None, _) => out.warnings.push(format!("checkpoint {size}: a cosignature from {}, which is no longer configured", c.witness)),
                    }
                }
            }
            Err(e) => out.problems.push(format!("{e:#}")),
        }
    }
    // The stored tree answers with the same root, and a consistency proof from where this run
    // started to the newest checkpoint.
    if let Some((newest, root, _)) = cps.last() {
        let checked = store.txn(|c| {
            let stored = tlog::root_at(c, *newest)?;
            let old = tlog::root_at(c, start)?;
            let proof = tlog::consistency(c, start, *newest)?;
            Ok((stored, old, proof))
        });
        match checked {
            Ok((stored, old, proof)) => {
                if alephgrid_auth::hex(&stored) != *root {
                    out.problems.push(format!("log: the stored tree does not give the root of checkpoint {newest}"));
                } else if !merkle::verify_consistency(start, *newest, &old, &stored, &proof) {
                    out.problems.push(format!("log: the stored tree gives no valid consistency proof from {start} to {newest}"));
                }
            }
            Err(e) => out.problems.push(format!("log: {e:#}")),
        }
    }
    // Anchors of the checkpoints in range.
    for a in crate::governance::anchors::list(state, None, if full { 1000 } else { 100 })?.into_iter().filter(|a| full || a.size > start) {
        if a.state == "failed" {
            out.warnings.push(format!("anchor {} of checkpoint {} at {}: {}", a.kind, a.size, a.service, a.detail["error"].as_str().unwrap_or("failed")));
            continue;
        }
        let Some(row) = tlog::at(store, a.size)? else {
            out.problems.push(format!("anchor {}: no checkpoint {}", a.id, a.size));
            continue;
        };
        let text = Note::parse(&row.note)?.text;
        match a.proof.as_deref().map(|p| crate::governance::anchors::check(&a.kind, &text, p)) {
            Some(Ok(_)) => out.anchors += 1,
            Some(Err(e)) => out.problems.push(format!("anchor {} of checkpoint {}: {e:#}", a.kind, a.size)),
            None => out.warnings.push(format!("anchor {} of checkpoint {} holds no proof", a.kind, a.size)),
        }
    }
    out.ok = out.problems.is_empty();
    out.duration_ms = started.elapsed().as_millis() as u64;
    if out.ok {
        out.last_ok_ms = Some(crate::auth::now_ms());
        let (seq, hash) = checker.position();
        let full_ms = if full { now } else { cursor.map(|c| c.full_ms).unwrap_or(now) };
        set(state, "selfcheck.cursor", &Cursor { seq, hash: hash.to_string(), pq: pq_seen, full_ms })?;
    }
    set(state, "selfcheck.status", &out)?;
    state.metrics.inc("alephgrid_ledger_verifications_total", &[("result", if out.ok { "ok" } else { "failed" })]);
    Ok(out)
}

/// For `/readyz` and the metrics: `off`, `pending` (no run yet), `ok`, `failed` or `stale`
/// (no good run in three intervals).
pub fn health(state: &Shared) -> &'static str {
    let Some(every) = state.config.verify_every else { return "off" };
    let slack = 10 * 60 * 1000 + 3 * every.as_millis() as u64;
    let now = crate::auth::now_ms();
    match last(state) {
        None if now.saturating_sub(state.started_at_ms) <= slack => "pending",
        None => "stale",
        Some(o) if !o.ok => "failed",
        Some(o) if o.last_ok_ms.is_some_and(|t| now.saturating_sub(t) <= slack) => "ok",
        Some(_) => "stale",
    }
}

/// Alert through the notification webhook when a run fails: on the first failure, then at
/// most once a day while it keeps failing.
fn alert(state: &Shared, o: &Outcome) {
    if o.ok {
        let _ = set(state, "selfcheck.alerted", &0u64);
        return;
    }
    let last: u64 = setting(state, "selfcheck.alerted").unwrap_or(0);
    let now = crate::auth::now_ms();
    if last != 0 && now.saturating_sub(last) < 24 * 3_600_000 {
        return;
    }
    let _ = set(state, "selfcheck.alerted", &now);
    tracing::error!("self-verification of the receipts failed: {}", o.problems.join("; "));
    crate::governance::plane::ledger_event(state, "ledger.verification_failed", json!({ "problems": o.problems.iter().take(20).collect::<Vec<_>>(), "head": o.head, "full": o.full, "at_ms": o.at_ms }));
}

/// Run on schedule (`--verify-every`) until shutdown; the first run two minutes after start.
pub fn start(state: &Shared) -> Option<tokio::task::JoinHandle<()>> {
    use std::sync::atomic::Ordering;
    let every = state.config.verify_every.filter(|d| !d.is_zero())?;
    state.auth.ledger.as_ref()?;
    let s = state.clone();
    Some(tokio::spawn(async move {
        let mut wait = Duration::from_secs(120).min(every);
        loop {
            let until = std::time::Instant::now() + wait;
            while std::time::Instant::now() < until {
                if s.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(until.saturating_duration_since(std::time::Instant::now()).min(Duration::from_secs(5))).await;
            }
            let st = s.clone();
            match tokio::task::spawn_blocking(move || run(&st, false).inspect(|o| alert(&st, o))).await {
                Ok(Ok(o)) if o.ok => tracing::info!("self-verification: {} receipt(s), {} checkpoint(s), {} signature(s), {} anchor(s) checked", o.receipts, o.checkpoints, o.signatures, o.anchors),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::warn!("self-verification could not run: {e:#}"),
                Err(e) => tracing::warn!("self-verification stopped: {e}"),
            }
            wait = every;
        }
    }))
}

/// `POST /api/admin/log/verify` (instance admins): a full run now.
pub async fn verify_now(axum::extract::State(state): axum::extract::State<Shared>, axum::Extension(p): axum::Extension<crate::auth::Principal>) -> crate::http::ApiResult<axum::Json<Outcome>> {
    let out = crate::http::blocking(move || {
        state.auth.require_instance_admin(&p)?;
        let o = run(&state, true)?;
        alert(&state, &o);
        Ok(o)
    })
    .await?;
    Ok(axum::Json(out))
}
