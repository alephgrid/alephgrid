//! Keys in operation (docs/AUTH_ARCHITECTURE.md §11.2, §11.4; backlog EA.12).
//!
//! * The `mac` key signs short-lived state (the OIDC flow cookie). [`Store::mac_tag`].
//! * Online rotation for an instance admin: `mac` (ends flows in progress) and `enc` (every
//!   sealed secret is opened under the old key and sealed again under the new one, in one
//!   transaction). [`Store::rotate`].
//! * Offline, with the server stopped: [`rotate_master`] writes a new master key and bumps
//!   every derived version; every credential ends, because secrets are stored only as keyed
//!   hashes under the old pepper. `compromise` also replaces the workload identity key.
//!   The receipt key is never touched: old receipts must verify forever.
//!
//! A rotation is crash safe: the new key goes to `master.key.next` first, the database is
//! changed in one transaction that records the new pepper's fingerprint, and the file is
//! renamed last. At start, [`finish_pending_rotation`] renames or removes a leftover
//! `master.key.next` by comparing fingerprints.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use duckdb::{params, Connection, OptionalExt};
use ring::hmac;
use serde::Serialize;
use zeroize::Zeroizing;

use super::store::Store;

/// Purposes an instance admin may rotate on a running server.
pub const ONLINE_PURPOSES: &[&str] = &["mac", "enc", "wid"];

/// Tables whose rows hold a keyed hash of a secret, and what ends them on a pepper change.
const DELETED_ON_PEPPER_CHANGE: &[&str] = &["sessions", "oauth_tokens"];
const REVOKED_ON_PEPPER_CHANGE: &[&str] = &["tokens", "agent_connections", "invites"];

fn seal_with(key: &[u8; 32], version: u32, purpose: &str, plaintext: &[u8]) -> Result<String> {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| anyhow!("sealing key"))?);
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("random source: {e}"))?;
    let mut data = plaintext.to_vec();
    k.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(purpose.as_bytes()), &mut data).map_err(|_| anyhow!("sealing failed"))?;
    Ok(format!("v{version}:{}{}", alephgrid_auth::hex(&nonce), alephgrid_auth::hex(&data)))
}

fn unseal_with(key: &[u8; 32], version: u32, purpose: &str, sealed: &str) -> Result<Zeroizing<Vec<u8>>> {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
    let raw = sealed
        .strip_prefix(&format!("v{version}:"))
        .and_then(alephgrid_auth::unhex)
        .filter(|b| b.len() > 12 + 16)
        .ok_or_else(|| anyhow!("a sealed value is not under key version {version}"))?;
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| anyhow!("sealing key"))?);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&raw[..12]);
    let mut data = raw[12..].to_vec();
    let plain = k.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(purpose.as_bytes()), &mut data).map_err(|_| anyhow!("a sealed value does not open"))?;
    Ok(Zeroizing::new(plain.to_vec()))
}

/// Every sealed column: `(table, id column, sealed column, seal purpose)`.
/// Every sealed value: `(table, id column, sealed column, purpose, which rows)`.
const SEALED: &[(&str, &str, &str, &str, &str)] = &[
    ("lake_connections", "id", "secret", crate::governance::lake::SEAL_PURPOSE, "secret IS NOT NULL"),
    ("lake_connections", "id", "write_secret", crate::governance::lake::WRITE_SEAL_PURPOSE, "write_secret IS NOT NULL"),
    ("assistant_keys", "id", "secret", crate::governance::assistant::SEAL_PURPOSE, "secret IS NOT NULL"),
    ("settings", "key", "value", super::oidc::SEAL_PURPOSE, "key = 'oidc.client_secret'"),
];

/// Open every sealed value under `old` and seal it again under `new`, inside `c`'s transaction.
fn reseal_all(c: &Connection, old: (u32, &[u8; 32]), new: (u32, &[u8; 32])) -> Result<usize> {
    let mut n = 0;
    for (table, id, col, purpose, filter) in SEALED {
        let rows: Vec<(String, String)> = {
            let mut s = c.prepare(&format!("SELECT {id}, {col} FROM {table} WHERE {filter}"))?;
            let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            r.collect::<duckdb::Result<_>>()?
        };
        for (row, sealed) in rows {
            let plain = unseal_with(old.1, old.0, purpose, &sealed).with_context(|| format!("{table} {row}"))?;
            c.execute(&format!("UPDATE {table} SET {col} = ? WHERE {id} = ?"), params![seal_with(new.1, new.0, purpose, &plain)?, row])?;
            n += 1;
        }
    }
    Ok(n)
}

fn setting(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.query_row("SELECT value FROM settings WHERE key = ?", params![key], |r| r.get(0)).optional()?)
}

fn version(c: &Connection, key: &str) -> Result<u32> {
    Ok(setting(c, key)?.map(|v| v.parse()).transpose().map_err(|_| anyhow!("unexpected {key}"))?.unwrap_or(1))
}

/// What a rotation did, for the audit log and the console.
#[derive(Debug, Serialize)]
pub struct Rotated {
    pub purpose: String,
    pub version: u32,
    /// Sealed values sealed again (`enc`, master).
    pub resealed: usize,
    /// Credentials ended (master, compromise).
    pub ended: usize,
}

