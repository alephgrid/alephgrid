//! Signing keys: which key signs what, the signed list of them, and rotation
//! (docs/SECURITY.md, "Signing keys").
//!
//! Four uses, four key sets (`ledger.rs` holds them): `receipts`, `checkpoints`, `evidence`
//! and `root`. The root key (SLH-DSA, hash-based) signs the list of the other keys, served at
//! `/.well-known/alephgrid/signing-keys.json`, and every rotation. A rotation is offline
//! (`alephgrid keys rotate-signing ROLE` with the server stopped) and crash safe:
//!
//! 1. the new keys are written beside the old ones as `<file>.next`;
//! 2. a `key` receipt is appended, signed with the old receipt key: the role, the old and new
//!    public keys, and the root key's signature over both (a root rotation is signed by the old
//!    and the new root);
//! 3. the old public keys are recorded in `signing_keys` (published under `previous`, so what
//!    they signed still verifies) and the `.next` files replace the old ones.
//!
//! At start, `.next` files named by a rotation receipt finish step 3; any others are removed.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, OptionalExt};
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::Store;
use crate::governance::ledger::{self, kid_for, Ledger};

/// The uses a key set can have.
pub const ROLES: [&str; 4] = ["receipts", "checkpoints", "evidence", "root"];
/// What the root key signs over the key list (followed by its SHA-256).
pub const MANIFEST_STATEMENT: &str = "alephgrid-signing-keys\n";
/// What the root key signs over a rotation (followed by its SHA-256).
pub const ROTATION_STATEMENT: &str = "alephgrid-key-rotation\n";

/// The key files of a role and how each is made: `(file, kind)`; kind `ed`, `mldsa` or `slh`.
fn files(role: &str) -> Result<&'static [(&'static str, &'static str)]> {
    Ok(match role {
        "receipts" => &[("receipts.key", "ed"), ("receipts.mldsa.key", "mldsa")],
        "checkpoints" => &[("log.key", "ed"), ("log.mldsa.key", "mldsa"), ("log.slhdsa.key", "slh")],
        "evidence" => &[("evidence.key", "ed"), ("evidence.mldsa.key", "mldsa")],
        "root" => &[("root.slhdsa.key", "slh")],
        other => bail!("unknown key role {other:?}: use {}", ROLES.join(", ")),
    })
}

fn next_path(dir: &Path, file: &str) -> PathBuf {
    dir.join(format!("{file}.next"))
}

/// The public key document of `role` for the key files in `dir`, read with `suffix`
/// (`""` or `".next"`), in the shape `receipts.pub` uses.
fn public_doc(dir: &Path, role: &str, suffix: &str) -> Result<Value> {
    let read = |f: &str| -> Result<Vec<u8>> { std::fs::read(dir.join(format!("{f}{suffix}"))).with_context(|| format!("reading {f}{suffix}")) };
    let ed = |f: &str, prefix: &str| -> Result<Value> {
        let seed: [u8; 32] = read(f)?.try_into().map_err(|_| anyhow!("{f} must hold 32 bytes"))?;
        let pk = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
        Ok(json!({ "alg": ledger::ALG, "kid": kid_for(prefix, &pk), "public_key": alephgrid_auth::hex(&pk) }))
    };
    let pq = |f: &str, prefix: &str| -> Result<Value> {
        let seed: [u8; 32] = read(f)?.try_into().map_err(|_| anyhow!("{f} must hold 32 bytes"))?;
        let pk = alephgrid_auth::pq::PqKey::from_seed(&seed).public();
        Ok(json!({ "alg": ledger::PQ_ALG, "kid": kid_for(prefix, &pk), "public_key": alephgrid_auth::hex(&pk) }))
    };
    let slh = |f: &str, prefix: &str| -> Result<Value> {
        let pk = alephgrid_auth::slh::SlhKey::from_secret(&zeroize::Zeroizing::new(read(f)?))?.public();
        Ok(json!({ "alg": alephgrid_auth::slh::ALG, "kid": kid_for(prefix, &pk), "public_key": alephgrid_auth::hex(&pk) }))
    };
    Ok(match role {
        "receipts" => {
            let mut v = ed("receipts.key", "rcpt")?;
            v["pq"] = pq("receipts.mldsa.key", "rcpt-pq")?;
            v
        }
        "checkpoints" => {
            let mut v = ed("log.key", "log")?;
            v["pq"] = pq("log.mldsa.key", "log-pq")?;
            v["slh"] = slh("log.slhdsa.key", "log-slh")?;
            v
        }
        "evidence" => {
            let mut v = ed("evidence.key", "evid")?;
            v["pq"] = pq("evidence.mldsa.key", "evid-pq")?;
            v
        }
        "root" => slh("root.slhdsa.key", "root-slh")?,
        other => bail!("unknown key role {other:?}"),
    })
}

