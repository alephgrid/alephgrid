//! The public receipt page (docs/SECURITY.md, "Public receipt page").
//!
//! `/verify/r/<hash>` is a small page anyone with the link may open, without signing in. Its
//! data comes from `GET /api/verify/<hash>`: what the receipt records, in plain words, and the
//! material for the browser to check it itself: the receipt's log entry (the Merkle leaf), an
//! inclusion proof against the latest published checkpoint, a consistency proof from the first
//! checkpoint that held it, the signed checkpoint notes with their witness cosignatures, and
//! the checkpoint key.
//!
//! What it never sends: names, emails, data, values, connection details. Workbook names, table
//! names and the approval rule's name only when the space's owner turned on "Show workbook and
//! table names on public receipts" (`public_receipt_names`). People and agents appear as
//! labels made with the server's keyed hash: stable per party, not reversible. The log entry
//! the browser hashes carries no ids either, only their salted fingerprint, and the page never
//! gets the salt (`tlog::leaf_ids`), so knowing the server's internal ids does not help match
//! a receipt to a person.
//!
//! Only the full receipt hash finds a receipt. Unknown, malformed and non-public receipts
//! (agent reads, evidence downloads, key changes) get the same "not found". Each client may
//! ask [`PER_MINUTE`] times a minute.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;

use anyhow::Result;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use duckdb::params;
use serde::Serialize;
use serde_json::{json, Value};

use super::ledger::{self, Receipt};
use super::{anchors, tlog};
use crate::state::Shared;

/// Ledger kinds the public page shows: applied changes, and decisions (rejections, approvals
/// on the way, reverts). Agent reads, evidence downloads and key changes stay private.
pub const PUBLIC_KINDS: &[&str] = &["change", "decision"];
/// Requests per client per minute.
pub const PER_MINUTE: u32 = 60;
const WINDOW_MS: u64 = 60_000;

/// Requests per client in the current minute. In memory: a restart forgets the counts, which
/// costs at most one more minute's worth of requests.
#[derive(Default)]
pub struct Limiter(Mutex<HashMap<String, (u64, u32)>>);

impl Limiter {
    /// Count one request from `client` at `now` (ms). `Err(ms)`: over the limit, `ms` left.
    pub fn check(&self, client: &str, now: u64) -> std::result::Result<(), u64> {
        self.check_at_most(client, now, PER_MINUTE)
    }

    /// [`Limiter::check`] with `most` requests a minute.
    pub fn check_at_most(&self, client: &str, now: u64, most: u32) -> std::result::Result<(), u64> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 10_000 {
            m.retain(|_, (start, _)| now.saturating_sub(*start) < WINDOW_MS);
        }
        let e = m.entry(client.to_string()).or_insert((now, 0));
        if now.saturating_sub(e.0) >= WINDOW_MS {
            *e = (now, 0);
        }
        if e.1 >= most {
            return Err(WINDOW_MS.saturating_sub(now.saturating_sub(e.0)));
        }
        e.1 += 1;
        Ok(())
    }
}

/// A person, agent, rule or token, as the public page names it.
#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
pub struct PublicParty {
    /// `person`, `agent`, `rule`, `token`, `operator`, `server` or `other`.
    pub kind: String,
    /// A stable label made with the server's keyed hash, e.g. `Person 7F3A-21C9`.
    pub label: String,
}

/// The target system's own evidence of the commit (a write-back), without connection details.
#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
pub struct PublicCommit {
    /// `postgres`, `snowflake`, `bigquery`, `salesforce`.
    pub target: String,
    /// The target's own id of the commit (a Postgres transaction id, a query or job id).
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    /// When the target committed it, by its own clock.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committed_at: Option<String>,
    /// A log position at or after the commit (Postgres: the WAL position).
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_position: Option<String>,
    /// How the server knows, in words.
    pub evidence: String,
    /// What was written (`schema.table`): only when the space shows names.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
}

/// Names, only when the space's owner turned on `public_receipt_names`.
#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
pub struct PublicNames {
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbook: Option<String>,
    pub tables: Vec<String>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
}

