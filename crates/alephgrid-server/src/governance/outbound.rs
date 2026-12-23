//! Outbound HTTPS for linked sources that speak HTTP (docs/CHANGE_TARGETS.md): Snowflake,
//! BigQuery, Salesforce, Google Sheets and Excel online.
//!
//! * **Hosts come from configuration only**: a connection's structured fields joined to a
//!   fixed suffix (`<account>.snowflakecomputing.com`, `<name>.my.salesforce.com`), or a fixed
//!   host (`bigquery.googleapis.com`, `graph.microsoft.com`). Nothing reads a URL from a person,
//!   an agent or a reply; a Salesforce `nextRecordsUrl` is accepted only as a path under the
//!   configured host.
//! * **Checked like lake endpoints**: each host is resolved once per client, every address is
//!   checked (no private, loopback or link-local address unless the server runs with
//!   `--allow-private-lake-endpoints`), and the client connects to the checked address only,
//!   so DNS cannot move it in between. https only, no redirects, no proxy, time limits.
//! * **Signing**: RS256 JWTs with ring (a Snowflake key pair, a Google service account, the
//!   Salesforce JWT bearer flow). Private keys are PKCS#8 (or PKCS#1) PEM, sealed in the
//!   connection, opened for one read or one write, and never sent anywhere.
//! * **OAuth for Google and Microsoft accounts** goes through the server's own OAuth clients,
//!   set by the operator (`--google-oauth-client-id`, `--microsoft-oauth-client-id`, …). A
//!   space owner consents in the browser; the refresh token is sealed in the connection and
//!   never shown again (`connectors.rs`, the consent routes).

use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use alephgrid_core::sources::SourceUnavailable;

/// How long connecting may take.
const CONNECT_SECONDS: u64 = 10;
/// How long one request may take (a warehouse statement waits inside its own API).
pub const REQUEST_SECONDS: u64 = 120;

// ------------------------------------------------------------------ hosts

/// A DNS name: labels of letters, digits and `-`, nothing else (no scheme, port, user or path).
pub fn dns_name_ok(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-'))
}

/// `host` is a DNS name that ends with one of `suffixes` (each starting with a dot) and has at
/// least one label before it.
pub fn host_with_suffix(host: &str, suffixes: &[&str]) -> bool {
    let h = host.to_ascii_lowercase();
    dns_name_ok(&h) && suffixes.iter().any(|s| h.len() > s.len() && h.ends_with(s))
}

/// Whether `ip` may be reached: not private, loopback or link-local, unless the operator
/// allowed private endpoints.
fn allowed(ip: std::net::IpAddr) -> bool {
    super::lake::ALLOW_PRIVATE_ENDPOINTS.load(std::sync::atomic::Ordering::Relaxed) || !crate::auth::oauth::forbidden_ip(ip)
}

/// Resolve `host` and keep its first address, refusing the host if any address it resolves to
/// is private, loopback or link-local (a name that mixes them is refused whole).
pub async fn resolve(host: &str) -> Result<SocketAddr> {
    if !dns_name_ok(host) {
        bail!(crate::auth::bad_request(format!("{host:?} is not a host name")));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 443u16)).await.map_err(|e| anyhow!(SourceUnavailable(format!("{host} does not resolve: {e}"))))?.collect();
    if addrs.is_empty() {
        bail!(SourceUnavailable(format!("{host} does not resolve")));
    }
    if let Some(bad) = addrs.iter().find(|a| !allowed(a.ip())) {
        bail!(crate::auth::bad_request(format!(
            "{host} resolves to a private, loopback or link-local address ({}); an operator allows these with --allow-private-lake-endpoints",
            bad.ip()
        )));
    }
    Ok(addrs[0])
}

/// An HTTPS client for one host, connected only to the address checked now.
pub struct Http {
    pub host: String,
    pub client: reqwest::Client,
}

