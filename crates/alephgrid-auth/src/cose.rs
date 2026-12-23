//! COSE_Sign1 (RFC 9052) with Ed25519 and ML-DSA-65, shaped as SCITT signed statements and
//! receipts (RFC 9943).
//!
//! * A **signed statement** carries the receipt itself as its payload. Its protected header
//!   holds the algorithm (label 1), the content type (3), the key id (4) and CWT claims (15)
//!   with the issuer (1, the server) and the subject (2, what the receipt is about).
//! * A **receipt** (COSE Receipts, RFC 9162_SHA256 tree) proves an entry is in the log: the
//!   protected header names the tree algorithm (`vds`, label 395, value 1), the unprotected
//!   header carries the inclusion proof (`vdp`, label 396, key -1: `[size, index, [hashes]]`
//!   encoded as a byte string), and the payload is detached: it is the tree root the proof
//!   leads to, so the signature verifies only for an entry that is in the tree.
//!
//! Algorithms: Ed25519 is -19 (RFC 9864; -8 "EdDSA" is accepted when verifying), ML-DSA-65 is
//! -49 (with the empty context string, as COSE uses it).

use anyhow::{anyhow, bail, Result};
use ed25519_dalek::{Signer, Verifier};

use crate::cbor::{self, Value};
use crate::merkle::{self, Hash};

pub const TAG_SIGN1: u64 = 18;
pub const ALG_EDDSA: i64 = -8;
pub const ALG_ED25519: i64 = -19;
pub const ALG_ML_DSA_65: i64 = -49;
pub const H_ALG: i64 = 1;
pub const H_CTY: i64 = 3;
pub const H_KID: i64 = 4;
pub const H_CWT: i64 = 15;
pub const H_VDS: i64 = 395;
pub const H_VDP: i64 = 396;
pub const VDS_RFC9162_SHA256: i64 = 1;
pub const CWT_ISS: i64 = 1;
pub const CWT_SUB: i64 = 2;
pub const CWT_IAT: i64 = 6;

/// A signing key COSE can use.
pub enum Key<'a> {
    Ed25519(&'a ed25519_dalek::SigningKey),
    MlDsa65(&'a crate::pq::PqKey),
}

impl Key<'_> {
    pub fn alg(&self) -> i64 {
        match self {
            Key::Ed25519(_) => ALG_ED25519,
            Key::MlDsa65(_) => ALG_ML_DSA_65,
        }
    }

    fn sign(&self, tbs: &[u8]) -> Result<Vec<u8>> {
        Ok(match self {
            Key::Ed25519(k) => k.sign(tbs).to_bytes().to_vec(),
            Key::MlDsa65(k) => k.sign(b"", tbs)?,
        })
    }
}

/// Whether `sig` is valid over `tbs` for algorithm `alg` and public key `public`.
pub fn verify_alg(alg: i64, public: &[u8], tbs: &[u8], sig: &[u8]) -> bool {
    match alg {
        ALG_ED25519 | ALG_EDDSA => {
            let Ok(pk) = <[u8; 32]>::try_from(public) else { return false };
            let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(&pk) else { return false };
            let Ok(s) = ed25519_dalek::Signature::from_slice(sig) else { return false };
            key.verify(tbs, &s).is_ok()
        }
        ALG_ML_DSA_65 => crate::pq::verify(public, b"", tbs, sig),
        _ => false,
    }
}

/// The bytes a COSE_Sign1 signature covers: `["Signature1", protected, external_aad, payload]`.
pub fn to_be_signed(protected: &[u8], aad: &[u8], payload: &[u8]) -> Vec<u8> {
    cbor::encode(&Value::Array(vec![Value::text("Signature1"), Value::Bytes(protected.to_vec()), Value::Bytes(aad.to_vec()), Value::Bytes(payload.to_vec())]))
}

