//! DPoP: sender-constrained OAuth tokens (RFC 9449; backlog EA.14.9, decision 0001 S6).
//!
//! A client that sends a `DPoP` proof to `/oauth/token` gets tokens bound to its key: the
//! token row stores the key's thumbprint (`jkt`, RFC 7638) and the response says
//! `token_type: DPoP`. Presenting a bound token at `/mcp` then needs `Authorization: DPoP
//! <token>` and a fresh proof for that request, signed by the same key and naming the token
//! (`ath`). A stolen bound token is useless without the key. Refresh tokens of public clients
//! are bound too, so a refresh needs a proof with the same key.
//!
//! It is optional: clients that send no proof get bearer tokens, as before. A key client can
//! be made to require it (`dpop: true` when it is created).
//!
//! Proofs: `typ` `dpop+jwt`; `alg` `EdDSA` or `ES256` (the same list as key clients); a
//! public `jwk` in the header; `htm` and `htu` naming this request; `iat` within a minute;
//! a `jti` used once (kept in the control database, so every node of a cluster sees it).

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::state::Shared;

/// The `typ` a proof must carry.
const TYP: &str = "dpop+jwt";
/// How far a proof's `iat` may be from now (seconds).
const WINDOW_SECS: u64 = 60;
/// The longest a used `jti` is remembered (ms): the whole window on both sides.
const REMEMBER_MS: u64 = 2 * WINDOW_SECS * 1000 + 30_000;
/// Algorithms a proof may use.
pub const ALGS: &[&str] = &["EdDSA", "ES256"];

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The RFC 7638 thumbprint of a (normalized, public) JWK: SHA-256 over its required members
/// in lexicographic order, base64url.
pub fn thumbprint(jwk: &Value) -> Option<String> {
    let canonical = match jwk["kty"].as_str()? {
        "OKP" => format!(r#"{{"crv":{},"kty":"OKP","x":{}}}"#, jwk["crv"], jwk["x"]),
        "EC" => format!(r#"{{"crv":{},"kty":"EC","x":{},"y":{}}}"#, jwk["crv"], jwk["x"], jwk["y"]),
        _ => return None,
    };
    Some(b64(&Sha256::digest(canonical.as_bytes())))
}

/// The `ath` of an access token: base64url SHA-256 of its ASCII.
pub fn ath(token: &str) -> String {
    b64(&Sha256::digest(token.as_bytes()))
}

/// The `htu` a proof must name: the URL without query or fragment.
pub fn htu_of(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// Check a DPoP proof for a request (`htm`, `htu`), and for `token` when one is presented.
/// Returns the key's thumbprint, or why the proof is refused.
pub fn check(state: &Shared, proof: &str, htm: &str, htu: &str, token: Option<&str>) -> Result<String, String> {
    let mut parts = proof.split('.');
    let (Some(h), Some(c), Some(s), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err("the DPoP proof is not a JWT".into()) };
    let un = |p: &str| alephgrid_auth::webauthn::unb64(p).map_err(|_| "the DPoP proof is not base64url".to_string());
    let header: Value = serde_json::from_slice(&un(h)?).map_err(|_| "the DPoP header is not JSON".to_string())?;
    let claims: Value = serde_json::from_slice(&un(c)?).map_err(|_| "the DPoP claims are not JSON".to_string())?;
    let sig = un(s)?;
    if header["typ"].as_str() != Some(TYP) {
        return Err(format!("a DPoP proof's typ is {TYP}"));
    }
    let alg = header["alg"].as_str().filter(|a| ALGS.contains(a)).ok_or("a DPoP proof is signed with EdDSA or ES256")?;
    let (key_alg, jwk) = super::keyclient::parse_jwk(&header["jwk"]).map_err(|e| format!("{e:#}"))?;
    if key_alg != alg {
        return Err("the DPoP proof's alg does not match its key".into());
    }
    if !super::keyclient::verify_signature(alg, &jwk, format!("{h}.{c}").as_bytes(), &sig) {
        return Err("the DPoP proof's signature does not verify".into());
    }
    if claims["htm"].as_str() != Some(htm) {
        return Err("the DPoP proof names another method".into());
    }
    if claims["htu"].as_str().map(htu_of) != Some(htu_of(htu)) {
        return Err("the DPoP proof names another URL".into());
    }
    let now = super::now_ms() / 1000;
    let iat = claims["iat"].as_u64().ok_or("the DPoP proof has no iat")?;
    if iat + WINDOW_SECS < now || iat > now + WINDOW_SECS {
        return Err("the DPoP proof is too old or from the future".into());
    }
    match (token, claims["ath"].as_str()) {
        (Some(t), Some(a)) if super::same(&ath(t), a) => {}
        (Some(_), _) => return Err("the DPoP proof does not name this access token (ath)".into()),
        (None, _) => {}
    }
    let jti = claims["jti"].as_str().filter(|j| !j.is_empty() && j.len() <= 256).ok_or("the DPoP proof has no jti")?;
    let jkt = thumbprint(&jwk).ok_or("the DPoP key has no thumbprint")?;
    match state.auth.store.use_once("dpop", &format!("{jkt} {jti}"), super::now_ms() + REMEMBER_MS) {
        Ok(true) => Ok(jkt),
        Ok(false) => Err("this DPoP proof was already used".into()),
        Err(_) => Err("the DPoP proof could not be checked".into()),
    }
}

/// `WWW-Authenticate` for a refused DPoP request at a resource.
pub fn challenge(error: &str, description: &str) -> String {
    format!("DPoP error=\"{error}\", error_description=\"{}\", algs=\"{}\"", description.replace('"', "'"), ALGS.join(" "))
}

/// The proof header of a request, if it carries exactly one.
pub fn proof_header(headers: &axum::http::HeaderMap) -> Result<Option<&str>, String> {
    let mut all = headers.get_all("dpop").iter();
    match (all.next(), all.next()) {
        (None, _) => Ok(None),
        (Some(v), None) => v.to_str().map(Some).map_err(|_| "the DPoP header is not text".into()),
        (Some(_), Some(_)) => Err("send one DPoP header".into()),
    }
}

/// The authorization server metadata DPoP adds.
pub fn metadata() -> Value {
    json!({ "dpop_signing_alg_values_supported": ALGS })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbprints_follow_rfc_7638() {
        // RFC 8037 appendix A.3: the thumbprint of its Ed25519 example key.
        let jwk = json!({ "kty": "OKP", "crv": "Ed25519", "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo" });
        assert_eq!(thumbprint(&jwk).unwrap(), "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k");
    }

    #[test]
    fn htu_ignores_query_and_fragment() {
        assert_eq!(htu_of("https://a.example/mcp?x=1#f"), "https://a.example/mcp");
    }
}