impl Http {
    pub async fn new(host: &str) -> Result<Http> {
        let addr = resolve(host).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .resolve(host, addr)
            .connect_timeout(Duration::from_secs(CONNECT_SECONDS))
            .timeout(Duration::from_secs(REQUEST_SECONDS))
            .build()?;
        Ok(Http { host: host.to_string(), client })
    }

    /// `https://<host>/` followed by `segments`, each percent-encoded as one path segment.
    pub fn url(&self, segments: &[&str]) -> Result<reqwest::Url> {
        url_of(&self.host, segments)
    }
}

/// `https://<host>/<segments…>`, each segment percent-encoded on its own.
pub fn url_of(host: &str, segments: &[&str]) -> Result<reqwest::Url> {
    let mut u = reqwest::Url::parse(&format!("https://{host}/")).context("a host")?;
    u.path_segments_mut().map_err(|_| anyhow!("a URL without a path"))?.clear().extend(segments);
    Ok(u)
}

/// The request may have reached the service and been carried out: the connection broke or
/// timed out after sending, or the service answered with a server error. A write that meets
/// this is in doubt (the reconciler asks the target later); a read just failed.
#[derive(Debug)]
pub struct MaybeSent;

impl std::fmt::Display for MaybeSent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request may have reached the service")
    }
}

impl std::error::Error for MaybeSent {}

/// Whether `e` says a request may have been carried out ([`MaybeSent`]).
pub fn maybe_sent(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<MaybeSent>().is_some())
}

/// Send `req` and read a JSON reply. A connection that fails is [`SourceUnavailable`] marked
/// [`MaybeSent`]; error statuses are left to the caller ([`refused`]).
pub async fn send_json(req: reqwest::RequestBuilder, doing: &str) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, Value)> {
    let res = req.send().await.map_err(|e| anyhow!(SourceUnavailable(format!("{doing}: {}", plain_error(e)))).context(MaybeSent))?;
    let status = res.status();
    let headers = res.headers().clone();
    let text = res.text().await.map_err(|e| anyhow!(SourceUnavailable(format!("{doing}: {}", plain_error(e)))).context(MaybeSent))?;
    let body: Value = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.chars().take(500).collect())) };
    Ok((status, headers, body))
}

/// A reqwest error without the URL (which may carry a query the service sent back).
fn plain_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "the service did not answer in time".into()
    } else if e.is_connect() {
        "cannot connect".into()
    } else {
        e.without_url().to_string()
    }
}

/// The error for a refused request: unavailable for 429 and 5xx (a 5xx may have been carried
/// out: [`MaybeSent`]), and for a refused credential; else the service's reason.
pub fn refused(status: reqwest::StatusCode, body: &Value, doing: &str, reason: impl Fn(&Value) -> Option<String>) -> anyhow::Error {
    let why = reason(body).unwrap_or_else(|| status.to_string());
    if status.is_server_error() {
        anyhow!(SourceUnavailable(format!("{doing}: {why}"))).context(MaybeSent)
    } else if status.as_u16() == 429 {
        anyhow!(SourceUnavailable(format!("{doing}: {why}")))
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        // Nothing was done; a space owner fixes the credential and the change waits.
        anyhow!(SourceUnavailable(format!("{doing}: the service refused the connection's credential ({why}); a space owner checks it")))
    } else {
        anyhow!("{doing}: {why}")
    }
}

// ------------------------------------------------------------------ RS256

/// The DER body of a PEM block with `-----BEGIN <label>-----`.
pub fn pem_der(pem: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin)? + begin.len();
    let stop = pem[start..].find(&end)? + start;
    let body: String = pem[start..stop].chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// An RSA private key from PKCS#8 (`BEGIN PRIVATE KEY`) or PKCS#1 (`BEGIN RSA PRIVATE KEY`)
