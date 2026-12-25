//! Master key providers beyond a file (docs/AUTH_ARCHITECTURE.md §11.6; backlog EA.14.8,
//! decision 0001 S3): the operating system's keychain, an operator's command, and a cloud KMS
//! that wraps the master key (envelope encryption).
//!
//! Every purpose key is still derived from the master key (§11.2), so changing provider
//! changes nothing else. Each provider supports the three-step rotation of
//! [`alephgrid_auth::KeyProvider`] where it can store a second key; a command cannot.
//!
//! - **Keychain** (`--master-key-keychain SERVICE[/ACCOUNT]`): the macOS login keychain
//!   (Security framework) or, on Linux, the Secret Service through `secret-tool` (the secret
//!   goes through stdin, never argv). The key is stored as 64 hex characters and made at first
//!   start.
//! - **Command** (`--master-key-command CMD`): run through `sh -c`; its first line of output is
//!   the key in 64 hex characters (Vault, 1Password, a hardware token). Never rotated here.
//! - **AWS KMS** (`--master-key-kms KEY`): `GenerateDataKey` makes the master key once; only
//!   its wrapped form is kept, in `.control/keys/master.key.kms`. Each start calls `Decrypt`.
//!   Credentials come from the server's environment (`AWS_ACCESS_KEY_ID`, …). Losing access to
//!   the KMS key loses every derived key: back the wrapped file up and keep the KMS key.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{anyhow, bail, Context, Result};
use alephgrid_auth::keys::KEY_LEN;
use alephgrid_auth::KeyProvider;
use base64::Engine;
use serde_json::{json, Value};
use zeroize::Zeroizing;

fn parse_hex_key(text: &str, from: &str) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let bytes = Zeroizing::new(alephgrid_auth::unhex(text.trim()).ok_or_else(|| anyhow!("the master key from {from} must be {} hex characters", KEY_LEN * 2))?);
    if bytes.len() != KEY_LEN {
        bail!("the master key from {from} must be {} hex characters", KEY_LEN * 2);
    }
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn random_key() -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    getrandom::fill(&mut key[..]).map_err(|e| anyhow!("the operating system's random source: {e}"))?;
    Ok(key)
}

// ------------------------------------------------------------------ keychain

/// The master key in the OS keychain under `service` / `account`.
pub struct KeychainProvider {
    pub service: String,
    pub account: String,
    /// Make the key at first use when it is missing.
    pub create: bool,
}

impl KeychainProvider {
    /// `SERVICE[/ACCOUNT]`; the account defaults to `master`.
    pub fn parse(spec: &str) -> Result<KeychainProvider> {
        if cfg!(windows) {
            bail!("--master-key-keychain does not work on Windows yet; use the default key file, --master-key-file or --master-key-command");
        }
        let (service, account) = spec.split_once('/').unwrap_or((spec, "master"));
        if service.trim().is_empty() || account.trim().is_empty() {
            bail!("--master-key-keychain takes SERVICE or SERVICE/ACCOUNT");
        }
        Ok(KeychainProvider { service: service.trim().into(), account: account.trim().into(), create: true })
    }

    fn next_account(&self) -> String {
        format!("{}.next", self.account)
    }
}

/// The keychain entry, or None when there is none.
#[cfg(target_os = "macos")]
fn keychain_get(service: &str, account: &str) -> Result<Option<Zeroizing<String>>> {
    match security_framework::passwords::get_generic_password(service, account) {
        Ok(v) => Ok(Some(Zeroizing::new(String::from_utf8(v).map_err(|_| anyhow!("the keychain entry {service}/{account} is not text"))?))),
        Err(e) if e.code() == -25300 => Ok(None),
        Err(e) => Err(anyhow!("reading the keychain entry {service}/{account}: {e}")),
    }
}

#[cfg(target_os = "macos")]
fn keychain_set(service: &str, account: &str, secret: &str) -> Result<()> {
    security_framework::passwords::set_generic_password(service, account, secret.as_bytes()).map_err(|e| anyhow!("writing the keychain entry {service}/{account}: {e}"))
}

#[cfg(target_os = "macos")]
fn keychain_delete(service: &str, account: &str) -> Result<()> {
    match security_framework::passwords::delete_generic_password(service, account) {
        Ok(()) => Ok(()),
        Err(e) if e.code() == -25300 => Ok(()),
        Err(e) => Err(anyhow!("removing the keychain entry {service}/{account}: {e}")),
    }
}

