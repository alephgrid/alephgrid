//! The receipt log: an RFC 9162 Merkle tree over every receipt, with signed checkpoints
//! (docs/SECURITY.md, "Receipt log"). The hash chain of `ledger.rs` stays as it was; the tree
//! is built beside it, over the same receipts, and adds what a chain cannot give:
//!
//! * **Checkpoints** in the C2SP format (origin, size, root), signed with the checkpoint key
//!   (Ed25519; `ledger.rs` keeps it apart from the receipt key). One is made at every sign-off
//!   and at least every `--checkpoint-seconds` while receipts arrive. Every `--seal-minutes`
//!   one is *sealed*: it also carries ML-DSA-65 and SLH-DSA signatures, so it stays
//!   verifiable after a break of Ed25519, and through consistency it covers every earlier one.
//! * **Inclusion proofs**: a receipt's leaf is in the tree of a checkpoint, in about
//!   `log2(n)` hashes ([`receipt_bundle`], kept by the approver).
//! * **Consistency proofs**: an older checkpoint is a prefix of a newer one, so a witness, an
//!   auditor or a browser that kept a checkpoint sees any rewrite of history before it.
//!
//! A receipt's leaf is the canonical JSON of its envelope ([`leaf_entry`]): number, time,
//! kind, chain hash (which covers the body and the link) and `ids`, a salted SHA-256 of the
//! space, workbook and actor ([`leaf_ids`]). The salt (`Receipt::id_salt`) stays with the
//! receipt, so the receipt's holders recompute the leaf, and a public leaf does not let anyone
//! test guesses of internal ids. Receipts from before the salt keep their v1 leaf, which names
//! the ids. Leaf `i` is receipt `i + 1`. The tree is stored as its complete subtrees (`log_nodes`: level,
//! index, hash), written in the receipt's own transaction, so the levels 0, 8, 16, ... are the
//! C2SP tiles served at `/log/tile/…` and every proof is a few dozen lookups.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_auth::merkle::{self, Hash};
use alephgrid_auth::note::{self, Note};
use duckdb::{params, Connection, OptionalExt};
use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::Store;
use crate::governance::ledger::{Ledger, Receipt};
use crate::state::Shared;

/// Leaves per tile (C2SP tlog-tiles: tiles of height 8).
pub const TILE_WIDTH: u64 = 256;
/// What a leaf entry says it is: v2 (salted ids) for receipts with an `id_salt`.
pub const LEAF_TYPE: &str = "alephgrid-receipt/v2";
/// Receipts written before `id_salt` existed: the ids in the clear.
pub const LEAF_TYPE_V1: &str = "alephgrid-receipt/v1";
/// The domain of [`leaf_ids`].
const IDS_DOMAIN: &str = "alephgrid-leaf-ids/v1";

/// The leaf entry of a receipt: canonical JSON (keys sorted, no spaces) of its envelope.
pub fn leaf_entry(r: &Receipt) -> String {
    leaf_entry_of(r.seq, r.at_ms, &r.kind, r.space_id.as_deref(), r.workbook.as_deref(), &r.actor, &r.hash, r.id_salt.as_deref())
}

/// v2 with `id_salt`, v1 without.
#[allow(clippy::too_many_arguments)]
pub fn leaf_entry_of(seq: u64, at_ms: u64, kind: &str, space: Option<&str>, workbook: Option<&str>, actor: &str, hash: &str, id_salt: Option<&str>) -> String {
    match id_salt {
        Some(salt) => json!({ "at_ms": at_ms, "hash": hash, "ids": leaf_ids(salt, space, workbook, actor), "kind": kind, "seq": seq, "type": LEAF_TYPE }).to_string(),
        None => json!({ "actor": actor, "at_ms": at_ms, "hash": hash, "kind": kind, "seq": seq, "space_id": space, "type": LEAF_TYPE_V1, "workbook": workbook }).to_string(),
    }
}

/// The salted fingerprint of a receipt's space, workbook and actor: hex SHA-256 of
/// `alephgrid-leaf-ids/v1`, a newline, the salt, a newline and the canonical JSON
/// `{actor, space_id, workbook}`.
pub fn leaf_ids(salt: &str, space: Option<&str>, workbook: Option<&str>, actor: &str) -> String {
    use sha2::{Digest, Sha256};
    let ids = json!({ "actor": actor, "space_id": space, "workbook": workbook }).to_string();
    let mut h = Sha256::new();
    h.update(IDS_DOMAIN.as_bytes());
    h.update(b"\n");
    h.update(salt.as_bytes());
    h.update(b"\n");
    h.update(ids.as_bytes());
    alephgrid_auth::hex(&h.finalize())
}

/// The tree's size: leaves written (receipts covered).
pub fn size(c: &Connection) -> Result<u64> {
    Ok(c.query_row("SELECT coalesce(max(idx) + 1, 0) FROM log_nodes WHERE lvl = 0", [], |r| r.get::<_, i64>(0))? as u64)
}

fn node(c: &Connection, level: u32, index: u64) -> Result<Hash> {
    let h: Option<String> = c.query_row("SELECT hash FROM log_nodes WHERE lvl = ? AND idx = ?", params![level as i32, index as i64], |r| r.get(0)).optional()?;
    merkle::unhex_hash(&h.ok_or_else(|| anyhow!("the receipt log has no node {level}/{index}"))?)
}

/// Complete subtrees read from the control database.
pub struct DbNodes<'a>(pub &'a Connection);

impl merkle::Nodes for DbNodes<'_> {
    fn node(&mut self, level: u32, index: u64) -> Result<Hash> {
        node(self.0, level, index)
    }
}

/// Add leaf `index` and every complete subtree it finishes.
fn append_leaf(c: &Connection, index: u64, leaf: Hash) -> Result<()> {
    let insert = |l: u32, i: u64, h: &Hash| -> Result<()> {
        c.execute("INSERT INTO log_nodes (lvl, idx, hash) VALUES (?, ?, ?)", params![l as i32, i as i64, alephgrid_auth::hex(h)])?;
        Ok(())
    };
    insert(0, index, &leaf)?;
    let (mut l, mut i, mut h) = (0u32, index, leaf);
    while i & 1 == 1 {
        let left = node(c, l, i - 1)?;
        h = merkle::node_hash(&left, &h);
        i >>= 1;
        l += 1;
        insert(l, i, &h)?;
    }
    Ok(())
}

