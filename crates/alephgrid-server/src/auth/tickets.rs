//! Tickets between Alephgrid processes (docs/AUTH_ARCHITECTURE.md §10.4; backlog EA.14.4,
//! E11.1.4): short PASETO `v4.public` tokens signed with the `tkt` key
//! (`.control/keys/ticket.key`, Ed25519), published at `/.well-known/alephgrid/keys.json`.
//!
//! A ticket names its issuer, its audience (also bound as the implicit assertion, so a ticket
//! for one node never verifies at another), a subject, a scope, at most 5 minutes of life and
//! a `jti` used once. It can carry a `decision` (a receipt id and changeset digest) so the
//! receiver can check that a person approved exactly this change. Bearer tokens of people or
//! agents never cross a process boundary; tickets do.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde_json::{json, Value};
use zeroize::Zeroizing;

/// Longest a ticket may live.
pub const MAX_SECS: u64 = 300;
const LEEWAY: u64 = 30;

pub struct Tickets {
    key: SigningKey,
    pub kid: String,
    /// Keys of other processes this one accepts tickets from: kid → (key, issuer).
    trusted: RwLock<HashMap<String, (VerifyingKey, String)>>,
    seen: Mutex<HashMap<String, u64>>,
}

fn kid_of(key: &VerifyingKey) -> String {
    format!("tkt-{}", &alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(key.as_bytes()))[..12])
}