#[cfg(not(target_os = "macos"))]
fn keychain_get(service: &str, account: &str) -> Result<Option<Zeroizing<String>>> {
    let out = Command::new("secret-tool").args(["lookup", "service", service, "account", account]).stderr(Stdio::null()).output().context("running secret-tool (install libsecret-tools for the Secret Service keychain)")?;
    let text = Zeroizing::new(String::from_utf8(out.stdout).map_err(|_| anyhow!("the keychain entry {service}/{account} is not text"))?);
    if !out.status.success() || text.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(text))
}

#[cfg(not(target_os = "macos"))]
fn keychain_set(service: &str, account: &str, secret: &str) -> Result<()> {
    let mut child = Command::new("secret-tool")
        .args(["store", "--label", &format!("Alephgrid {service} {account}"), "service", service, "account", account])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .context("running secret-tool (install libsecret-tools for the Secret Service keychain)")?;
    child.stdin.take().ok_or_else(|| anyhow!("secret-tool has no stdin"))?.write_all(secret.as_bytes())?;
    if !child.wait()?.success() {
        bail!("secret-tool could not store {service}/{account}");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn keychain_delete(service: &str, account: &str) -> Result<()> {
    let _ = Command::new("secret-tool").args(["clear", "service", service, "account", account]).status();
    Ok(())
}

impl KeyProvider for KeychainProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        if let Some(v) = keychain_get(&self.service, &self.account)? {
            return parse_hex_key(&v, "the keychain");
        }
        if !self.create {
            bail!("the keychain has no entry {}/{}", self.service, self.account);
        }
        let key = random_key()?;
        keychain_set(&self.service, &self.account, &alephgrid_auth::hex(&key[..]))?;
        // Read it back, so a keychain that silently dropped it is noticed now.
        let back = keychain_get(&self.service, &self.account)?.ok_or_else(|| anyhow!("the keychain did not keep {}/{}", self.service, self.account))?;
        parse_hex_key(&back, "the keychain")
    }

    fn id(&self) -> &str {
        "keychain"
    }

    fn stage_next(&self) -> Result<Box<dyn KeyProvider>> {
        if keychain_get(&self.service, &self.next_account())?.is_some() {
            bail!("the keychain already holds {}/{}; remove it if no rotation is running", self.service, self.next_account());
        }
        let key = random_key()?;
        keychain_set(&self.service, &self.next_account(), &alephgrid_auth::hex(&key[..]))?;
        Ok(Box::new(KeychainProvider { service: self.service.clone(), account: self.next_account(), create: false }))
    }

    fn staged(&self) -> Result<Option<Box<dyn KeyProvider>>> {
        Ok(keychain_get(&self.service, &self.next_account())?.map(|_| Box::new(KeychainProvider { service: self.service.clone(), account: self.next_account(), create: false }) as Box<dyn KeyProvider>))
    }

    fn promote(&self) -> Result<()> {
        let next = keychain_get(&self.service, &self.next_account())?.ok_or_else(|| anyhow!("no staged key {}/{}", self.service, self.next_account()))?;
        keychain_set(&self.service, &self.account, &next)?;
        keychain_delete(&self.service, &self.next_account())
    }

    fn discard_staged(&self) -> Result<()> {
        keychain_delete(&self.service, &self.next_account())
    }
}

// ------------------------------------------------------------------- command

/// The master key printed by an operator's command.
pub struct CommandProvider {
    pub command: String,
}

impl KeyProvider for CommandProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        #[cfg(not(windows))]
        let mut shell = Command::new("sh");
        #[cfg(not(windows))]
        shell.arg("-c").arg(&self.command);
        // `/S` with the outer quotes: cmd runs exactly what is between them.
        #[cfg(windows)]
        let mut shell = Command::new("cmd");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::raw_arg(shell.args(["/D", "/S", "/C"]), format!("\"{}\"", self.command));
        let out = shell.stdin(Stdio::null()).stderr(Stdio::inherit()).output().context("running --master-key-command")?;
        if !out.status.success() {
            bail!("--master-key-command failed ({})", out.status);
        }
        let text = Zeroizing::new(String::from_utf8(out.stdout).map_err(|_| anyhow!("--master-key-command printed something other than text"))?);
        parse_hex_key(text.lines().next().unwrap_or(""), "--master-key-command")
    }

    fn id(&self) -> &str {
        "command"
    }
}

// ------------------------------------------------------------------- AWS KMS

/// The master key wrapped by an AWS KMS key; only the wrapped form is on disk.
pub struct KmsProvider {
    /// Key id, ARN or alias (`alias/alephgrid`).
    pub key_id: String,
    pub region: String,
    /// `.control/keys/master.key.kms`: the `CiphertextBlob`, base64.
    pub wrapped: PathBuf,
    pub create: bool,
    label: String,
}

