//! HTTP Message Signatures (RFC 9421) on agent requests, accepted next to DPoP (build list
//! item 20). A headless agent that holds a registered key (a key client, Ed25519 or P-256)
//! may sign its requests instead of sending DPoP proofs:
//!
//! ```text
//! Content-Digest: sha-256=:<base64 SHA-256 of the body>:
//! Signature-Input: sig1=("@method" "@target-uri" "authorization" "content-digest");created=1765000000;keyid="<JWK thumbprint>";nonce="<random>"
//! Signature: sig1=:<base64 signature>:
//! ```
//!
//! * At `/oauth/token`, a signed `client_credentials` request binds the tokens to the key, as
//!   a DPoP proof does (`token_type: DPoP`; the token row keeps the key's thumbprint).
//! * At `/mcp` (and the other agent endpoints), a bound token is accepted with either a DPoP
//!   proof or a signature by the same key; a signature on an unbound token must verify too.
//!
//! What the server checks: the covered components include `@method`, `@target-uri` (or
//! `@authority` and `@path`), `authorization` when a token is sent, and `content-digest`
//! when there is a body, whose digest must match; `created` within a minute; `expires` not
//! passed; `keyid` is the RFC 7638 thumbprint of the key; `alg`, when given, matches the key
//! (`ed25519` or `ecdsa-p256-sha256`); each signature is accepted once.

use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// How far `created` may be from now (seconds).
const WINDOW_SECS: u64 = 60;

/// One parsed signature: its components, parameters and value.
#[derive(Debug, Clone, PartialEq)]
pub struct Signature {
    pub label: String,
    pub components: Vec<String>,
    pub created: Option<u64>,
    pub expires: Option<u64>,
    pub keyid: Option<String>,
    pub alg: Option<String>,
    pub nonce: Option<String>,
    pub tag: Option<String>,
    pub value: Vec<u8>,
}

impl Signature {
    /// The `@signature-params` value: the inner list and its parameters, serialized.
    pub fn params_line(&self) -> String {
        let mut s = format!("({})", self.components.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(" "));
        if let Some(v) = self.created {
            s.push_str(&format!(";created={v}"));
        }
        if let Some(v) = self.expires {
            s.push_str(&format!(";expires={v}"));
        }
        for (k, v) in [("keyid", &self.keyid), ("alg", &self.alg), ("nonce", &self.nonce), ("tag", &self.tag)] {
            if let Some(v) = v {
                s.push_str(&format!(";{k}=\"{v}\""));
            }
        }
        s
    }
}

fn sf_string(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => out.push(chars.next()?.1),
            '"' => return Some((out, &rest[i + 1..])),
            c if (' '..='~').contains(&c) => out.push(c),
            _ => return None,
        }
    }
    None
}

/// Parse `Signature-Input` and `Signature` (RFC 8941 dictionaries) into signatures.
pub fn parse(input: &str, signature: &str) -> Result<Vec<Signature>, String> {
    let mut values = std::collections::HashMap::new();
    for member in signature.split(',') {
        let (label, v) = member.trim().split_once('=').ok_or("the Signature header is not a dictionary")?;
        let b = v.trim().strip_prefix(':').and_then(|x| x.strip_suffix(':')).ok_or("a signature value is a byte sequence (:base64:)")?;
        values.insert(label.trim().to_string(), base64::engine::general_purpose::STANDARD.decode(b).map_err(|_| "a signature value is not base64")?);
    }
    let mut out = Vec::new();
    let mut rest = input.trim();
    while !rest.is_empty() {
        let (label, after) = rest.split_once('=').ok_or("the Signature-Input header is not a dictionary")?;
        let label = label.trim().to_string();
        let mut r = after.trim_start().strip_prefix('(').ok_or("a signature input is an inner list")?;
        let mut components = Vec::new();
        loop {
            r = r.trim_start();
            if let Some(x) = r.strip_prefix(')') {
                r = x;
                break;
            }
            let (c, x) = sf_string(r).ok_or("a covered component is a quoted name")?;
            if x.starts_with(';') {
                return Err("covered components with parameters are not supported".into());
            }
            components.push(c.to_ascii_lowercase());
            r = x;
        }
        let mut sig = Signature { label: label.clone(), components, created: None, expires: None, keyid: None, alg: None, nonce: None, tag: None, value: Vec::new() };
        while let Some(x) = r.strip_prefix(';') {
            let (k, v) = x.split_once('=').ok_or("a signature parameter has no value")?;
            let k = k.trim();
            let (val, after) = if v.starts_with('"') {
                let (s, a) = sf_string(v).ok_or("a parameter string is malformed")?;
                (Value::String(s), a)
            } else {
                let end = v.find([';', ',']).unwrap_or(v.len());
                (Value::from(v[..end].trim().parse::<u64>().map_err(|_| "a parameter number is malformed")?), &v[end..])
            };
            match (k, val) {
                ("created", Value::Number(n)) => sig.created = n.as_u64(),
                ("expires", Value::Number(n)) => sig.expires = n.as_u64(),
                ("keyid", Value::String(s)) => sig.keyid = Some(s),
                ("alg", Value::String(s)) => sig.alg = Some(s),
                ("nonce", Value::String(s)) => sig.nonce = Some(s),
                ("tag", Value::String(s)) => sig.tag = Some(s),
                _ => return Err(format!("the signature parameter {k} is not understood")),
            }
            r = after;
        }
        sig.value = values.get(&label).cloned().ok_or("a signature input has no signature")?;
        out.push(sig);
        let r = r.trim_start();
        rest = match r.strip_prefix(',') {
            Some(x) => x.trim_start(),
            None if r.is_empty() => "",
            None => return Err("the Signature-Input header is malformed".into()),
        };
    }
    Ok(out)
}

