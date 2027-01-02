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
//!
//! Every entry is also a leaf of the receipt log's Merkle tree, added in the same transaction
//! (`tlog.rs`); the chain stays as it was. Checkpoints, evidence manifests and the key list
//! have keys of their own ([`Ledger`]). A rotated receipt key stays published under
//! `previous`, and [`Keyring`] accepts a change of key only right after the `key` receipt
//! that names the new one (`signing.rs`).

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
    /// 16 random bytes (hex) that blind the space, workbook and actor in the receipt's log
    /// leaf (`tlog::leaf_entry`, v2). Whoever holds the receipt can recompute the leaf; the
    /// leaf alone does not show the ids. Absent on entries written before it existed (v1).
    #[ts(optional)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_salt: Option<String>,
}

/// A fresh `id_salt`.
pub fn new_id_salt() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random source: {e}"))?;
    Ok(alephgrid_auth::hex(&b))
}

/// The hash of an entry: SHA-256 of `prev`, a newline and `body`.
pub fn entry_hash(prev: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    alephgrid_auth::hex(&h.finalize())
}

/// The signing keys, one set per use (docs/SECURITY.md, "Signing keys"), all in
/// `<control>/keys/` (0600, made at first start):
///
/// * receipts: Ed25519 `receipts.key` and ML-DSA-65 `receipts.mldsa.key` sign every receipt;
/// * checkpoints: Ed25519 `log.key` signs every checkpoint of the receipt log (the key
///   witnesses check); sealed checkpoints also carry ML-DSA-65 (`log.mldsa.key`) and SLH-DSA
///   (`log.slhdsa.key`) signatures, for the long term;
/// * evidence: Ed25519 `evidence.key` and ML-DSA-65 `evidence.mldsa.key` sign evidence pack
///   and backup manifests;
/// * root: SLH-DSA `root.slhdsa.key` signs the list of signing keys and each rotation. It is
///   needed rarely.
pub struct Ledger {
    key: SigningKey,
    kid: String,
    pq: alephgrid_auth::pq::PqKey,
    pq_kid: String,
    log: SigningKey,
    log_kid: String,
    log_pq: alephgrid_auth::pq::PqKey,
    log_pq_kid: String,
    log_slh: alephgrid_auth::slh::SlhKey,
    log_slh_kid: String,
    evidence: SigningKey,
    evidence_kid: String,
    evidence_pq: alephgrid_auth::pq::PqKey,
    evidence_pq_kid: String,
    root: alephgrid_auth::slh::SlhKey,
    root_kid: String,
    /// The log's origin (its name in checkpoints); set at start ([`Ledger::set_origin`]).
    origin: String,
    /// Retired keys from rotations, per use (`receipts`, `checkpoints`, `evidence`, `root`).
    previous: std::collections::BTreeMap<String, Vec<Value>>,
    /// The signed list of keys, made once when first asked for (SLH-DSA is slow).
    manifest: std::sync::OnceLock<Value>,
}

fn pq_kid_of(public: &[u8]) -> String {
    format!("rcpt-pq-{}", &alephgrid_auth::hex(&Sha256::digest(public))[..12])
}