/// Canonical JSON (keys sorted, no spaces).
fn canonical(v: &Value) -> String {
    v.to_string()
}

fn sha_hex(s: &str) -> String {
    alephgrid_auth::hex(&Sha256::digest(s.as_bytes()))
}

/// The list of signing keys, signed by the root key (SLH-DSA).
pub fn manifest(l: &Ledger) -> Result<Value> {
    let mut body = json!({
        "format": "alephgrid-signing-keys",
        "version": 1,
        "origin": l.origin(),
        "issued_at_ms": crate::auth::now_ms(),
        "root": l.root_public(),
        "keys": { "receipts": l.public(), "checkpoints": l.log_public(), "evidence": l.evidence_public() },
        "previous": { "root": l.previous("root") },
        "uses": {
            "receipts": "every receipt (Ed25519 and ML-DSA-65 over its hash), and COSE signed statements",
            "checkpoints": "every checkpoint of the receipt log (Ed25519, the key witnesses check); sealed checkpoints also ML-DSA-65 and SLH-DSA; COSE receipts",
            "evidence": "evidence pack and backup manifests",
            "root": "this list and every key rotation",
        },
    });
    let statement = format!("{MANIFEST_STATEMENT}{}", sha_hex(&canonical(&body)));
    body["signature"] = json!({ "alg": alephgrid_auth::slh::ALG, "kid": l.root_kid(), "statement": statement, "sig": l.root_sign_hex(statement.as_bytes())? });
    Ok(body)
}

/// Check a key list's root signature, with `root_public_hex` when given (else the list's own
/// root key, which proves only that the list is whole).
pub fn verify_manifest(doc: &Value, root_public_hex: Option<&str>) -> Result<()> {
    let mut body = doc.clone();
    let sig = body.as_object_mut().and_then(|o| o.remove("signature")).ok_or_else(|| anyhow!("the key list is not signed"))?;
    let statement = format!("{MANIFEST_STATEMENT}{}", sha_hex(&canonical(&body)));
    if sig["statement"].as_str() != Some(statement.as_str()) {
        bail!("the key list's signature is over another list");
    }
    let root = root_public_hex.map(str::to_string).or_else(|| body["root"]["public_key"].as_str().map(str::to_string)).ok_or_else(|| anyhow!("no root key"))?;
    let pk = alephgrid_auth::unhex(&root).ok_or_else(|| anyhow!("the root key must be hex"))?;
    let s = alephgrid_auth::unhex(sig["sig"].as_str().unwrap_or("")).ok_or_else(|| anyhow!("malformed root signature"))?;
    if !alephgrid_auth::slh::verify(&pk, ledger::ROOT_CONTEXT, statement.as_bytes(), &s) {
        bail!("the root signature over the key list does not verify");
    }
    Ok(())
}