/// Add receipts `(from, to]` (by number) to the tree, in order.
fn catch_up_range(c: &Connection, from: u64, to: u64) -> Result<u64> {
    let mut s = c.prepare("SELECT seq, at_ms, kind, space_id, workbook, actor, hash, id_salt FROM receipts WHERE seq > ? AND seq <= ? ORDER BY seq")?;
    let rows = s.query_map(params![from as i64, to as i64], |r| {
        Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, Option<String>>(7)?))
    })?;
    let mut expected = from + 1;
    for row in rows {
        let (seq, at, kind, space, wb, actor, hash, salt) = row?;
        if seq != expected {
            bail!("receipt {expected} is missing: the chain has a gap, so the log cannot cover it");
        }
        append_leaf(c, seq - 1, merkle::leaf_hash(leaf_entry_of(seq, at, &kind, space.as_deref(), wb.as_deref(), &actor, &hash, salt.as_deref()).as_bytes()))?;
        expected += 1;
    }
    Ok(expected - from - 1)
}

/// Add a receipt just written (in its transaction) to the tree.
pub fn append_receipt(c: &Connection, r: &Receipt) -> Result<()> {
    let index = r.seq - 1;
    let have = size(c)?;
    if have < index {
        catch_up_range(c, have, index)?;
    } else if have > index {
        bail!("the receipt log already holds leaf {index}");
    }
    append_leaf(c, index, merkle::leaf_hash(leaf_entry(r).as_bytes()))
}

/// Cover receipts written before the log existed (at start, in batches). Returns how many.
pub fn catch_up(store: &Store) -> Result<u64> {
    let mut total = 0;
    loop {
        let n = store.txn_retry(|c| {
            let have = size(c)?;
            catch_up_range(c, have, have + 10_000)
        })?;
        if n == 0 {
            return Ok(total);
        }
        total += n;
    }
}

pub fn root_at(c: &Connection, size: u64) -> Result<Hash> {
    merkle::root(&mut DbNodes(c), size)
}

pub fn inclusion(c: &Connection, index: u64, size: u64) -> Result<Vec<Hash>> {
    merkle::inclusion_proof(&mut DbNodes(c), index, size)
}

pub fn consistency(c: &Connection, old: u64, new: u64) -> Result<Vec<Hash>> {
    merkle::consistency_proof(&mut DbNodes(c), old, new)
}

pub fn range(c: &Connection, begin: u64, end: u64, size: u64) -> Result<merkle::Range> {
    merkle::Range::prove(&mut DbNodes(c), begin, end, size)
}

fn b64s(hashes: &[Hash]) -> Vec<String> {
    hashes.iter().map(|h| merkle::b64(h)).collect()
}

/// A checkpoint the server signed.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct CheckpointRow {
    #[ts(type = "number")]
    pub size: u64,
    /// The root hash (hex).
    pub root: String,
    #[ts(type = "number")]
    pub at_ms: u64,
    /// Whether it carries the long-term signatures (ML-DSA-65 and SLH-DSA).
    pub sealed: bool,
    /// The signed note: checkpoint text, a blank line, the log's signature lines.
    pub note: String,
    /// Witness cosignatures collected for it.
    pub cosignatures: Vec<Cosignature>,
}

/// A witness's cosignature of a checkpoint.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct Cosignature {
    pub witness: String,
    /// The note signature line.
    pub line: String,
    #[ts(type = "number")]
    pub at_ms: u64,
}

impl CheckpointRow {
    /// The note with the cosignature lines appended (as `/log/checkpoint` serves it).
    pub fn with_cosignatures(&self) -> String {
        let mut s = self.note.clone();
        for c in &self.cosignatures {
            s.push_str(&c.line);
            if !c.line.ends_with('\n') {
                s.push('\n');
            }
        }
        s
    }

    pub fn root_hash(&self) -> Result<Hash> {
        merkle::unhex_hash(&self.root)
    }
}