impl KmsProvider {
    pub fn new(key_id: &str, region: Option<&str>, control_dir: &Path) -> Result<KmsProvider> {
        let region = match region {
            Some(r) => r.to_string(),
            None => match key_id.strip_prefix("arn:aws:kms:").and_then(|r| r.split(':').next()) {
                Some(r) if !r.is_empty() => r.to_string(),
                _ => std::env::var("AWS_REGION").or_else(|_| std::env::var("AWS_DEFAULT_REGION")).map_err(|_| anyhow!("--master-key-kms needs a region: --master-key-kms-region, AWS_REGION, or a key ARN"))?,
            },
        };
        Ok(KmsProvider { key_id: key_id.to_string(), region, wrapped: control_dir.join("keys").join("master.key.kms"), create: true, label: format!("kms:{key_id}") })
    }

    fn at(&self, path: PathBuf) -> KmsProvider {
        KmsProvider { key_id: self.key_id.clone(), region: self.region.clone(), wrapped: path, create: false, label: self.label.clone() }
    }

    /// One KMS call (JSON 1.1 protocol), run on its own thread and runtime so it works from
    /// synchronous start-up code and from inside the server's runtime alike.
    fn call(&self, action: &str, body: Value) -> Result<Value> {
        let region = self.region.clone();
        let action = action.to_string();
        std::thread::spawn(move || -> Result<Value> {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            rt.block_on(async move {
                let keys = crate::governance::warehouse::env_keys().context("AWS credentials for --master-key-kms")?;
                let host = format!("kms.{region}.amazonaws.com");
                let payload = body.to_string();
                let headers = crate::governance::warehouse::sigv4(&keys, &region, "kms", &host, &format!("TrentService.{action}"), payload.as_bytes(), std::time::SystemTime::now());
                let mut req = reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)).build()?.post(format!("https://{host}/"));
                for (k, v) in headers {
                    req = req.header(k, v);
                }
                let r = req.body(payload).send().await.with_context(|| format!("reaching AWS KMS in {region}"))?;
                let status = r.status();
                let v: Value = r.json().await.unwrap_or(Value::Null);
                if !status.is_success() {
                    bail!("AWS KMS {action} failed ({status}): {}", v["message"].as_str().or(v["Message"].as_str()).unwrap_or("no detail"));
                }
                Ok(v)
            })
        })
        .join()
        .map_err(|_| anyhow!("the KMS call panicked"))?
    }

    fn unwrap_blob(&self, blob: &str) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let v = self.call("Decrypt", json!({ "CiphertextBlob": blob.trim(), "KeyId": self.key_id, "EncryptionAlgorithm": "SYMMETRIC_DEFAULT" }))?;
        let plain = Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(v["Plaintext"].as_str().ok_or_else(|| anyhow!("KMS Decrypt returned no plaintext"))?)?);
        if plain.len() != KEY_LEN {
            bail!("the KMS-wrapped master key is {} bytes, not {KEY_LEN}", plain.len());
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&plain);
        Ok(key)
    }

    /// `GenerateDataKey`: a new master key, written wrapped to `path` (which must not exist).
    fn generate(&self, path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        if path.exists() {
            bail!("{} already exists; remove it if no rotation is running", path.display());
        }
        let v = self.call("GenerateDataKey", json!({ "KeyId": self.key_id, "KeySpec": "AES_256", "EncryptionContext": { "purpose": "alephgrid-master" } }))?;
        let blob = v["CiphertextBlob"].as_str().ok_or_else(|| anyhow!("KMS GenerateDataKey returned no ciphertext"))?;
        let plain = Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(v["Plaintext"].as_str().ok_or_else(|| anyhow!("KMS GenerateDataKey returned no plaintext"))?)?);
        if plain.len() != KEY_LEN {
            bail!("KMS returned a data key of {} bytes", plain.len());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = alephgrid_auth::private::open_new(&o, path).with_context(|| format!("creating {}", path.display()))?;
        f.write_all(blob.as_bytes())?;
        f.sync_all()?;
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&plain);
        Ok(key)
    }
}