/// Check a `key` receipt's root signature(s): the old root (or the given one) signed the
/// rotation; a root rotation is also signed by the new root.
pub fn verify_rotation(body: &Value, root_public_hex: &str) -> Result<()> {
    let statement = rotation_statement(body["role"].as_str().unwrap_or(""), &body["old"], &body["new"], body["at_ms"].as_u64().unwrap_or(0));
    let check = |pk_hex: &str, sig: &Value| -> Result<()> {
        let pk = alephgrid_auth::unhex(pk_hex).ok_or_else(|| anyhow!("the root key must be hex"))?;
        let s = alephgrid_auth::unhex(sig["sig"].as_str().unwrap_or("")).ok_or_else(|| anyhow!("malformed root signature"))?;
        if !alephgrid_auth::slh::verify(&pk, ledger::ROOT_CONTEXT, statement.as_bytes(), &s) {
            bail!("the root signature over the rotation does not verify");
        }
        Ok(())
    };
    check(root_public_hex, &body["root"])?;
    if body["role"] == "root" {
        check(body["new"]["public_key"].as_str().unwrap_or(""), &body["new_root"])?;
    }
    Ok(())
}

/// Check the root signature of the `key` receipt `seq` (every `key` receipt records a rotation).
/// `roots` holds the root keys trusted so far; a rotation of the root adds the new one.
pub fn check_rotation_receipt(seq: u64, body: &str, roots: &mut Vec<Value>) -> Result<()> {
    let b: Value = serde_json::from_str(body).with_context(|| format!("entry {seq}"))?;
    let kid = b["root"]["kid"].as_str().unwrap_or("");
    let root = roots.iter().find(|r| r["kid"] == kid).and_then(|r| r["public_key"].as_str()).ok_or_else(|| anyhow!("entry {seq}: the key rotation is signed by root key {kid:?}, which is not among the root keys known"))?;
    verify_rotation(&b, root).with_context(|| format!("entry {seq}"))?;
    if b["role"] == "root" {
        roots.push(b["new"].clone());
    }
    Ok(())
}

/// The root keys a signed key list names: the present one and those before it.
pub fn roots_of(list: &Value) -> Vec<Value> {
    std::iter::once(&list["root"]).chain(list["previous"]["root"].as_array().into_iter().flatten()).filter(|r| r["public_key"].is_string()).cloned().collect()
}

fn rotation_statement(role: &str, old: &Value, new: &Value, at_ms: u64) -> String {
    format!("{ROTATION_STATEMENT}{}", sha_hex(&canonical(&json!({ "role": role, "old": old, "new": new, "at_ms": at_ms }))))
}

/// Retired public keys per role (from `signing_keys`), to publish under `previous`.
pub fn previous(store: &Store) -> Result<std::collections::BTreeMap<String, Vec<Value>>> {
    let rows: Vec<(String, String)> = store.txn(|c| {
        let mut s = c.prepare("SELECT role, doc FROM signing_keys ORDER BY retired_at DESC")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
    })?;
    let mut out: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
    for (role, doc) in rows {
        if let Ok(v) = serde_json::from_str::<Value>(&doc) {
            out.entry(role).or_default().push(v);
        }
    }
    Ok(out)
}

fn record_retired(store: &Store, role: &str, old: &Value, at: u64, seq: Option<u64>) -> Result<()> {
    let kid = old["kid"].as_str().ok_or_else(|| anyhow!("the old key has no id"))?.to_string();
    let doc = canonical(old);
    store.txn_retry(|c| {
        let have: Option<String> = c.query_row("SELECT kid FROM signing_keys WHERE kid = ?", params![kid], |r| r.get(0)).optional()?;
        if have.is_none() {
            c.execute("INSERT INTO signing_keys (kid, role, doc, retired_at, rotation_seq) VALUES (?, ?, ?, ?, ?)", params![kid, role, doc, at as i64, seq.map(|s| s as i64)])?;
        }
        Ok(())
    })
}

