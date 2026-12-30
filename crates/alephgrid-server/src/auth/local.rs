//! The local session (`--auth local`, docs/AUTH_ARCHITECTURE.md §12.3, backlog EA.2.4–2.5).
//!
//! With no accounts, the person at this machine is the only user, but any other program on
//! it can reach the loopback port too (a coding agent, a script, another user's process). So
//! changes need a **local session**, which only the browser the server opened gets:
//!
//! 1. At start (and for `alephgrid open`) a **launch ticket** is minted: `<exp>.<nonce>.<mac>`,
//!    an HMAC under the run key, valid for 2 minutes and once. It is written into a redirect
//!    file (mode 0600) under `.control/run/`, and the browser is pointed at that file, so the
//!    ticket is never in a process's arguments.
//! 2. The page redeems it (`POST /api/auth/local/redeem`) for a session secret, keeps the
//!    secret in `localStorage` (scoped to this origin and port), and sends it as the
//!    `X-Alephgrid-Local` header and, for WebSockets, as the `alephgrid-local.<secret>`
//!    subprotocol.
//! 3. Requests without it act as [`super::Principal::LocalReader`]: they read, nothing more.
//!
//! The run key (`.control/run/local.key`, mode 0600) is made fresh at each start; sessions live
//! in memory and end with the process. Anyone who can read the data directory's `.control`
//! can mint a ticket: the same people who can read the data itself.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context, Result};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Header carrying the local session secret.
pub const HEADER: &str = "x-alephgrid-local";
/// WebSocket subprotocol prefix carrying it (browsers cannot set headers on WebSockets).
pub const SUBPROTOCOL: &str = "alephgrid-local.";
/// How long a launch ticket is valid.
pub const TICKET_MS: u64 = 2 * 60 * 1000;

pub struct LocalAuth {
    run_dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
    /// Nonces of tickets already redeemed (until they expire).
    used: Mutex<HashMap<String, u64>>,
    /// SHA-256 of each session secret handed out.
    sessions: Mutex<HashSet<String>>,
}

fn mac(key: &[u8], exp: u64, nonce: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
    m.update(format!("alephgrid launch|{exp}|{nonce}").as_bytes());
    alephgrid_auth::hex(&m.finalize().into_bytes())
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).expect("the operating system's random source");
    alephgrid_auth::hex(&b)
}

/// Write `bytes` to `path` with mode 0600, replacing it.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = alephgrid_auth::private::open_new(&options, &tmp).with_context(|| format!("writing {}", tmp.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn private_dir(dir: &Path) -> Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    alephgrid_auth::private::create_dir(&b, dir).with_context(|| format!("creating {}", dir.display()))
}

impl LocalAuth {
    /// A new run key in `<control>/run/local.key`.
    pub fn new(control_dir: &Path) -> Result<LocalAuth> {
        let run_dir = control_dir.join("run");
        private_dir(&run_dir)?;
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut key[..]).map_err(|e| anyhow!("random source: {e}"))?;
        write_private(&run_dir.join("local.key"), &key[..])?;
        Ok(LocalAuth { run_dir, key, used: Mutex::new(HashMap::new()), sessions: Mutex::new(HashSet::new()) })
    }

    /// A launch ticket valid for [`TICKET_MS`].
    pub fn mint(&self) -> String {
        mint_with(&self.key[..])
    }

    /// Exchange a launch ticket for a session secret, once.
    pub fn redeem(&self, ticket: &str) -> Result<String> {
        let refused = || anyhow::Error::new(super::Denied::Refused("this link has expired or was already used; run `alephgrid open` for a new one".into()));
        let mut parts = ticket.trim().splitn(3, '.');
        let (Some(exp), Some(nonce), Some(given)) = (parts.next(), parts.next(), parts.next()) else { return Err(refused()) };
        let exp: u64 = exp.parse().map_err(|_| refused())?;
        let now = super::now_ms();
        if nonce.len() != 32 || exp <= now || exp > now + TICKET_MS + 5_000 || !alephgrid_auth::ct_eq(&mac(&self.key[..], exp, nonce), given) {
            return Err(refused());
        }
        {
            let mut used = self.used.lock().unwrap();
            used.retain(|_, e| *e > now);
            if used.insert(nonce.to_string(), exp).is_some() {
                return Err(refused());
            }
        }
        let secret = super::secret();
        self.sessions.lock().unwrap().insert(alephgrid_auth::hex(&Sha256::digest(secret.as_bytes())));
        Ok(secret)
    }

    /// Whether `secret` is a session this process handed out.
    pub fn check(&self, secret: &str) -> bool {
        !secret.is_empty() && self.sessions.lock().unwrap().contains(&alephgrid_auth::hex(&Sha256::digest(secret.as_bytes())))
    }

    /// Write a redirect page for `base` (`http://127.0.0.1:7878`) and `path` carrying a fresh
    /// ticket; returns the file to open.
    pub fn launch_file(&self, base: &str, path: &str) -> Result<PathBuf> {
        write_launch_file(&self.run_dir, base, path, &self.mint())
    }

    /// Record where the server listens, for `alephgrid open`.
    pub fn record_address(&self, base: &str) -> Result<()> {
        write_private(&self.run_dir.join("address"), base.as_bytes())
    }
}