/// The request as the signature base sees it.
pub struct Request<'a> {
    pub method: &'a str,
    /// The full target URI as the client addressed it (`https://host/path?query`).
    pub target_uri: &'a str,
    pub headers: &'a axum::http::HeaderMap,
}

/// The value of one covered component, or why it cannot be had.
fn component(req: &Request, name: &str) -> Result<String, String> {
    let uri = req.target_uri;
    let (scheme, rest) = uri.split_once("://").ok_or("the target URI has no scheme")?;
    let (authority, path_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (path, query) = match path_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_query, None),
    };
    Ok(match name {
        "@method" => req.method.to_ascii_uppercase(),
        "@target-uri" => uri.to_string(),
        "@authority" => authority.to_ascii_lowercase(),
        "@scheme" => scheme.to_ascii_lowercase(),
        "@path" => path.to_string(),
        "@query" => format!("?{}", query.unwrap_or("")),
        "@request-target" => path_query.to_string(),
        n if n.starts_with('@') => return Err(format!("the component {n} is not supported")),
        header => {
            let values: Vec<String> = req.headers.get_all(header).iter().filter_map(|v| v.to_str().ok()).map(|v| v.trim().to_string()).collect();
            if values.is_empty() {
                return Err(format!("the covered header {header} is not in the request"));
            }
            values.join(", ")
        }
    })
}

/// The signature base (RFC 9421 §2.5).
pub fn base(req: &Request, sig: &Signature) -> Result<String, String> {
    let mut out = String::new();
    for c in &sig.components {
        let v = component(req, c)?;
        if v.contains('\n') {
            return Err("a component value holds a line break".into());
        }
        out.push_str(&format!("\"{c}\": {v}\n"));
    }
    out.push_str(&format!("\"@signature-params\": {}", sig.params_line()));
    Ok(out)
}

/// Whether `Content-Digest` names the SHA-256 of `body`.
pub fn digest_matches(headers: &axum::http::HeaderMap, body: &[u8]) -> bool {
    let Some(v) = headers.get("content-digest").and_then(|v| v.to_str().ok()) else { return false };
    let want = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(body));
    v.split(',').any(|m| m.trim().strip_prefix("sha-256=").and_then(|x| x.strip_prefix(':')).and_then(|x| x.strip_suffix(':')) == Some(want.as_str()))
}

/// Whether the request carries a signature at all.
pub fn present(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key("signature-input") || headers.contains_key("signature")
}

/// Check a request's signature by a key: `(alg, jwk)` as [`crate::auth::keyclient::parse_jwk`]
/// gives it. Returns the key's thumbprint, or why the signature is refused.
pub fn verify(state: &crate::state::Shared, req: &Request, body: &[u8], key: (&str, &Value), token: bool) -> Result<String, String> {
    let input = req.headers.get("signature-input").and_then(|v| v.to_str().ok()).ok_or("the request has no Signature-Input")?;
    let signature = req.headers.get("signature").and_then(|v| v.to_str().ok()).ok_or("the request has no Signature")?;
    let thumb = crate::auth::dpop::thumbprint(key.1).ok_or("the key has no thumbprint")?;
    let sigs = parse(input, signature)?;
    let sig = sigs.into_iter().find(|s| s.keyid.as_deref() == Some(thumb.as_str())).ok_or("no signature names this key (keyid is the key's JWK thumbprint)")?;
    let has = |c: &str| sig.components.iter().any(|x| x == c);
    if !has("@method") || !(has("@target-uri") || (has("@authority") && has("@path"))) {
        return Err("a signature covers @method and @target-uri (or @authority and @path)".into());
    }
    if token && !has("authorization") {
        return Err("a signature covers the authorization header".into());
    }
    if !body.is_empty() && (!has("content-digest") || !digest_matches(req.headers, body)) {
        return Err("a signature covers a Content-Digest (sha-256) that matches the body".into());
    }
    let now = crate::auth::now_ms() / 1000;
    let created = sig.created.ok_or("a signature has a created time")?;
    if created + WINDOW_SECS < now || created > now + WINDOW_SECS {
        return Err("the signature is too old or from the future".into());
    }
    if sig.expires.is_some_and(|e| e < now) {
        return Err("the signature expired".into());
    }
    let alg = match key.0 {
        "EdDSA" => "ed25519",
        "ES256" => "ecdsa-p256-sha256",
        _ => return Err("the key's algorithm is not supported".into()),
    };
    if sig.alg.as_deref().is_some_and(|a| a != alg) {
        return Err(format!("this key signs with {alg}"));
    }
    let b = base(req, &sig)?;
    if !crate::auth::keyclient::verify_signature(key.0, key.1, b.as_bytes(), &sig.value) {
        return Err("the signature does not verify".into());
    }
    let replay = format!("{thumb} {}", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&sig.value)));
    match state.auth.store.use_once("httpsig", &replay, (created + 2 * WINDOW_SECS + 30) * 1000) {
        Ok(true) => Ok(thumb),
        Ok(false) => Err("this signature was already used".into()),
        Err(_) => Err("the signature could not be checked".into()),
    }
}