impl Tickets {
    /// The key in `<control>/keys/ticket.key`, made at first start.
    pub fn open(control_dir: &Path) -> Result<Tickets> {
        let path: PathBuf = control_dir.join("keys").join("ticket.key");
        let bytes: Zeroizing<Vec<u8>> = match std::fs::read(&path) {
            Ok(b) => Zeroizing::new(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut b = Zeroizing::new(vec![0u8; 32]);
                getrandom::fill(&mut b[..]).map_err(|e| anyhow!("random source: {e}"))?;
                std::fs::create_dir_all(path.parent().unwrap_or(control_dir))?;
                let mut o = std::fs::OpenOptions::new();
                o.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    o.mode(0o600);
                }
                let mut f = alephgrid_auth::private::open_new(&o, &path).with_context(|| format!("creating {}", path.display()))?;
                std::io::Write::write_all(&mut f, &b)?;
                f.sync_all()?;
                b
            }
            Err(e) => return Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
        };
        let arr: [u8; 32] = bytes.as_slice().try_into().map_err(|_| anyhow!("{} must hold 32 bytes", path.display()))?;
        let key = SigningKey::from_bytes(&arr);
        let kid = kid_of(&key.verifying_key());
        Ok(Tickets { key, kid, trusted: RwLock::new(HashMap::new()), seen: Mutex::new(HashMap::new()) })
    }

    /// `/.well-known/alephgrid/keys.json`
    pub fn keys_json(&self, issuer: &str) -> Value {
        json!({ "keys": [{ "kid": self.kid, "kty": "OKP", "crv": "Ed25519", "alg": "v4.public", "use": "ticket", "iss": issuer, "x": alephgrid_auth::webauthn::b64(self.key.verifying_key().as_bytes()) }] })
    }

    /// Trust the keys in a keys.json document (another node's), each for its `iss`.
    pub fn trust(&self, doc: &Value) -> Result<usize> {
        let mut n = 0;
        let mut t = self.trusted.write().unwrap();
        for k in doc["keys"].as_array().into_iter().flatten() {
            if k["kty"] != "OKP" || k["crv"] != "Ed25519" {
                continue;
            }
            let x = k["x"].as_str().and_then(|x| alephgrid_auth::webauthn::unb64(x).ok()).ok_or_else(|| anyhow!("a trusted key has no x"))?;
            let arr: [u8; 32] = x.try_into().map_err(|_| anyhow!("a trusted key is not 32 bytes"))?;
            let vk = VerifyingKey::from_bytes(&arr).map_err(|_| anyhow!("a trusted key is not valid"))?;
            let iss = k["iss"].as_str().ok_or_else(|| anyhow!("a trusted key has no iss"))?.to_string();
            t.insert(kid_of(&vk), (vk, iss));
            n += 1;
        }
        Ok(n)
    }

    /// A ticket from `issuer` to `audience` for `subject` with `scope`, living `secs` (≤ 300).
    pub fn issue(&self, issuer: &str, audience: &str, subject: &str, scope: &str, secs: u64, extra: Value) -> String {
        let now = super::now_ms() / 1000;
        let mut claims = json!({ "iss": issuer, "aud": audience, "sub": subject, "scope": scope, "iat": now, "exp": now + secs.min(MAX_SECS), "jti": super::random_id() });
        if let (Some(c), Some(e)) = (claims.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                if !c.contains_key(k) {
                    c.insert(k.clone(), v.clone());
                }
            }
        }
        let footer = json!({ "kid": self.kid }).to_string();
        alephgrid_auth::ticket::sign(&self.key, claims.to_string().as_bytes(), footer.as_bytes(), audience.as_bytes())
    }

    /// Check a ticket meant for `me` with `scope`: signature (own key or a trusted one, whose
    /// issuer must match), audience, time, scope, and that its `jti` is new. Returns the claims.
    pub fn verify(&self, token: &str, me: &str, scope: &str) -> Result<Value> {
        let footer: Value = serde_json::from_slice(&alephgrid_auth::ticket::footer(token)?).map_err(|_| anyhow!("a ticket's footer is not JSON"))?;
        let kid = footer["kid"].as_str().ok_or_else(|| anyhow!("a ticket names no key"))?;
        let (key, issuer) = if kid == self.kid {
            (self.key.verifying_key(), None)
        } else {
            let t = self.trusted.read().unwrap();
            let (k, i) = t.get(kid).ok_or_else(|| anyhow!("a ticket is signed by an unknown key"))?;
            (*k, Some(i.clone()))
        };
        let message = alephgrid_auth::ticket::verify(&key, token, me.as_bytes())?;
        let c: Value = serde_json::from_slice(&message).map_err(|_| anyhow!("a ticket's claims are not JSON"))?;
        if let Some(i) = issuer {
            // A node's realms speak for it under its address (`<node>/realms/<slug>`).
            let iss = c["iss"].as_str().unwrap_or("");
            if iss != i && !iss.strip_prefix(i.as_str()).is_some_and(|r| r.starts_with("/realms/") && !r[8..].contains('/')) {
                bail!("a ticket's issuer does not own its key");
            }
        }
        if c["aud"].as_str() != Some(me) {
            bail!("a ticket is for another audience");
        }
        if c["scope"].as_str() != Some(scope) {
            bail!("a ticket is for another scope");
        }
        let now = super::now_ms() / 1000;
        let (iat, exp) = (c["iat"].as_u64().unwrap_or(0), c["exp"].as_u64().unwrap_or(0));
        if exp + LEEWAY < now || iat > now + LEEWAY || exp.saturating_sub(iat) > MAX_SECS {
            bail!("a ticket is expired or lives too long");
        }
        let jti = c["jti"].as_str().ok_or_else(|| anyhow!("a ticket has no jti"))?;
        let mut seen = self.seen.lock().unwrap();
        seen.retain(|_, until| *until + LEEWAY >= now);
        if seen.insert(format!("{kid} {jti}"), exp).is_some() {
            bail!("a ticket was used twice");
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tickets(seed: u8) -> Tickets {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let kid = kid_of(&key.verifying_key());
        Tickets { key, kid, trusted: RwLock::new(HashMap::new()), seen: Mutex::new(HashMap::new()) }
    }

    #[test]
    fn nodes_trust_each_other_once() {
        let a = tickets(1);
        let b = tickets(2);
        b.trust(&a.keys_json("https://a")).unwrap();
        let t = a.issue("https://a", "https://b", "epoch", "epoch", 60, json!({}));
        assert!(b.verify(&t, "https://b", "epoch").is_ok());
        assert!(b.verify(&t, "https://b", "epoch").is_err(), "replay");
        let t2 = a.issue("https://a", "https://b", "epoch", "epoch", 60, json!({}));
        assert!(b.verify(&t2, "https://c", "epoch").is_err(), "audience");
        assert!(b.verify(&t2, "https://b", "other").is_err(), "scope");
        let realm = a.issue("https://a/realms/acme", "https://b", "epoch", "epoch", 60, json!({}));
        assert!(b.verify(&realm, "https://b", "epoch").is_ok(), "a node's realm speaks under its address");
        let forged = a.issue("https://evil", "https://b", "epoch", "epoch", 60, json!({}));
        assert!(b.verify(&forged, "https://b", "epoch").is_err(), "issuer must own the key");
        let stranger = tickets(3).issue("https://a", "https://b", "epoch", "epoch", 60, json!({}));
        assert!(b.verify(&stranger, "https://b", "epoch").is_err(), "unknown key");
    }
}