fn checkpoint_rows(store: &Store, filter: &str, params: &[&dyn duckdb::ToSql]) -> Result<Vec<CheckpointRow>> {
    let mut rows: Vec<CheckpointRow> = store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT size, root, at_ms, sealed, note FROM log_checkpoints {filter}"))?;
        let rows = s.query_map(params, |r| {
            Ok(CheckpointRow { size: r.get::<_, i64>(0)? as u64, root: r.get(1)?, at_ms: r.get::<_, i64>(2)? as u64, sealed: r.get(3)?, note: r.get(4)?, cosignatures: Vec::new() })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    for row in &mut rows {
        row.cosignatures = cosignatures(store, row.size)?;
    }
    Ok(rows)
}

pub fn cosignatures(store: &Store, size: u64) -> Result<Vec<Cosignature>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT witness, line, at_ms FROM log_cosignatures WHERE size = ? ORDER BY witness")?;
        let rows = s.query_map(params![size as i64], |r| Ok(Cosignature { witness: r.get(0)?, line: r.get(1)?, at_ms: r.get::<_, i64>(2)? as u64 }))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// The newest checkpoint.
pub fn latest(store: &Store) -> Result<Option<CheckpointRow>> {
    Ok(checkpoint_rows(store, "ORDER BY size DESC LIMIT 1", &[])?.pop())
}

/// The checkpoint of `size`, if one was made.
pub fn at(store: &Store, size: u64) -> Result<Option<CheckpointRow>> {
    Ok(checkpoint_rows(store, "WHERE size = ?", &[&(size as i64)])?.pop())
}

/// The newest sealed checkpoint.
pub fn latest_sealed(store: &Store) -> Result<Option<CheckpointRow>> {
    Ok(checkpoint_rows(store, "WHERE sealed ORDER BY size DESC LIMIT 1", &[])?.pop())
}

/// The newest checkpoint with at least `quorum` witness cosignatures (the newest of all when
/// `quorum` is 0): the one the server publishes.
pub fn published(store: &Store, quorum: usize) -> Result<Option<CheckpointRow>> {
    if quorum == 0 {
        return latest(store);
    }
    let size: Option<i64> = store.txn(|c| {
        Ok(c.query_row("SELECT max(size) FROM (SELECT size FROM log_cosignatures GROUP BY size HAVING count(*) >= ?) t", params![quorum as i64], |r| r.get(0)).optional()?.flatten())
    })?;
    match size {
        Some(s) => at(store, s as u64),
        None => Ok(None),
    }
}

/// Checkpoints made in `[from_ms, to_ms]`, oldest first (at most `limit`).
pub fn between(store: &Store, from_ms: u64, to_ms: u64, limit: usize) -> Result<Vec<CheckpointRow>> {
    checkpoint_rows(store, "WHERE at_ms BETWEEN ? AND ? ORDER BY size LIMIT ?", &[&(from_ms as i64), &(to_ms as i64), &(limit as i64)])
}

/// Make a checkpoint of the tree as it is now, unless the newest one already has this size
/// (and is sealed, when `seal`). Returns the new or newly sealed checkpoint.
pub fn checkpoint(store: &Store, ledger: &Ledger, seal: bool) -> Result<Option<CheckpointRow>> {
    let (size, root) = store.txn(|c| {
        let n = size(c)?;
        Ok((n, if n == 0 { None } else { Some(root_at(c, n)?) }))
    })?;
    let Some(root) = root else { return Ok(None) };
    if let Some(l) = latest(store)? {
        // Another thread (or node) checkpointed a larger tree meanwhile: nothing to add.
        if l.size > size || (l.size == size && (l.sealed || !seal)) {
            return Ok(None);
        }
    }
    let text = note::Checkpoint { origin: ledger.origin().to_string(), size, root, extensions: vec![] }.body();
    let note = Note { signatures: ledger.sign_checkpoint(&text, seal)?, text }.render();
    let now = crate::auth::now_ms() as i64;
    store.txn_retry(|c| {
        let existing: Option<bool> = c.query_row("SELECT sealed FROM log_checkpoints WHERE size = ?", params![size as i64], |r| r.get(0)).optional()?;
        match existing {
            None => {
                c.execute(
                    "INSERT INTO log_checkpoints (size, root, at_ms, sealed, sealed_at_ms, note, origin, kid) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    params![size as i64, alephgrid_auth::hex(&root), now, seal, if seal { Some(now) } else { None }, note, ledger.origin(), ledger.log_kid()],
                )?;
            }
            Some(false) if seal => {
                c.execute("UPDATE log_checkpoints SET sealed = true, sealed_at_ms = ?, note = ? WHERE size = ?", params![now, note, size as i64])?;
            }
            Some(_) => {}
        }
        Ok(())
    })?;
    at(store, size)
}

/// Whether the next checkpoint should be sealed: none is yet, or the last seal is older than
/// `every`.
pub fn seal_due(store: &Store, every: Duration) -> Result<bool> {
    let last: Option<i64> = store.txn(|c| Ok(c.query_row("SELECT max(sealed_at_ms) FROM log_checkpoints WHERE sealed", [], |r| r.get(0)).optional()?.flatten()))?;
    Ok(last.is_none_or(|t| crate::auth::now_ms().saturating_sub(t as u64) >= every.as_millis() as u64))
}

/// The log's origin: `--log-origin`, else the one recorded at first start, else one made from
/// the public address (`grid.example.com/receipts`) or the checkpoint key. Recorded in the
/// control database so it does not change when the address does (witnesses know the log by
/// it).
pub fn resolve_origin(store: &Store, configured: Option<&str>, public_url: Option<&str>, fallback: &str) -> Result<String> {
    let stored = store.setting("log.origin")?;
    let origin = match (configured, &stored) {
        (Some(o), _) => o.trim().to_string(),
        (None, Some(s)) => s.clone(),
        (None, None) => match public_url.and_then(|u| u.split_once("://").map(|(_, rest)| rest.trim_end_matches('/').to_string())).filter(|h| !h.is_empty()) {
            Some(host) => format!("{host}/receipts"),
            None => fallback.to_string(),
        },
    };
    if !note::valid_name(&origin) {
        bail!("the log origin {origin:?} must have no spaces and no +");
    }
    if stored.as_deref() != Some(origin.as_str()) {
        if let Some(old) = &stored {
            tracing::warn!("the receipt log's origin changes from {old} to {origin}; witnesses must be told the new name");
        }
        store.txn(|c| Store::set_setting(c, "log.origin", &origin))?;
    }
    Ok(origin)
}

/// Make checkpoints (sealed ones on schedule), push them to witnesses and anchors, until
/// shutdown.
pub fn start(state: &Shared) -> Option<tokio::task::JoinHandle<()>> {
    use std::sync::atomic::Ordering;
    let every = state.config.checkpoint_every;
    if every.is_zero() || state.auth.ledger.is_none() {
        return None;
    }
    let s = state.clone();
    Some(tokio::spawn(async move {
        loop {
            let until = std::time::Instant::now() + every;
            while std::time::Instant::now() < until {
                if s.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(until.saturating_duration_since(std::time::Instant::now()).min(Duration::from_secs(2))).await;
            }
            let st = s.clone();
            let made = tokio::task::spawn_blocking(move || -> Result<Option<CheckpointRow>> {
                let ledger = st.auth.ledger.as_ref().ok_or_else(|| anyhow!("no ledger"))?;
                let seal = seal_due(&st.auth.store, st.config.seal_every)?;
                checkpoint(&st.auth.store, ledger, seal)
            })
            .await;
            match made {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => tracing::warn!("making a checkpoint of the receipt log: {e:#}"),
                Err(e) => tracing::warn!("making a checkpoint of the receipt log stopped: {e}"),
            }
            keep_going("sending a checkpoint to witnesses and anchors", after_checkpoint(&s)).await;
        }
    }))
}

/// Run one round of a scheduled task. A panic in it (these rounds read other servers' answers)
/// is logged and ends the round, not the task.
async fn keep_going(what: &str, round: impl std::future::Future<Output = ()>) {
    use futures_util::FutureExt;
    if std::panic::AssertUnwindSafe(round).catch_unwind().await.is_err() {
        tracing::error!("{what} stopped at an error in the program; it is tried again at the next checkpoint");
    }
}

/// What runs after each checkpoint tick: witnesses and public anchors.
async fn after_checkpoint(state: &Shared) {
    crate::governance::witness::push_all(state).await;
    crate::governance::anchors::run(state).await;
}

/// The proof bundle of receipt `seq`: the receipt, its leaf, a checkpoint that includes it and
/// the inclusion proof, with the keys to check them. `alephgrid receipts verify-proof` checks
/// it offline. Made against the newest published (witnessed) checkpoint that includes the
/// receipt, else the newest checkpoint, else one made now.
pub fn receipt_bundle(state: &Shared, seq: u64) -> Result<Value> {
    let ledger = state.auth.ledger.as_ref().ok_or_else(|| crate::auth::not_found("this server keeps no receipts"))?;
    let store = &state.auth.store;
    let r = crate::governance::ledger::entries(store, seq.saturating_sub(1), 1)?.into_iter().find(|r| r.seq == seq).ok_or_else(|| crate::auth::not_found("no such receipt"))?;
    let quorum = state.config.witness_quorum;
    let cp = match published(store, quorum)?.filter(|c| c.size >= seq) {
        Some(c) => c,
        None => match latest(store)?.filter(|c| c.size >= seq) {
            Some(c) => c,
            None => {
                checkpoint(store, ledger, false)?;
                latest(store)?.filter(|c| c.size >= seq).ok_or_else(|| anyhow!("no checkpoint includes receipt {seq} yet"))?
            }
        },
    };
    let leaf = leaf_entry(&r);
    let proof = store.txn(|c| inclusion(c, seq - 1, cp.size))?;
    let witnesses: Vec<String> = state.config.witnesses.iter().map(|w| w.key.clone()).collect();
    let witnessed = quorum > 0 && cp.cosignatures.len() >= quorum;
    let mut bundle = json!({
        "format": "alephgrid-receipt-proof",
        "version": 1,
        "receipt": r,
        "leaf": leaf,
        "leaf_index": seq - 1,
        "checkpoint": cp.with_cosignatures(),
        "checkpoint_size": cp.size,
        "checkpoint_at_ms": cp.at_ms,
        "sealed": cp.sealed,
        "witnessed": witnessed,
        "witness_quorum": quorum,
        "inclusion": b64s(&proof),
        "keys": { "receipts": ledger.public(), "log": ledger.log_public(), "witnesses": witnesses },
        "how_to_verify": "alephgrid receipts verify-proof <this file> --log-key <the verifier key at /.well-known/alephgrid/log.pub>",
    });
    extend_bundle(state, ledger, &r, &cp, &proof, &mut bundle)?;
    Ok(bundle)
}

/// The content type of a receipt as a COSE signed statement's payload.
pub const RECEIPT_CTY: &str = "application/vnd.alephgrid.receipt+json";
/// The content type of a checkpoint as a COSE_Sign1 payload.
pub const CHECKPOINT_CTY: &str = "text/x.tlog.checkpoint";

/// What a receipt's COSE signed statement carries: the receipt without its signatures, as
/// canonical JSON (the signatures are COSE's own).
pub fn receipt_document(r: &Receipt) -> String {
    json!({ "actor": r.actor, "at_ms": r.at_ms, "body": r.body, "hash": r.hash, "kind": r.kind, "prev": r.prev, "seq": r.seq, "space_id": r.space_id, "workbook": r.workbook }).to_string()
}

/// A checkpoint's text as COSE_Sign1 messages (Ed25519 and ML-DSA-65, the checkpoint key).
pub fn checkpoint_cose(ledger: &Ledger, text: &str) -> Result<Vec<Value>> {
    use alephgrid_auth::cbor::Value as C;
    use alephgrid_auth::cose;
    let mut out = Vec::new();
    for (key, kid) in ledger.log_cose() {
        let protected = vec![
            (C::int(cose::H_CTY), C::text(CHECKPOINT_CTY)),
            (C::int(cose::H_KID), C::Bytes(kid.as_bytes().to_vec())),
            (C::int(cose::H_CWT), C::Map(vec![(C::int(cose::CWT_ISS), C::text(ledger.origin()))])),
        ];
        let m = cose::Sign1::sign(&key, protected, vec![], text.as_bytes(), false)?;
        out.push(json!({ "alg": key.alg(), "kid": kid, "cose": merkle::b64(&m.encode()) }));
    }
    Ok(out)
}

/// Later parts of a proof bundle: the COSE forms (RFC 9052, shaped as RFC 9943 SCITT signed
/// statements and receipts), and the public anchors of a sealed checkpoint that covers it.
fn extend_bundle(state: &Shared, ledger: &Ledger, r: &Receipt, cp: &CheckpointRow, proof: &[Hash], bundle: &mut Value) -> Result<()> {
    use alephgrid_auth::cose;
    let sub = format!("receipt/{}", r.seq);
    let doc = receipt_document(r);
    let mut statements = Vec::new();
    for (key, kid) in ledger.receipt_cose() {
        let s = cose::statement(&key, kid, ledger.origin(), &sub, RECEIPT_CTY, doc.as_bytes())?;
        statements.push(json!({ "alg": key.alg(), "kid": kid, "cose": merkle::b64(&s.encode()) }));
    }
    let root = cp.root_hash()?;
    let now = crate::auth::now_ms() / 1000;
    let mut receipts = Vec::new();
    for (key, kid) in ledger.log_cose() {
        let m = cose::inclusion_receipt(&key, kid, ledger.origin(), cp.size, r.seq - 1, proof, &root, now)?;
        receipts.push(json!({ "alg": key.alg(), "kid": kid, "cose": merkle::b64(&m.encode()) }));
    }
    let text = Note::parse(&cp.note)?.text;
    bundle["cose"] = json!({
        "statements": statements,
        "receipts": receipts,
        "checkpoint": checkpoint_cose(ledger, &text)?,
        "statement_payload": "the receipt without its signatures, canonical JSON (keys sorted)",
        "leaf_hash": alephgrid_auth::hex(&merkle::leaf_hash(leaf_entry(r).as_bytes())),
    });
    // A sealed checkpoint that covers the receipt, with its anchors and the inclusion proof
    // against it: it stays verifiable for the long term (SLH-DSA, ML-DSA-65, public anchors).
    let sealed: Option<CheckpointRow> = checkpoint_rows(&state.auth.store, "WHERE sealed AND size >= ? ORDER BY size LIMIT 1", &[&(r.seq as i64)])?.pop();
    if let Some(s) = sealed {
        let p = state.auth.store.txn(|c| inclusion(c, r.seq - 1, s.size))?;
        let anchors: Vec<Value> = crate::governance::anchors::list(state, Some(s.size), 20)?
            .into_iter()
            .filter(|a| a.state != "failed")
            .map(|a| json!({ "kind": a.kind, "service": a.service, "state": a.state, "digest": a.digest, "proof": a.proof, "detail": a.detail }))
            .collect();
        bundle["sealed"] = json!({ "checkpoint": s.with_cosignatures(), "inclusion": b64s(&p), "anchors": anchors });
    }
    Ok(())
}

/// Check the COSE forms of a bundle: each signed statement (by the receipt keys) carries this
/// receipt, each COSE receipt (by the checkpoint keys) proves its leaf into this checkpoint's
/// tree. Returns how many COSE signatures were checked.
fn verify_cose(b: &Value, r: &Receipt, cp: &note::Checkpoint, receipts: &Value, log: &Value) -> Result<usize> {
    use alephgrid_auth::cose;
    let mut n = 0;
    let doc = receipt_document(r);
    let key_for = |kid: &str, docs: &[&Value]| -> Option<Vec<u8>> {
        for d in docs {
            for k in [&d["ed25519"], *d, &d["pq"], &d["slh"]] {
                if k["kid"].as_str() == Some(kid) {
                    return alephgrid_auth::unhex(k["public_key"].as_str()?);
                }
            }
        }
        None
    };
    let rdocs: Vec<&Value> = std::iter::once(receipts).chain(receipts["previous"].as_array().into_iter().flatten()).collect();
    let ldocs: Vec<&Value> = std::iter::once(log).chain(log["previous"].as_array().into_iter().flatten()).collect();
    for s in b["cose"]["statements"].as_array().into_iter().flatten() {
        let m = cose::Sign1::decode(&base64_bytes(s["cose"].as_str().unwrap_or(""))?)?;
        let kid = String::from_utf8(m.kid().unwrap_or_default()).unwrap_or_default();
        let pk = key_for(&kid, &rdocs).ok_or_else(|| anyhow!("a COSE statement is signed by unknown key {kid}"))?;
        m.verify(&pk, None)?;
        if m.payload.as_deref() != Some(doc.as_bytes()) {
            bail!("a COSE statement carries another receipt");
        }
        n += 1;
    }
    let leaf = merkle::leaf_hash(leaf_entry(r).as_bytes());
    for s in b["cose"]["receipts"].as_array().into_iter().flatten() {
        let m = cose::Sign1::decode(&base64_bytes(s["cose"].as_str().unwrap_or(""))?)?;
        let kid = String::from_utf8(m.kid().unwrap_or_default()).unwrap_or_default();
        let pk = key_for(&kid, &ldocs).ok_or_else(|| anyhow!("a COSE receipt is signed by unknown key {kid}"))?;
        let (size, index, root) = cose::verify_inclusion_receipt(&m, &leaf, &pk)?;
        if size != cp.size || index != r.seq - 1 || root != cp.root {
            bail!("a COSE receipt proves another tree or entry");
        }
        n += 1;
    }
    Ok(n)
}

fn base64_bytes(s: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|_| anyhow!("not base64"))
}

/// What [`verify_bundle`] checked.
#[derive(Debug, Default, Serialize)]
pub struct BundleReport {
    pub seq: u64,
    pub checkpoint_size: u64,
    pub origin: String,
    pub receipt_signatures: usize,
    pub log_signature: bool,
    pub cosignatures: usize,
    /// COSE signed statements and receipts checked.
    pub cose_signatures: usize,
    /// The sealed checkpoint the receipt was also proved into (its long-term signatures checked).
    pub sealed: Option<u64>,
    /// What each public anchor of that checkpoint attests.
    pub anchors: Vec<Value>,
    pub notes: Vec<String>,
}

/// Keys a verifier trusts: given on the command line, else taken from the bundle (and then
/// only as good as the bundle).
#[derive(Default)]
pub struct Trusted {
    pub receipts: Option<Value>,
    pub log_key: Option<String>,
    pub witness_keys: Vec<String>,
}

/// Check a proof bundle offline: the receipt's hash and signatures, its leaf, the inclusion
/// proof against the checkpoint's root, the checkpoint's signature by the log key, and each
/// cosignature by a known witness key.
pub fn verify_bundle(b: &Value, trusted: &Trusted) -> Result<BundleReport> {
    let mut report = BundleReport::default();
    if b["format"] != "alephgrid-receipt-proof" {
        bail!("not a receipt proof bundle");
    }
    let r: Receipt = serde_json::from_value(b["receipt"].clone()).context("the bundle's receipt")?;
    report.seq = r.seq;
    if crate::governance::ledger::entry_hash(&r.prev, &r.body) != r.hash {
        bail!("the receipt's contents do not match its hash");
    }
    let keys = trusted.receipts.clone().unwrap_or_else(|| b["keys"]["receipts"].clone());
    let ring = crate::governance::ledger::Keyring::from_doc(&keys)?;
    report.receipt_signatures = ring.verify_receipt(&r)?;
    let leaf = leaf_entry(&r);
    if b["leaf"].as_str() != Some(leaf.as_str()) {
        bail!("the bundle's leaf is not the receipt's leaf");
    }
    let note_text = b["checkpoint"].as_str().ok_or_else(|| anyhow!("the bundle has no checkpoint"))?;
    let note = Note::parse(note_text)?;
    let cp = note::Checkpoint::parse(&note.text)?;
    report.checkpoint_size = cp.size;
    report.origin = cp.origin.clone();
    let proof: Vec<Hash> = b["inclusion"].as_array().ok_or_else(|| anyhow!("the bundle has no inclusion proof"))?.iter().map(|h| merkle::unb64_hash(h.as_str().unwrap_or(""))).collect::<Result<_>>()?;
    if !merkle::verify_inclusion(&merkle::leaf_hash(leaf.as_bytes()), r.seq - 1, cp.size, &proof, &cp.root) {
        bail!("the inclusion proof does not lead to the checkpoint's root");
    }
    let log_key = match &trusted.log_key {
        Some(k) => k.clone(),
        None => {
            report.notes.push("checked with the log key inside the bundle; pass --log-key with the key the server publishes to trust it".into());
            b["keys"]["log"]["verifier_key"].as_str().unwrap_or("").to_string()
        }
    };
    let v = note::NoteVerifier::parse(&log_key).context("the log's verifier key")?;
    if v.name != cp.origin {
        bail!("the checkpoint is from log {:?}, the key is for {:?}", cp.origin, v.name);
    }
    report.log_signature = v.verify_note(&note).is_some();
    if !report.log_signature {
        bail!("the checkpoint's signature does not verify with the log key");
    }
    let witness_keys: Vec<String> = if trusted.witness_keys.is_empty() { b["keys"]["witnesses"].as_array().cloned().unwrap_or_default().iter().filter_map(|w| w.as_str().map(str::to_string)).collect() } else { trusted.witness_keys.clone() };
    for w in witness_keys {
        match note::NoteVerifier::parse(&w) {
            Ok(v) if v.verify_note(&note).is_some() => report.cosignatures += 1,
            Ok(v) => report.notes.push(format!("no valid cosignature from witness {}", v.name)),
            Err(e) => report.notes.push(format!("witness key {w:?}: {e:#}")),
        }
    }
    let log_doc = b["keys"]["log"].clone();
    if log_doc["ed25519"]["public_key"].as_str().is_some_and(|pk| !log_key.contains(&merkle::b64(&[&[1u8][..], &alephgrid_auth::unhex(pk).unwrap_or_default()].concat()))) {
        report.notes.push("the bundle's log key document is not the log key given; its post-quantum keys are not trusted".into());
    }
    if b.get("cose").is_some_and(Value::is_object) {
        report.cose_signatures = verify_cose(b, &r, &cp, &keys, &log_doc)?;
    }
    if let Some(s) = b.get("sealed").filter(|s| s.is_object()) {
        let sn = Note::parse(s["checkpoint"].as_str().unwrap_or(""))?;
        let scp = note::Checkpoint::parse(&sn.text)?;
        let sp: Vec<Hash> = s["inclusion"].as_array().into_iter().flatten().map(|h| merkle::unb64_hash(h.as_str().unwrap_or(""))).collect::<Result<_>>()?;
        if !merkle::verify_inclusion(&merkle::leaf_hash(leaf.as_bytes()), r.seq - 1, scp.size, &sp, &scp.root) {
            bail!("the inclusion proof into sealed checkpoint {} fails", scp.size);
        }
        if v.verify_note(&sn).is_none() {
            bail!("sealed checkpoint {} is not signed by the log key", scp.size);
        }
        crate::governance::selfcheck::verify_checkpoint(&sn, &log_doc, true)?;
        report.sealed = Some(scp.size);
        for a in s["anchors"].as_array().into_iter().flatten() {
            let kind = a["kind"].as_str().unwrap_or("");
            match a["proof"].as_str().map(|p| crate::governance::anchors::check(kind, &sn.text, p)) {
                Some(Ok(what)) => report.anchors.push(json!({ "kind": kind, "service": a["service"], "attests": what })),
                Some(Err(e)) => bail!("the {kind} anchor of sealed checkpoint {}: {e:#}", scp.size),
                None => report.notes.push(format!("the {kind} anchor at {} holds no proof yet", a["service"])),
            }
        }
    }
    Ok(report)
}

/// The path of a tile: `<L>/<N>[.p/<W>]` or `entries/<N>[.p/<W>]` (C2SP tlog-tiles), with
/// `N` split into three-digit parts, all but the last prefixed `x`. `(level, None for
/// entries, index, width)`.
pub fn parse_tile(path: &str) -> Option<(Option<u32>, u64, u64)> {
    let mut parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 {
        return None;
    }
    let level = match parts.remove(0) {
        "entries" => None,
        l if !l.is_empty() && l.len() <= 2 && l.bytes().all(|b| b.is_ascii_digit()) => Some(l.parse::<u32>().ok()?),
        _ => return None,
    };
    let mut width = TILE_WIDTH;
    if parts.len() >= 2 && parts[parts.len() - 2].ends_with(".p") {
        let w: u64 = parts.pop()?.parse().ok()?;
        if !(1..TILE_WIDTH).contains(&w) {
            return None;
        }
        width = w;
        let last = parts.len() - 1;
        parts[last] = parts[last].strip_suffix(".p")?;
    }
    let mut index: u64 = 0;
    let n = parts.len();
    for (i, p) in parts.iter().enumerate() {
        let digits = if i + 1 < n { p.strip_prefix('x')? } else { p };
        if digits.len() != 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        index = index.checked_mul(1000)?.checked_add(digits.parse::<u64>().ok()?)?;
    }
    Some((level, index, width))
}

/// HTTP: checkpoints, tiles, proofs and the keys, readable without signing in (they hold
/// hashes, sizes and signatures, never what a receipt says); entry bundles for instance
/// admins; proof bundles for whoever may see the change.
pub mod routes {
    use super::*;
    use axum::extract::{Path, Query, State};
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::{Extension, Json};
    use serde::Deserialize;

    use crate::auth::{Cap, Principal};
    use crate::http::{blocking, ApiError, ApiResult};

    fn text(body: String, cache: &'static str) -> Response {
        ([(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, cache)], body).into_response()
    }

    /// `GET /log/checkpoint`: the published checkpoint (signed note, with its cosignatures).
    pub async fn checkpoint(State(state): State<Shared>) -> ApiResult<Response> {
        let s = state.clone();
        let cp = blocking(move || published(&s.auth.store, s.config.witness_quorum)).await?;
        match cp {
            Some(c) => Ok(text(c.with_cosignatures(), "no-cache")),
            None => Err(ApiError::new(StatusCode::NOT_FOUND, "no checkpoint is published yet")),
        }
    }

    /// `GET /log/tile/{*path}`: a hash tile, or (instance admins) an entry bundle.
    pub async fn tile(State(state): State<Shared>, headers: HeaderMap, Path(path): Path<String>) -> ApiResult<Response> {
        let (level, index, width) = parse_tile(&path).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no such tile"))?;
        let s = state.clone();
        let body = blocking(move || -> Result<Vec<u8>> {
            let lo = index.checked_mul(TILE_WIDTH).ok_or_else(|| crate::auth::not_found("no such tile"))?;
            let hi = lo + width;
            match level {
                Some(l) => {
                    let rows: Vec<(i64, String)> = s.auth.store.txn(|c| {
                        let mut st = c.prepare("SELECT idx, hash FROM log_nodes WHERE lvl = ? AND idx >= ? AND idx < ? ORDER BY idx")?;
                        let rows = st.query_map(params![(l * 8) as i32, lo as i64, hi as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
                        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
                    })?;
                    if rows.len() as u64 != width {
                        bail!(crate::auth::not_found("no such tile"));
                    }
                    let mut out = Vec::with_capacity(width as usize * 32);
                    for (_, h) in rows {
                        out.extend_from_slice(&merkle::unhex_hash(&h)?);
                    }
                    Ok(out)
                }
                None => {
                    // Entries say who did what: instance admins only; others see nothing here.
                    let p = s.auth.authenticate(&headers).map_err(|_| crate::auth::not_found("no such tile"))?;
                    if !p.is_instance_admin() {
                        bail!(crate::auth::not_found("no such tile"));
                    }
                    let entries = crate::governance::ledger::entries(&s.auth.store, lo, width as usize)?;
                    if entries.len() as u64 != width || entries.first().map(|e| e.seq) != Some(lo + 1) {
                        bail!(crate::auth::not_found("no such tile"));
                    }
                    let mut out = Vec::new();
                    for e in &entries {
                        let leaf = leaf_entry(e);
                        out.extend_from_slice(&(leaf.len() as u16).to_be_bytes());
                        out.extend_from_slice(leaf.as_bytes());
                    }
                    Ok(out)
                }
            }
        })
        .await?;
        let cache = if level.is_some() { "public, max-age=31536000, immutable" } else { "private, no-store" };
        Ok(([(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, cache)], body).into_response())
    }

    #[derive(Deserialize)]
    pub struct InclusionQuery {
        index: u64,
        size: u64,
    }

    /// `GET /log/proof/inclusion?index=&size=`: leaf `index` in the tree of `size`.
    pub async fn inclusion(State(state): State<Shared>, Query(q): Query<InclusionQuery>) -> ApiResult<Json<Value>> {
        let out = blocking(move || {
            state.auth.store.txn(|c| {
                if q.size > size(c)? || q.index >= q.size {
                    bail!(crate::auth::bad_request("the tree is not that large"));
                }
                let proof = super::inclusion(c, q.index, q.size)?;
                Ok(json!({ "index": q.index, "size": q.size, "root": merkle::b64(&root_at(c, q.size)?), "proof": b64s(&proof) }))
            })
        })
        .await?;
        Ok(Json(out))
    }

    #[derive(Deserialize)]
    pub struct ConsistencyQuery {
        old: u64,
        new: u64,
    }

    /// `GET /log/proof/consistency?old=&new=`: the tree of `old` is a prefix of the tree of `new`.
    pub async fn consistency(State(state): State<Shared>, Query(q): Query<ConsistencyQuery>) -> ApiResult<Json<Value>> {
        let out = blocking(move || {
            state.auth.store.txn(|c| {
                if q.new > size(c)? || q.old > q.new {
                    bail!(crate::auth::bad_request("the tree is not that large"));
                }
                let proof = super::consistency(c, q.old, q.new)?;
                Ok(json!({ "old": q.old, "new": q.new, "old_root": merkle::b64(&root_at(c, q.old)?), "new_root": merkle::b64(&root_at(c, q.new)?), "proof": b64s(&proof) }))
            })
        })
        .await?;
        Ok(Json(out))
    }

    /// `GET /.well-known/alephgrid/log.pub`: the checkpoint keys.
    pub async fn log_pub(State(state): State<Shared>) -> ApiResult<Json<Value>> {
        let l = state.auth.ledger.as_ref().ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "no receipt ledger"))?;
        let mut v = l.log_public();
        v["witnesses"] = json!(state.config.witnesses.iter().map(|w| &w.key).collect::<Vec<_>>());
        v["witness_quorum"] = json!(state.config.witness_quorum);
        Ok(Json(v))
    }

    fn attachment(name: String, v: &Value) -> Response {
        let mut res = (StatusCode::OK, Json(v.clone())).into_response();
        if let Ok(h) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, h);
        }
        res.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
        res
    }

    #[derive(Deserialize)]
    pub struct WhichQuery {
        #[serde(default)]
        which: Option<String>,
    }

    /// `GET /api/workbooks/{id}/changesets/{changeset}/receipt?which=change|revert`: the proof
    /// bundle of a change's receipt (or of its revert), for whoever may see the change.
    pub async fn changeset_receipt(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, cs)): Path<(String, String)>, Query(q): Query<WhichQuery>) -> ApiResult<Response> {
        let revert = q.which.as_deref() == Some("revert");
        let bundle = blocking(move || {
            state.require_workbook(&p, &id, Cap::View)?;
            let found = if revert {
                crate::governance::ledger::changeset_receipt(&state.auth.store, &id, &cs, "decision", Some("\"state\":\"reverted\""))?
            } else {
                crate::governance::ledger::changeset_receipt(&state.auth.store, &id, &cs, "change", None)?
            };
            let (seq, _, _) = found.ok_or_else(|| crate::auth::not_found("this change has no receipt"))?;
            receipt_bundle(&state, seq)
        })
        .await?;
        let seq = bundle["receipt"]["seq"].as_u64().unwrap_or(0);
        Ok(attachment(format!("alephgrid-receipt-{seq}.json"), &bundle))
    }

    /// `GET /api/admin/receipts/{seq}/proof` (instance admins): the proof bundle of any receipt.
    pub async fn admin_receipt(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(seq): Path<u64>) -> ApiResult<Response> {
        let bundle = blocking(move || {
            state.auth.require_instance_admin(&p)?;
            receipt_bundle(&state, seq)
        })
        .await?;
        Ok(attachment(format!("alephgrid-receipt-{seq}.json"), &bundle))
    }

    /// `GET /api/admin/log` (instance admins): the log, its checkpoints, witnesses, anchors,
    /// keys and the last self-verification.
    pub async fn status(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
        let out = blocking(move || {
            state.auth.require_instance_admin(&p)?;
            super::status(&state)
        })
        .await?;
        Ok(Json(out))
    }
}

