//! On-behalf-of lake credentials (docs/AUTH_ARCHITECTURE.md §10.5, §12.12; backlog EA.10, E10).
//!
//! A lake read under a person's own identity: the server signs a short-lived **workload
//! identity token** (ES256 JWT, `iss` = this server, `sub` = the person, `aud` = the third
//! party) with the `wid` key, published at `/.well-known/jwks.json`, and exchanges it:
//! * with AWS STS `AssumeRoleWithWebIdentity` for 15-minute credentials, narrowed by a session
//!   policy to the connection's bucket prefix (the role's trust policy names this issuer);
//! * or, with RFC 8693 token exchange, for a catalog token (Unity Catalog, an Iceberg REST
//!   catalog that trusts this issuer).
//!
//! Each third party gets a token meant for it; the person's sign-in ID token is never sent
//! anywhere. The reader receives only the resulting short-lived credentials. There is no
//! fallback to the connection's own credentials: a failed exchange fails the read.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use zeroize::Zeroizing;

/// The workload identity key (`wid`): a P-256 key in `.control/keys/wid.key`.
pub struct Wid {
    key: p256::ecdsa::SigningKey,
    kid: String,
}

impl Wid {
    pub fn open(control_dir: &Path) -> Result<Wid> {
        let path = control_dir.join("keys").join("wid.key");
        let bytes: Zeroizing<Vec<u8>> = match std::fs::read(&path) {
            Ok(b) => Zeroizing::new(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut b = Zeroizing::new(vec![0u8; 32]);
                loop {
                    getrandom::fill(&mut b[..]).map_err(|e| anyhow!("random source: {e}"))?;
                    if p256::ecdsa::SigningKey::from_slice(&b).is_ok() {
                        break;
                    }
                }
                std::fs::create_dir_all(path.parent().unwrap_or(control_dir))?;
                let mut o = std::fs::OpenOptions::new();
                o.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    o.mode(0o600);
                }
                std::io::Write::write_all(&mut o.open(&path)?, &b)?;
                b
            }
            Err(e) => return Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
        };
        let key = p256::ecdsa::SigningKey::from_slice(&bytes).map_err(|e| anyhow!("{}: {e}", path.display()))?;
        let point = key.verifying_key().to_encoded_point(false);
        let kid = format!("wid-{}", &alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(point.as_bytes()))[..12]);
        Ok(Wid { key, kid })
    }

    /// The JWKS document (`/.well-known/jwks.json`).
    pub fn jwks(&self) -> Value {
        let point = self.key.verifying_key().to_encoded_point(false);
        let b64 = |b: &[u8]| alephgrid_auth::webauthn::b64(b);
        json!({ "keys": [{ "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": self.kid,
            "x": b64(point.x().map(|x| x.as_slice()).unwrap_or(&[])), "y": b64(point.y().map(|y| y.as_slice()).unwrap_or(&[])) }] })
    }

    /// A token for `audience` saying this server vouches for `subject` (5 minutes).
    pub fn token(&self, issuer: &str, subject: &str, audience: &str, extra: Value) -> Result<String> {
        use p256::ecdsa::signature::Signer;
        let b64 = |b: &[u8]| alephgrid_auth::webauthn::b64(b);
        let now = crate::auth::now_ms() / 1000;
        let header = json!({ "alg": "ES256", "typ": "JWT", "kid": self.kid });
        let mut claims = json!({ "iss": issuer, "sub": subject, "aud": audience, "iat": now, "nbf": now, "exp": now + 300, "jti": crate::auth::random_id() });
        if let (Some(c), Some(e)) = (claims.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                c.insert(k.clone(), v.clone());
            }
        }
        let signing_input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
        let sig: p256::ecdsa::Signature = self.key.sign(signing_input.as_bytes());
        Ok(format!("{signing_input}.{}", b64(&sig.to_bytes())))
    }
}

/// Short-lived AWS credentials.
pub struct AwsCredentials {
    pub key_id: String,
    pub secret: Zeroizing<String>,
    pub session_token: Zeroizing<String>,
}

fn xml_field(body: &str, tag: &str) -> Option<String> {
    let start = body.find(&format!("<{tag}>"))? + tag.len() + 2;
    let end = body[start..].find(&format!("</{tag}>"))? + start;
    Some(body[start..end].to_string())
}