impl Store {
    /// HMAC-SHA256 of `data` under the current `mac` key, with the key's version:
    /// `(version, tag)`.
    pub fn mac_tag(&self, data: &[u8]) -> (u32, [u8; 32]) {
        let mac = self.mac.read().unwrap();
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &mac.1[..]), data);
        let mut out = [0u8; 32];
        out.copy_from_slice(tag.as_ref());
        (mac.0, out)
    }

    /// Whether `tag` is `data`'s tag under the current `mac` key version `version`.
    pub fn mac_verify(&self, version: u32, data: &[u8], tag: &[u8]) -> bool {
        let mac = self.mac.read().unwrap();
        mac.0 == version && hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, &mac.1[..]), data, tag).is_ok()
    }

    /// The current `mac` key itself, for libraries that take a key (JWT signing).
    pub fn mac_key(&self) -> (u32, Zeroizing<[u8; 32]>) {
        let mac = self.mac.read().unwrap();
        (mac.0, mac.1.clone())
    }

    /// Rotate `mac` or `enc` on a running server (EA.12.1). `wid` is rotated by its owner
    /// ([`crate::governance::broker::Wid::rotate`]).
    pub fn rotate(&self, purpose: &str) -> Result<Rotated> {
        let master = self.provider.master().context("loading the master key")?;
        match purpose {
            "mac" => {
                let mut mac = self.mac.write().unwrap();
                let next = mac.0 + 1;
                let key = alephgrid_auth::derive(&master, "mac", next);
                self.txn(|c| Store::set_setting(c, "auth.mac_version", &next.to_string()))?;
                *mac = (next, key);
                Ok(Rotated { purpose: "mac".into(), version: next, resealed: 0, ended: 0 })
            }
            "enc" => {
                let mut seal = self.seal.write().unwrap();
                let next = seal.0 + 1;
                let key = alephgrid_auth::derive(&master, "enc", next);
                let old = (seal.0, &*seal.1);
                let resealed = self.txn(|c| {
                    let n = reseal_all(c, old, (next, &key))?;
                    Store::set_setting(c, "auth.enc_version", &next.to_string())?;
                    Ok(n)
                })?;
                *seal = (next, key);
                Ok(Rotated { purpose: "enc".into(), version: next, resealed, ended: 0 })
            }
            other => bail!(super::Denied::BadRequest(format!("{other} cannot be rotated here; rotate one of mac, enc, wid, or use `alephgrid keys rotate-master` with the server stopped"))),
        }
    }
}

/// Finish or undo a rotation that stopped before its last step (called at start, before the
/// master key is read). The database says which key it was rekeyed to.
pub fn finish_pending_rotation(c: &Connection, provider: &dyn alephgrid_auth::KeyProvider) -> Result<()> {
    let Some(staged) = provider.staged()? else { return Ok(()) };
    let master = staged.master()?;
    let pepper = alephgrid_auth::Pepper::from_master(&master, version(c, "auth.pepper_version")?);
    if setting(c, "auth.pepper_fingerprint")?.as_deref() == Some(pepper.fingerprint().as_str()) {
        tracing::warn!("finishing a master key rotation ({}) that stopped before its last step", provider.id());
        provider.promote()
    } else {
        tracing::warn!("discarding a staged master key ({}): its rotation stopped before it changed anything", provider.id());
        provider.discard_staged()
    }
}

/// Offline: write a new master key and rekey the control database (`alephgrid keys
/// rotate-master`, or `compromise` with `compromise = true`). The server must be stopped.
pub fn rotate_master(control_dir: &Path, key: &alephgrid_auth::KeySource, compromise: bool) -> Result<Rotated> {
    if matches!(key, alephgrid_auth::KeySource::Value(_)) {
        bail!("the master key is given in ALEPHGRID_MASTER_KEY; keep it in a file (--master-key-file), a keychain or a KMS to rotate it here");
    }
    let db = control_dir.join("control.duckdb");
    let store = Store::open_keyed(&db, &[], key).with_context(|| format!("opening {} (is the server stopped?)", db.display()))?;
    let provider = key.provider(control_dir)?;
    let new_master = provider.stage_next()?.master()?;
    let result = store.txn(|c| {
        let pepper_v = version(c, "auth.pepper_version")? + 1;
        let enc_v = version(c, "auth.enc_version")? + 1;
        let mac_v = version(c, "auth.mac_version")? + 1;
        let old_enc = store.seal.read().unwrap();
        let new_enc = alephgrid_auth::derive(&new_master, "enc", enc_v);
        let resealed = reseal_all(c, (old_enc.0, &*old_enc.1), (enc_v, &new_enc))?;
        let now = super::now_ms() as i64;
        let mut ended = 0;
        for t in DELETED_ON_PEPPER_CHANGE {
            ended += c.execute(&format!("DELETE FROM {t}"), [])?;
        }
        for t in REVOKED_ON_PEPPER_CHANGE {
            ended += c.execute(&format!("UPDATE {t} SET revoked_at = ? WHERE revoked_at IS NULL"), params![now])?;
        }
        let pepper = alephgrid_auth::Pepper::from_master(&new_master, pepper_v);
        Store::set_setting(c, "auth.pepper_version", &pepper_v.to_string())?;
        Store::set_setting(c, "auth.pepper_fingerprint", &pepper.fingerprint())?;
        Store::set_setting(c, "auth.enc_version", &enc_v.to_string())?;
        Store::set_setting(c, "auth.mac_version", &mac_v.to_string())?;
        Ok(Rotated { purpose: if compromise { "compromise".into() } else { "master".into() }, version: pepper_v, resealed, ended })
    });
    let rotated = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = provider.discard_staged();
            return Err(e);
        }
    };
    drop(store);
    provider.promote()?;
    if compromise {
        // A new workload identity key at next start; third parties fetch it from the JWKS.
        let wid = control_dir.join("keys").join("wid.key");
        if wid.exists() {
            std::fs::remove_file(&wid).with_context(|| format!("removing {}", wid.display()))?;
        }
        let prev = control_dir.join("keys").join("wid.prev.key");
        let _ = std::fs::remove_file(prev);
    }
    Ok(rotated)
}
