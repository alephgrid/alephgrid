//! How secrets are stored (docs/AUTH_ARCHITECTURE.md §10.3).
//!
//! ```text
//! hash   = hex(HMAC-SHA256(pepper, SHA-256(secret)))
//! pepper = HKDF-SHA256(master, "alephgrid pepper v<version> realm=*")
//! ```
//!
//! A copied or writable control database alone can neither check a guessed secret nor plant
//! a credential: both need the pepper. The inner SHA-256 lets the migration from plain
//! SHA-256 hashes run in place, without the secrets ([`Pepper::rehash`]). There is one verify
//! path and no plain SHA-256 fallback.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::keys::{derive, KeyProvider, KEY_LEN};

/// The key every stored secret is hashed under.
pub struct Pepper {
    key: Zeroizing<[u8; KEY_LEN]>,
    version: u32,
}

impl Pepper {
    /// The pepper of `version`, derived from the master key.
    pub fn from_provider(provider: &dyn KeyProvider, version: u32) -> anyhow::Result<Pepper> {
        let master = provider.master()?;
        Ok(Pepper::from_master(&master, version))
    }

    pub fn from_master(master: &[u8; KEY_LEN], version: u32) -> Pepper {
        Pepper { key: derive(master, "pepper", version), version }
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    fn mac(&self, message: &[u8]) -> String {
        let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&self.key[..]).expect("HMAC takes any key length");
        m.update(message);
        crate::hex(&m.finalize().into_bytes())
    }

    /// The stored form of `secret`.
    pub fn hash(&self, secret: &str) -> String {
        self.mac(&Sha256::digest(secret.as_bytes()))
    }

    /// The stored form of a secret whose plain SHA-256 (hex) is `sha256_hex`: the migration
    /// from schema 1. `None` if it is not a SHA-256 in hex.
    pub fn rehash(&self, sha256_hex: &str) -> Option<String> {
        let digest = crate::unhex(sha256_hex)?;
        (digest.len() == 32).then(|| self.mac(&digest))
    }

    /// A public fingerprint of this pepper (16 hex characters), stored to notice a control
    /// database opened with another master key. It reveals nothing about the key.
    pub fn fingerprint(&self) -> String {
        self.mac(b"alephgrid pepper fingerprint")[..16].to_string()
    }

    /// Whether `secret` matches the stored hash, in constant time.
    pub fn verify(&self, secret: &str, stored: &str) -> bool {
        ct_eq(&self.hash(secret), stored)
    }
}

impl std::fmt::Debug for Pepper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pepper(v{}, {})", self.version, self.fingerprint())
    }
}

/// Equality of two strings in time that depends only on their lengths.
pub fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehashing_a_plain_sha256_equals_hashing_the_secret() {
        let p = Pepper::from_master(&[3u8; KEY_LEN], 1);
        let plain = crate::hex(&Sha256::digest(b"s3cret"));
        assert_eq!(p.rehash(&plain).unwrap(), p.hash("s3cret"));
        assert!(p.verify("s3cret", &p.hash("s3cret")));
        assert!(!p.verify("s3cret", &plain), "a plain SHA-256 never verifies");
        assert!(p.rehash("not hex").is_none());
        assert!(p.rehash("abcd").is_none(), "only a 32-byte digest");
    }

    #[test]
    fn the_hash_depends_on_the_master_key_and_the_version() {
        let a = Pepper::from_master(&[1u8; KEY_LEN], 1);
        assert_ne!(a.hash("x"), Pepper::from_master(&[2u8; KEY_LEN], 1).hash("x"));
        assert_ne!(a.hash("x"), Pepper::from_master(&[1u8; KEY_LEN], 2).hash("x"));
        assert_ne!(a.fingerprint(), Pepper::from_master(&[2u8; KEY_LEN], 1).fingerprint());
        assert!(!format!("{a:?}").contains(&crate::hex(&a.key[..])));
    }

    #[test]
    fn constant_time_equality() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
        assert!(!ct_eq("abc", "abcd"));
        assert!(ct_eq("", ""));
    }
}