/// What Administration shows about the receipt log.
pub fn status(state: &Shared) -> Result<Value> {
    let store = &state.auth.store;
    let ledger = state.auth.ledger.as_ref().ok_or_else(|| anyhow!("this server keeps no receipts"))?;
    let tree = store.txn(size)?;
    let latest = latest(store)?;
    let published = published(store, state.config.witness_quorum)?;
    let sealed = latest_sealed(store)?;
    let mut v = json!({
        "origin": ledger.origin(),
        "size": tree,
        "latest": latest,
        "published_size": published.as_ref().map(|c| c.size),
        "sealed": sealed.as_ref().map(|c| json!({ "size": c.size, "at_ms": c.at_ms })),
        "checkpoint_seconds": state.config.checkpoint_every.as_secs(),
        "seal_minutes": state.config.seal_every.as_secs() / 60,
        "witness_quorum": state.config.witness_quorum,
        "keys": {
            "receipts": ledger.kid(), "receipts_pq": ledger.pq_kid(), "checkpoints": ledger.log_kid(), "evidence": ledger.evidence_kid(), "root": ledger.root_kid(),
            "verifier_key": ledger.log_verifier_key(),
        },
    });
    extend_status(state, &mut v)?;
    Ok(v)
}

/// Later parts of the status (witnesses, anchors, self-verification).
fn extend_status(state: &Shared, v: &mut Value) -> Result<()> {
    v["witnesses"] = crate::governance::witness::status(state)?;
    v["anchors"] = crate::governance::anchors::status(state)?;
    v["verification"] = json!({ "health": crate::governance::selfcheck::health(state), "every_seconds": state.config.verify_every.map(|d| d.as_secs()), "last": crate::governance::selfcheck::last(state) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever one round meets, the loop goes on to the next.
    #[tokio::test]
    async fn a_panic_ends_one_round_and_not_the_task() {
        let mut rounds = 0;
        for bad in [true, false] {
            keep_going("a round", async {
                rounds += 1;
                if bad {
                    panic!("a bad answer");
                }
            })
            .await;
        }
        assert_eq!(rounds, 2);
    }

    #[test]
    fn v2_leaves_hide_the_ids_and_v1_leaves_stay_as_written() {
        // v1: the text earlier versions hashed, byte for byte, so old trees still verify.
        let v1 = leaf_entry_of(3, 1_700_000_000_000, "change", Some("sp1"), Some("wb1"), "user:u1", "ab", None);
        assert_eq!(v1, r#"{"actor":"user:u1","at_ms":1700000000000,"hash":"ab","kind":"change","seq":3,"space_id":"sp1","type":"alephgrid-receipt/v1","workbook":"wb1"}"#);
        // v2: no ids, only their fingerprint under the salt.
        let salt = "00112233445566778899aabbccddeeff";
        let v2 = leaf_entry_of(3, 1_700_000_000_000, "change", Some("sp1"), Some("wb1"), "user:u1", "ab", Some(salt));
        for id in ["user:u1", "sp1", "wb1", salt] {
            assert!(!v2.contains(id), "{id} in {v2}");
        }
        let ids = leaf_ids(salt, Some("sp1"), Some("wb1"), "user:u1");
        assert_eq!(v2, format!(r#"{{"at_ms":1700000000000,"hash":"ab","ids":"{ids}","kind":"change","seq":3,"type":"alephgrid-receipt/v2"}}"#));
        // Each id, and the salt, changes the fingerprint.
        assert_ne!(ids, leaf_ids(salt, Some("sp1"), Some("wb1"), "user:u2"));
        assert_ne!(ids, leaf_ids(salt, Some("sp2"), Some("wb1"), "user:u1"));
        assert_ne!(ids, leaf_ids(salt, Some("sp1"), None, "user:u1"));
        assert_ne!(ids, leaf_ids("ffeeddccbbaa99887766554433221100", Some("sp1"), Some("wb1"), "user:u1"));
    }

    #[test]
    fn tile_paths_parse_as_c2sp_writes_them() {
        assert_eq!(parse_tile("0/000"), Some((Some(0), 0, 256)));
        assert_eq!(parse_tile("0/x001/x234/067"), Some((Some(0), 1_234_067, 256)));
        assert_eq!(parse_tile("1/x001/067.p/8"), Some((Some(1), 1067, 8)));
        assert_eq!(parse_tile("entries/x001/234.p/255"), Some((None, 1234, 255)));
        assert_eq!(parse_tile("0/1234"), None);
        assert_eq!(parse_tile("0/001/234"), None, "only the last part has no x");
        assert_eq!(parse_tile("0/000.p/256"), None, "a partial tile is narrower than 256");
        assert_eq!(parse_tile("0/000.p/0"), None);
        assert_eq!(parse_tile("a/000"), None);
    }

    #[test]
    fn the_log_follows_the_chain_and_proves_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join(".control");
        std::fs::create_dir_all(&control).unwrap();
        let store = Store::open(&control.join("control.duckdb")).unwrap();
        let mut ledger = Ledger::open(&control).unwrap();
        ledger.set_origin("example.com/receipts".into());
        for i in 0..11 {
            ledger.append(&store, "change", Some("s"), Some("w"), "user:x", &json!({ "i": i })).unwrap();
        }
        let all = crate::governance::ledger::entries(&store, 0, 100).unwrap();
        let mut b = merkle::Builder::new();
        for r in &all {
            b.push(leaf_entry(r).as_bytes());
        }
        let cp = checkpoint(&store, &ledger, false).unwrap().unwrap();
        assert_eq!(cp.size, 11);
        assert_eq!(cp.root_hash().unwrap(), b.root(), "the stored tree matches one rebuilt from the receipts");
        let note = Note::parse(&cp.note).unwrap();
        let v = note::NoteVerifier::parse(&ledger.log_verifier_key()).unwrap();
        assert!(v.verify_note(&note).is_some());
        assert!(checkpoint(&store, &ledger, false).unwrap().is_none(), "nothing new");
        let sealed = checkpoint(&store, &ledger, true).unwrap().unwrap();
        assert!(sealed.sealed && Note::parse(&sealed.note).unwrap().signatures.len() == 3);
        for r in &all {
            let proof = store.txn(|c| inclusion(c, r.seq - 1, 11)).unwrap();
            assert!(merkle::verify_inclusion(&merkle::leaf_hash(leaf_entry(r).as_bytes()), r.seq - 1, 11, &proof, &b.root()));
        }
        ledger.append(&store, "read", None, None, "agent:a", &json!({})).unwrap();
        let newer = checkpoint(&store, &ledger, false).unwrap().unwrap();
        let proof = store.txn(|c| consistency(c, 11, 12)).unwrap();
        assert!(merkle::verify_consistency(11, 12, &cp.root_hash().unwrap(), &newer.root_hash().unwrap(), &proof));
        let range = store.txn(|c| range(c, 3, 7, 12)).unwrap();
        let all = crate::governance::ledger::entries(&store, 0, 100).unwrap();
        assert_eq!(range.root(all[3..7].iter().map(|r| merkle::leaf_hash(leaf_entry(r).as_bytes()))).unwrap(), newer.root_hash().unwrap());
        // A log built later over an existing chain gives the same tree.
        store.txn(|c| Ok(c.execute_batch("DELETE FROM log_nodes")?)).unwrap();
        assert_eq!(catch_up(&store).unwrap(), 12);
        assert_eq!(store.txn(|c| root_at(c, 12)).unwrap(), newer.root_hash().unwrap());
    }
}