fn promote(dir: &Path, role: &str) -> Result<()> {
    for (f, _) in files(role)? {
        let next = next_path(dir, f);
        if next.exists() {
            std::fs::rename(&next, dir.join(f)).with_context(|| format!("moving {f}.next over {f}"))?;
        }
    }
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// The `key` receipt that names `new_kid` as a role's new key, if one was written.
fn rotation_receipt(store: &Store, new_kid: &str) -> Result<Option<(u64, Value)>> {
    let needle = format!("\"kid\":{}", serde_json::to_string(new_kid)?);
    let found: Option<(i64, String)> = store.txn(|c| {
        Ok(c.query_row("SELECT seq, body FROM receipts WHERE kind = 'key' AND contains(body, ?) ORDER BY seq DESC LIMIT 1", params![needle], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    })?;
    Ok(match found {
        Some((seq, body)) => {
            let b: Value = serde_json::from_str(&body)?;
            (b["new"]["kid"].as_str() == Some(new_kid)).then_some((seq as u64, b))
        }
        None => None,
    })
}

/// Finish a rotation that stopped after its receipt (promote its `.next` files), or throw
/// away the `.next` files of one that stopped before. Run at start, before the keys load.
pub fn finish_pending(control_dir: &Path, store: &Store) -> Result<()> {
    let dir = control_dir.join("keys");
    for role in ROLES {
        let fs = files(role)?;
        if !fs.iter().any(|(f, _)| next_path(&dir, f).exists()) {
            continue;
        }
        let complete = fs.iter().all(|(f, _)| next_path(&dir, f).exists());
        let new = if complete { public_doc(&dir, role, ".next").ok() } else { None };
        match new.as_ref().and_then(|n| n["kid"].as_str()).map(|k| rotation_receipt(store, k)).transpose()?.flatten() {
            Some((seq, body)) => {
                record_retired(store, role, &body["old"], body["at_ms"].as_u64().unwrap_or(0), Some(seq))?;
                promote(&dir, role)?;
                tracing::info!("finished the rotation of the {role} keys recorded in receipt {seq}");
            }
            None => {
                for (f, _) in fs {
                    let _ = std::fs::remove_file(next_path(&dir, f));
                }
                tracing::warn!("removed the new {role} keys of a rotation that stopped before its receipt was written");
            }
        }
    }
    Ok(())
}

fn write_new(dir: &Path, file: &str, kind: &str) -> Result<()> {
    let path = next_path(dir, file);
    let bytes: zeroize::Zeroizing<Vec<u8>> = match kind {
        "slh" => ledger::new_slh()?.secret(),
        _ => {
            let mut seed = zeroize::Zeroizing::new(vec![0u8; 32]);
            getrandom::fill(&mut seed[..]).map_err(|e| anyhow!("random source: {e}"))?;
            seed
        }
    };
    ledger::write_private(&path, &bytes).with_context(|| format!("writing {}", path.display()))
}

/// Rotate the keys of `role` (the server stopped): new keys, a `key` receipt signed with the
/// old receipt key and the root key, the old public keys kept for verification. Returns the
/// receipt.
pub fn rotate(control_dir: &Path, store: &Store, role: &str) -> Result<ledger::Receipt> {
    finish_pending(control_dir, store)?;
    let dir = control_dir.join("keys");
    let fs = files(role)?;
    let mut l = Ledger::open(control_dir)?;
    if let Some(o) = store.setting("log.origin")? {
        l.set_origin(o);
    }
    crate::governance::tlog::catch_up(store)?;
    let old = public_doc(&dir, role, "")?;
    for (f, kind) in fs {
        if next_path(&dir, f).exists() {
            bail!("{} exists: a rotation is in progress; start the server once to finish it", next_path(&dir, f).display());
        }
        write_new(&dir, f, kind)?;
    }
    let result = (|| -> Result<ledger::Receipt> {
        let new = public_doc(&dir, role, ".next")?;
        let at = crate::auth::now_ms();
        let statement = rotation_statement(role, &old, &new, at);
        let mut body = json!({
            "action": "key_rotated", "role": role, "old": old, "new": new, "at_ms": at,
            "root": { "alg": alephgrid_auth::slh::ALG, "kid": l.root_kid(), "sig": l.root_sign_hex(statement.as_bytes())? },
        });
        if role == "root" {
            let secret = zeroize::Zeroizing::new(std::fs::read(next_path(&dir, "root.slhdsa.key"))?);
            let new_root = alephgrid_auth::slh::SlhKey::from_secret(&secret)?;
            body["new_root"] = json!({ "alg": alephgrid_auth::slh::ALG, "kid": new["kid"], "sig": alephgrid_auth::hex(&new_root.sign(ledger::ROOT_CONTEXT, statement.as_bytes())?) });
        }
        l.append(store, "key", None, None, "server", &body)
    })();
    match result {
        Ok(r) => {
            record_retired(store, role, &old, r.at_ms, Some(r.seq))?;
            promote(&dir, role)?;
            Ok(r)
        }
        Err(e) => {
            for (f, _) in fs {
                let _ = std::fs::remove_file(next_path(&dir, f));
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_key_rotation_is_a_receipt_and_the_chain_still_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join(".control");
        std::fs::create_dir_all(&control).unwrap();
        let store = Store::open(&control.join("control.duckdb")).unwrap();
        let before = Ledger::open(&control).unwrap();
        before.append(&store, "read", None, None, "agent:a", &json!({ "i": 1 })).unwrap();
        let old_doc = before.public();
        let before_root = before.root_public();
        let root = before.root_public()["public_key"].as_str().unwrap().to_string();
        drop(before);
        let r = rotate(&control, &store, "receipts").unwrap();
        assert_eq!(r.kind, "key");
        let body: Value = serde_json::from_str(&r.body).unwrap();
        verify_rotation(&body, &root).unwrap();
        let mut roots = vec![before_root.clone()];
        check_rotation_receipt(r.seq, &r.body, &mut roots).unwrap();
        let mut forged = body.clone();
        forged["new"]["kid"] = json!("rcpt-forged");
        assert!(check_rotation_receipt(r.seq, &forged.to_string(), &mut roots).is_err(), "the root did not sign this key");
        assert!(check_rotation_receipt(r.seq, &r.body, &mut Vec::new()).is_err(), "an unknown root");
        let mut after = Ledger::open(&control).unwrap();
        assert_ne!(after.kid(), old_doc["kid"].as_str().unwrap());
        after.set_previous(previous(&store).unwrap());
        after.append(&store, "read", None, None, "agent:a", &json!({ "i": 2 })).unwrap();
        let all = ledger::entries(&store, 0, 10).unwrap();
        let ring = ledger::Keyring::from_doc(&after.public()).unwrap();
        assert_eq!(ledger::verify_chain(&all, &ring).unwrap(), 3);
        // The old key alone does not verify the entry after the rotation.
        assert!(ledger::verify_chain(&all, &ledger::Keyring::from_doc(&old_doc).unwrap()).is_err());
        // A key change without a rotation receipt is refused.
        let mut forged = all.clone();
        forged.remove(1);
        assert!(ledger::verify_chain(&forged, &ring).is_err());
        let m = manifest(&after).unwrap();
        verify_manifest(&m, Some(&root)).unwrap();
        let mut changed = m.clone();
        changed["keys"]["evidence"]["kid"] = json!("evid-forged");
        assert!(verify_manifest(&changed, Some(&root)).is_err());
        // After the root itself is rotated, the old root vouches for the new one.
        drop(after);
        let r2 = rotate(&control, &store, "root").unwrap();
        let r3 = rotate(&control, &store, "evidence").unwrap();
        assert!(check_rotation_receipt(r3.seq, &r3.body, &mut roots.clone()).is_err(), "the new root is not known yet");
        check_rotation_receipt(r2.seq, &r2.body, &mut roots).unwrap();
        check_rotation_receipt(r3.seq, &r3.body, &mut roots).unwrap();
    }
}