/// A COSE_Sign1 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sign1 {
    /// The encoded protected header map (empty for none).
    pub protected: Vec<u8>,
    /// The unprotected header map.
    pub unprotected: Vec<(Value, Value)>,
    /// `None` when the payload is detached.
    pub payload: Option<Vec<u8>>,
    pub signature: Vec<u8>,
}

impl Sign1 {
    /// Sign `payload` with `key`. The algorithm is added to the protected header.
    pub fn sign(key: &Key, mut protected: Vec<(Value, Value)>, unprotected: Vec<(Value, Value)>, payload: &[u8], detached: bool) -> Result<Sign1> {
        protected.retain(|(k, _)| k.as_int() != Some(H_ALG));
        protected.push((Value::int(H_ALG), Value::int(key.alg())));
        let protected = cbor::encode(&Value::Map(protected));
        let signature = key.sign(&to_be_signed(&protected, b"", payload))?;
        Ok(Sign1 { protected, unprotected, payload: (!detached).then(|| payload.to_vec()), signature })
    }

    /// The tagged encoding (tag 18).
    pub fn encode(&self) -> Vec<u8> {
        cbor::encode(&Value::Tag(
            TAG_SIGN1,
            Box::new(Value::Array(vec![
                Value::Bytes(self.protected.clone()),
                Value::Map(self.unprotected.clone()),
                self.payload.clone().map(Value::Bytes).unwrap_or(Value::Null),
                Value::Bytes(self.signature.clone()),
            ])),
        ))
    }

    /// Decode a tagged or untagged COSE_Sign1.
    pub fn decode(bytes: &[u8]) -> Result<Sign1> {
        let v = match cbor::decode(bytes)? {
            Value::Tag(TAG_SIGN1, inner) => *inner,
            Value::Tag(t, _) => bail!("CBOR tag {t} is not COSE_Sign1 (18)"),
            v => v,
        };
        let a = v.as_array().filter(|a| a.len() == 4).ok_or_else(|| anyhow!("a COSE_Sign1 is an array of four"))?;
        let protected = a[0].as_bytes().ok_or_else(|| anyhow!("the protected header is a byte string"))?.to_vec();
        let Value::Map(unprotected) = a[1].clone() else { bail!("the unprotected header is a map") };
        let payload = match &a[2] {
            Value::Null => None,
            Value::Bytes(b) => Some(b.clone()),
            _ => bail!("the payload is a byte string or nil"),
        };
        let signature = a[3].as_bytes().ok_or_else(|| anyhow!("the signature is a byte string"))?.to_vec();
        Ok(Sign1 { protected, unprotected, payload, signature })
    }

    /// The protected header as a map.
    pub fn header(&self) -> Result<Value> {
        if self.protected.is_empty() {
            return Ok(Value::Map(vec![]));
        }
        let v = cbor::decode(&self.protected)?;
        if !matches!(v, Value::Map(_)) {
            bail!("the protected header is a map");
        }
        Ok(v)
    }

    pub fn alg(&self) -> Result<i64> {
        self.header()?.get(H_ALG).and_then(Value::as_int).ok_or_else(|| anyhow!("no algorithm in the protected header"))
    }

    pub fn kid(&self) -> Option<Vec<u8>> {
        self.header().ok()?.get(H_KID).and_then(Value::as_bytes).map(<[u8]>::to_vec)
    }

    /// Check the signature with `public`; `detached` is the payload when it is not carried.
    pub fn verify(&self, public: &[u8], detached: Option<&[u8]>) -> Result<()> {
        let payload = match (&self.payload, detached) {
            (Some(p), None) => p.as_slice(),
            (None, Some(p)) => p,
            (Some(p), Some(d)) if p == d => p.as_slice(),
            (Some(_), Some(_)) => bail!("the carried payload is not the expected one"),
            (None, None) => bail!("the payload is detached and was not given"),
        };
        let alg = self.alg()?;
        if !verify_alg(alg, public, &to_be_signed(&self.protected, b"", payload), &self.signature) {
            bail!("the COSE signature (algorithm {alg}) does not verify");
        }
        Ok(())
    }

