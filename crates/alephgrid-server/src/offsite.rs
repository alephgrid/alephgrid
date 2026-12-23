//! Copies of backups off the host: every online backup the server makes (scheduled or from
//! Administration) is copied to an S3-compatible bucket the operator configures
//! (`--backup-s3-*`; server configuration only, never from a request).
//!
//! Each file of the backup goes up with one `PUT` to `<prefix>/<backup name>/<path>`, signed with
//! AWS Signature V4 and carrying the file's SHA-256 as `x-amz-content-sha256`, so the store
//! refuses a body that differs from what was hashed. The manifest goes last, so a copy with a
//! manifest is complete. Files over 5 GiB (the single-`PUT` limit) are not copied and the copy
//! fails with a reason. Transport is HTTPS with the server's TLS provider (hybrid post-quantum
//! key exchange first, `tls.rs`); plain HTTP is refused unless the operator allows private
//! endpoints, for a local test store.
//!
//! `alephgrid backup verify` checks a copy brought back down like any backup.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ts_rs::TS;

/// The single-`PUT` size limit of S3.
const MAX_PUT: u64 = 5 << 30;

/// Where copies go (from the command line or the environment).
#[derive(Clone)]
pub struct S3Target {
    /// `https://s3.eu-west-1.amazonaws.com`, `https://<account>.r2.cloudflarestorage.com`, …
    pub endpoint: String,
    pub bucket: String,
    /// Key prefix (no leading or trailing `/`), may be empty.
    pub prefix: String,
    pub region: String,
    pub key_id: String,
    pub secret: zeroize::Zeroizing<String>,
    /// `bucket.host/key` instead of `host/bucket/key`.
    pub virtual_hosted: bool,
}

impl std::fmt::Debug for S3Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Target").field("endpoint", &self.endpoint).field("bucket", &self.bucket).field("prefix", &self.prefix).field("region", &self.region).finish_non_exhaustive()
    }
}

impl S3Target {
    /// Check the settings: an `https://` endpoint with a host and nothing after it (plain
    /// `http://` only with `allow_http`), a bucket name, a region and keys.
    pub fn check(&self, allow_http: bool) -> Result<()> {
        let (scheme, rest) = self.endpoint.split_once("://").ok_or_else(|| anyhow!("--backup-s3-endpoint is a URL like https://s3.eu-west-1.amazonaws.com"))?;
        if scheme != "https" && !(scheme == "http" && allow_http) {
            bail!("--backup-s3-endpoint must use https:// (http:// only with --allow-private-lake-endpoints, for a local test store)");
        }
        let host = rest.trim_end_matches('/');
        if host.is_empty() || host.contains(['/', '?', '#', '@']) {
            bail!("--backup-s3-endpoint is a scheme and a host (with an optional port), nothing else");
        }
        if self.bucket.is_empty() || !self.bucket.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') || self.bucket.len() > 63 {
            bail!("--backup-s3-bucket is a bucket name (lower-case letters, digits, '-' and '.')");
        }
        if self.region.is_empty() || self.key_id.is_empty() || self.secret.is_empty() {
            bail!("copying backups to S3 needs --backup-s3-region, ALEPHGRID_BACKUP_S3_ACCESS_KEY_ID and ALEPHGRID_BACKUP_S3_SECRET_ACCESS_KEY");
        }
        Ok(())
    }

    fn scheme_host(&self) -> (&str, String) {
        let (scheme, rest) = self.endpoint.split_once("://").unwrap_or(("https", &self.endpoint));
        let host = rest.trim_end_matches('/').to_string();
        if self.virtual_hosted {
            (scheme, format!("{}.{host}", self.bucket))
        } else {
            (scheme, host)
        }
    }

    /// The object key of `rel` (a path inside backup `name`).
    pub fn key(&self, name: &str, rel: &str) -> String {
        let p = self.prefix.trim_matches('/');
        if p.is_empty() { format!("{name}/{rel}") } else { format!("{p}/{name}/{rel}") }
    }

    /// The canonical (and request) path of an object key.
    fn path(&self, key: &str) -> String {
        let enc = key.split('/').map(uri_encode).collect::<Vec<_>>().join("/");
        if self.virtual_hosted { format!("/{enc}") } else { format!("/{}/{enc}", self.bucket) }
    }
}

