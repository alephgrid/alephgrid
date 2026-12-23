//! WebAuthn checks for passkeys (docs/AUTH_ARCHITECTURE.md §12.5, backlog EA.11.1).
//!
//! Pure verification, no attestation and no CBOR: the browser hands the public key over as
//! SPKI DER (`getPublicKey()`), and assertions are verified against it. ES256 (COSE -7) and
//! EdDSA (COSE -8) only. A decision assertion signs a challenge bound to the changeset's effect
//! digest, so the receipt carries a person's own signature over exactly what they approved.

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use sha2::{Digest, Sha256};

pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;

/// What a ceremony must match.
pub struct Expected<'a> {
    /// `webauthn.create` or `webauthn.get`.
    pub kind: &'a str,
    pub origin: &'a str,
    pub rp_id: &'a str,
    /// base64url, as the browser puts it in clientDataJSON.
    pub challenge: &'a str,
}

/// base64url without padding.
pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).map_err(|e| anyhow!("not base64url: {e}"))
}

/// The challenge of a decision: bound to the workbook, the changeset, its effect digest, the
/// decision and a one-time nonce.
pub fn decision_challenge(workbook: &str, changeset: &str, digest: &str, approve: bool, nonce: &str) -> String {
    b64(&Sha256::digest(format!("alephgrid decide|{workbook}|{changeset}|{digest}|{approve}|{nonce}").as_bytes()))
}

fn check_client_data(client_data_json: &[u8], e: &Expected) -> Result<()> {
    let cd: serde_json::Value = serde_json::from_slice(client_data_json).map_err(|_| anyhow!("clientDataJSON is not JSON"))?;
    if cd["type"].as_str() != Some(e.kind) {
        bail!("the ceremony type is not {}", e.kind);
    }
    if cd["challenge"].as_str() != Some(e.challenge) {
        bail!("the challenge does not match");
    }
    if cd["origin"].as_str() != Some(e.origin) {
        bail!("the origin {:?} is not {}", cd["origin"], e.origin);
    }
    if cd["crossOrigin"].as_bool() == Some(true) {
        bail!("cross-origin ceremonies are refused");
    }
    Ok(())
}

/// Check authenticator data: the RP ID hash, user presence and verification. Returns the
/// signature counter.
fn check_auth_data(auth_data: &[u8], rp_id: &str) -> Result<u32> {
    if auth_data.len() < 37 {
        bail!("authenticator data is too short");
    }
    if auth_data[..32] != Sha256::digest(rp_id.as_bytes())[..] {
        bail!("the passkey belongs to another site");
    }
    let flags = auth_data[32];
    if flags & 0x01 == 0 {
        bail!("the person was not present");
    }
    if flags & 0x04 == 0 {
        bail!("the person was not verified (PIN or biometric)");
    }
    Ok(u32::from_be_bytes([auth_data[33], auth_data[34], auth_data[35], auth_data[36]]))
}

fn verify_sig(public_spki: &[u8], alg: i64, message: &[u8], signature: &[u8]) -> Result<()> {
    match alg {
        ES256 => {
            use p256::ecdsa::signature::Verifier;
            use p256::pkcs8::DecodePublicKey;
            let key = p256::ecdsa::VerifyingKey::from_public_key_der(public_spki).map_err(|e| anyhow!("not a P-256 public key: {e}"))?;
            let sig = p256::ecdsa::Signature::from_der(signature).map_err(|e| anyhow!("malformed signature: {e}"))?;
            key.verify(message, &sig).map_err(|_| anyhow!("the passkey signature does not verify"))
        }
        EDDSA => {
            use ed25519_dalek::Verifier;
            // SPKI for Ed25519 is a fixed 12-byte prefix and the 32-byte key.
            if public_spki.len() != 44 {
                bail!("not an Ed25519 public key");
            }
            let mut k = [0u8; 32];
            k.copy_from_slice(&public_spki[12..]);
            let key = ed25519_dalek::VerifyingKey::from_bytes(&k).map_err(|e| anyhow!("{e}"))?;
            let s: [u8; 64] = signature.try_into().map_err(|_| anyhow!("malformed signature"))?;
            key.verify(message, &ed25519_dalek::Signature::from_bytes(&s)).map_err(|_| anyhow!("the passkey signature does not verify"))
        }
        other => bail!("unsupported passkey algorithm {other}"),
    }
}

