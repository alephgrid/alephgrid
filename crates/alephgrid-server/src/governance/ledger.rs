//! The receipt ledger (docs/AGENT_ACCOUNTABILITY.md §4.6, backlog E3.9 and E5).
//!
//! An append-only `receipts` table in the control database. Each entry holds:
//! * `kind`: `read` (an agent's result), `change` (an applied changeset), `decision` (a
//!   rejection, withdrawal or revert);
//! * `body`: canonical JSON (keys sorted) of what happened: actor, the person it acts for,
//!   workbook, revisions, digests;
//! * `prev`: the hash of the previous entry, and `hash = SHA-256(prev "\n" body)`, so removing,
//!   reordering or editing any entry breaks the chain;
//! * `sig`: an Ed25519 signature over `hash` with the receipt key, named by `alg` and `kid`
//!   (crypto agility: verifiers accept only algorithms on their list, never fall back);
//! * `pq_sig`: an ML-DSA-65 signature over `hash` with the post-quantum receipt key
//!   (`pq_alg`, `pq_kid`; backlog EA.14.7). Entries written before it existed have none; the
//!   first dual-signed entry (a `pq_anchor` written at start) covers them through the chain.
//!
//! The receipt key (`.control/keys/receipts.key`, 0600) is separate from the master key: old
//! receipts must verify for years, and it may later move to a KMS or offline. Its public key
//! is served at `/.well-known/alephgrid/receipts.pub`. `alephgrid receipts verify` checks an
//! exported ledger offline; `alephgrid receipts export` writes JSONL or OpenLineage events.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, OptionalExt};
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::auth::Store;

/// The classical signature algorithm this version writes and accepts.
pub const ALG: &str = "ed25519";
/// The post-quantum algorithm written beside it.
pub const PQ_ALG: &str = alephgrid_auth::pq::ALG;
/// The ML-DSA context of receipt signatures.
const PQ_CONTEXT: &[u8] = b"alephgrid-receipt";

pub const DDL: &str = "
CREATE TABLE IF NOT EXISTS receipts(
    seq BIGINT PRIMARY KEY, at_ms BIGINT NOT NULL, kind VARCHAR NOT NULL, space_id VARCHAR, workbook VARCHAR,
    actor VARCHAR NOT NULL, body VARCHAR NOT NULL, prev VARCHAR NOT NULL, hash VARCHAR NOT NULL,
    alg VARCHAR NOT NULL, kid VARCHAR NOT NULL, sig VARCHAR NOT NULL);
";

/// One ledger entry, as stored and exported.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ts_rs::TS)]
pub struct Receipt {
    #[ts(type = "number")]
    pub seq: u64,
    #[ts(type = "number")]
    pub at_ms: u64,
    pub kind: String,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbook: Option<String>,
    pub actor: String,
    /// Canonical JSON of what happened.
    pub body: String,
    pub prev: String,
    pub hash: String,
    pub alg: String,
    pub kid: String,
    pub sig: String,
    /// The post-quantum signature over `hash`, on entries written since it existed.
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_alg: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_kid: Option<String>,
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_sig: Option<String>,
}

/// The hash of an entry: SHA-256 of `prev`, a newline and `body`.
pub fn entry_hash(prev: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    alephgrid_auth::hex(&h.finalize())
}

/// The receipt signing keys.
pub struct Ledger {
    key: SigningKey,
    kid: String,
    pq: alephgrid_auth::pq::PqKey,
    pq_kid: String,
}

fn pq_kid_of(public: &[u8]) -> String {
    format!("rcpt-pq-{}", &alephgrid_auth::hex(&Sha256::digest(public))[..12])
}