/// PEM. Encrypted keys are refused: seal the key unencrypted (the seal is the encryption).
pub fn rsa_key(pem: &str) -> Result<ring::signature::RsaKeyPair> {
    if pem.contains("ENCRYPTED PRIVATE KEY") {
        bail!(crate::auth::bad_request("the private key is encrypted; give it unencrypted (the server seals it)"));
    }
    if let Some(der) = pem_der(pem, "PRIVATE KEY") {
        return ring::signature::RsaKeyPair::from_pkcs8(&der).map_err(|e| crate::auth::bad_request(format!("the private key is not an RSA PKCS#8 key: {e}")));
    }
    if let Some(der) = pem_der(pem, "RSA PRIVATE KEY") {
        return ring::signature::RsaKeyPair::from_der(&der).map_err(|e| crate::auth::bad_request(format!("the private key is not an RSA key: {e}")));
    }
    bail!(crate::auth::bad_request("the private key is not PEM (-----BEGIN PRIVATE KEY-----)"))
}

fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// A JWT signed with RS256.
pub fn rs256_jwt(key: &ring::signature::RsaKeyPair, header: &Value, claims: &Value) -> Result<String> {
    let input = format!("{}.{}", b64url(header.to_string().as_bytes()), b64url(claims.to_string().as_bytes()));
    let mut sig = vec![0u8; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), input.as_bytes(), &mut sig).map_err(|_| anyhow!("signing the token failed"))?;
    Ok(format!("{input}.{}", b64url(&sig)))
}

/// DER length bytes.
fn der_len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        vec![n as u8]
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
        let mut out = vec![0x80 | bytes.len() as u8];
        out.extend(bytes);
        out
    }
}

/// SubjectPublicKeyInfo DER of an RSA public key given as PKCS#1 `RSAPublicKey` DER.
pub fn rsa_spki(pkcs1: &[u8]) -> Vec<u8> {
    // AlgorithmIdentifier { rsaEncryption, NULL }
    const ALG: [u8; 15] = [0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00];
    let mut bits = vec![0x03];
    bits.extend(der_len(pkcs1.len() + 1));
    bits.push(0);
    bits.extend_from_slice(pkcs1);
    let mut out = vec![0x30];
    out.extend(der_len(ALG.len() + bits.len()));
    out.extend_from_slice(&ALG);
    out.extend(bits);
    out
}

/// `SHA256:<base64>` of the public key's SubjectPublicKeyInfo: how Snowflake names a key pair.
pub fn rsa_fingerprint(key: &ring::signature::RsaKeyPair) -> String {
    use ring::signature::KeyPair;
    let spki = rsa_spki(key.public_key().as_ref());
    format!("SHA256:{}", base64::engine::general_purpose::STANDARD.encode(<sha2::Sha256 as sha2::Digest>::digest(&spki)))
}

pub fn now_secs() -> u64 {
    crate::auth::now_ms() / 1000
}

// ------------------------------------------------------------------ tokens

/// An access token and, when the service rotated it, the refresh token to seal instead.
pub struct Token {
    pub access: Zeroizing<String>,
    pub rotated: Option<Zeroizing<String>>,
}

async fn token_post(host: &str, path: &[&str], form: &[(&str, &str)], doing: &str) -> Result<Value> {
    let http = Http::new(host).await?;
    let (status, _, body) = send_json(http.client.post(http.url(path)?).form(form), doing).await?;
    if !status.is_success() {
        return Err(refused(status, &body, doing, |b| b["error_description"].as_str().or(b["error"].as_str()).map(str::to_string)));
    }
    Ok(body)
}

fn access_of(body: &Value) -> Result<Token> {
    Ok(Token {
        access: Zeroizing::new(body["access_token"].as_str().ok_or_else(|| anyhow!("the token reply has no access_token"))?.to_string()),
        rotated: body["refresh_token"].as_str().map(|r| Zeroizing::new(r.to_string())),
    })
}

/// A Google service account key (the JSON file Google gives).
pub struct GoogleKey {
    pub email: String,
    pub key: ring::signature::RsaKeyPair,
}