/// Check a registration: the client data and authenticator data (the public key is taken as
/// given; no attestation). Returns the signature counter.
pub fn verify_registration(auth_data: &[u8], client_data_json: &[u8], alg: i64, e: &Expected) -> Result<u32> {
    if alg != ES256 && alg != EDDSA {
        bail!("use a passkey with ES256 or EdDSA");
    }
    check_client_data(client_data_json, e)?;
    check_auth_data(auth_data, e.rp_id)
}

/// Check an assertion against a registered key; returns the new counter. `stored_count`: a
/// counter that does not grow (when either is non-zero) means a cloned authenticator.
pub fn verify_assertion(public_spki: &[u8], alg: i64, auth_data: &[u8], client_data_json: &[u8], signature: &[u8], stored_count: u32, e: &Expected) -> Result<u32> {
    check_client_data(client_data_json, e)?;
    let count = check_auth_data(auth_data, e.rp_id)?;
    let mut message = auth_data.to_vec();
    message.extend_from_slice(&Sha256::digest(client_data_json));
    verify_sig(public_spki, alg, &message, signature)?;
    if (count != 0 || stored_count != 0) && count <= stored_count {
        bail!("the passkey's counter went backwards: it may have been cloned");
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::Signer;
    use p256::pkcs8::EncodePublicKey;

    fn auth_data(rp: &str, flags: u8, count: u32) -> Vec<u8> {
        let mut a = Sha256::digest(rp.as_bytes()).to_vec();
        a.push(flags);
        a.extend_from_slice(&count.to_be_bytes());
        a
    }

    #[test]
    fn an_es256_assertion_verifies_only_for_its_challenge_origin_and_site() {
        let sk = p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap();
        let spki = sk.verifying_key().to_public_key_der().unwrap().as_bytes().to_vec();
        let challenge = decision_challenge("w", "c", "digest", true, "n1");
        let cd = format!(r#"{{"type":"webauthn.get","challenge":"{challenge}","origin":"https://grid.example.com"}}"#);
        let ad = auth_data("grid.example.com", 0x05, 3);
        let mut msg = ad.clone();
        msg.extend_from_slice(&Sha256::digest(cd.as_bytes()));
        let sig: p256::ecdsa::Signature = sk.sign(&msg);
        let der = sig.to_der().as_bytes().to_vec();
        let e = Expected { kind: "webauthn.get", origin: "https://grid.example.com", rp_id: "grid.example.com", challenge: &challenge };
        assert_eq!(verify_assertion(&spki, ES256, &ad, cd.as_bytes(), &der, 2, &e).unwrap(), 3);
        assert!(verify_assertion(&spki, ES256, &ad, cd.as_bytes(), &der, 3, &e).is_err(), "counter must grow");
        let other = decision_challenge("w", "c", "another digest", true, "n1");
        let e2 = Expected { challenge: &other, ..e };
        assert!(verify_assertion(&spki, ES256, &ad, cd.as_bytes(), &der, 2, &e2).is_err(), "bound to the digest");
        let e3 = Expected { kind: "webauthn.get", origin: "https://evil.example", rp_id: "grid.example.com", challenge: &challenge };
        assert!(verify_assertion(&spki, ES256, &ad, cd.as_bytes(), &der, 2, &e3).is_err());
        let no_uv = auth_data("grid.example.com", 0x01, 4);
        assert!(verify_assertion(&spki, ES256, &no_uv, cd.as_bytes(), &der, 2, &e).is_err());
    }
}