/// A 32-byte seed in `path`, made at first use.
fn read_seed(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    match std::fs::read(path) {
        Ok(b) if b.len() == 32 => {
            let mut s = Zeroizing::new([0u8; 32]);
            s.copy_from_slice(&b);
            Ok(s)
        }
        Ok(_) => bail!("{} must hold exactly 32 bytes", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_seed(path),
        Err(e) => Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
    }
}

fn kid_of(public: &VerifyingKey) -> String {
    format!("rcpt-{}", &alephgrid_auth::hex(&Sha256::digest(public.as_bytes()))[..12])
}

impl Ledger {
    /// The keys in `<control>/keys/receipts.key` (Ed25519) and `receipts.mldsa.key`
    /// (ML-DSA-65 seed), made at first start.
    pub fn open(control_dir: &Path) -> Result<Ledger> {
        let seed = read_seed(&control_dir.join("keys").join("receipts.key"))?;
        let key = SigningKey::from_bytes(&seed);
        let kid = kid_of(&key.verifying_key());
        let pq_seed = read_seed(&control_dir.join("keys").join("receipts.mldsa.key"))?;
        let pq = alephgrid_auth::pq::PqKey::from_seed(&pq_seed);
        let pq_kid = pq_kid_of(&pq.public());
        Ok(Ledger { key, kid, pq, pq_kid })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Hex Ed25519 signature of `data` with the receipt key (anchors sign the chain head).
    pub fn sign_hex(&self, data: &[u8]) -> String {
        alephgrid_auth::hex(&self.key.sign(data).to_bytes())
    }

    /// Hex ML-DSA-65 signature of `data` for `context` (anchors sign the chain head too).
    pub fn pq_sign_hex(&self, context: &[u8], data: &[u8]) -> Result<String> {
        Ok(alephgrid_auth::hex(&self.pq.sign(context, data)?))
    }

    pub fn pq_kid(&self) -> &str {
        &self.pq_kid
    }

    /// The public keys, as served at `/.well-known/alephgrid/receipts.pub`.
    pub fn public(&self) -> Value {
        json!({
            "alg": ALG, "kid": self.kid, "public_key": alephgrid_auth::hex(self.key.verifying_key().as_bytes()),
            "pq": { "alg": PQ_ALG, "kid": self.pq_kid, "public_key": alephgrid_auth::hex(&self.pq.public()) },
        })
    }

    /// When the chain's head has no post-quantum signature (entries from before it existed),
    /// append a dual-signed `pq_anchor` entry naming that head: through the chain it covers
    /// every entry before it.
    pub fn anchor_history(&self, store: &Store) -> Result<Option<Receipt>> {
        let head: Option<(i64, String, Option<String>)> = store.txn(|c| Ok(c.query_row("SELECT seq, hash, pq_sig FROM receipts ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?))?;
        match head {
            Some((seq, hash, None)) => Ok(Some(self.append(store, "pq_anchor", None, None, "server", &json!({ "covers_seq": seq, "covers_hash": hash, "pq_alg": PQ_ALG, "pq_kid": self.pq_kid }))?)),
            _ => Ok(None),
        }
    }

    /// Append an entry in one transaction: read the chain's head, link to it, sign.
    pub fn append(&self, store: &Store, kind: &str, space: Option<&str>, workbook: Option<&str>, actor: &str, body: &Value) -> Result<Receipt> {
        // serde_json maps are ordered by key, so this is canonical.
        let body = serde_json::to_string(body)?;
        // Retried when another node of a cluster took the same sequence number at once.
        store.txn_retry(|c| {
            let head: Option<(i64, String)> = c.query_row("SELECT seq, hash FROM receipts ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let (seq, prev) = head.map(|(s, h)| (s as u64 + 1, h)).unwrap_or((1, "genesis".to_string()));
            let hash = entry_hash(&prev, &body);
            let sig = alephgrid_auth::hex(&self.key.sign(hash.as_bytes()).to_bytes());
            let pq_sig = alephgrid_auth::hex(&self.pq.sign(PQ_CONTEXT, hash.as_bytes())?);
            let at = crate::auth::now_ms();
            c.execute(
                "INSERT INTO receipts (seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig, pq_alg, pq_kid, pq_sig) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![seq as i64, at as i64, kind, space, workbook, actor, body, prev, hash, ALG, self.kid, sig, PQ_ALG, self.pq_kid, pq_sig],
            )?;
            Ok(Receipt {
                seq, at_ms: at, kind: kind.into(), space_id: space.map(str::to_string), workbook: workbook.map(str::to_string), actor: actor.into(), body: body.clone(), prev, hash,
                alg: ALG.into(), kid: self.kid.clone(), sig, pq_alg: Some(PQ_ALG.into()), pq_kid: Some(self.pq_kid.clone()), pq_sig: Some(pq_sig),
            })
        })
    }
}

fn create_seed(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    let dir = path.parent().ok_or_else(|| anyhow!("no directory for {}", path.display()))?;
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)?;
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut seed[..]).map_err(|e| anyhow!("random source: {e}"))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).with_context(|| format!("creating {}", path.display()))?;
    f.write_all(&seed[..])?;
    f.sync_all()?;
    Ok(seed)
}

/// The chain's head: `(seq, hash)` of the newest entry.
pub fn head(store: &Store) -> Result<Option<(u64, String)>> {
    store.txn(|c| Ok(c.query_row("SELECT seq, hash FROM receipts ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))).optional()?))
}

/// The newest receipt of `kind` about changeset `changeset` of `workbook` whose body also holds
/// `also` (bodies are canonical JSON, so a substring is an exact key and value): `(seq, hash, kid)`.
pub fn changeset_receipt(store: &Store, workbook: &str, changeset: &str, kind: &str, also: Option<&str>) -> Result<Option<(u64, String, String)>> {
    let needle = format!("\"changeset\":{}", serde_json::to_string(changeset)?);
    let also = also.unwrap_or("").to_string();
    store.txn(|c| {
        Ok(c.query_row(
            "SELECT seq, hash, kid FROM receipts WHERE workbook = ? AND kind = ? AND contains(body, ?) AND contains(body, ?) ORDER BY seq DESC LIMIT 1",
            params![workbook, kind, needle, also],
            |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?)
    })
}

/// Every entry, oldest first (`after`: only entries with a larger `seq`).
pub fn entries(store: &Store, after: u64, limit: usize) -> Result<Vec<Receipt>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig, pq_alg, pq_kid, pq_sig FROM receipts WHERE seq > ? ORDER BY seq LIMIT ?")?;
        let rows = s.query_map(params![after as i64, limit as i64], |r| {
            Ok(Receipt {
                seq: r.get::<_, i64>(0)? as u64,
                at_ms: r.get::<_, i64>(1)? as u64,
                kind: r.get(2)?,
                space_id: r.get(3)?,
                workbook: r.get(4)?,
                actor: r.get(5)?,
                body: r.get(6)?,
                prev: r.get(7)?,
                hash: r.get(8)?,
                alg: r.get(9)?,
                kid: r.get(10)?,
                sig: r.get(11)?,
                pq_alg: r.get(12)?,
                pq_kid: r.get(13)?,
                pq_sig: r.get(14)?,
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Check a sequence of entries (from the first) against a public key: consecutive `seq`,
/// each `prev` the previous `hash`, each `hash` recomputed, each signature valid. Returns the
/// number checked, or what is wrong and where.
pub fn verify(entries: &[Receipt], public_hex: &str) -> Result<usize> {
    verify_dual(entries, public_hex, None)
}

/// [`verify`], and with `pq_public_hex` also the ML-DSA signatures: once an entry carries
/// one, every later entry must, and each must verify (an entry with an unknown `pq_alg`
/// fails). Entries before the first dual-signed one are covered by its hash chain.
pub fn verify_dual(entries: &[Receipt], public_hex: &str, pq_public_hex: Option<&str>) -> Result<usize> {
    let pq_public = match pq_public_hex {
        Some(h) => Some(alephgrid_auth::unhex(h.trim()).ok_or_else(|| anyhow!("the post-quantum public key must be hex"))?),
        None => None,
    };
    let pq_kid = pq_public.as_deref().map(pq_kid_of);
    let mut pq_seen = false;
    let pk = alephgrid_auth::unhex(public_hex.trim()).filter(|b| b.len() == 32).ok_or_else(|| anyhow!("the public key must be 64 hex characters"))?;
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&pk);
    let key = VerifyingKey::from_bytes(&bytes).map_err(|e| anyhow!("not an Ed25519 public key: {e}"))?;
    let kid = kid_of(&key);
    let mut prev = "genesis".to_string();
    for (i, e) in entries.iter().enumerate() {
        let n = i as u64 + 1;
        if e.seq != n {
            bail!("entry {n}: sequence number {} (entries missing or reordered)", e.seq);
        }
        if e.prev != prev {
            bail!("entry {n}: does not link to the entry before it");
        }
        if entry_hash(&e.prev, &e.body) != e.hash {
            bail!("entry {n}: its contents do not match its hash");
        }
        if e.alg != ALG {
            bail!("entry {n}: unknown signature algorithm {:?}", e.alg);
        }
        if e.kid != kid {
            bail!("entry {n}: signed with key {} , not {kid}", e.kid);
        }
        let sig = alephgrid_auth::unhex(&e.sig).filter(|b| b.len() == 64).ok_or_else(|| anyhow!("entry {n}: malformed signature"))?;
        let mut s = [0u8; 64];
        s.copy_from_slice(&sig);
        key.verify(e.hash.as_bytes(), &ed25519_dalek::Signature::from_bytes(&s)).map_err(|_| anyhow!("entry {n}: the signature does not verify"))?;
        if let (Some(pk), Some(kid)) = (&pq_public, &pq_kid) {
            match (&e.pq_alg, &e.pq_kid, &e.pq_sig) {
                (None, None, None) if !pq_seen => {}
                (None, _, _) | (_, None, _) | (_, _, None) => bail!("entry {n}: no post-quantum signature after the chain started carrying them"),
                (Some(alg), Some(k), Some(sig)) => {
                    if alg != PQ_ALG {
                        bail!("entry {n}: unknown post-quantum algorithm {alg:?}");
                    }
                    if k != kid {
                        bail!("entry {n}: post-quantum signature by key {k}, not {kid}");
                    }
                    let sig = alephgrid_auth::unhex(sig).ok_or_else(|| anyhow!("entry {n}: malformed post-quantum signature"))?;
                    if !alephgrid_auth::pq::verify(pk, PQ_CONTEXT, e.hash.as_bytes(), &sig) {
                        bail!("entry {n}: the post-quantum signature does not verify");
                    }
                    pq_seen = true;
                }
            }
        }
        prev = e.hash.clone();
    }
    Ok(entries.len())
}

/// The newest and oldest `seq` of entries written between two times (inclusive), if any.
pub fn seq_range(store: &Store, from_ms: u64, to_ms: u64) -> Result<Option<(u64, u64)>> {
    store.txn(|c| {
        let r: (Option<i64>, Option<i64>) = c.query_row("SELECT min(seq), max(seq) FROM receipts WHERE at_ms BETWEEN ? AND ?", params![from_ms as i64, to_ms as i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(match r {
            (Some(a), Some(b)) => Some((a as u64, b as u64)),
            _ => None,
        })
    })
}

/// One entry of a chain segment in an evidence pack: a receipt in full, or, for a receipt
/// outside the pack's scope, only what links the chain (its number, hashes and Ed25519
/// signature). A stub shows that a receipt exists, never what it says.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChainEntry {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Absent on a stub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub prev: String,
    pub hash: String,
    pub alg: String,
    pub kid: String,
    pub sig: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_alg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_kid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_sig: Option<String>,
}

impl ChainEntry {
    pub fn full(r: &Receipt) -> ChainEntry {
        ChainEntry {
            seq: r.seq,
            at_ms: Some(r.at_ms),
            kind: Some(r.kind.clone()),
            space_id: r.space_id.clone(),
            workbook: r.workbook.clone(),
            actor: Some(r.actor.clone()),
            body: Some(r.body.clone()),
            prev: r.prev.clone(),
            hash: r.hash.clone(),
            alg: r.alg.clone(),
            kid: r.kid.clone(),
            sig: r.sig.clone(),
            pq_alg: r.pq_alg.clone(),
            pq_kid: r.pq_kid.clone(),
            pq_sig: r.pq_sig.clone(),
        }
    }

    pub fn stub(r: &Receipt) -> ChainEntry {
        ChainEntry { seq: r.seq, at_ms: None, kind: None, space_id: None, workbook: None, actor: None, body: None, prev: r.prev.clone(), hash: r.hash.clone(), alg: r.alg.clone(), kid: r.kid.clone(), sig: r.sig.clone(), pq_alg: None, pq_kid: None, pq_sig: None }
    }
}

/// What [`verify_segment`] checked.
#[derive(Debug, Clone, Serialize)]
pub struct SegmentReport {
    pub first: u64,
    pub last: u64,
    /// Entries with their contents (each hash recomputed from its body).
    pub full: usize,
    /// Entries outside the pack's scope (hash and signature checked, contents withheld).
    pub stubs: usize,
    /// Full entries whose ML-DSA signature was checked too.
    pub pq_checked: usize,
    /// The `prev` of the first entry: the hash the segment hangs from (`genesis` from entry 1).
    pub anchor: String,
}

/// Check a contiguous run of entries that may start anywhere in the chain: consecutive `seq`,
/// each `prev` the previous `hash` (`genesis` for entry 1), each full entry's hash recomputed
/// from its body, every Ed25519 signature valid, and with `pq_public_hex` every ML-DSA
/// signature a full entry carries. A stub's hash cannot be recomputed, but it is signed and
/// linked, so no entry can be dropped, added or reordered inside the run unnoticed.
pub fn verify_segment(entries: &[ChainEntry], public_hex: &str, pq_public_hex: Option<&str>) -> Result<SegmentReport> {
    let first = entries.first().ok_or_else(|| anyhow!("the segment is empty"))?;
    let pk = alephgrid_auth::unhex(public_hex.trim()).filter(|b| b.len() == 32).ok_or_else(|| anyhow!("the public key must be 64 hex characters"))?;
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&pk);
    let key = VerifyingKey::from_bytes(&bytes).map_err(|e| anyhow!("not an Ed25519 public key: {e}"))?;
    let kid = kid_of(&key);
    let pq_public = match pq_public_hex {
        Some(h) => Some(alephgrid_auth::unhex(h.trim()).ok_or_else(|| anyhow!("the post-quantum public key must be hex"))?),
        None => None,
    };
    let pq_kid = pq_public.as_deref().map(pq_kid_of);
    if first.seq == 1 && first.prev != "genesis" {
        bail!("entry 1 does not start the chain");
    }
    let mut report = SegmentReport { first: first.seq, last: first.seq, full: 0, stubs: 0, pq_checked: 0, anchor: first.prev.clone() };
    let mut prev = first.prev.clone();
    for (i, e) in entries.iter().enumerate() {
        let n = first.seq + i as u64;
        if e.seq != n {
            bail!("entry {n}: sequence number {} (entries missing or reordered)", e.seq);
        }
        if e.prev != prev {
            bail!("entry {n}: does not link to the entry before it");
        }
        match &e.body {
            Some(body) => {
                if entry_hash(&e.prev, body) != e.hash {
                    bail!("entry {n}: its contents do not match its hash");
                }
                report.full += 1;
            }
            None => report.stubs += 1,
        }
        if e.alg != ALG {
            bail!("entry {n}: unknown signature algorithm {:?}", e.alg);
        }
        if e.kid != kid {
            bail!("entry {n}: signed with key {}, not {kid}", e.kid);
        }
        let sig = alephgrid_auth::unhex(&e.sig).filter(|b| b.len() == 64).ok_or_else(|| anyhow!("entry {n}: malformed signature"))?;
        let mut s = [0u8; 64];
        s.copy_from_slice(&sig);
        key.verify(e.hash.as_bytes(), &ed25519_dalek::Signature::from_bytes(&s)).map_err(|_| anyhow!("entry {n}: the signature does not verify"))?;
        if let (Some(pk), Some(pq_kid), Some(alg), Some(k), Some(sig)) = (&pq_public, &pq_kid, &e.pq_alg, &e.pq_kid, &e.pq_sig) {
            if alg != PQ_ALG {
                bail!("entry {n}: unknown post-quantum algorithm {alg:?}");
            }
            if k != pq_kid {
                bail!("entry {n}: post-quantum signature by key {k}, not {pq_kid}");
            }
            let sig = alephgrid_auth::unhex(sig).ok_or_else(|| anyhow!("entry {n}: malformed post-quantum signature"))?;
            if !alephgrid_auth::pq::verify(pk, PQ_CONTEXT, e.hash.as_bytes(), &sig) {
                bail!("entry {n}: the post-quantum signature does not verify");
            }
            report.pq_checked += 1;
        }
        prev = e.hash.clone();
        report.last = n;
    }
    Ok(report)
}

/// Verify an Ed25519 signature (hex) of `data` with the receipt public key (hex): an evidence
/// pack's manifest is signed this way.
pub fn verify_statement(public_hex: &str, data: &[u8], sig_hex: &str) -> Result<()> {
    let pk = alephgrid_auth::unhex(public_hex.trim()).filter(|b| b.len() == 32).ok_or_else(|| anyhow!("the public key must be 64 hex characters"))?;
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&pk);
    let key = VerifyingKey::from_bytes(&bytes).map_err(|e| anyhow!("not an Ed25519 public key: {e}"))?;
    let sig = alephgrid_auth::unhex(sig_hex.trim()).filter(|b| b.len() == 64).ok_or_else(|| anyhow!("malformed signature"))?;
    let mut s = [0u8; 64];
    s.copy_from_slice(&sig);
    key.verify(data, &ed25519_dalek::Signature::from_bytes(&s)).map_err(|_| anyhow!("the signature does not verify"))
}

/// An entry as an OpenLineage run event (for lineage tools and SIEMs).
pub fn openlineage(e: &Receipt, producer: &str) -> Value {
    let body: Value = serde_json::from_str(&e.body).unwrap_or(Value::Null);
    let at = chrono_like(e.at_ms);
    let inputs: Vec<Value> = body.get("sources").and_then(Value::as_array).cloned().unwrap_or_default().iter().map(|s| json!({ "namespace": "alephgrid", "name": s.to_string() })).collect();
    let outputs: Vec<Value> = body.get("tables").and_then(Value::as_array).cloned().unwrap_or_default().iter().map(|t| json!({ "namespace": format!("alephgrid/{}", e.workbook.clone().unwrap_or_default()), "name": t.get("table").cloned().unwrap_or(Value::Null) })).collect();
    json!({
        "eventType": "COMPLETE",
        "eventTime": at,
        "producer": producer,
        "schemaURL": "https://openlineage.io/spec/2-0-2/OpenLineage.json#/$defs/RunEvent",
        "run": { "runId": body.get("run").cloned().unwrap_or(json!(format!("receipt-{}", e.seq))), "facets": { "alephgrid_receipt": { "seq": e.seq, "kind": e.kind, "hash": e.hash, "kid": e.kid, "actor": e.actor } } },
        "job": { "namespace": "alephgrid", "name": format!("{}:{}", e.kind, body.get("changeset").or(body.get("tool")).cloned().unwrap_or(Value::Null)) },
        "inputs": inputs,
        "outputs": outputs,
    })
}

/// RFC 3339 UTC time of a millisecond timestamp (no date library needed).
pub fn chrono_like(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms % 1000)
}

/// `alephgrid receipts verify FILE --public-key HEX|FILE` and
/// `alephgrid receipts export --data-dir DIR [--format jsonl|openlineage] [--out FILE]`.
pub fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage: alephgrid receipts verify FILE --public-key HEX_OR_FILE\n       alephgrid receipts export [--data-dir DIR] [--format jsonl|openlineage] [--out FILE]";
    let mut it = args.into_iter();
    let sub = it.next().ok_or_else(|| anyhow!(usage))?;
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    match sub.as_str() {
        "verify" => {
            let file = rest.iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != flag("--public-key").as_deref()).cloned().ok_or_else(|| anyhow!(usage))?;
            let key = flag("--public-key").ok_or_else(|| anyhow!("--public-key is required (the hex at /.well-known/alephgrid/receipts.pub)"))?;
            // The receipts.pub document names both keys; a bare hex key checks Ed25519 only.
            let (key, pq_key) = if Path::new(&key).exists() {
                let text = std::fs::read_to_string(&key)?;
                match serde_json::from_str::<Value>(&text) {
                    Ok(v) => (v["public_key"].as_str().map(str::to_string).unwrap_or(text.clone()), v["pq"]["public_key"].as_str().map(str::to_string)),
                    Err(_) => (text, None),
                }
            } else {
                (key, None)
            };
            let pq_key = flag("--pq-public-key").or(pq_key);
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?;
            let entries: Vec<Receipt> = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).with_context(|| format!("line {}", i + 1))).collect::<Result<_>>()?;
            let n = verify_dual(&entries, &key, pq_key.as_deref())?;
            let pq = if pq_key.is_some() { " (Ed25519 and ML-DSA-65)" } else { "" };
            println!("{n} receipt(s) verified: the chain is complete, in order, unchanged and signed{pq}");
            Ok(())
        }
        "export" => {
            let data = PathBuf::from(flag("--data-dir").unwrap_or_else(|| "./alephgrid-data".into()));
            let format = flag("--format").unwrap_or_else(|| "jsonl".into());
            let control = data.join(".control");
            let store = Store::open(&control.join("control.duckdb")).context("open the control database (stop the server first, or use GET /api/admin/receipts)")?;
            let mut out: Box<dyn Write> = match flag("--out") {
                Some(f) => Box::new(std::fs::File::create(&f)?),
                None => Box::new(std::io::stdout()),
            };
            let mut after = 0;
            loop {
                let batch = entries(&store, after, 10_000)?;
                if batch.is_empty() {
                    break;
                }
                for e in &batch {
                    let line = match format.as_str() {
                        "jsonl" => serde_json::to_string(e)?,
                        "openlineage" => openlineage(e, concat!("https://alephgrid.dev/", env!("CARGO_PKG_VERSION"))).to_string(),
                        other => bail!("--format is jsonl or openlineage, not {other:?}"),
                    };
                    writeln!(out, "{line}")?;
                    after = e.seq;
                }
            }
            Ok(())
        }
        _ => bail!(usage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chain_detects_edits_drops_and_reordering() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join(".control");
        std::fs::create_dir_all(&control).unwrap();
        let store = Store::open(&control.join("control.duckdb")).unwrap();
        let ledger = Ledger::open(&control).unwrap();
        for i in 0..4 {
            ledger.append(&store, "read", Some("s"), Some("w"), "agent:x", &json!({ "i": i })).unwrap();
        }
        let all = entries(&store, 0, 100).unwrap();
        let pk = ledger.public()["public_key"].as_str().unwrap().to_string();
        assert_eq!(verify(&all, &pk).unwrap(), 4);
        let mut edited = all.clone();
        edited[1].body = "{\"i\":9}".into();
        assert!(verify(&edited, &pk).is_err());
        let mut dropped = all.clone();
        dropped.remove(1);
        assert!(verify(&dropped, &pk).is_err());
        let mut swapped = all.clone();
        swapped.swap(1, 2);
        assert!(verify(&swapped, &pk).is_err());
        let other = SigningKey::from_bytes(&[7u8; 32]);
        assert!(verify(&all, &alephgrid_auth::hex(other.verifying_key().as_bytes())).is_err(), "another key");
        // Post-quantum signatures: every entry here carries one, and each must verify.
        let pq = ledger.public()["pq"]["public_key"].as_str().unwrap().to_string();
        assert_eq!(verify_dual(&all, &pk, Some(&pq)).unwrap(), 4);
        let mut stripped = all.clone();
        stripped[2].pq_sig = None;
        assert!(verify_dual(&stripped, &pk, Some(&pq)).is_err(), "a dual-signed chain cannot drop a signature");
        let mut forged = all.clone();
        forged[3].pq_sig = all[2].pq_sig.clone();
        assert!(verify_dual(&forged, &pk, Some(&pq)).is_err());
        assert!(ledger.anchor_history(&store).unwrap().is_none(), "the head is already dual-signed");
        assert_eq!(chrono_like(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(chrono_like(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }

    #[test]
    fn a_segment_with_stubs_verifies_and_catches_gaps_and_edits() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join(".control");
        std::fs::create_dir_all(&control).unwrap();
        let store = Store::open(&control.join("control.duckdb")).unwrap();
        let ledger = Ledger::open(&control).unwrap();
        for i in 0..6 {
            ledger.append(&store, "change", Some("s"), Some(if i % 2 == 0 { "mine" } else { "other" }), "user:x", &json!({ "i": i })).unwrap();
        }
        let all = entries(&store, 0, 100).unwrap();
        let pk = ledger.public()["public_key"].as_str().unwrap().to_string();
        let pq = ledger.public()["pq"]["public_key"].as_str().unwrap().to_string();
        // Entries 2 to 5; the other workbook's are stubs.
        let seg: Vec<ChainEntry> = all[1..5].iter().map(|r| if r.workbook.as_deref() == Some("mine") { ChainEntry::full(r) } else { ChainEntry::stub(r) }).collect();
        let report = verify_segment(&seg, &pk, Some(&pq)).unwrap();
        assert_eq!((report.first, report.last, report.full, report.stubs, report.pq_checked), (2, 5, 2, 2, 2));
        let mut gap = seg.clone();
        gap.remove(1);
        assert!(verify_segment(&gap, &pk, None).is_err(), "a dropped stub");
        let mut edited = seg.clone();
        edited[1].body = Some("{\"i\":9}".into());
        assert!(verify_segment(&edited, &pk, None).is_err(), "an edited entry");
        let mut forged = seg.clone();
        forged[0].body = Some("{\"i\":7}".into());
        assert!(verify_segment(&forged, &pk, None).is_err(), "a stub given made-up contents");
        // The whole chain as a segment from entry 1.
        let whole: Vec<ChainEntry> = all.iter().map(ChainEntry::full).collect();
        assert_eq!(verify_segment(&whole, &pk, Some(&pq)).unwrap().anchor, "genesis");
        let statement = b"alephgrid-evidence\nabc";
        assert!(verify_statement(&pk, statement, &ledger.sign_hex(statement)).is_ok());
        assert!(verify_statement(&pk, b"other", &ledger.sign_hex(statement)).is_err());
    }
}