/// `AssumeRoleWithWebIdentity` (no AWS signature needed: the web identity token is the proof).
/// `policy`: a session policy that narrows the role to what this read needs.
pub async fn assume_role(region: &str, role_arn: &str, token: &str, session_name: &str, policy: &Value) -> Result<AwsCredentials> {
    let host = if region.is_empty() { "sts.amazonaws.com".to_string() } else { format!("sts.{region}.amazonaws.com") };
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(10)).build()?;
    let policy = policy.to_string();
    let res = client
        .post(format!("https://{host}/"))
        .form(&[
            ("Action", "AssumeRoleWithWebIdentity"),
            ("Version", "2011-06-15"),
            ("RoleArn", role_arn),
            ("RoleSessionName", session_name),
            ("WebIdentityToken", token),
            ("DurationSeconds", "900"),
            ("Policy", policy.as_str()),
        ])
        .send()
        .await?;
    let status = res.status();
    let body = res.text().await?;
    if !status.is_success() {
        bail!("AWS STS refused the exchange: {}", xml_field(&body, "Message").unwrap_or_else(|| status.to_string()));
    }
    Ok(AwsCredentials {
        key_id: xml_field(&body, "AccessKeyId").ok_or_else(|| anyhow!("STS reply has no AccessKeyId"))?,
        secret: Zeroizing::new(xml_field(&body, "SecretAccessKey").ok_or_else(|| anyhow!("STS reply has no SecretAccessKey"))?),
        session_token: Zeroizing::new(xml_field(&body, "SessionToken").ok_or_else(|| anyhow!("STS reply has no SessionToken"))?),
    })
}

/// RFC 8693 token exchange: trade a workload identity token for a token at `token_endpoint`
/// (Unity Catalog, an Iceberg REST catalog).
pub async fn token_exchange(token_endpoint: &str, subject_token: &str, audience: &str, scope: Option<&str>) -> Result<Zeroizing<String>> {
    if !token_endpoint.starts_with("https://") {
        bail!("token exchange needs an https endpoint");
    }
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(10)).build()?;
    let mut form = vec![
        ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
        ("subject_token", subject_token),
        ("subject_token_type", "urn:ietf:params:oauth:token-type:jwt"),
        ("requested_token_type", "urn:ietf:params:oauth:token-type:access_token"),
        ("audience", audience),
    ];
    if let Some(s) = scope {
        form.push(("scope", s));
    }
    let res = client.post(token_endpoint).form(&form).send().await?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("the token exchange was refused: {}", body["error_description"].as_str().or(body["error"].as_str()).unwrap_or("no reason given"));
    }
    Ok(Zeroizing::new(body["access_token"].as_str().ok_or_else(|| anyhow!("the exchange returned no access_token"))?.to_string()))
}

/// The session policy for reading under `s3://bucket/prefix`.
pub fn read_policy(bucket: &str, prefix: &str) -> Value {
    json!({ "Version": "2012-10-17", "Statement": [
        { "Effect": "Allow", "Action": ["s3:GetObject"], "Resource": [format!("arn:aws:s3:::{bucket}/{prefix}*")] },
        { "Effect": "Allow", "Action": ["s3:ListBucket"], "Resource": [format!("arn:aws:s3:::{bucket}")], "Condition": { "StringLike": { "s3:prefix": [format!("{prefix}*")] } } }
    ] })
}

/// Who a lake read is for: the person an agent acts for, or the person reading.
pub fn subject_of(p: &crate::auth::Principal, on_behalf_of: Option<&str>) -> Option<String> {
    match (p, on_behalf_of) {
        (_, Some(u)) => Some(format!("user:{u}")),
        (crate::auth::Principal::User { user, .. }, None) => Some(format!("user:{}", user.id)),
        _ => None,
    }
}

/// Where queries over lake data run (backlog E10.2). `LocalReader` is the reader child; later
/// executors push a query down to a warehouse engine (Athena, Databricks SQL) for tables too
/// large or too governed to read directly, with results landing in handles the same way.
#[allow(async_fn_in_trait)]
pub trait Executor {
    fn name(&self) -> &'static str;
    async fn run(&self, job: &super::lake::ReaderJob) -> Result<super::lake::ReaderReply>;
}

pub struct LocalReader;

impl Executor for LocalReader {
    fn name(&self) -> &'static str {
        "local_reader"
    }

    async fn run(&self, job: &super::lake::ReaderJob) -> Result<super::lake::ReaderReply> {
        super::lake::run_job(job).await
    }
}