/// A launch ticket under `key`.
pub fn mint_with(key: &[u8]) -> String {
    let exp = super::now_ms() + TICKET_MS;
    let nonce = random_hex(16);
    format!("{exp}.{nonce}.{}", mac(key, exp, &nonce))
}

fn write_launch_file(run_dir: &Path, base: &str, path: &str, ticket: &str) -> Result<PathBuf> {
    // Old launch pages are useless once their ticket expires.
    if let Ok(entries) = std::fs::read_dir(run_dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("open-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let target = format!("{}/{}#launch={ticket}", base.trim_end_matches('/'), path.trim_start_matches('/'));
    let attr = target.replace('&', "&amp;").replace('"', "&quot;");
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer><meta http-equiv=refresh content=\"0;url={attr}\"><title>Opening Alephgrid</title><a href=\"{attr}\">Open Alephgrid</a>"
    );
    let file = run_dir.join(format!("open-{}.html", random_hex(4)));
    write_private(&file, page.as_bytes())?;
    Ok(file)
}

/// Open `file` in the default browser. The path is the only argument; no secret is on the
/// command line.
pub fn open_in_browser(file: &Path) -> Result<()> {
    let (cmd, args): (&str, Vec<&std::ffi::OsStr>) = if cfg!(target_os = "macos") {
        ("open", vec![file.as_os_str()])
    } else if cfg!(target_os = "windows") {
        ("explorer", vec![file.as_os_str()])
    } else {
        ("xdg-open", vec![file.as_os_str()])
    };
    std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("starting {cmd}"))?;
    Ok(())
}

/// `alephgrid open [--print]`: mint a ticket for the server using `data_dir` and open it (or
/// print the launch page's path).
pub fn open_command(data_dir: &Path, path: &str, print: bool) -> Result<PathBuf> {
    let run_dir = data_dir.join(".control").join("run");
    let key = Zeroizing::new(std::fs::read(run_dir.join("local.key")).context("no Alephgrid server in local mode has run on this data directory (start one first)")?);
    if key.len() != 32 {
        bail!("{} is damaged; restart the server", run_dir.join("local.key").display());
    }
    let base = std::fs::read_to_string(run_dir.join("address")).context("the server has not recorded its address yet")?;
    let file = write_launch_file(&run_dir, base.trim(), path, &mint_with(&key))?;
    if !print {
        open_in_browser(&file)?;
    }
    Ok(file)
}

/// The local session secret a request carries: the header, or a WebSocket subprotocol.
pub fn presented(headers: &axum::http::HeaderMap) -> Option<String> {
    if let Some(v) = headers.get(HEADER).and_then(|v| v.to_str().ok()) {
        return Some(v.trim().to_string());
    }
    headers
        .get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .find_map(|p| p.trim().strip_prefix(SUBPROTOCOL).map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_works_once_and_only_with_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let l = LocalAuth::new(dir.path()).unwrap();
        let t = l.mint();
        let s = l.redeem(&t).unwrap();
        assert!(l.check(&s));
        assert!(l.redeem(&t).is_err(), "single use");
        assert!(!l.check("guess"));
        let other = LocalAuth::new(dir.path()).unwrap();
        assert!(other.redeem(&l.mint()).is_err(), "another run key");
        let forged = format!("{}.{}.{}", super::super::now_ms() + 1000, "0".repeat(32), "0".repeat(64));
        assert!(l.redeem(&forged).is_err());
        let expired = {
            let exp = super::super::now_ms() - 1;
            let nonce = "1".repeat(32);
            format!("{exp}.{nonce}.{}", mac(&l.key[..], exp, &nonce))
        };
        assert!(l.redeem(&expired).is_err());
    }

    #[test]
    fn the_launch_page_and_key_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let l = LocalAuth::new(dir.path()).unwrap();
        let f = l.launch_file("http://127.0.0.1:7878", "w/abc").unwrap();
        let page = std::fs::read_to_string(&f).unwrap();
        assert!(page.contains("http://127.0.0.1:7878/w/abc#launch="));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(dir.path().join("run").join("local.key")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        #[cfg(windows)]
        assert!(alephgrid_auth::private::is_private(&f).unwrap() && alephgrid_auth::private::is_private(&dir.path().join("run").join("local.key")).unwrap());
    }
}