/// What a receipt records, in plain words.
#[derive(Debug, Clone, Serialize, PartialEq, ts_rs::TS)]
pub struct PublicReceipt {
    pub hash: String,
    #[ts(type = "number")]
    pub seq: u64,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The ledger's kind: `change` or `decision`.
    pub kind: String,
    /// The kind in words: "Applied change", "Revert", "Decision: rejected".
    pub kind_text: String,
    /// One sentence of what happened.
    pub summary: String,
    /// The approval rule and how it was met, one sentence each.
    pub rule: Vec<String>,
    /// The approval rule's digest (its exact text, hashed), when one applied.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_digest: Option<String>,
    pub signer: PublicParty,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposer: Option<PublicParty>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<PublicCommit>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<PublicNames>,
}

/// A signed checkpoint: its note (with witness cosignature lines) and who cosigned it.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicCheckpoint {
    #[ts(type = "number")]
    pub size: u64,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// The signed note, cosignature lines included, exactly as `/log/checkpoint` serves it.
    pub note: String,
    pub cosigned_by: Vec<PublicCosigner>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicCosigner {
    pub witness: String,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// An RFC 6962 proof: the leaf `index` in the tree of `size` (inclusion), or the tree of `old`
/// a prefix of the tree of `new` (consistency). Hashes in base64.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicProof {
    #[ts(type = "number")]
    pub from: u64,
    #[ts(type = "number")]
    pub size: u64,
    pub proof: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicLogKey {
    pub origin: String,
    /// C2SP verifier key: `origin+keyid+base64(0x01 || key)`.
    pub verifier_key: String,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicWitness {
    pub name: String,
    /// C2SP verifier key: `name+keyid+base64(0x04 || key)`.
    pub key: String,
}

/// A public anchor of a sealed checkpoint that holds the receipt (governance/anchors.rs).
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicAnchor {
    /// `rfc3161` or `opentimestamps`.
    pub kind: String,
    pub service: String,
    pub state: String,
    #[ts(type = "number")]
    pub size: u64,
    pub digest: String,
    #[ts(type = "number")]
    pub at_ms: u64,
}

/// `GET /api/verify/<hash>`.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PublicVerification {
    pub receipt: PublicReceipt,
    /// The receipt's log entry, exactly the text hashed into the Merkle leaf
    /// (`tlog::leaf_entry`): sequence, time, kind, hash, and the salted fingerprint of the
    /// space, workbook and actor (the salt is not sent). v1 entries name those ids.
    pub leaf: String,
    /// The latest published checkpoint.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<PublicCheckpoint>,
    /// The leaf (`from` = seq - 1) in the tree of the latest checkpoint.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inclusion: Option<PublicProof>,
    /// The first checkpoint that held the receipt, when older than the latest.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_checkpoint: Option<PublicCheckpoint>,
    /// From the first checkpoint to the latest: the log was only appended to since.
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consistency: Option<PublicProof>,
    #[ts(optional)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_key: Option<PublicLogKey>,
    pub witnesses: Vec<PublicWitness>,
    #[ts(type = "number")]
    pub witness_quorum: usize,
    /// The server sends sealed checkpoints to a public anchor (a time-stamping authority or
    /// OpenTimestamps). False: anchors are not configured, which the page says in words.
    pub anchors_configured: bool,
    pub anchors: Vec<PublicAnchor>,
}

/// A full receipt hash: 64 lower-case hex digits, nothing else.
pub fn well_formed(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn not_found() -> Response {
    let mut res = (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// `GET /api/verify/{hash}`: public, no sign-in.
pub async fn route(State(state): State<Shared>, extensions: axum::http::Extensions, Path(hash): Path<String>) -> Response {
    // The peer address only: a forwarded-for header is the client's to choose.
    let client = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_else(|| "unknown".into());
    if let Err(ms) = state.verify_limiter.check(&client, crate::auth::now_ms()) {
        let mut res = (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": "too many requests; wait a minute and try again" }))).into_response();
        res.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(ms.div_ceil(1000).max(1)));
        return res;
    }
    if !well_formed(&hash) {
        return not_found();
    }
    let s = state.clone();
    match tokio::task::spawn_blocking(move || build(&s, &hash)).await {
        Ok(Ok(Some(v))) => {
            let mut res = Json(v).into_response();
            res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res
        }
        Ok(Ok(None)) => not_found(),
        // The same answer as for an unknown receipt: an error must not tell one apart.
        Ok(Err(e)) => {
            tracing::warn!("public receipt page: {e:#}");
            not_found()
        }
        Err(e) => {
            tracing::warn!("public receipt page: {e}");
            not_found()
        }
    }
}

/// Everything the page shows for receipt `hash`, or `None` when it is not public.
pub fn build(state: &Shared, hash: &str) -> Result<Option<PublicVerification>> {
    let store = &state.auth.store;
    let Some(r) = ledger::by_hash(store, hash)? else { return Ok(None) };
    if !PUBLIC_KINDS.contains(&r.kind.as_str()) {
        return Ok(None);
    }
    let body: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
    let space = r.space_id.clone().or_else(|| r.workbook.as_deref().and_then(|w| state.workbook_space(w).ok()));
    let show = match &space {
        Some(id) => store.space(id)?.is_some_and(|s| s.public_receipt_names),
        None => false,
    };
    let names = show.then(|| PublicNames {
        workbook: r.workbook.as_deref().and_then(|w| state.workbook_name(w)),
        tables: body["tables"].as_array().map(|a| a.iter().filter_map(|t| t["table"].as_str().map(String::from)).collect()).unwrap_or_default(),
        rule: rule_name(&body),
    });
    let label = |actor: &str| store.hash(&format!("public-receipt-party:{actor}"));
    let receipt = describe(&r, &body, &label, names);

    let index = r.seq - 1;
    let latest = tlog::published(store, state.config.witness_quorum)?;
    let (mut inclusion, mut first, mut consistency) = (None, None, None);
    if let Some(cp) = latest.as_ref().filter(|cp| cp.size > index) {
        let (proof, first_size) = store.txn(|c| {
            let proof = tlog::inclusion(c, index, cp.size)?;
            let first: Option<i64> = c.query_row("SELECT min(size) FROM log_checkpoints WHERE size > ? AND size < ?", params![index as i64, cp.size as i64], |r| r.get(0))?;
            let first = match first {
                Some(f) => Some((f as u64, tlog::consistency(c, f as u64, cp.size)?)),
                None => None,
            };
            Ok((proof, first))
        })?;
        inclusion = Some(PublicProof { from: index, size: cp.size, proof: b64s(&proof) });
        if let Some((size, proof)) = first_size {
            first = tlog::at(store, size)?.map(public_checkpoint);
            consistency = Some(PublicProof { from: size, size: cp.size, proof: b64s(&proof) });
        }
    }
    let mut anchors: Vec<PublicAnchor> = anchors::list(state, None, 200)?
        .into_iter()
        .filter(|a| a.size > index)
        .map(|a| PublicAnchor { kind: a.kind, service: a.service, state: a.state, size: a.size, digest: a.digest, at_ms: a.at_ms })
        .collect();
    anchors.sort_by_key(|a| a.size);
    anchors.truncate(4);
    Ok(Some(PublicVerification {
        leaf: tlog::leaf_entry(&r),
        receipt,
        checkpoint: latest.map(public_checkpoint),
        inclusion,
        first_checkpoint: first,
        consistency,
        log_key: state.auth.ledger.as_ref().map(|l| PublicLogKey { origin: l.origin().to_string(), verifier_key: l.log_verifier_key() }),
        witnesses: state.config.witnesses.iter().map(|w| PublicWitness { name: w.name.clone(), key: w.key.clone() }).collect(),
        witness_quorum: state.config.witness_quorum,
        anchors_configured: anchors::configured(&state.config),
        anchors,
    }))
}

fn b64s(hashes: &[alephgrid_auth::merkle::Hash]) -> Vec<String> {
    hashes.iter().map(|h| alephgrid_auth::merkle::b64(h)).collect()
}

fn public_checkpoint(cp: tlog::CheckpointRow) -> PublicCheckpoint {
    PublicCheckpoint {
        size: cp.size,
        at_ms: cp.at_ms,
        note: cp.with_cosignatures(),
        cosigned_by: cp.cosignatures.iter().map(|c| PublicCosigner { witness: c.witness.clone(), at_ms: c.at_ms }).collect(),
    }
}

/// A party's label: its kind in words and the first eight hex digits of its keyed hash.
pub fn party(actor: &str, hash: &dyn Fn(&str) -> String) -> PublicParty {
    let prefix = actor.split_once(':').map(|(k, _)| k).unwrap_or(actor);
    let (kind, word) = match prefix {
        "user" => ("person", "Person"),
        "agent" => ("agent", "Agent"),
        "token" => ("token", "Service token"),
        "policy" => ("rule", "Approval rule"),
        "local" => ("operator", "The local operator"),
        "server" => ("server", "The server"),
        _ => ("other", "Signer"),
    };
    if matches!(kind, "operator" | "server") {
        return PublicParty { kind: kind.into(), label: word.into() };
    }
    let h = hash(actor).to_ascii_uppercase();
    let code = if h.len() >= 8 { format!("{}-{}", &h[..4], &h[4..8]) } else { h };
    PublicParty { kind: kind.into(), label: format!("{word} {code}") }
}

fn rule_name(body: &Value) -> Option<String> {
    [&body["decided_by"]["policy"]["name"], &body["policy"]["name"], &body["rule"]["name"]].iter().find_map(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The receipt in plain words. `names`: what the space allows the page to name, if anything.
pub fn describe(r: &Receipt, body: &Value, hash: &dyn Fn(&str) -> String, names: Option<PublicNames>) -> PublicReceipt {
    let state = body["state"].as_str().unwrap_or("");
    let auto = body["auto_approved"].as_bool() == Some(true) || body["decided_by"]["policy"].is_object();
    let (kind_text, summary) = match r.kind.as_str() {
        "change" if auto => ("Applied change", "A change an agent proposed was applied under an approval rule, with no person signing it.".to_string()),
        "change" => ("Applied change", "A proposed change was signed off and applied.".to_string()),
        _ if body["action"] == "run_reverted" => ("Revert of an agent run", "A person reverted the applied changes of one agent run.".to_string()),
        _ if !body["reverted_by"].is_null() => ("Revert", "A person reverted an applied change.".to_string()),
        _ if state == "rejected" => ("Decision: rejected", "A person rejected a proposed change. Nothing was applied.".to_string()),
        _ if state == "pending" && body["approval"].is_u64() => (
            "Decision: approval recorded",
            format!("A person approved a proposed change: approval {} of {} needed.", body["approval"], body["needed"].as_u64().map(|n| n.to_string()).unwrap_or_else(|| "?".into())),
        ),
        _ if body["batch"].is_array() => ("Decision: list signed off", format!("A person signed off a list of {} at once.", plural(body["batch"].as_array().map_or(0, |a| a.len() as u64), "change", "changes"))),
        _ if !state.is_empty() => ("Decision", format!("A person recorded a decision on a proposed change; its state became “{}”.", state.replace('_', " "))),
        _ => ("Decision", "A person recorded a decision about the space's controls.".to_string()),
    };

    let mut rule = Vec::new();
    let mut digest = None;
    if auto {
        rule.push("An approval rule approved this change in advance. No person signed it.".to_string());
        if !body["earned_trust"].is_null() && body["earned_trust"] != false {
            rule.push("The agent had earned that approval through its record of checked outcomes.".to_string());
        }
        digest = body["decided_by"]["policy"]["digest"].as_str().map(String::from);
    } else if body["policy"].is_object() {
        rule.push("An approval rule matched this change and asked for a person's sign-off.".to_string());
        digest = body["policy"]["digest"].as_str().map(String::from);
    } else if body["rule"].is_object() {
        let needed = body["needed"].as_u64().unwrap_or(0);
        rule.push(format!("An approval rule matched this change and needs {} before it applies.", plural(needed, "approval", "approvals")));
        digest = body["rule"]["digest"].as_str().map(String::from);
    } else if body["changeset"].is_string() && r.kind == "change" {
        rule.push("No approval rule matched, so the space's default applied: a person who may decide signs off.".to_string());
    }
    if let Some(a) = body["approvals"].as_array().filter(|a| a.len() > 1) {
        rule.push(format!("{} were recorded before it applied.", plural(a.len() as u64, "approval", "approvals")));
    }
    match body["separation"].as_str() {
        Some("self") => rule.push("The person who signed off is the person the agent acted for. The space allows that.".into()),
        Some("another person") => rule.push("The person who signed off is not the person the agent acted for.".into()),
        Some(s) if s.starts_with("none") => rule.push("The server runs in single-user local mode, so there is no second person.".into()),
        _ => {}
    }
    if body["sample"].is_object() {
        rule.push("A sample of the changed rows was checked before sign-off.".into());
    }
    if body["outcome_unknown"] == true {
        rule.push("The target system's outcome was not known when this was recorded.".into());
    }

    let ev = if body["source_evidence"].is_object() { &body["source_evidence"] } else { &body["source"]["source_evidence"] };
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let commit = ev["target"].as_str().filter(|_| !ev["commit_id"].is_null() || !ev["committed_at"].is_null()).map(|target| PublicCommit {
        target: target.to_string(),
        commit_id: text(&ev["commit_id"]),
        committed_at: text(&ev["committed_at"]),
        log_position: text(&ev["log_position"]),
        evidence: text(&ev["evidence"]).unwrap_or_else(|| "transaction id".into()),
        object: names.as_ref().and_then(|_| text(&ev["object"])),
    });

    PublicReceipt {
        hash: r.hash.clone(),
        seq: r.seq,
        at_ms: r.at_ms,
        kind: r.kind.clone(),
        kind_text: kind_text.to_string(),
        summary,
        rule,
        rule_digest: digest,
        signer: party(&r.actor, hash),
        proposer: body["proposer"].as_str().filter(|p| p.contains(':')).map(|p| party(p, hash)),
        commit,
        names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alephgrid_auth::merkle;

    fn receipt(kind: &str, actor: &str, body: Value) -> Receipt {
        Receipt {
            seq: 7, at_ms: 1_700_000_000_000, kind: kind.into(), space_id: Some("s1".into()), workbook: Some("w1".into()), actor: actor.into(),
            body: body.to_string(), prev: "0".repeat(64), hash: "ab".repeat(32), alg: "ed25519".into(), kid: "k".into(), sig: String::new(),
            pq_alg: None, pq_kid: None, pq_sig: None, id_salt: None,
        }
    }

    fn fake_hash(s: &str) -> String {
        alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(s.as_bytes()))
    }

    #[test]
    fn only_full_lower_case_hashes_are_well_formed() {
        assert!(well_formed(&"a1".repeat(32)));
        assert!(!well_formed(&"A1".repeat(32)));
        assert!(!well_formed(&"a1".repeat(31)));
        assert!(!well_formed("7"));
        assert!(!well_formed(&format!("{}g", "a".repeat(63))));
    }

    #[test]
    fn a_change_is_described_without_names_unless_allowed() {
        let body = json!({ "changeset": "cs_1", "state": "applied", "proposer": "agent:a1", "separation": "another person",
            "policy": { "rule": "r1", "name": "Invoices over 10k", "digest": "d1" }, "tables": [{ "table": "invoices" }],
            "source_evidence": { "target": "postgres", "connection": "conn1", "object": "public.invoices", "commit_id": "4711", "evidence": "marker row and transaction id", "check": "SELECT … FROM public.invoices" } });
        let r = receipt("change", "user:u1", body.clone());
        let d = describe(&r, &body, &fake_hash, None);
        let text = serde_json::to_string(&d).unwrap();
        for hidden in ["invoices", "Invoices", "conn1", "u1", "a1", "cs_1"] {
            assert!(!text.contains(hidden), "{hidden} leaked: {text}");
        }
        assert_eq!(d.kind_text, "Applied change");
        assert_eq!(d.signer.kind, "person");
        assert!(d.signer.label.starts_with("Person "));
        assert_eq!(d.proposer.as_ref().unwrap().kind, "agent");
        assert_eq!(d.commit.as_ref().unwrap().commit_id.as_deref(), Some("4711"));
        assert_eq!(d.rule_digest.as_deref(), Some("d1"));
        assert!(d.rule.iter().any(|l| l.contains("not the person the agent acted for")));
        // The same party always gets the same label; another party another.
        assert_eq!(party("user:u1", &fake_hash), d.signer);
        assert_ne!(party("user:u2", &fake_hash), d.signer);

        let names = PublicNames { workbook: Some("Q3 close".into()), tables: vec!["invoices".into()], rule: rule_name(&body) };
        let d = describe(&r, &body, &fake_hash, Some(names));
        assert_eq!(d.commit.unwrap().object.as_deref(), Some("public.invoices"));
        assert_eq!(d.names.unwrap().rule.as_deref(), Some("Invoices over 10k"));
    }

    #[test]
    fn decisions_say_what_kind_they_are() {
        let rejected = json!({ "changeset": "c", "state": "rejected", "decided_by": { "actor": "user:u" } });
        assert_eq!(describe(&receipt("decision", "user:u", rejected.clone()), &rejected, &fake_hash, None).kind_text, "Decision: rejected");
        let revert = json!({ "changeset": "c", "state": "reverted", "reverted_by": "user:u" });
        assert_eq!(describe(&receipt("decision", "user:u", revert.clone()), &revert, &fake_hash, None).kind_text, "Revert");
        let auto = json!({ "changeset": "c", "state": "applied", "auto_approved": true, "decided_by": { "policy": { "rule": "r", "name": "n", "digest": "d" } } });
        let d = describe(&receipt("change", "policy:r", auto.clone()), &auto, &fake_hash, None);
        assert_eq!(d.signer.kind, "rule");
        assert!(d.rule[0].contains("No person signed it"));
    }

    #[test]
    fn the_limiter_counts_per_client_per_minute() {
        let l = Limiter::default();
        for _ in 0..PER_MINUTE {
            assert!(l.check("a", 1_000).is_ok());
        }
        assert!(l.check("a", 1_500).is_err());
        assert!(l.check("b", 1_500).is_ok());
        assert!(l.check("a", 1_000 + WINDOW_MS).is_ok());
    }

    /// The vector the browser's checks run against (web/src/verify/vector.json): a leaf, its
    /// inclusion proof, a consistency proof, a signed checkpoint note and a cosignature, all
    /// made by the Rust code. `UPDATE_BINDINGS=1` writes it; otherwise it must match.
    #[test]
    fn the_browser_test_vector_matches_the_rust_code() {
        let leaves: Vec<String> = (1..=7u64).map(|i| tlog::leaf_entry_of(i, 1_700_000_000_000 + i, "change", Some("s1"), Some("w1"), "user:u1", &fake_hash(&i.to_string()), Some(&format!("{i:032x}")))).collect();
        let hashes: Vec<merkle::Hash> = leaves.iter().map(|l| merkle::leaf_hash(l.as_bytes())).collect();
        fn sub(h: &[merkle::Hash], lo: usize, hi: usize) -> merkle::Hash {
            if hi - lo == 1 {
                return h[lo];
            }
            let k = (hi - lo).next_power_of_two() / 2;
            merkle::node_hash(&sub(h, lo, lo + k), &sub(h, lo + k, hi))
        }
        let mut nodes = |level: u32, index: u64| -> Result<merkle::Hash> { Ok(sub(&hashes, (index << level) as usize, ((index + 1) << level) as usize)) };
        let root7 = merkle::root(&mut nodes, 7).unwrap();
        let root3 = merkle::root(&mut nodes, 3).unwrap();
        let inclusion = merkle::inclusion_proof(&mut nodes, 5, 7).unwrap();
        let consistency = merkle::consistency_proof(&mut nodes, 3, 7).unwrap();
        assert!(merkle::verify_inclusion(&hashes[5], 5, 7, &inclusion, &root7));
        assert!(merkle::verify_consistency(3, 7, &root3, &root7, &consistency));

        let log = alephgrid_auth::note::NoteSigner::new("example.test/log", &[7u8; 32]).unwrap();
        let witness = alephgrid_auth::note::NoteSigner::new("witness.example", &[9u8; 32]).unwrap();
        let text = format!("example.test/log\n7\n{}\n", merkle::b64(&root7));
        let note = format!("{text}\n{}{}", log.sign(&text).line(), witness.cosign(&text, 1_700_000_100).line());
        let vector = json!({
            "leaf": leaves[5], "index": 5, "size": 7, "root": merkle::b64(&root7), "inclusion": b64s(&inclusion),
            "old_size": 3, "old_root": merkle::b64(&root3), "consistency": b64s(&consistency),
            "note": note, "log_key": log.verifier_key(), "witness_key": witness.witness_key(), "cosigned_at": 1_700_000_100u64,
        });
        let text = serde_json::to_string_pretty(&vector).unwrap() + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/verify/vector.json");
        if std::env::var("UPDATE_BINDINGS").is_ok() {
            std::fs::write(&path, &text).unwrap();
            return;
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), text, "web/src/verify/vector.json is out of date; run with UPDATE_BINDINGS=1");
    }
}
