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

/// The workload identity key (`wid`): a P-256 key in `.control/keys/wid.key`. After a
/// rotation the previous key (`wid.prev.key`) stays published in the JWKS so tokens signed
/// just before still verify; it signs nothing.
pub struct Wid {
    dir: std::path::PathBuf,
    current: std::sync::RwLock<(p256::ecdsa::SigningKey, String)>,
    previous: std::sync::RwLock<Option<(p256::ecdsa::VerifyingKey, String)>>,
}

fn kid_of(key: &p256::ecdsa::VerifyingKey) -> String {
    let point = key.to_encoded_point(false);
    format!("wid-{}", &alephgrid_auth::hex(&<sha2::Sha256 as sha2::Digest>::digest(point.as_bytes()))[..12])
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).with_context(|| format!("creating {}", path.display()))?;
    std::io::Write::write_all(&mut f, bytes)?;
    f.sync_all()?;
    Ok(())
}

fn new_key() -> Result<Zeroizing<Vec<u8>>> {
    let mut b = Zeroizing::new(vec![0u8; 32]);
    loop {
        getrandom::fill(&mut b[..]).map_err(|e| anyhow!("random source: {e}"))?;
        if p256::ecdsa::SigningKey::from_slice(&b).is_ok() {
            return Ok(b);
        }
    }
}

fn read_key(path: &Path) -> Result<Option<p256::ecdsa::SigningKey>> {
    match std::fs::read(path) {
        Ok(b) => {
            let b = Zeroizing::new(b);
            Ok(Some(p256::ecdsa::SigningKey::from_slice(&b).map_err(|e| anyhow!("{}: {e}", path.display()))?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow!(e)).with_context(|| format!("reading {}", path.display())),
    }
}

impl Wid {
    pub fn open(control_dir: &Path) -> Result<Wid> {
        let dir = control_dir.join("keys");
        let path = dir.join("wid.key");
        let key = match read_key(&path)? {
            Some(k) => k,
            None => {
                let b = new_key()?;
                write_private(&path, &b)?;
                p256::ecdsa::SigningKey::from_slice(&b).map_err(|e| anyhow!("{e}"))?
            }
        };
        let previous = read_key(&dir.join("wid.prev.key"))?.map(|k| {
            let v = *k.verifying_key();
            let kid = kid_of(&v);
            (v, kid)
        });
        let kid = kid_of(key.verifying_key());
        Ok(Wid { dir, current: std::sync::RwLock::new((key, kid)), previous: std::sync::RwLock::new(previous) })
    }

    /// A new signing key; the current one becomes the previous (published, signing nothing).
    pub fn rotate(&self) -> Result<String> {
        let mut current = self.current.write().unwrap();
        let path = self.dir.join("wid.key");
        let prev_path = self.dir.join("wid.prev.key");
        let next_path = self.dir.join("wid.key.next");
        let _ = std::fs::remove_file(&next_path);
        let b = new_key()?;
        write_private(&next_path, &b)?;
        let _ = std::fs::remove_file(&prev_path);
        std::fs::rename(&path, &prev_path).with_context(|| format!("moving {}", path.display()))?;
        std::fs::rename(&next_path, &path).with_context(|| format!("moving {}", next_path.display()))?;
        let key = p256::ecdsa::SigningKey::from_slice(&b).map_err(|e| anyhow!("{e}"))?;
        let kid = kid_of(key.verifying_key());
        let old = std::mem::replace(&mut *current, (key, kid.clone()));
        *self.previous.write().unwrap() = Some((*old.0.verifying_key(), old.1));
        Ok(kid)
    }

    /// The JWKS document (`/.well-known/jwks.json`).
    pub fn jwks(&self) -> Value {
        let b64 = |b: &[u8]| alephgrid_auth::webauthn::b64(b);
        let jwk = |key: &p256::ecdsa::VerifyingKey, kid: &str| {
            let point = key.to_encoded_point(false);
            json!({ "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
                "x": b64(point.x().map(|x| x.as_slice()).unwrap_or(&[])), "y": b64(point.y().map(|y| y.as_slice()).unwrap_or(&[])) })
        };
        let current = self.current.read().unwrap();
        let mut keys = vec![jwk(current.0.verifying_key(), &current.1)];
        if let Some((k, kid)) = self.previous.read().unwrap().as_ref() {
            keys.push(jwk(k, kid));
        }
        json!({ "keys": keys })
    }

    /// A token for `audience` saying this server vouches for `subject` (5 minutes).
    pub fn token(&self, issuer: &str, subject: &str, audience: &str, extra: Value) -> Result<String> {
        use p256::ecdsa::signature::Signer;
        let b64 = |b: &[u8]| alephgrid_auth::webauthn::b64(b);
        let now = crate::auth::now_ms() / 1000;
        let current = self.current.read().unwrap();
        let header = json!({ "alg": "ES256", "typ": "JWT", "kid": current.1 });
        let mut claims = json!({ "iss": issuer, "sub": subject, "aud": audience, "iat": now, "nbf": now, "exp": now + 300, "jti": crate::auth::random_id() });
        if let (Some(c), Some(e)) = (claims.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                c.insert(k.clone(), v.clone());
            }
        }
        let signing_input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
        let sig: p256::ecdsa::Signature = current.0.sign(signing_input.as_bytes());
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

/// The session policy for an Athena query: run and read queries, read the Glue catalog, read
/// table data and write query results. The role's own policy still bounds it.
pub fn athena_policy() -> Value {
    json!({ "Version": "2012-10-17", "Statement": [
        { "Effect": "Allow", "Action": ["athena:StartQueryExecution", "athena:GetQueryExecution", "athena:GetQueryResults", "athena:StopQueryExecution", "athena:ListTableMetadata", "athena:GetWorkGroup"], "Resource": "*" },
        { "Effect": "Allow", "Action": ["glue:GetDatabase", "glue:GetDatabases", "glue:GetTable", "glue:GetTables", "glue:GetPartition", "glue:GetPartitions"], "Resource": "*" },
        { "Effect": "Allow", "Action": ["s3:GetObject", "s3:ListBucket", "s3:GetBucketLocation", "s3:PutObject", "s3:AbortMultipartUpload"], "Resource": "*" },
        { "Effect": "Allow", "Action": ["lakeformation:GetDataAccess"], "Resource": "*" }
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