/// RFC 3986 encoding of one path segment, as SigV4 wants it.
fn uri_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The headers of a signed `PUT` of a body whose SHA-256 is `payload` (hex).
pub fn sign_put(t: &S3Target, key: &str, payload: &str, length: u64, now: std::time::SystemTime) -> (String, Vec<(String, String)>) {
    let secs = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let amz_date = crate::governance::warehouse::format_amz(secs);
    let date = amz_date[..8].to_string();
    let (scheme, host) = t.scheme_host();
    let path = t.path(key);
    let mut headers: Vec<(String, String)> = vec![
        ("content-length".into(), length.to_string()),
        ("host".into(), host.clone()),
        ("x-amz-content-sha256".into(), payload.to_string()),
        ("x-amz-date".into(), amz_date.clone()),
    ];
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let signed: String = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("PUT\n{path}\n\n{canonical_headers}\n{signed}\n{payload}");
    let scope = format!("{date}/{}/s3/aws4_request", t.region);
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", alephgrid_auth::hex(&Sha256::digest(canonical.as_bytes())));
    let hmac = crate::governance::warehouse::hmac;
    let k_date = hmac(format!("AWS4{}", t.secret.as_str()).as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, t.region.as_bytes());
    let k_service = hmac(&k_region, b"s3");
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = alephgrid_auth::hex(&hmac(&k_signing, to_sign.as_bytes()));
    headers.push(("authorization".into(), format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}", t.key_id)));
    headers.retain(|(k, _)| k != "host");
    (format!("{scheme}://{host}{path}"), headers)
}

/// The last copy off the host, as Administration shows it.
#[derive(Debug, Clone, Default, Serialize, TS)]
pub struct OffsiteStatus {
    /// `s3://bucket/prefix` (no keys).
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_success_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
}

/// Every file under `dir`, as (path, path relative to `dir` with `/`), the manifest last.
fn files(dir: &Path) -> Result<Vec<(PathBuf, String)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
            let e = e?;
            let ft = e.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                let rel = e.path().strip_prefix(dir)?.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/");
                out.push((e.path(), rel));
            }
        }
    }
    out.sort_by(|a, b| ((a.1 == "manifest.json"), &a.1).cmp(&((b.1 == "manifest.json"), &b.1)));
    Ok(out)
}

fn sha256_file(path: &Path) -> Result<String> {
    crate::backup::sha256_file(path)
}

/// Copy backup `name` (in `dir`) to the bucket. Returns the bytes sent.
pub async fn copy(t: &S3Target, name: &str, dir: &Path) -> Result<u64> {
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).connect_timeout(Duration::from_secs(15)).timeout(Duration::from_secs(6 * 3600)).build()?;
    let list = {
        let d = dir.to_path_buf();
        tokio::task::spawn_blocking(move || files(&d)).await??
    };
    let mut sent = 0u64;
    for (path, rel) in list {
        let len = std::fs::metadata(&path)?.len();
        if len > MAX_PUT {
            bail!("{rel} is {} GiB, more than one upload takes (5 GiB); copy this backup with another tool", len >> 30);
        }
        let sum = {
            let p = path.clone();
            tokio::task::spawn_blocking(move || sha256_file(&p)).await??
        };
        let key = t.key(name, &rel);
        let (url, headers) = sign_put(t, &key, &sum, len, std::time::SystemTime::now());
        let file = tokio::fs::File::open(&path).await?;
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
        let mut req = client.put(&url).body(body);
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await.with_context(|| format!("sending {rel} to the bucket"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
            bail!("the bucket refused {rel}: {status} {text}");
        }
        sent += len;
    }
    Ok(sent)
}

