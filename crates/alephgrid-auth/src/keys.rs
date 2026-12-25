//! The master key and the keys derived from it (docs/AUTH_ARCHITECTURE.md §11).
//!
//! One 32-byte master key per data directory, `.control/keys/master.key` by default (mode
//! 0600 in a 0700 directory, made at first start). Every purpose key is derived from it with
//! HKDF-SHA256 and an `info` string naming the purpose, its version and a realm label, so
//! keys made for one purpose never verify as another. The code reaches the master key only
//! through [`KeyProvider`], so a keychain or a KMS can hold it later without other changes.
//!
//! The default file protects against a control database or a backup that leaks without the
//! keys directory; it does not protect against someone who can read the whole data directory.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use zeroize::Zeroizing;

/// Length of the master key and of every derived key.
pub const KEY_LEN: usize = 32;

/// Where the master key comes from.
///
/// A rotation (docs/AUTH_ARCHITECTURE.md §11.4) is crash safe in three steps: the provider
/// stores a new key aside ([`stage_next`](KeyProvider::stage_next)), the control database is
/// rekeyed to it in one transaction, and the provider makes it current
/// ([`promote`](KeyProvider::promote)). At start, a staged key the database already uses is
/// promoted; any other staged key is discarded.
pub trait KeyProvider: Send + Sync {
    /// The master key. Zeroed when dropped.
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>>;
    /// What holds it, for logs: `file`, `value`, `keychain`, `command`, `kms:<key>`.
    fn id(&self) -> &str;
    /// Make and store a new master key aside, not yet in use; returns a provider for it.
    fn stage_next(&self) -> Result<Box<dyn KeyProvider>> {
        bail!("the master key held by {} cannot be rotated by Alephgrid; rotate it where it is kept", self.id())
    }
    /// The staged key of a rotation that stopped before its last step, if any.
    fn staged(&self) -> Result<Option<Box<dyn KeyProvider>>> {
        Ok(None)
    }
    /// Make the staged key the master key.
    fn promote(&self) -> Result<()> {
        bail!("the master key held by {} cannot be rotated by Alephgrid", self.id())
    }
    /// Throw away the staged key.
    fn discard_staged(&self) -> Result<()> {
        Ok(())
    }
}

/// A provider shared by reference (so [`KeySource`] stays `Clone`).
struct SharedProvider(std::sync::Arc<dyn KeyProvider>);

impl KeyProvider for SharedProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        self.0.master()
    }
    fn id(&self) -> &str {
        self.0.id()
    }
    fn stage_next(&self) -> Result<Box<dyn KeyProvider>> {
        self.0.stage_next()
    }
    fn staged(&self) -> Result<Option<Box<dyn KeyProvider>>> {
        self.0.staged()
    }
    fn promote(&self) -> Result<()> {
        self.0.promote()
    }
    fn discard_staged(&self) -> Result<()> {
        self.0.discard_staged()
    }
}

/// The master key in a file of exactly 32 bytes, created on first use when allowed.
pub struct FileKeyProvider {
    pub path: PathBuf,
    /// Create the file (and its directory) when it does not exist.
    pub create: bool,
}

impl KeyProvider for FileKeyProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let bytes = Zeroizing::new(bytes);
                let mut key = Zeroizing::new([0u8; KEY_LEN]);
                if bytes.len() != KEY_LEN {
                    bail!("the master key {} must hold exactly {KEY_LEN} bytes (it holds {})", self.path.display(), bytes.len());
                }
                key.copy_from_slice(&bytes);
                Ok(key)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.create => create_key_file(&self.path),
            Err(e) => Err(anyhow!(e)).with_context(|| format!("reading the master key {}", self.path.display())),
        }
    }

    fn id(&self) -> &str {
        "file"
    }

    fn stage_next(&self) -> Result<Box<dyn KeyProvider>> {
        let next = next_path(&self.path);
        write_new_key(&next)?;
        Ok(Box::new(FileKeyProvider { path: next, create: false }))
    }

    fn staged(&self) -> Result<Option<Box<dyn KeyProvider>>> {
        let next = next_path(&self.path);
        Ok(next.exists().then(|| Box::new(FileKeyProvider { path: next, create: false }) as Box<dyn KeyProvider>))
    }

    fn promote(&self) -> Result<()> {
        promote_key(&next_path(&self.path), &self.path)
    }

    fn discard_staged(&self) -> Result<()> {
        let next = next_path(&self.path);
        match std::fs::remove_file(&next) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(anyhow!(e)).with_context(|| format!("removing {}", next.display())),
        }
    }
}

/// Write a new random key to `path`, refusing to replace a file another process made first.
fn create_key_file(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let dir = path.parent().ok_or_else(|| anyhow!("the master key path {} has no directory", path.display()))?;
    create_private_dir(dir)?;
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    getrandom::fill(&mut key[..]).map_err(|e| anyhow!("the operating system's random source: {e}"))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match crate::private::open_new(&options, path) {
        Ok(mut f) => {
            f.write_all(&key[..])?;
            f.sync_all()?;
            if let Ok(d) = std::fs::File::open(dir) {
                let _ = d.sync_all();
            }
            Ok(key)
        }
        // Another process created it first: use theirs.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => FileKeyProvider { path: path.to_path_buf(), create: false }.master(),
        Err(e) => Err(anyhow!(e)).with_context(|| format!("creating the master key {}", path.display())),
    }
}

/// The file a rotation writes the next master key to before it is used:
/// `master.key` becomes `master.key.next`.
pub fn next_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".next");
    path.with_file_name(name)
}

/// A new random master key written to `path` (which must not exist), synced to disk.
pub fn write_new_key(path: &Path) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    if path.exists() {
        bail!("{} already exists; remove it if no rotation is running", path.display());
    }
    create_key_file(path)
}