/// The key id of a public key for a use: `<prefix>-<first 12 hex digits of its SHA-256>`.
pub fn kid_for(prefix: &str, public: &[u8]) -> String {
    format!("{prefix}-{}", &alephgrid_auth::hex(&Sha256::digest(public))[..12])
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

/// An SLH-DSA key in `path` (64 bytes), made at first use.
fn read_slh(path: &Path) -> Result<alephgrid_auth::slh::SlhKey> {
    match std::fs::read(path) {
        Ok(b) => {
            let b = Zeroizing::new(b);
            alephgrid_auth::slh::SlhKey::from_secret(&b).with_context(|| format!("reading {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = new_slh()?;
            match write_private(path, &key.secret()) {
                Ok(()) => Ok(key),
                // Another process made it first: use theirs.
                Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists) => read_slh(path),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
    }
}

/// A new random SLH-DSA key.
pub(crate) fn new_slh() -> Result<alephgrid_auth::slh::SlhKey> {
    let mut random = Zeroizing::new([0u8; 48]);
    getrandom::fill(&mut random[..]).map_err(|e| anyhow!("random source: {e}"))?;
    Ok(alephgrid_auth::slh::SlhKey::from_random(&random))
}

fn kid_of(public: &VerifyingKey) -> String {
    format!("rcpt-{}", &alephgrid_auth::hex(&Sha256::digest(public.as_bytes()))[..12])
}

/// The ML-DSA and SLH-DSA context of checkpoint signatures.
pub const CHECKPOINT_CONTEXT: &[u8] = b"alephgrid-checkpoint";
/// The ML-DSA context of evidence manifest signatures.
pub const EVIDENCE_CONTEXT: &[u8] = b"alephgrid-evidence";
/// The SLH-DSA context of the root key's signatures.
pub const ROOT_CONTEXT: &[u8] = b"alephgrid-root";

impl Ledger {
    /// The keys in `<control>/keys/`, made at first start.
    pub fn open(control_dir: &Path) -> Result<Ledger> {
        let dir = control_dir.join("keys");
        let seed = read_seed(&dir.join("receipts.key"))?;
        let key = SigningKey::from_bytes(&seed);
        let kid = kid_of(&key.verifying_key());
        let pq_seed = read_seed(&dir.join("receipts.mldsa.key"))?;
        let pq = alephgrid_auth::pq::PqKey::from_seed(&pq_seed);
        let pq_kid = pq_kid_of(&pq.public());
        let log = SigningKey::from_bytes(&*read_seed(&dir.join("log.key"))?);
        let log_kid = kid_for("log", log.verifying_key().as_bytes());
        let log_pq = alephgrid_auth::pq::PqKey::from_seed(&*read_seed(&dir.join("log.mldsa.key"))?);
        let log_pq_kid = kid_for("log-pq", &log_pq.public());
        let log_slh = read_slh(&dir.join("log.slhdsa.key"))?;
        let log_slh_kid = kid_for("log-slh", &log_slh.public());
        let evidence = SigningKey::from_bytes(&*read_seed(&dir.join("evidence.key"))?);
        let evidence_kid = kid_for("evid", evidence.verifying_key().as_bytes());
        let evidence_pq = alephgrid_auth::pq::PqKey::from_seed(&*read_seed(&dir.join("evidence.mldsa.key"))?);
        let evidence_pq_kid = kid_for("evid-pq", &evidence_pq.public());
        let root = read_slh(&dir.join("root.slhdsa.key"))?;
        let root_kid = kid_for("root-slh", &root.public());
        let origin = format!("localhost/alephgrid/{}", &log_kid[4..]);
        Ok(Ledger {
            key,
            kid,
            pq,
            pq_kid,
            log,
            log_kid,
            log_pq,
            log_pq_kid,
            log_slh,
            log_slh_kid,
            evidence,
            evidence_kid,
            evidence_pq,
            evidence_pq_kid,
            root,
            root_kid,
            origin,
            previous: Default::default(),
            manifest: Default::default(),
        })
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

    /// The public keys, as served at `/.well-known/alephgrid/receipts.pub`. Retired receipt
    /// keys (from rotations) are under `previous`, so receipts they signed still verify.
    pub fn public(&self) -> Value {
        let mut v = json!({
            "alg": ALG, "kid": self.kid, "public_key": alephgrid_auth::hex(self.key.verifying_key().as_bytes()),
            "pq": { "alg": PQ_ALG, "kid": self.pq_kid, "public_key": alephgrid_auth::hex(&self.pq.public()) },
        });
        if let Some(prev) = self.previous.get("receipts").filter(|p| !p.is_empty()) {
            v["previous"] = Value::Array(prev.clone());
        }
        v
    }

    /// Retired keys of each use, to publish beside the current ones.
    pub fn set_previous(&mut self, previous: std::collections::BTreeMap<String, Vec<Value>>) {
        self.previous = previous;
    }

    pub fn previous(&self, role: &str) -> &[Value] {
        self.previous.get(role).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The log's origin: its name in checkpoints and the issuer of COSE statements.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn set_origin(&mut self, origin: String) {
        self.origin = origin;
    }

    /// The checkpoint keys, as served at `/.well-known/alephgrid/log.pub`: the C2SP verifier
    /// key witnesses use, and the post-quantum keys of sealed checkpoints.
    pub fn log_public(&self) -> Value {
        use alephgrid_auth::note::{key_id, pq_key_id, TYPE_ED25519};
        let ed = self.log.verifying_key().to_bytes();
        let pq = self.log_pq.public();
        let slh = self.log_slh.public();
        let mut v = json!({
            "origin": self.origin,
            "verifier_key": self.log_verifier_key(),
            "ed25519": { "alg": ALG, "kid": self.log_kid, "public_key": alephgrid_auth::hex(&ed), "note_key_id": alephgrid_auth::hex(&key_id(&self.origin, TYPE_ED25519, &ed)) },
            "pq": { "alg": PQ_ALG, "kid": self.log_pq_kid, "public_key": alephgrid_auth::hex(&pq), "note_key_id": alephgrid_auth::hex(&pq_key_id(&self.origin, PQ_ALG, &pq)) },
            "slh": { "alg": alephgrid_auth::slh::ALG, "kid": self.log_slh_kid, "public_key": alephgrid_auth::hex(&slh), "note_key_id": alephgrid_auth::hex(&pq_key_id(&self.origin, alephgrid_auth::slh::ALG, &slh)) },
        });
        if !self.previous("checkpoints").is_empty() {
            v["previous"] = Value::Array(self.previous("checkpoints").to_vec());
        }
        v
    }

    /// The C2SP verifier key of the checkpoint key: `origin+keyid+base64(0x01 || key)`.
    pub fn log_verifier_key(&self) -> String {
        use alephgrid_auth::note::{key_id, TYPE_ED25519};
        let ed = self.log.verifying_key().to_bytes();
        let mut p = vec![TYPE_ED25519];
        p.extend_from_slice(&ed);
        format!("{}+{}+{}", self.origin, alephgrid_auth::hex(&key_id(&self.origin, TYPE_ED25519, &ed)), alephgrid_auth::merkle::b64(&p))
    }

    pub fn log_kid(&self) -> &str {
        &self.log_kid
    }

    /// The signature lines of a checkpoint's text: Ed25519 always; ML-DSA-65 and SLH-DSA when
    /// `sealed` (slow: SLH-DSA takes a moment).
    pub fn sign_checkpoint(&self, text: &str, sealed: bool) -> Result<Vec<alephgrid_auth::note::Signature>> {
        use alephgrid_auth::note::{key_id, pq_key_id, Signature, TYPE_ED25519};
        let ed = self.log.verifying_key().to_bytes();
        let name = self.origin.clone();
        let mut out = vec![Signature { name: name.clone(), key_id: key_id(&name, TYPE_ED25519, &ed), data: self.log.sign(text.as_bytes()).to_bytes().to_vec() }];
        if sealed {
            out.push(Signature { name: name.clone(), key_id: pq_key_id(&name, PQ_ALG, &self.log_pq.public()), data: self.log_pq.sign(CHECKPOINT_CONTEXT, text.as_bytes())? });
            let slh = alephgrid_auth::slh::ALG;
            out.push(Signature { name: name.clone(), key_id: pq_key_id(&name, slh, &self.log_slh.public()), data: self.log_slh.sign(CHECKPOINT_CONTEXT, text.as_bytes())? });
        }
        Ok(out)
    }

    /// The COSE keys of the checkpoint key (COSE receipts and checkpoints): `(key, kid)`.
    pub fn log_cose(&self) -> [(alephgrid_auth::cose::Key<'_>, &str); 2] {
        [(alephgrid_auth::cose::Key::Ed25519(&self.log), &self.log_kid), (alephgrid_auth::cose::Key::MlDsa65(&self.log_pq), &self.log_pq_kid)]
    }

    /// The COSE keys of the receipt key (signed statements): `(key, kid)`.
    pub fn receipt_cose(&self) -> [(alephgrid_auth::cose::Key<'_>, &str); 2] {
        [(alephgrid_auth::cose::Key::Ed25519(&self.key), &self.kid), (alephgrid_auth::cose::Key::MlDsa65(&self.pq), &self.pq_kid)]
    }

    /// The COSE keys of the evidence key (pack and backup manifests): `(key, kid)`.
    pub fn evidence_cose(&self) -> [(alephgrid_auth::cose::Key<'_>, &str); 2] {
        [(alephgrid_auth::cose::Key::Ed25519(&self.evidence), &self.evidence_kid), (alephgrid_auth::cose::Key::MlDsa65(&self.evidence_pq), &self.evidence_pq_kid)]
    }

    /// The evidence keys, as served at `/.well-known/alephgrid/evidence.pub`.
    pub fn evidence_public(&self) -> Value {
        let mut v = json!({
            "alg": ALG, "kid": self.evidence_kid, "public_key": alephgrid_auth::hex(self.evidence.verifying_key().as_bytes()),
            "pq": { "alg": PQ_ALG, "kid": self.evidence_pq_kid, "public_key": alephgrid_auth::hex(&self.evidence_pq.public()) },
        });
        if !self.previous("evidence").is_empty() {
            v["previous"] = Value::Array(self.previous("evidence").to_vec());
        }
        v
    }

    pub fn evidence_kid(&self) -> &str {
        &self.evidence_kid
    }

    /// The evidence key's signatures over `statement`, as `manifest.sig.json` holds them.
    pub fn sign_evidence(&self, statement: &str) -> Result<Value> {
        Ok(json!({
            "statement": statement,
            "key": "evidence",
            "alg": ALG, "kid": self.evidence_kid, "sig": alephgrid_auth::hex(&self.evidence.sign(statement.as_bytes()).to_bytes()),
            "pq_alg": PQ_ALG, "pq_kid": self.evidence_pq_kid, "pq_sig": alephgrid_auth::hex(&self.evidence_pq.sign(EVIDENCE_CONTEXT, statement.as_bytes())?),
        }))
    }

    /// [`Ledger::sign_evidence`], with the receipt key's signatures over the same statement under
    /// `receipts`: whoever holds only the receipt key can tell that the pack, and so the
    /// evidence and log keys in it, are this server's.
    pub fn sign_pack(&self, statement: &str) -> Result<Value> {
        let mut sig = self.sign_evidence(statement)?;
        sig["receipts"] = json!({
            "alg": ALG, "kid": self.kid, "sig": self.sign_hex(statement.as_bytes()),
            "pq_alg": PQ_ALG, "pq_kid": self.pq_kid, "pq_sig": self.pq_sign_hex(EVIDENCE_CONTEXT, statement.as_bytes())?,
        });
        Ok(sig)
    }

    /// The root key: `{alg, kid, public_key}`.
    pub fn root_public(&self) -> Value {
        json!({ "alg": alephgrid_auth::slh::ALG, "kid": self.root_kid, "public_key": alephgrid_auth::hex(&self.root.public()) })
    }

    pub fn root_kid(&self) -> &str {
        &self.root_kid
    }

    /// The root key's SLH-DSA signature (hex) over `statement` (slow: up to a second).
    pub fn root_sign_hex(&self, statement: &[u8]) -> Result<String> {
        Ok(alephgrid_auth::hex(&self.root.sign(ROOT_CONTEXT, statement)?))
    }

    /// The signed list of signing keys (`/.well-known/alephgrid/signing-keys.json`), made once.
    pub fn manifest(&self) -> Result<Value> {
        if let Some(m) = self.manifest.get() {
            return Ok(m.clone());
        }
        let m = crate::governance::signing::manifest(self)?;
        Ok(self.manifest.get_or_init(|| m).clone())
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

    /// Append an entry in one transaction: read the chain's head, link to it, sign, and add
    /// its leaf to the receipt log's Merkle tree.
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
            let id_salt = new_id_salt()?;
            c.execute(
                "INSERT INTO receipts (seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig, pq_alg, pq_kid, pq_sig, id_salt) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![seq as i64, at as i64, kind, space, workbook, actor, body, prev, hash, ALG, self.kid, sig, PQ_ALG, self.pq_kid, pq_sig, id_salt],
            )?;
            let r = Receipt {
                seq,
                at_ms: at,
                kind: kind.into(),
                space_id: space.map(str::to_string),
                workbook: workbook.map(str::to_string),
                actor: actor.into(),
                body: body.clone(),
                prev,
                hash,
                alg: ALG.into(),
                kid: self.kid.clone(),
                sig,
                pq_alg: Some(PQ_ALG.into()),
                pq_kid: Some(self.pq_kid.clone()),
                pq_sig: Some(pq_sig),
                id_salt: Some(id_salt),
            };
            crate::governance::tlog::append_receipt(c, &r)?;
            Ok(r)
        })
    }
}

/// Write `bytes` to a new file `path` (0600, in a 0700 directory); fails if it exists.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!("no directory for {}", path.display()))?;
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    alephgrid_auth::private::create_dir(&b, dir)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = alephgrid_auth::private::open_new(&o, path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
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
    alephgrid_auth::private::create_dir(&b, dir)?;
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut seed[..]).map_err(|e| anyhow!("random source: {e}"))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = alephgrid_auth::private::open_new(&o, path).with_context(|| format!("creating {}", path.display()))?;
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
    select(store, "WHERE seq > ? ORDER BY seq LIMIT ?", params![after as i64, limit as i64])
}

/// The entry whose `hash` is exactly `hash` (the full hex), if any.
pub fn by_hash(store: &Store, hash: &str) -> Result<Option<Receipt>> {
    Ok(select(store, "WHERE hash = ? ORDER BY seq LIMIT 1", params![hash])?.pop())
}

fn select(store: &Store, filter: &str, p: &[&dyn duckdb::ToSql]) -> Result<Vec<Receipt>> {
    store.txn(|c| {
        let mut s = c.prepare(&format!("SELECT seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig, pq_alg, pq_kid, pq_sig, id_salt FROM receipts {filter}"))?;
        let rows = s.query_map(p, |r| {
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
                id_salt: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Receipt keys a verifier accepts: the current ones and any a rotation retired (under
/// `previous` in `receipts.pub`). Each signature is checked with the key it names (`kid`),
/// and the chain may move to another key only right after a rotation receipt naming it.
#[derive(Debug, Clone, Default)]
pub struct Keyring {
    ed: Vec<(String, VerifyingKey)>,
    pq: Vec<(String, Vec<u8>)>,
}

impl Keyring {
    /// From the hex Ed25519 key, and the hex ML-DSA-65 key when its signatures are checked too.
    pub fn single(public_hex: &str, pq_public_hex: Option<&str>) -> Result<Keyring> {
        let mut ring = Keyring::default();
        ring.add_ed(public_hex)?;
        if let Some(pq) = pq_public_hex {
            ring.add_pq(pq)?;
        }
        Ok(ring)
    }

    /// From a `receipts.pub` document (its keys and those under `previous`); a bare string is
    /// a hex Ed25519 key.
    pub fn from_doc(doc: &Value) -> Result<Keyring> {
        if let Some(s) = doc.as_str() {
            return Keyring::single(s, None);
        }
        let mut ring = Keyring::default();
        ring.add_doc(doc)?;
        for p in doc["previous"].as_array().into_iter().flatten() {
            ring.add_doc(p)?;
        }
        if ring.ed.is_empty() {
            bail!("the key document names no Ed25519 receipt key");
        }
        Ok(ring)
    }

    fn add_doc(&mut self, d: &Value) -> Result<()> {
        if let Some(h) = d["public_key"].as_str() {
            self.add_ed(h)?;
        }
        if let Some(h) = d["pq"]["public_key"].as_str() {
            self.add_pq(h)?;
        }
        Ok(())
    }

    fn add_ed(&mut self, public_hex: &str) -> Result<()> {
        let pk = alephgrid_auth::unhex(public_hex.trim()).filter(|b| b.len() == 32).ok_or_else(|| anyhow!("the public key must be 64 hex characters"))?;
        let key = VerifyingKey::from_bytes(&pk.try_into().expect("32 bytes")).map_err(|e| anyhow!("not an Ed25519 public key: {e}"))?;
        self.ed.push((kid_of(&key), key));
        Ok(())
    }

    fn add_pq(&mut self, public_hex: &str) -> Result<()> {
        let pk = alephgrid_auth::unhex(public_hex.trim()).ok_or_else(|| anyhow!("the post-quantum public key must be hex"))?;
        self.pq.push((pq_kid_of(&pk), pk));
        Ok(())
    }

    /// Whether ML-DSA-65 signatures are checked.
    pub fn has_pq(&self) -> bool {
        !self.pq.is_empty()
    }

    fn check_ed(&self, n: u64, hash: &str, alg: &str, kid: &str, sig: &str) -> Result<()> {
        if alg != ALG {
            bail!("entry {n}: unknown signature algorithm {alg:?}");
        }
        let key = self.ed.iter().find(|(k, _)| k == kid).map(|(_, v)| v).ok_or_else(|| anyhow!("entry {n}: signed with key {kid}, which is not among the keys given ({})", self.ed.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", ")))?;
        let sig = alephgrid_auth::unhex(sig).filter(|b| b.len() == 64).ok_or_else(|| anyhow!("entry {n}: malformed signature"))?;
        key.verify(hash.as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig.try_into().expect("64 bytes"))).map_err(|_| anyhow!("entry {n}: the signature does not verify"))
    }

    fn check_pq(&self, n: u64, hash: &str, alg: &str, kid: &str, sig: &str) -> Result<()> {
        if alg != PQ_ALG {
            bail!("entry {n}: unknown post-quantum algorithm {alg:?}");
        }
        let key = self.pq.iter().find(|(k, _)| k == kid).map(|(_, v)| v).ok_or_else(|| anyhow!("entry {n}: post-quantum signature by key {kid}, which is not among the keys given"))?;
        let sig = alephgrid_auth::unhex(sig).ok_or_else(|| anyhow!("entry {n}: malformed post-quantum signature"))?;
        if !alephgrid_auth::pq::verify(key, PQ_CONTEXT, hash.as_bytes(), &sig) {
            bail!("entry {n}: the post-quantum signature does not verify");
        }
        Ok(())
    }

    /// Check one receipt alone: its hash and every signature it carries that this ring can
    /// check. Returns how many signatures were checked.
    pub fn verify_receipt(&self, r: &Receipt) -> Result<usize> {
        if entry_hash(&r.prev, &r.body) != r.hash {
            bail!("entry {}: its contents do not match its hash", r.seq);
        }
        self.check_ed(r.seq, &r.hash, &r.alg, &r.kid, &r.sig)?;
        match (&r.pq_alg, &r.pq_kid, &r.pq_sig) {
            (Some(a), Some(k), Some(s)) if self.has_pq() => {
                self.check_pq(r.seq, &r.hash, a, k, s)?;
                Ok(2)
            }
            _ => Ok(1),
        }
    }
}

/// The receipt keys a rotation receipt moves the chain to: `(Ed25519 kid, ML-DSA kid)`.
fn rotation_target(kind: Option<&str>, body: Option<&str>) -> Option<(String, Option<String>)> {
    if kind != Some("key") {
        return None;
    }
    let b: Value = serde_json::from_str(body?).ok()?;
    if b["role"] != "receipts" {
        return None;
    }
    Some((b["new"]["kid"].as_str()?.to_string(), b["new"]["pq"]["kid"].as_str().map(str::to_string)))
}

/// The key ids of consecutive entries may differ only right after a rotation receipt that
/// names the new ones.
fn check_key_change(n: u64, last: &Option<(String, Option<String>)>, allowed: &Option<(String, Option<String>)>, kid: &str, pq_kid: Option<&str>) -> Result<()> {
    let Some((last_kid, last_pq)) = last else { return Ok(()) };
    let moved = last_kid != kid || (pq_kid.is_some() && last_pq.is_some() && last_pq.as_deref() != pq_kid);
    if !moved {
        return Ok(());
    }
    match allowed {
        Some((k, p)) if k == kid && (pq_kid.is_none() || p.as_deref() == pq_kid || p.is_none()) => Ok(()),
        _ => bail!("entry {n}: signed with key {kid}, but no rotation receipt just before it names that key"),
    }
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
    verify_chain(entries, &Keyring::single(public_hex, pq_public_hex)?)
}

/// [`verify_dual`] with a keyring: rotated keys are accepted where rotation receipts say.
pub fn verify_chain(entries: &[Receipt], ring: &Keyring) -> Result<usize> {
    let mut checker = ChainChecker::new(ring.clone());
    for e in entries {
        checker.check(e)?;
    }
    Ok(entries.len())
}

/// Checks entries one by one, in order, from the start of the chain or from a known entry
/// (scheduled self-verification resumes where the last run stopped).
pub struct ChainChecker {
    ring: Keyring,
    next: u64,
    prev: String,
    pq_seen: bool,
    last: Option<(String, Option<String>)>,
    allowed: Option<(String, Option<String>)>,
}

impl ChainChecker {
    /// From entry 1.
    pub fn new(ring: Keyring) -> ChainChecker {
        ChainChecker { ring, next: 1, prev: "genesis".into(), pq_seen: false, last: None, allowed: None }
    }

    /// After entry `seq`, whose hash is `hash` (taken as checked).
    pub fn resume(ring: Keyring, seq: u64, hash: &str, pq_seen: bool) -> ChainChecker {
        ChainChecker { ring, next: seq + 1, prev: hash.to_string(), pq_seen, last: None, allowed: None }
    }

    /// The next entry: its number, link, hash and signatures, and any change of key.
    pub fn check(&mut self, e: &Receipt) -> Result<()> {
        let n = self.next;
        if e.seq != n {
            bail!("entry {n}: sequence number {} (entries missing or reordered)", e.seq);
        }
        if e.prev != self.prev {
            bail!("entry {n}: does not link to the entry before it");
        }
        if entry_hash(&e.prev, &e.body) != e.hash {
            bail!("entry {n}: its contents do not match its hash");
        }
        check_key_change(n, &self.last, &self.allowed, &e.kid, e.pq_kid.as_deref())?;
        self.ring.check_ed(n, &e.hash, &e.alg, &e.kid, &e.sig)?;
        if self.ring.has_pq() {
            match (&e.pq_alg, &e.pq_kid, &e.pq_sig) {
                (None, None, None) if !self.pq_seen => {}
                (None, _, _) | (_, None, _) | (_, _, None) => bail!("entry {n}: no post-quantum signature after the chain started carrying them"),
                (Some(alg), Some(k), Some(sig)) => {
                    self.ring.check_pq(n, &e.hash, alg, k, sig)?;
                    self.pq_seen = true;
                }
            }
        }
        self.last = Some((e.kid.clone(), e.pq_kid.clone().or_else(|| self.last.as_ref().and_then(|l| l.1.clone()))));
        self.allowed = rotation_target(Some(&e.kind), Some(&e.body));
        self.prev = e.hash.clone();
        self.next += 1;
        Ok(())
    }

    /// The last entry checked: `(seq, hash)`.
    pub fn position(&self) -> (u64, &str) {
        (self.next - 1, &self.prev)
    }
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
    /// A stub's leaf hash in the receipt log (hex), so the run of receipts can be checked
    /// against a checkpoint without showing what the stub says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_hash: Option<String>,
    /// A full entry's `Receipt::id_salt`, to recompute its (v2) leaf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_salt: Option<String>,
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
            leaf_hash: None,
            id_salt: r.id_salt.clone(),
        }
    }

    pub fn stub(r: &Receipt) -> ChainEntry {
        ChainEntry {
            seq: r.seq,
            at_ms: None,
            kind: None,
            space_id: None,
            workbook: None,
            actor: None,
            body: None,
            prev: r.prev.clone(),
            hash: r.hash.clone(),
            alg: r.alg.clone(),
            kid: r.kid.clone(),
            sig: r.sig.clone(),
            pq_alg: None,
            pq_kid: None,
            pq_sig: None,
            leaf_hash: None,
            id_salt: None,
        }
    }

    /// A stub that also carries its leaf hash (evidence packs from format 2).
    pub fn stub_with_leaf(r: &Receipt) -> ChainEntry {
        let leaf = alephgrid_auth::merkle::leaf_hash(crate::governance::tlog::leaf_entry(r).as_bytes());
        ChainEntry { leaf_hash: Some(alephgrid_auth::hex(&leaf)), ..ChainEntry::stub(r) }
    }

    /// The entry's leaf hash in the receipt log: computed from a full entry, carried by a stub.
    pub fn leaf(&self) -> Result<alephgrid_auth::merkle::Hash> {
        match (&self.body, &self.leaf_hash) {
            (Some(_), _) => {
                let (Some(at), Some(kind), Some(actor)) = (self.at_ms, &self.kind, &self.actor) else { bail!("entry {}: a full entry without its time, kind or actor", self.seq) };
                let entry = crate::governance::tlog::leaf_entry_of(self.seq, at, kind, self.space_id.as_deref(), self.workbook.as_deref(), actor, &self.hash, self.id_salt.as_deref());
                Ok(alephgrid_auth::merkle::leaf_hash(entry.as_bytes()))
            }
            (None, Some(h)) => alephgrid_auth::merkle::unhex_hash(h),
            (None, None) => bail!("entry {}: a stub without its leaf hash", self.seq),
        }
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
    verify_segment_ring(entries, &Keyring::single(public_hex, pq_public_hex)?)
}

/// [`verify_segment`] with a keyring (rotated receipt keys).
pub fn verify_segment_ring(entries: &[ChainEntry], ring: &Keyring) -> Result<SegmentReport> {
    let first = entries.first().ok_or_else(|| anyhow!("the segment is empty"))?;
    if first.seq == 1 && first.prev != "genesis" {
        bail!("entry 1 does not start the chain");
    }
    let mut report = SegmentReport { first: first.seq, last: first.seq, full: 0, stubs: 0, pq_checked: 0, anchor: first.prev.clone() };
    let mut prev = first.prev.clone();
    let mut last: Option<(String, Option<String>)> = None;
    let mut allowed: Option<(String, Option<String>)> = None;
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
        check_key_change(n, &last, &allowed, &e.kid, None)?;
        ring.check_ed(n, &e.hash, &e.alg, &e.kid, &e.sig)?;
        if let (true, Some(alg), Some(k), Some(sig)) = (ring.has_pq(), &e.pq_alg, &e.pq_kid, &e.pq_sig) {
            ring.check_pq(n, &e.hash, alg, k, sig)?;
            report.pq_checked += 1;
        }
        last = Some((e.kid.clone(), None));
        allowed = rotation_target(e.kind.as_deref(), e.body.as_deref());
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

/// A key given on the command line: a file holding a key document (JSON) or a bare key, or
/// the key itself.
fn key_arg(arg: &str) -> Result<String> {
    if Path::new(arg).exists() {
        return Ok(std::fs::read_to_string(arg).with_context(|| format!("reading {arg}"))?.trim().to_string());
    }
    Ok(arg.trim().to_string())
}

/// A `receipts.pub` document (or a hex key, as a JSON string) from the command line.
pub fn key_doc(arg: &str) -> Result<Value> {
    let text = key_arg(arg)?;
    Ok(serde_json::from_str::<Value>(&text).ok().filter(Value::is_object).unwrap_or(Value::String(text)))
}

/// The receipt keyring from `--public-key` (and `--pq-public-key` for a bare key).
pub fn key_ring(arg: &str, pq: Option<&str>) -> Result<Keyring> {
    match key_doc(arg)? {
        Value::String(hex) => Keyring::single(&hex, pq.map(key_arg).transpose()?.as_deref()),
        doc => Keyring::from_doc(&doc),
    }
}

/// A log verifier key from the command line: the C2SP key text, or a `log.pub` document.
pub fn log_key_text(arg: &str) -> Result<String> {
    let text = key_arg(arg)?;
    Ok(match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => v["verifier_key"].as_str().ok_or_else(|| anyhow!("the log key document has no verifier_key"))?.to_string(),
        _ => text,
    })
}

/// `alephgrid receipts verify FILE --public-key HEX|FILE` and
/// `alephgrid receipts export --data-dir DIR [--format jsonl|openlineage] [--out FILE]`.
pub fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage: alephgrid receipts verify FILE --public-key HEX_OR_FILE [--checkpoint FILE --log-key KEY_OR_FILE]\n       alephgrid receipts verify-proof BUNDLE.json [--public-key FILE] [--log-key KEY_OR_FILE] [--witness-key KEY]... [--json]\n       alephgrid receipts export [--data-dir DIR] [--format jsonl|openlineage] [--out FILE]";
    let mut it = args.into_iter();
    let sub = it.next().ok_or_else(|| anyhow!(usage))?;
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned();
    let flags_all = |name: &str| rest.windows(2).filter(|w| w[0] == name).map(|w| w[1].clone()).collect::<Vec<_>>();
    // The first argument that is neither a flag nor a flag's value.
    let positional = || {
        let mut skip = false;
        rest.iter()
            .find(|a| {
                if skip {
                    skip = false;
                    return false;
                }
                if a.starts_with("--") {
                    skip = a.as_str() != "--json";
                    return false;
                }
                true
            })
            .cloned()
    };
    match sub.as_str() {
        "verify" => {
            let file = positional().ok_or_else(|| anyhow!(usage))?;
            let key = flag("--public-key").ok_or_else(|| anyhow!("--public-key is required (the receipts.pub document at /.well-known/alephgrid/receipts.pub, or its hex key)"))?;
            // The receipts.pub document names both keys and retired ones; a bare hex key checks
            // Ed25519 only.
            let ring = key_ring(&key, flag("--pq-public-key").as_deref())?;
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?;
            let entries: Vec<Receipt> = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).with_context(|| format!("line {}", i + 1))).collect::<Result<_>>()?;
            let n = verify_chain(&entries, &ring)?;
            let pq = if ring.has_pq() { " (Ed25519 and ML-DSA-65)" } else { "" };
            println!("{n} receipt(s) verified: the chain is complete, in order, unchanged and signed{pq}");
            // With a checkpoint: the receipts rebuild its Merkle root, so this export is exactly
            // what the log committed to (witnesses saw the same checkpoint).
            if let Some(cp_file) = flag("--checkpoint") {
                let note = alephgrid_auth::note::Note::parse(&std::fs::read_to_string(&cp_file).with_context(|| format!("reading {cp_file}"))?)?;
                let cp = alephgrid_auth::note::Checkpoint::parse(&note.text)?;
                if let Some(k) = flag("--log-key") {
                    let v = alephgrid_auth::note::NoteVerifier::parse(&log_key_text(&k)?)?;
                    if v.verify_note(&note).is_none() {
                        bail!("the checkpoint's signature does not verify with the log key");
                    }
                }
                if (entries.len() as u64) < cp.size {
                    bail!("the checkpoint covers {} receipts; the file holds {}", cp.size, entries.len());
                }
                let mut b = alephgrid_auth::merkle::Builder::new();
                for e in &entries[..cp.size as usize] {
                    b.push(crate::governance::tlog::leaf_entry(e).as_bytes());
                }
                if b.root() != cp.root {
                    bail!("the first {} receipts do not rebuild the checkpoint's root: the log committed to something else", cp.size);
                }
                println!("the first {} receipt(s) rebuild the root of checkpoint {} of {}{}", cp.size, cp.size, cp.origin, if flag("--log-key").is_some() { ", signed by the log key" } else { "" });
            }
            Ok(())
        }
        "verify-proof" => {
            let file = positional().ok_or_else(|| anyhow!(usage))?;
            let bundle: Value = serde_json::from_str(&std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?).context("the proof bundle is not JSON")?;
            let receipts = match flag("--public-key") {
                Some(k) => Some(key_doc(&k)?),
                None => None,
            };
            let trusted = crate::governance::tlog::Trusted { receipts, log_key: flag("--log-key").map(|k| log_key_text(&k)).transpose()?, witness_keys: flags_all("--witness-key") };
            let report = crate::governance::tlog::verify_bundle(&bundle, &trusted)?;
            if rest.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("receipt {} is in checkpoint {} of {} (inclusion proof checked)", report.seq, report.checkpoint_size, report.origin);
                println!("{} receipt signature(s) checked; the checkpoint is signed by the log key; {} witness cosignature(s) valid", report.receipt_signatures, report.cosignatures);
                if report.cose_signatures > 0 {
                    println!("{} COSE signature(s) checked (SCITT signed statements and receipts)", report.cose_signatures);
                }
                if let Some(s) = report.sealed {
                    println!("also in sealed checkpoint {s} (Ed25519, ML-DSA-65 and SLH-DSA signatures checked)");
                }
                for a in &report.anchors {
                    println!("anchor {} at {}: {}", a["kind"].as_str().unwrap_or(""), a["service"].as_str().unwrap_or(""), a["attests"]);
                }
                for n in &report.notes {
                    println!("note: {n}");
                }
            }
            Ok(())
        }
        "export" => {
            let named = || std::env::var_os("ALEPHGRID_DATA_DIR").filter(|dir| !dir.is_empty());
            let data = flag("--data-dir").map(Into::into).or_else(named).map_or_else(crate::data_folder::default, PathBuf::from);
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
