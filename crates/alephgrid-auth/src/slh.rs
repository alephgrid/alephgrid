//! Hash-based signatures: SLH-DSA-SHA2-128s (FIPS 205), for the keys that must outlive any
//! algorithm break we can foresee: the root key, which signs the list of signing keys and
//! their rotations, and the long-term signature on sealed checkpoints.
//!
//! SLH-DSA rests only on the security of SHA-256 and holds no state between signatures (no
//! counter to lose in a backup). Its signatures are large (7,856 bytes) and slow to make, so
//! it signs rarely. Signing uses the deterministic variant (FIPS 205 §10.2.1 with the public
//! seed as `opt_rand`) and a context string naming the use.

use anyhow::{anyhow, Result};
use slh_dsa::{Sha2_128s, Signature, SigningKey, VerifyingKey};

/// The algorithm name in key documents and receipts.
pub const ALG: &str = "slh-dsa-sha2-128s";
/// Bytes of a stored signing key (seed, PRF key and public key).
pub const SECRET_LEN: usize = 64;

/// An SLH-DSA-SHA2-128s signing key.
pub struct SlhKey(SigningKey<Sha2_128s>);

impl SlhKey {
    /// A key from its three 16-byte seeds (FIPS 205 `slh_keygen_internal`).
    pub fn from_seeds(sk_seed: &[u8; 16], sk_prf: &[u8; 16], pk_seed: &[u8; 16]) -> SlhKey {
        SlhKey(SigningKey::slh_keygen_internal(sk_seed, sk_prf, pk_seed))
    }

    /// A new key from 48 random bytes.
    pub fn from_random(random: &[u8; 48]) -> SlhKey {
        let (a, rest) = random.split_at(16);
        let (b, c) = rest.split_at(16);
        SlhKey::from_seeds(a.try_into().unwrap(), b.try_into().unwrap(), c.try_into().unwrap())
    }

    /// A key from its stored form ([`SlhKey::secret`]).
    pub fn from_secret(bytes: &[u8]) -> Result<SlhKey> {
        Ok(SlhKey(SigningKey::try_from(bytes).map_err(|_| anyhow!("an SLH-DSA-SHA2-128s key is {SECRET_LEN} bytes"))?))
    }

    /// The stored form: 64 bytes, the public key at the end.
    pub fn secret(&self) -> zeroize::Zeroizing<Vec<u8>> {
        zeroize::Zeroizing::new(self.0.to_vec())
    }

    /// The public key (32 bytes).
    pub fn public(&self) -> Vec<u8> {
        AsRef::<VerifyingKey<Sha2_128s>>::as_ref(&self.0).to_vec()
    }

    /// A signature (7,856 bytes) over `message` for `context` (at most 255 bytes).
    pub fn sign(&self, context: &[u8], message: &[u8]) -> Result<Vec<u8>> {
        let sig = self.0.try_sign_with_context(message, context, None).map_err(|_| anyhow!("SLH-DSA signing failed"))?;
        Ok(sig.to_vec())
    }
}

/// Whether `signature` is a valid SLH-DSA-SHA2-128s signature of `message` for `context`.
pub fn verify(public: &[u8], context: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let Ok(key) = VerifyingKey::<Sha2_128s>::try_from(public) else { return false };
    let Ok(sig) = Signature::<Sha2_128s>::try_from(signature) else { return false };
    key.try_verify_with_context(message, context, &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_verify_only_for_their_key_context_and_message() {
        let k = SlhKey::from_seeds(&[1u8; 16], &[2u8; 16], &[3u8; 16]);
        let pk = k.public();
        assert_eq!(pk.len(), 32);
        assert_eq!(&pk[..16], &[3u8; 16], "the public key starts with the public seed");
        let sig = k.sign(b"alephgrid-root", b"keys").unwrap();
        assert_eq!(sig.len(), 7856);
        assert!(verify(&pk, b"alephgrid-root", b"keys", &sig));
        assert!(!verify(&pk, b"alephgrid-checkpoint", b"keys", &sig), "context");
        assert!(!verify(&pk, b"alephgrid-root", b"keyS", &sig), "message");
        assert_eq!(sig, k.sign(b"alephgrid-root", b"keys").unwrap(), "deterministic");
        let back = SlhKey::from_secret(&k.secret()).unwrap();
        assert_eq!(back.public(), pk);
        assert!(SlhKey::from_secret(&[0u8; 10]).is_err());
    }
}
