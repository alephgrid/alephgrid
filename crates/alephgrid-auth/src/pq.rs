//! Post-quantum signatures: ML-DSA-65 (FIPS 204) next to Ed25519 (docs/AUTH_ARCHITECTURE.md
//! §11.7; backlog EA.14.7, decision 0001 S9).
//!
//! Receipts must verify for years. New receipts carry an ML-DSA signature beside the Ed25519
//! one; because each receipt's hash covers every entry before it, one dual-signed entry also
//! protects the history before it, without re-signing old entries.
//!
//! Keys are derived from a 32-byte seed (FIPS 204 `ML-DSA.KeyGen_internal`), and signing is
//! the deterministic variant with a context string naming the use, so a signature made for
//! one use never verifies as another.

use anyhow::{anyhow, Result};
use ml_dsa::{EncodedVerifyingKey, MlDsa65, Signature, SigningKey, VerifyingKey};

/// The algorithm name in receipts and published keys.
pub const ALG: &str = "ml-dsa-65";

/// An ML-DSA-65 signing key.
pub struct PqKey(SigningKey<MlDsa65>);

impl PqKey {
    pub fn from_seed(seed: &[u8; 32]) -> PqKey {
        PqKey(SigningKey::from_seed(&ml_dsa::B32::from(*seed)))
    }

    /// The encoded public key (1,952 bytes).
    pub fn public(&self) -> Vec<u8> {
        self.0.expanded_key().verifying_key().encode().to_vec()
    }

    /// A signature (3,309 bytes) over `message` for `context` (at most 255 bytes).
    pub fn sign(&self, context: &[u8], message: &[u8]) -> Result<Vec<u8>> {
        let sig = self.0.expanded_key().sign_deterministic(message, context).map_err(|_| anyhow!("ML-DSA signing failed"))?;
        Ok(sig.encode().to_vec())
    }
}

/// Whether `signature` is a valid ML-DSA-65 signature of `message` for `context` under
/// `public` (an encoded key).
pub fn verify(public: &[u8], context: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let Ok(enc) = EncodedVerifyingKey::<MlDsa65>::try_from(public) else { return false };
    let key = VerifyingKey::<MlDsa65>::decode(&enc);
    let Ok(sig) = Signature::<MlDsa65>::try_from(signature) else { return false };
    key.verify_with_context(message, context, &sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_verify_only_for_their_key_context_and_message() {
        let k = PqKey::from_seed(&[1u8; 32]);
        let pk = k.public();
        let sig = k.sign(b"alephgrid-receipt", b"hash").unwrap();
        assert!(verify(&pk, b"alephgrid-receipt", b"hash", &sig));
        assert!(!verify(&pk, b"alephgrid-anchor", b"hash", &sig), "context");
        assert!(!verify(&pk, b"alephgrid-receipt", b"hasH", &sig), "message");
        assert!(!verify(&PqKey::from_seed(&[2u8; 32]).public(), b"alephgrid-receipt", b"hash", &sig), "key");
        assert!(!verify(&pk[..10], b"alephgrid-receipt", b"hash", &sig), "malformed key");
        assert_eq!(sig, k.sign(b"alephgrid-receipt", b"hash").unwrap(), "deterministic");
    }
}