    fn unprotected(&self, label: i64) -> Option<&Value> {
        self.unprotected.iter().find(|(k, _)| k.as_int() == Some(label)).map(|(_, v)| v)
    }
}

fn cwt(iss: &str, sub: Option<&str>, iat: Option<u64>) -> Value {
    let mut m = vec![(Value::int(CWT_ISS), Value::text(iss))];
    if let Some(s) = sub {
        m.push((Value::int(CWT_SUB), Value::text(s)));
    }
    if let Some(t) = iat {
        m.push((Value::int(CWT_IAT), Value::Uint(t)));
    }
    Value::Map(m)
}

/// A SCITT signed statement: `payload` of content type `cty` about `sub`, issued by `iss`.
pub fn statement(key: &Key, kid: &str, iss: &str, sub: &str, cty: &str, payload: &[u8]) -> Result<Sign1> {
    let protected = vec![
        (Value::int(H_CTY), Value::text(cty)),
        (Value::int(H_KID), Value::Bytes(kid.as_bytes().to_vec())),
        (Value::int(H_CWT), cwt(iss, Some(sub), None)),
    ];
    Sign1::sign(key, protected, vec![], payload, false)
}

/// A COSE receipt proving leaf `index` is in the tree of `size` with `root` (payload
/// detached: the root).
#[allow(clippy::too_many_arguments)]
pub fn inclusion_receipt(key: &Key, kid: &str, iss: &str, size: u64, index: u64, path: &[Hash], root: &Hash, iat: u64) -> Result<Sign1> {
    let proof = cbor::encode(&Value::Array(vec![Value::Uint(size), Value::Uint(index), Value::Array(path.iter().map(|h| Value::Bytes(h.to_vec())).collect())]));
    let protected = vec![
        (Value::int(H_KID), Value::Bytes(kid.as_bytes().to_vec())),
        (Value::int(H_VDS), Value::int(VDS_RFC9162_SHA256)),
        (Value::int(H_CWT), cwt(iss, None, Some(iat))),
    ];
    let unprotected = vec![(Value::int(H_VDP), Value::Map(vec![(Value::int(-1), Value::Array(vec![Value::Bytes(proof)]))]))];
    Sign1::sign(key, protected, unprotected, root, true)
}

