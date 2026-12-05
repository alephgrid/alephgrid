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
//!   (crypto agility: verifiers accept only algorithms on their list, never fall back).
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

/// The only signature algorithm this version writes or accepts.
pub const ALG: &str = "ed25519";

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
}

/// The hash of an entry: SHA-256 of `prev`, a newline and `body`.
pub fn entry_hash(prev: &str, body: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(body.as_bytes());
    alephgrid_auth::hex(&h.finalize())
}

/// The receipt signing key.
pub struct Ledger {
    key: SigningKey,
    kid: String,
}

fn kid_of(public: &VerifyingKey) -> String {
    format!("rcpt-{}", &alephgrid_auth::hex(&Sha256::digest(public.as_bytes()))[..12])
}

impl Ledger {
    /// The key in `<control>/keys/receipts.key`, made at first start.
    pub fn open(control_dir: &Path) -> Result<Ledger> {
        let path = control_dir.join("keys").join("receipts.key");
        let seed: Zeroizing<[u8; 32]> = match std::fs::read(&path) {
            Ok(b) if b.len() == 32 => {
                let mut s = Zeroizing::new([0u8; 32]);
                s.copy_from_slice(&b);
                s
            }
            Ok(_) => bail!("{} must hold exactly 32 bytes", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => create_seed(&path)?,
            Err(e) => return Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
        };
        let key = SigningKey::from_bytes(&seed);
        let kid = kid_of(&key.verifying_key());
        Ok(Ledger { key, kid })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Hex Ed25519 signature of `data` with the receipt key (anchors sign the chain head).
    pub fn sign_hex(&self, data: &[u8]) -> String {
        alephgrid_auth::hex(&self.key.sign(data).to_bytes())
    }

    /// The public key, as served at `/.well-known/alephgrid/receipts.pub`.
    pub fn public(&self) -> Value {
        json!({ "alg": ALG, "kid": self.kid, "public_key": alephgrid_auth::hex(self.key.verifying_key().as_bytes()) })
    }

    /// Append an entry in one transaction: read the chain's head, link to it, sign.
    pub fn append(&self, store: &Store, kind: &str, space: Option<&str>, workbook: Option<&str>, actor: &str, body: &Value) -> Result<Receipt> {
        // serde_json maps are ordered by key, so this is canonical.
        let body = serde_json::to_string(body)?;
        store.txn(|c| {
            let head: Option<(i64, String)> = c.query_row("SELECT seq, hash FROM receipts ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let (seq, prev) = head.map(|(s, h)| (s as u64 + 1, h)).unwrap_or((1, "genesis".to_string()));
            let hash = entry_hash(&prev, &body);
            let sig = alephgrid_auth::hex(&self.key.sign(hash.as_bytes()).to_bytes());
            let at = crate::auth::now_ms();
            c.execute(
                "INSERT INTO receipts VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![seq as i64, at as i64, kind, space, workbook, actor, body, prev, hash, ALG, self.kid, sig],
            )?;
            Ok(Receipt { seq, at_ms: at, kind: kind.into(), space_id: space.map(str::to_string), workbook: workbook.map(str::to_string), actor: actor.into(), body: body.clone(), prev, hash, alg: ALG.into(), kid: self.kid.clone(), sig })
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

/// Every entry, oldest first (`after`: only entries with a larger `seq`).
pub fn entries(store: &Store, after: u64, limit: usize) -> Result<Vec<Receipt>> {
    store.txn(|c| {
        let mut s = c.prepare("SELECT seq, at_ms, kind, space_id, workbook, actor, body, prev, hash, alg, kid, sig FROM receipts WHERE seq > ? ORDER BY seq LIMIT ?")?;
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
            })
        })?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })
}

/// Check a sequence of entries (from the first) against a public key: consecutive `seq`,
/// each `prev` the previous `hash`, each `hash` recomputed, each signature valid. Returns the
/// number checked, or what is wrong and where.
pub fn verify(entries: &[Receipt], public_hex: &str) -> Result<usize> {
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
        prev = e.hash.clone();
    }
    Ok(entries.len())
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
fn chrono_like(ms: u64) -> String {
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
            let key = if Path::new(&key).exists() {
                let text = std::fs::read_to_string(&key)?;
                serde_json::from_str::<Value>(&text).ok().and_then(|v| v["public_key"].as_str().map(str::to_string)).unwrap_or(text)
            } else {
                key
            };
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {file}"))?;
            let entries: Vec<Receipt> = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).with_context(|| format!("line {}", i + 1))).collect::<Result<_>>()?;
            let n = verify(&entries, &key)?;
            println!("{n} receipt(s) verified: the chain is complete, in order, unchanged and signed");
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
        assert_eq!(chrono_like(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(chrono_like(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }
}