/// After a backup: copy it off the host when a bucket is configured, and record how it went
/// (status, metrics, audit log). Runs in the background; never fails the backup itself.
pub fn after_backup(state: &crate::state::Shared, name: String, dir: PathBuf) {
    let Some(t) = state.config.backup_s3.clone() else { return };
    let s = state.clone();
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let r = copy(&t, &name, &dir).await;
        let outcome = if r.is_ok() { "ok" } else { "failed" };
        s.metrics.inc("alephgrid_backup_copies_total", &[("result", outcome)]);
        let detail = match &r {
            Ok(bytes) => serde_json::json!({ "name": name, "bytes": bytes, "seconds": started.elapsed().as_secs(), "target": target_text(&t) }),
            Err(e) => serde_json::json!({ "name": name, "error": format!("{e:#}"), "target": target_text(&t) }),
        };
        {
            let mut st = s.backup_status.lock().unwrap();
            let off = st.offsite.get_or_insert_with(|| OffsiteStatus { target: target_text(&t), ..Default::default() });
            match &r {
                Ok(bytes) => {
                    off.last_name = Some(name.clone());
                    off.last_success_ms = Some(alephgrid_core::storage::now_ms());
                    off.last_bytes = Some(*bytes);
                    off.last_error = None;
                }
                Err(e) => off.last_error = Some(format!("{e:#}")),
            }
        }
        if let Err(e) = &r {
            tracing::error!("copying backup {name} off the host: {e:#}");
        }
        let action = if r.is_ok() { "backup_copied" } else { "backup_copy_failed" };
        let a = crate::auth::store::Audit { actor: "system", action, denied: r.is_err(), detail, ..Default::default() };
        if let Err(e) = s.auth.store.audit(&a) {
            tracing::error!("recording audit event {action}: {e:#}");
        }
    });
}

/// `s3://bucket/prefix` for people.
pub fn target_text(t: &S3Target) -> String {
    let p = t.prefix.trim_matches('/');
    if p.is_empty() { format!("s3://{}", t.bucket) } else { format!("s3://{}/{p}", t.bucket) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> S3Target {
        S3Target {
            endpoint: "https://s3.eu-west-1.amazonaws.com".into(),
            bucket: "backups".into(),
            prefix: "alephgrid/".into(),
            region: "eu-west-1".into(),
            key_id: "AKIDEXAMPLE".into(),
            secret: zeroize::Zeroizing::new("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into()),
            virtual_hosted: false,
        }
    }

    #[test]
    fn settings_are_checked() {
        assert!(target().check(false).is_ok());
        assert!(S3Target { endpoint: "http://minio:9000".into(), ..target() }.check(false).is_err());
        assert!(S3Target { endpoint: "http://minio:9000".into(), ..target() }.check(true).is_ok());
        assert!(S3Target { endpoint: "https://host/path".into(), ..target() }.check(false).is_err());
        assert!(S3Target { bucket: "Bad_Bucket".into(), ..target() }.check(false).is_err());
    }

    #[test]
    fn requests_are_signed_for_the_object_path() {
        let t = target();
        assert_eq!(t.key("backup-1", "workbooks/a b.duckdb"), "alephgrid/backup-1/workbooks/a b.duckdb");
        let (url, headers) = sign_put(&t, &t.key("backup-1", "a b"), &"0".repeat(64), 3, std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        assert_eq!(url, "https://s3.eu-west-1.amazonaws.com/backups/alephgrid/backup-1/a%20b");
        let auth = &headers.iter().find(|(k, _)| k == "authorization").unwrap().1;
        assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20231114/eu-west-1/s3/aws4_request, SignedHeaders=content-length;host;x-amz-content-sha256;x-amz-date, Signature="), "{auth}");
        let v = S3Target { virtual_hosted: true, ..target() };
        assert!(sign_put(&v, "k", &"0".repeat(64), 0, std::time::UNIX_EPOCH).0.starts_with("https://backups.s3.eu-west-1.amazonaws.com/k"));
    }
}