/// Replace `path` with `next` atomically and sync the directory.
pub fn promote_key(next: &Path, path: &Path) -> Result<()> {
    std::fs::rename(next, path).with_context(|| format!("moving {} over {}", next.display(), path.display()))?;
    if let Some(d) = path.parent().and_then(|d| std::fs::File::open(d).ok()) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    crate::private::create_dir(&builder, dir).with_context(|| format!("creating {}", dir.display()))
}

/// The master key given as 64 hex characters (`ALEPHGRID_MASTER_KEY`).
pub struct ValueKeyProvider(Zeroizing<[u8; KEY_LEN]>);

impl ValueKeyProvider {
    pub fn parse(hex: &str) -> Result<ValueKeyProvider> {
        let bytes = Zeroizing::new(crate::unhex(hex.trim()).ok_or_else(|| anyhow!("the master key must be {} hex characters", KEY_LEN * 2))?);
        if bytes.len() != KEY_LEN {
            bail!("the master key must be {} hex characters", KEY_LEN * 2);
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&bytes);
        Ok(ValueKeyProvider(key))
    }
}

impl KeyProvider for ValueKeyProvider {
    fn master(&self) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        Ok(self.0.clone())
    }

    fn id(&self) -> &str {
        "value"
    }
}

/// How a server is told where its master key is. `Debug` never prints a key.
#[derive(Clone, Default)]
pub enum KeySource {
    /// `<control dir>/keys/master.key`, created at first start.
    #[default]
    Default,
    /// `--master-key-file`: must exist.
    File(PathBuf),
    /// `ALEPHGRID_MASTER_KEY`: 64 hex characters.
    Value(Zeroizing<String>),
    /// A keychain, a command or a KMS (the server builds these; this crate stays pure).
    External(std::sync::Arc<dyn KeyProvider>),
}

impl std::fmt::Debug for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Default => f.write_str("Default"),
            KeySource::File(p) => f.debug_tuple("File").field(p).finish(),
            KeySource::Value(_) => f.write_str("Value(<redacted>)"),
            KeySource::External(p) => f.debug_tuple("External").field(&p.id()).finish(),
        }
    }
}

impl KeySource {
    /// The default key file of a control directory.
    pub fn default_path(control_dir: &Path) -> PathBuf {
        control_dir.join("keys").join("master.key")
    }

    /// The file holding the master key, if it is kept in one.
    pub fn path(&self, control_dir: &Path) -> Option<PathBuf> {
        match self {
            KeySource::Default => Some(Self::default_path(control_dir)),
            KeySource::File(p) => Some(p.clone()),
            KeySource::Value(_) | KeySource::External(_) => None,
        }
    }

    /// The provider for a control database kept in `control_dir`.
    pub fn provider(&self, control_dir: &Path) -> Result<Box<dyn KeyProvider>> {
        Ok(match self {
            KeySource::Default => Box::new(FileKeyProvider { path: Self::default_path(control_dir), create: true }),
            KeySource::File(p) => Box::new(FileKeyProvider { path: p.clone(), create: false }),
            KeySource::Value(v) => Box::new(ValueKeyProvider::parse(v)?),
            KeySource::External(p) => Box::new(SharedProvider(p.clone())),
        })
    }
}

/// The key for `purpose`, version `version`, derived from `master` with HKDF-SHA256.
/// `info` is `alephgrid <purpose> v<version> realm=*`; the realm label lets a later realm get
/// its own keys without re-keying instance-wide ones.
pub fn derive(master: &[u8; KEY_LEN], purpose: &str, version: u32) -> Zeroizing<[u8; KEY_LEN]> {
    let info = format!("alephgrid {purpose} v{version} realm=*");
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    hkdf::Hkdf::<sha2::Sha256>::new(None, master).expand(info.as_bytes(), &mut out[..]).expect("32 bytes is a valid HKDF-SHA256 length");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_file_is_made_once_privately_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = KeySource::default_path(dir.path());
        let p = KeySource::Default.provider(dir.path()).unwrap();
        let a = p.master().unwrap();
        let b = p.master().unwrap();
        assert_eq!(*a, *b, "made once, then read");
        assert_ne!(*a, [0u8; KEY_LEN]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        #[cfg(windows)]
        assert!(crate::private::is_private(&path).unwrap() && crate::private::is_private(path.parent().unwrap()).unwrap());
        std::fs::write(&path, b"short").unwrap();
        assert!(p.master().is_err(), "a key of the wrong length is refused, never replaced");
    }

    #[test]
    fn an_explicit_key_file_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let p = KeySource::File(dir.path().join("missing.key")).provider(dir.path()).unwrap();
        assert!(p.master().is_err());
        assert!(!dir.path().join("missing.key").exists());
    }

    #[test]
    fn a_key_value_is_hex_and_never_printed() {
        let hex = "11".repeat(32);
        let s = KeySource::Value(Zeroizing::new(hex.clone()));
        assert_eq!(*s.provider(Path::new(".")).unwrap().master().unwrap(), [0x11u8; KEY_LEN]);
        assert!(!format!("{s:?}").contains(&hex));
        assert!(KeySource::Value(Zeroizing::new("11".into())).provider(Path::new(".")).is_err());
    }

    #[test]
    fn purposes_and_versions_derive_different_keys() {
        let m = [7u8; KEY_LEN];
        let pepper = derive(&m, "pepper", 1);
        assert_eq!(*pepper, *derive(&m, "pepper", 1), "deterministic");
        assert_ne!(*pepper, *derive(&m, "pepper", 2));
        assert_ne!(*pepper, *derive(&m, "mac", 1));
        assert_ne!(*pepper, *derive(&[8u8; KEY_LEN], "pepper", 1));
    }
}