impl KeyProvider for KmsProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        match std::fs::read_to_string(&self.wrapped) {
            Ok(blob) => {
                // The encryption context is part of what KMS checks; pass it back.
                let v = self.call("Decrypt", json!({ "CiphertextBlob": blob.trim(), "KeyId": self.key_id, "EncryptionContext": { "purpose": "alephgrid-master" } }));
                match v {
                    Ok(v) => {
                        let plain = Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(v["Plaintext"].as_str().ok_or_else(|| anyhow!("KMS Decrypt returned no plaintext"))?)?);
                        if plain.len() != KEY_LEN {
                            bail!("the KMS-wrapped master key is {} bytes, not {KEY_LEN}", plain.len());
                        }
                        let mut key = Zeroizing::new([0u8; KEY_LEN]);
                        key.copy_from_slice(&plain);
                        Ok(key)
                    }
                    // A blob wrapped without the context (made by hand with `aws kms encrypt`).
                    Err(_) => self.unwrap_blob(&blob),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.create => self.generate(&self.wrapped),
            Err(e) => Err(anyhow!(e)).with_context(|| format!("reading {}", self.wrapped.display())),
        }
    }

    fn id(&self) -> &str {
        &self.label
    }

    fn stage_next(&self) -> Result<Box<dyn KeyProvider>> {
        let next = alephgrid_auth::keys::next_path(&self.wrapped);
        self.generate(&next)?;
        Ok(Box::new(self.at(next)))
    }

    fn staged(&self) -> Result<Option<Box<dyn KeyProvider>>> {
        let next = alephgrid_auth::keys::next_path(&self.wrapped);
        Ok(next.exists().then(|| Box::new(self.at(next)) as Box<dyn KeyProvider>))
    }

    fn promote(&self) -> Result<()> {
        alephgrid_auth::keys::promote_key(&alephgrid_auth::keys::next_path(&self.wrapped), &self.wrapped)
    }

    fn discard_staged(&self) -> Result<()> {
        let next = alephgrid_auth::keys::next_path(&self.wrapped);
        match std::fs::remove_file(&next) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(anyhow!(e)),
        }
    }
}

/// The key source the command line asks for: one of `--master-key-file`,
/// `ALEPHGRID_MASTER_KEY`, `--master-key-keychain`, `--master-key-command`,
/// `--master-key-kms`, or the default file.
pub fn source(control_dir: &Path, file: Option<&Path>, keychain: Option<&str>, command: Option<&str>, kms: Option<&str>, kms_region: Option<&str>) -> Result<alephgrid_auth::KeySource> {
    let env = std::env::var("ALEPHGRID_MASTER_KEY").ok().filter(|v| !v.is_empty());
    let given = [file.is_some(), env.is_some(), keychain.is_some(), command.is_some(), kms.is_some()].iter().filter(|b| **b).count();
    if given > 1 {
        bail!("give the master key one way: --master-key-file, ALEPHGRID_MASTER_KEY, --master-key-keychain, --master-key-command or --master-key-kms");
    }
    Ok(if let Some(f) = file {
        alephgrid_auth::KeySource::File(f.to_path_buf())
    } else if let Some(v) = env {
        alephgrid_auth::KeySource::Value(Zeroizing::new(v))
    } else if let Some(k) = keychain {
        alephgrid_auth::KeySource::External(std::sync::Arc::new(KeychainProvider::parse(k)?))
    } else if let Some(c) = command {
        alephgrid_auth::KeySource::External(std::sync::Arc::new(CommandProvider { command: c.to_string() }))
    } else if let Some(k) = kms {
        alephgrid_auth::KeySource::External(std::sync::Arc::new(KmsProvider::new(k, kms_region, control_dir)?))
    } else {
        alephgrid_auth::KeySource::Default
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_prints_the_key() {
        let p = CommandProvider { command: format!("echo {}", "ab".repeat(32)) };
        assert_eq!(*p.master().unwrap(), [0xabu8; KEY_LEN]);
        assert!(CommandProvider { command: "echo nope".into() }.master().is_err());
        assert!(CommandProvider { command: "exit 3".into() }.master().is_err());
        assert!(p.stage_next().is_err(), "a command's key is rotated where it is kept");
    }

    #[cfg(windows)]
    #[test]
    fn the_keychain_is_refused_on_windows() {
        assert!(KeychainProvider::parse("alephgrid/prod").err().unwrap().to_string().contains("does not work on Windows yet"));
    }

    #[cfg(not(windows))]
    #[test]
    fn keychain_specs_parse() {
        let k = KeychainProvider::parse("alephgrid/prod").unwrap();
        assert_eq!((k.service.as_str(), k.account.as_str()), ("alephgrid", "prod"));
        assert_eq!(KeychainProvider::parse("alephgrid").unwrap().account, "master");
        assert!(KeychainProvider::parse("/x").is_err());
    }

    #[test]
    fn a_kms_region_comes_from_the_arn() {
        let dir = tempfile::tempdir().unwrap();
        let k = KmsProvider::new("arn:aws:kms:eu-west-1:123456789012:key/abc", None, dir.path()).unwrap();
        assert_eq!(k.region, "eu-west-1");
        assert!(k.wrapped.ends_with("keys/master.key.kms"));
    }
}