impl GoogleKey {
    pub fn parse(json_text: &str) -> Result<GoogleKey> {
        let v: Value = serde_json::from_str(json_text).map_err(|_| crate::auth::bad_request("the service account key is not the JSON file Google gives"))?;
        let email = v["client_email"].as_str().filter(|e| e.contains('@')).ok_or_else(|| crate::auth::bad_request("the service account key has no client_email"))?;
        let pem = v["private_key"].as_str().ok_or_else(|| crate::auth::bad_request("the service account key has no private_key"))?;
        Ok(GoogleKey { email: email.to_string(), key: rsa_key(pem)? })
    }
}

/// An access token for a Google service account (the JWT bearer grant). The key file's own
/// `token_uri` is ignored: tokens come only from `oauth2.googleapis.com`.
pub async fn google_sa_token(key: &GoogleKey, scope: &str) -> Result<Token> {
    let now = now_secs();
    let jwt = rs256_jwt(
        &key.key,
        &json!({ "alg": "RS256", "typ": "JWT" }),
        &json!({ "iss": key.email, "scope": scope, "aud": "https://oauth2.googleapis.com/token", "iat": now, "exp": now + 3600 }),
    )?;
    let body = token_post("oauth2.googleapis.com", &["token"], &[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &jwt)], "getting a Google token").await?;
    access_of(&body)
}

/// The server's OAuth client for one provider (set by the operator).
pub struct OAuthClient {
    pub id: String,
    pub secret: Zeroizing<String>,
}

/// The OAuth clients the operator configured for connecting accounts (`main.rs`).
#[derive(Default)]
pub struct SaasOAuth {
    pub google: Option<OAuthClient>,
    pub microsoft: Option<OAuthClient>,
    /// The Microsoft tenant people sign in to (`organizations`, a tenant id or domain).
    pub microsoft_tenant: String,
}

static OAUTH: OnceLock<SaasOAuth> = OnceLock::new();

/// Set once at start from the server's configuration.
pub fn configure(o: SaasOAuth) {
    let _ = OAUTH.set(o);
}

pub fn oauth() -> &'static SaasOAuth {
    OAUTH.get_or_init(SaasOAuth::default)
}

/// A tenant as a path segment: a GUID, a domain, `organizations` or `common`.
pub fn tenant_ok(t: &str) -> bool {
    !t.is_empty() && t.len() <= 128 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// Which account provider an OAuth connection signs in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Google,
    Microsoft,
}

impl Provider {
    pub fn client(self) -> Result<&'static OAuthClient> {
        let o = oauth();
        match self {
            Provider::Google => o.google.as_ref().ok_or_else(|| crate::auth::conflict("this server has no Google OAuth client; an operator sets --google-oauth-client-id and --google-oauth-client-secret")),
            Provider::Microsoft => o.microsoft.as_ref().ok_or_else(|| crate::auth::conflict("this server has no Microsoft OAuth client; an operator sets --microsoft-oauth-client-id and --microsoft-oauth-client-secret")),
        }
    }

    fn tenant(self) -> String {
        let t = oauth().microsoft_tenant.clone();
        if tenant_ok(&t) { t } else { "organizations".into() }
    }

    /// Where a person consents (the browser goes there; the server never fetches it).
    pub fn authorize_url(self, scope: &str, state: &str, challenge: &str, redirect: &str) -> Result<String> {
        let c = self.client()?;
        let mut u = match self {
            Provider::Google => url_of("accounts.google.com", &["o", "oauth2", "v2", "auth"])?,
            Provider::Microsoft => url_of("login.microsoftonline.com", &[&self.tenant(), "oauth2", "v2.0", "authorize"])?,
        };
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("client_id", &c.id).append_pair("response_type", "code").append_pair("redirect_uri", redirect).append_pair("scope", scope);
            q.append_pair("state", state).append_pair("code_challenge", challenge).append_pair("code_challenge_method", "S256");
            if self == Provider::Google {
                // A refresh token every time, so a second consent replaces the first.
                q.append_pair("access_type", "offline").append_pair("prompt", "consent").append_pair("include_granted_scopes", "false");
            } else {
                q.append_pair("prompt", "consent");
            }
        }
        Ok(u.to_string())
    }

    /// Trade a consent's code for tokens (with the PKCE verifier).
    pub async fn exchange(self, code: &str, verifier: &str, redirect: &str, scope: &str) -> Result<Token> {
        let c = self.client()?;
        let form = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", redirect), ("client_id", c.id.as_str()), ("client_secret", c.secret.as_str()), ("code_verifier", verifier), ("scope", scope)];
        let body = match self {
            Provider::Google => token_post("oauth2.googleapis.com", &["token"], &form[..6], "finishing the Google consent").await?,
            Provider::Microsoft => token_post("login.microsoftonline.com", &[&self.tenant(), "oauth2", "v2.0", "token"], &form, "finishing the Microsoft consent").await?,
        };
        access_of(&body)
    }

    /// A fresh access token from a sealed refresh token.
    pub async fn refresh(self, refresh: &str, scope: &str) -> Result<Token> {
        let c = self.client()?;
        let form = [("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", c.id.as_str()), ("client_secret", c.secret.as_str()), ("scope", scope)];
        let body = match self {
            Provider::Google => token_post("oauth2.googleapis.com", &["token"], &form[..4], "refreshing the Google token").await?,
            Provider::Microsoft => token_post("login.microsoftonline.com", &[&self.tenant(), "oauth2", "v2.0", "token"], &form, "refreshing the Microsoft token").await?,
        };
        access_of(&body)
    }
}