/// Check a COSE receipt for the entry whose leaf hash is `leaf`: the proof leads to a root,
/// and the signature over that root verifies with `public`. Returns `(size, index, root)`.
pub fn verify_inclusion_receipt(r: &Sign1, leaf: &Hash, public: &[u8]) -> Result<(u64, u64, Hash)> {
    if r.header()?.get(H_VDS).and_then(Value::as_int) != Some(VDS_RFC9162_SHA256) {
        bail!("the receipt is not for an RFC 9162 SHA-256 tree");
    }
    let proofs = r.unprotected(H_VDP).and_then(|v| v.get(-1)).and_then(Value::as_array).ok_or_else(|| anyhow!("the receipt carries no inclusion proof"))?;
    let first = proofs.first().and_then(Value::as_bytes).ok_or_else(|| anyhow!("the inclusion proof is a byte string"))?;
    let p = cbor::decode(first)?;
    let a = p.as_array().filter(|a| a.len() == 3).ok_or_else(|| anyhow!("an inclusion proof is [size, index, path]"))?;
    let size = match a[0] { Value::Uint(n) => n, _ => bail!("the tree size is a number") };
    let index = match a[1] { Value::Uint(n) => n, _ => bail!("the leaf index is a number") };
    let path: Vec<Hash> = a[2]
        .as_array()
        .ok_or_else(|| anyhow!("the path is an array"))?
        .iter()
        .map(|h| h.as_bytes().and_then(|b| <Hash>::try_from(b).ok()).ok_or_else(|| anyhow!("a path hash is 32 bytes")))
        .collect::<Result<_>>()?;
    let root = merkle::root_from_inclusion(leaf, index, size, &path)?;
    r.verify(public, Some(&root))?;
    Ok((size, index, root))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed COSE_Sign1 (RFC 8032's first test key, payload "This is the content.",
    /// protected {1: -8}, unprotected {4: "11"}), computed independently with OpenSSL.
    #[test]
    fn a_known_ed25519_cose_sign1() {
        let seed: [u8; 32] = crate::unhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60").unwrap().try_into().unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let protected = cbor::encode(&Value::Map(vec![(Value::int(H_ALG), Value::int(ALG_EDDSA))]));
        assert_eq!(crate::hex(&protected), "a10127");
        let tbs = to_be_signed(&protected, b"", b"This is the content.");
        assert_eq!(crate::hex(&tbs), "846a5369676e61747572653143a101274054546869732069732074686520636f6e74656e742e");
        let msg = Sign1 {
            protected: protected.clone(),
            unprotected: vec![(Value::int(H_KID), Value::Bytes(b"11".to_vec()))],
            payload: Some(b"This is the content.".to_vec()),
            signature: key.sign(&tbs).to_bytes().to_vec(),
        };
        assert_eq!(crate::hex(&msg.encode()), KNOWN);
        let back = Sign1::decode(&crate::unhex(KNOWN).unwrap()).unwrap();
        back.verify(key.verifying_key().as_bytes(), None).unwrap();
        assert_eq!(back.alg().unwrap(), ALG_EDDSA);
    }

    const KNOWN: &str = "d28443a10127a10442313154546869732069732074686520636f6e74656e742e58406354488f9f290e36cd80e23762e664a5cb03e4267c66a8cffaef7c66d89a40bf2cbb8222432a08e5ee410d8b540c6931d26fb6af673f7e2100655d8bae765c04";

    #[test]
    fn statements_and_receipts_verify_and_bind_their_contents() {
        let ed = ed25519_dalek::SigningKey::from_bytes(&[5u8; 32]);
        let pq = crate::pq::PqKey::from_seed(&[6u8; 32]);
        for key in [Key::Ed25519(&ed), Key::MlDsa65(&pq)] {
            let public = match &key {
                Key::Ed25519(k) => k.verifying_key().to_bytes().to_vec(),
                Key::MlDsa65(k) => k.public(),
            };
            let s = statement(&key, "rcpt-1", "https://grid.example", "receipt/1", "application/json", b"{\"seq\":1}").unwrap();
            let back = Sign1::decode(&s.encode()).unwrap();
            back.verify(&public, None).unwrap();
            assert_eq!(back.kid().unwrap(), b"rcpt-1");
            let mut changed = back.clone();
            changed.payload = Some(b"{\"seq\":2}".to_vec());
            assert!(changed.verify(&public, None).is_err());

            let leaves: Vec<Hash> = (0..5u8).map(|i| merkle::leaf_hash(&[i])).collect();
            let mut nodes = |l: u32, i: u64| -> Result<Hash> {
                let mut b = merkle::Builder::new();
                for h in &leaves[(i << l) as usize..((i + 1) << l) as usize] {
                    b.push_hash(*h);
                }
                Ok(b.root())
            };
            let root = merkle::root(&mut nodes, 5).unwrap();
            let path = merkle::inclusion_proof(&mut nodes, 3, 5).unwrap();
            let r = inclusion_receipt(&key, "log-1", "https://grid.example", 5, 3, &path, &root, 1_700_000_000).unwrap();
            let back = Sign1::decode(&r.encode()).unwrap();
            assert_eq!(verify_inclusion_receipt(&back, &leaves[3], &public).unwrap(), (5, 3, root));
            assert!(verify_inclusion_receipt(&back, &leaves[2], &public).is_err(), "another entry");
        }
    }
}