/// The registered keys of an agent connection's key clients: `(alg, jwk)`.
pub fn keys_of(state: &crate::state::Shared, connection: &str) -> Vec<(String, Value)> {
    state
        .auth
        .store
        .txn(|c| {
            let mut s = c.prepare("SELECT alg, jwk FROM oauth_clients WHERE connection_id = ? AND kind = 'key' AND revoked_at IS NULL")?;
            let rows = s.query_map(duckdb::params![connection], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.collect::<duckdb::Result<Vec<_>>>()?)
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(alg, jwk)| serde_json::from_str(&jwk).ok().map(|j| (alg, j)))
        .collect()
}

/// The key of the key client `client`: `(alg, jwk)`.
pub fn key_of_client(state: &crate::state::Shared, client: &str) -> Option<(String, Value)> {
    state
        .auth
        .store
        .txn(|c| {
            use duckdb::OptionalExt;
            Ok(c.query_row("SELECT alg, jwk FROM oauth_clients WHERE id = ? AND kind = 'key' AND revoked_at IS NULL", duckdb::params![client], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?)
        })
        .ok()
        .flatten()
        .and_then(|(alg, jwk)| serde_json::from_str(&jwk).ok().map(|j| (alg, j)))
}

/// Verify a request's signature with whichever of `keys` it names (by thumbprint), when the
/// request carries one: `Ok(None)` without a signature.
pub fn verify_any(state: &crate::state::Shared, req: &Request, body: &[u8], keys: &[(String, Value)], token: bool) -> Result<Option<String>, String> {
    if !present(req.headers) {
        return Ok(None);
    }
    let input = req.headers.get("signature-input").and_then(|v| v.to_str().ok()).unwrap_or("");
    for (alg, jwk) in keys {
        let Some(t) = crate::auth::dpop::thumbprint(jwk) else { continue };
        if input.contains(&format!("keyid=\"{t}\"")) {
            return verify(state, req, body, (alg, jwk), token).map(Some);
        }
    }
    Err("the request's signature names no key registered for this agent".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_headers_parse() {
        let input = r#"sig1=("@method" "@target-uri" "authorization" "content-digest");created=1618884473;keyid="k1";alg="ed25519";nonce="n""#;
        let s = parse(input, "sig1=:AAEC:").unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].components, vec!["@method", "@target-uri", "authorization", "content-digest"]);
        assert_eq!(s[0].created, Some(1618884473));
        assert_eq!(s[0].keyid.as_deref(), Some("k1"));
        assert_eq!(s[0].value, vec![0, 1, 2]);
        assert_eq!(s[0].params_line(), r#"("@method" "@target-uri" "authorization" "content-digest");created=1618884473;keyid="k1";alg="ed25519";nonce="n""#);
        assert!(parse(r#"sig1=("@method";req);created=1"#, "sig1=:AA==:").is_err());
        assert!(parse(r#"sig1=("@method");created=1"#, "sig2=:AA==:").is_err());
    }

    #[test]
    fn the_signature_base_follows_rfc_9421() {
        let mut h = axum::http::HeaderMap::new();
        h.insert("authorization", "Bearer ago_x".parse().unwrap());
        let req = Request { method: "post", target_uri: "https://grid.example/mcp?a=1", headers: &h };
        let sig = Signature { label: "sig1".into(), components: vec!["@method".into(), "@authority".into(), "@path".into(), "@query".into(), "authorization".into()], created: Some(1), expires: None, keyid: Some("k".into()), alg: None, nonce: None, tag: None, value: vec![] };
        assert_eq!(
            base(&req, &sig).unwrap(),
            "\"@method\": POST\n\"@authority\": grid.example\n\"@path\": /mcp\n\"@query\": ?a=1\n\"authorization\": Bearer ago_x\n\"@signature-params\": (\"@method\" \"@authority\" \"@path\" \"@query\" \"authorization\");created=1;keyid=\"k\""
        );
    }

    #[test]
    fn content_digest_is_checked() {
        let mut h = axum::http::HeaderMap::new();
        // RFC 9530 example: {"hello": "world"}
        h.insert("content-digest", "sha-256=:X48E9qOokqqrvdts8nOJRJN3OWDUoyWxBf7kbu9DBPE=:".parse().unwrap());
        assert!(digest_matches(&h, b"{\"hello\": \"world\"}"));
        assert!(!digest_matches(&h, b"{}"));
    }
}