/// A PKCE verifier and its S256 challenge.
pub fn pkce() -> (String, String) {
    let verifier = format!("{}{}{}", crate::auth::random_id(), crate::auth::random_id(), crate::auth::random_id());
    let challenge = b64url(&<sha2::Sha256 as sha2::Digest>::digest(verifier.as_bytes()));
    (verifier, challenge)
}

// ------------------------------------------------------------------ values

/// How a source compares values of a column that the server reads as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Text,
    Number,
    Bool,
    /// A calendar date, `YYYY-MM-DD`.
    Date,
    /// A point in time; text without an offset is UTC.
    DateTime,
}

/// Epoch milliseconds of `YYYY-MM-DD[ T]HH:MM[:SS[.fff…]][Z|±HH[:]MM]` (no offset: UTC), or of
/// a bare date at midnight.
pub fn epoch_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |a: usize, z: usize| -> Option<i64> { s.get(a..z)?.parse().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (mut h, mut mi, mut sec, mut ms, mut off) = (0, 0, 0, 0i64, 0i64);
    if b.len() > 10 {
        if !(b[10] == b'T' || b[10] == b' ') || b.len() < 16 {
            return None;
        }
        h = num(11, 13)?;
        mi = num(14, 16)?;
        let mut i = 16;
        if b.get(16) == Some(&b':') {
            sec = num(17, 19)?;
            i = 19;
            if b.get(19) == Some(&b'.') {
                let mut j = 20;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                let frac = &s[20..j];
                let three: String = frac.chars().chain("000".chars()).take(3).collect();
                ms = three.parse().ok()?;
                i = j;
            }
        }
        let rest = s[i..].trim();
        if !rest.is_empty() && rest != "Z" && rest != "UTC" {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = rest[1..].chars().filter(|c| c.is_ascii_digit()).collect();
            let (oh, om) = match digits.len() {
                2 => (digits.parse::<i64>().ok()?, 0),
                4 => (digits[..2].parse::<i64>().ok()?, digits[2..].parse::<i64>().ok()?),
                _ => return None,
            };
            off = sign * (oh * 60 + om);
        }
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi - off) * 60_000 + sec * 1000 + ms)
}

/// `(year, month, day, seconds of the day)` of epoch seconds (Howard Hinnant's algorithm).
fn civil(secs: i64) -> (i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d, secs.rem_euclid(86_400))
}

/// `YYYY-MM-DD HH:MM:SS.mmm` (UTC) of epoch milliseconds: how the server keeps a point in time
/// read as text.
pub fn utc_text(ms: i64) -> String {
    let (y, m, d, rem) = civil(ms.div_euclid(1000));
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:03}", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000))
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of epoch milliseconds.
pub fn utc_iso(ms: i64) -> String {
    utc_text(ms).replacen(' ', "T", 1) + "Z"
}

