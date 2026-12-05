//! Signed tickets: PASETO `v4.public` only (docs/decisions/0001-auth-election.md S2; backlog
//! EA.14.4).
//!
//! A ticket is how one Alephgrid process tells another "this principal may do this, now":
//! cluster nodes, the hosted plane, a reader child. It is an Ed25519 signature over the claims,
//! the footer (which names the key) and an implicit assertion the verifier supplies (the
//! audience's own name, so a ticket for one service never verifies at another).
//!
//! `v4.public.` || base64url(message || signature) || `.` || base64url(footer)
//! where the signature covers PAE("v4.public.", message, footer, implicit).
//!
//! Only `v4.public` is implemented; no other version or purpose parses.

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};

const HEADER: &str = "v4.public.";

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn unb64(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).map_err(|_| anyhow!("a ticket is not base64url"))
}

/// Pre-authentication encoding (PASETO): the count, then each piece with its length, as
/// little-endian 64-bit integers with the top bit clear.
pub fn pae(pieces: &[&[u8]]) -> Vec<u8> {
    let le64 = |n: u64| (n & 0x7fff_ffff_ffff_ffff).to_le_bytes();
    let mut out = le64(pieces.len() as u64).to_vec();
    for p in pieces {
        out.extend_from_slice(&le64(p.len() as u64));
        out.extend_from_slice(p);
    }
    out
}

/// Sign `message` (JSON claims) with `footer` (JSON naming the key) and `implicit`.
pub fn sign(key: &SigningKey, message: &[u8], footer: &[u8], implicit: &[u8]) -> String {
    let m2 = pae(&[HEADER.as_bytes(), message, footer, implicit]);
    let sig = key.sign(&m2);
    let mut body = message.to_vec();
    body.extend_from_slice(&sig.to_bytes());
    if footer.is_empty() {
        format!("{HEADER}{}", b64(&body))
    } else {
        format!("{HEADER}{}.{}", b64(&body), b64(footer))
    }
}

/// The footer of a ticket, before its signature is checked (to choose the key).
pub fn footer(token: &str) -> Result<Vec<u8>> {
    let rest = token.strip_prefix(HEADER).ok_or_else(|| anyhow!("not a v4.public ticket"))?;
    match rest.split_once('.') {
        Some((_, f)) => unb64(f),
        None => Ok(Vec::new()),
    }
}

/// Verify a ticket's signature with `key` and `implicit`; returns the message.
pub fn verify(key: &VerifyingKey, token: &str, implicit: &[u8]) -> Result<Vec<u8>> {
    let rest = token.strip_prefix(HEADER).ok_or_else(|| anyhow!("not a v4.public ticket"))?;
    let (body, footer) = match rest.split_once('.') {
        Some((b, f)) => (unb64(b)?, unb64(f)?),
        None => (unb64(rest)?, Vec::new()),
    };
    if body.len() < 64 {
        bail!("a ticket is too short");
    }
    let (message, sig) = body.split_at(body.len() - 64);
    let sig = ed25519_dalek::Signature::from_slice(sig).map_err(|_| anyhow!("a ticket's signature is malformed"))?;
    let m2 = pae(&[HEADER.as_bytes(), message, &footer, implicit]);
    key.verify(&m2, &sig).map_err(|_| anyhow!("a ticket's signature does not verify"))?;
    Ok(message.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pae_matches_the_specification() {
        // From the PASETO specification's PAE examples.
        assert_eq!(pae(&[]), b"\x00\x00\x00\x00\x00\x00\x00\x00".to_vec());
        assert_eq!(pae(&[b""]), b"\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec());
        assert_eq!(pae(&[b"test"]), b"\x01\x00\x00\x00\x00\x00\x00\x00\x04\x00\x00\x00\x00\x00\x00\x00test".to_vec());
    }

    /// PASETO v4 test vector 4-S-1 (public, no footer, no implicit assertion).
    #[test]
    fn v4_public_test_vector() {
        let sk = crate::unhex("b4cbfb43df4ce210727d953e4a713307fa19bb7d9f85041438d9e11b942a3774").unwrap();
        let key = SigningKey::from_bytes(&sk.try_into().unwrap());
        let message = br#"{"data":"this is a signed message","exp":"2022-01-01T00:00:00+00:00"}"#;
        let token = sign(&key, message, b"", b"");
        assert_eq!(token, "v4.public.eyJkYXRhIjoidGhpcyBpcyBhIHNpZ25lZCBtZXNzYWdlIiwiZXhwIjoiMjAyMi0wMS0wMVQwMDowMDowMCswMDowMCJ9bg_XBBzds8lTZShVlwwKSgeKpLT3yukTw6JUz3W4h_ExsQV-P0V54zemZDcAxFaSeef1QlXEFtkqxT1ciiQEDA");
        assert_eq!(verify(&key.verifying_key(), &token, b"").unwrap(), message.to_vec());
    }

    #[test]
    fn tampering_and_wrong_audience_fail() {
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let t = sign(&key, b"{\"a\":1}", b"{\"kid\":\"k\"}", b"node-b");
        assert!(verify(&key.verifying_key(), &t, b"node-b").is_ok());
        assert!(verify(&key.verifying_key(), &t, b"node-c").is_err());
        let mut bad = t.clone();
        bad.replace_range(12..13, if &t[12..13] == "A" { "B" } else { "A" });
        assert!(verify(&key.verifying_key(), &bad, b"node-b").is_err());
        assert!(verify(&key.verifying_key(), &t.replace("v4.public.", "v3.public."), b"node-b").is_err());
        assert_eq!(footer(&t).unwrap(), b"{\"kid\":\"k\"}".to_vec());
    }
}