/// An HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`) of epoch seconds.
pub fn http_date(secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, m, d, rem) = civil(secs);
    format!("{}, {d:02} {} {y:04} {:02}:{:02}:{:02} GMT", DAYS[secs.div_euclid(86_400).rem_euclid(7) as usize], MONTHS[(m - 1) as usize], rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Whether two values of a column are the same value (NULL and empty text are the same for
/// spreadsheet cells; numbers compare as numbers, times as instants).
pub fn same_value(kind: ValueKind, a: Option<&str>, b: Option<&str>, empty_is_null: bool) -> bool {
    fn norm(v: Option<&str>, empty_is_null: bool) -> Option<&str> {
        v.filter(|s| !(empty_is_null && s.is_empty()))
    }
    match (norm(a, empty_is_null), norm(b, empty_is_null)) {
        (None, None) => true,
        (Some(x), Some(y)) => match kind {
            ValueKind::Text => x == y,
            ValueKind::Number => match (x.trim().parse::<f64>(), y.trim().parse::<f64>()) {
                (Ok(p), Ok(q)) => p == q || ((p - q).abs() <= f64::EPSILON * p.abs().max(q.abs()) * 4.0),
                _ => x == y,
            },
            ValueKind::Bool => x.eq_ignore_ascii_case(y),
            ValueKind::Date => x.get(..10) == y.get(..10) && x.len() >= 10 && y.len() >= 10,
            ValueKind::DateTime => match (epoch_ms(x), epoch_ms(y)) {
                (Some(p), Some(q)) => p == q,
                _ => x == y,
            },
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_take_fixed_suffixes_only() {
        assert!(host_with_suffix("acme.my.salesforce.com", &[".my.salesforce.com"]));
        assert!(!host_with_suffix("my.salesforce.com", &[".my.salesforce.com"]), "a label before the suffix");
        assert!(!host_with_suffix("acme.my.salesforce.com.evil.example", &[".my.salesforce.com"]));
        assert!(!host_with_suffix("acme.my.salesforce.com/x", &[".my.salesforce.com"]));
        assert!(!host_with_suffix("user@acme.my.salesforce.com", &[".my.salesforce.com"]));
        assert!(!dns_name_ok("a..b") && !dns_name_ok("-a.b") && dns_name_ok("xy12345.us-east-2.aws.snowflakecomputing.com"));
        let u = url_of("graph.microsoft.com", &["v1.0", "drives", "b!x/y z", "items"]).unwrap();
        assert_eq!(u.as_str(), "https://graph.microsoft.com/v1.0/drives/b!x%2Fy%20z/items", "segments are encoded one by one");
    }

    #[test]
    fn the_spki_of_an_rsa_key_matches_openssl() {
        // A 2048-bit public key: PKCS#1 and the SubjectPublicKeyInfo openssl writes for it.
        let pkcs1 = base64::engine::general_purpose::STANDARD.decode("MIIBCgKCAQEAoAp/oA2j9NnBCc6vBNKUWrSmlgbjLIqpaUlvfgEDEKKjPyjiilTTbdJwf19u6Qw33dqrrTwWO65xkDfWHJq5uWJaBvGWqTaOyYtR9NElwUSut9Yn8TSmGY+msOGYvXuB6Z9M0hBAmxrL1lwLuZiQpOR1+Yp27lDH+CKL+EPR1pS14lsZZkcKcUwpdMum9B7+Tetqxx2LEG5AjB/MPP+NdrxchspCtZ3YBBllyQgXcYBIeqx0H7M23UVIsVCMG78HN8X6x18Zie3MjnAXks7hmrfxCIW+iV52JTQjrHv+Rd7qrI4pmpyG0nP52Xsfl43qqTWmeR1BUW/AzJdBnaqrbwIDAQAB").unwrap();
        let spki = base64::engine::general_purpose::STANDARD.decode("MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAoAp/oA2j9NnBCc6vBNKUWrSmlgbjLIqpaUlvfgEDEKKjPyjiilTTbdJwf19u6Qw33dqrrTwWO65xkDfWHJq5uWJaBvGWqTaOyYtR9NElwUSut9Yn8TSmGY+msOGYvXuB6Z9M0hBAmxrL1lwLuZiQpOR1+Yp27lDH+CKL+EPR1pS14lsZZkcKcUwpdMum9B7+Tetqxx2LEG5AjB/MPP+NdrxchspCtZ3YBBllyQgXcYBIeqx0H7M23UVIsVCMG78HN8X6x18Zie3MjnAXks7hmrfxCIW+iV52JTQjrHv+Rd7qrI4pmpyG0nP52Xsfl43qqTWmeR1BUW/AzJdBnaqrbwIDAQAB").unwrap();
        assert_eq!(rsa_spki(&pkcs1), spki);
        assert_eq!(base64::engine::general_purpose::STANDARD.encode(<sha2::Sha256 as sha2::Digest>::digest(&spki)), "6vsbiuPZhEegPqMWPyZHMqGM/k2heBLEwc+6PEMQdj4=");
        assert_eq!(der_len(0x7f), vec![0x7f]);
        assert_eq!(der_len(0x10f), vec![0x82, 0x01, 0x0f]);
        assert!(rsa_key("-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----").is_err());
        assert!(rsa_key("not a key").is_err());
    }

    #[test]
    fn values_compare_by_kind() {
        assert!(same_value(ValueKind::Number, Some("12.0"), Some("12"), false));
        assert!(same_value(ValueKind::Number, Some("1.50"), Some("1.5"), false));
        assert!(!same_value(ValueKind::Number, Some("1.5"), Some("1.51"), false));
        assert!(same_value(ValueKind::Bool, Some("TRUE"), Some("true"), false));
        assert!(same_value(ValueKind::Text, None, Some(""), true), "an empty cell is NULL in a spreadsheet");
        assert!(!same_value(ValueKind::Text, None, Some(""), false), "but not in a database");
        assert!(same_value(ValueKind::DateTime, Some("2024-03-01T10:00:00.000+0000"), Some("2024-03-01 10:00:00"), false));
        assert!(same_value(ValueKind::DateTime, Some("2024-03-01T11:30:00+01:30"), Some("2024-03-01 10:00:00"), false));
        assert!(!same_value(ValueKind::DateTime, Some("2024-03-01T10:00:00.001Z"), Some("2024-03-01 10:00:00"), false));
        assert!(same_value(ValueKind::Date, Some("2024-03-01"), Some("2024-03-01"), false));
        assert_eq!(epoch_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(http_date(1_445_412_480), "Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(utc_text(1_700_000_000_123), "2023-11-14 22:13:20.123");
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(epoch_ms(&utc_text(1_700_000_000_123)), Some(1_700_000_000_123));
        assert_eq!(epoch_ms("2000-03-01"), Some(951_868_800_000));
        assert_eq!(epoch_ms("nope"), None);
    }

    #[test]
    fn consent_urls_carry_pkce_and_offline_access() {
        configure(SaasOAuth { google: Some(OAuthClient { id: "cid".into(), secret: Zeroizing::new("s".into()) }), microsoft: None, microsoft_tenant: "organizations".into() });
        let (verifier, challenge) = pkce();
        assert!(verifier.len() >= 43);
        let u = Provider::Google.authorize_url("https://www.googleapis.com/auth/spreadsheets.readonly", "st", &challenge, "https://grid.example.com/api/lake/oauth/callback").unwrap();
        assert!(u.starts_with("https://accounts.google.com/o/oauth2/v2/auth?client_id=cid&"));
        assert!(u.contains("code_challenge_method=S256") && u.contains("access_type=offline") && u.contains("state=st"));
        assert!(Provider::Microsoft.client().is_err(), "no Microsoft client configured");
    }
}
