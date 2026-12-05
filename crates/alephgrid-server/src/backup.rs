//! Consistent backups and restore (3.08).
//!
//! A backup is a directory:
//!
//! ```text
//! manifest.json              format, time, version, the control database's SHA-256 and
//!                            per workbook: revision, storage format, size and SHA-256 of
//!                            its database file
//! control.duckdb             organizations, users, spaces, roles, tokens and audit log
//! <workbook-id>/workbook.json
//! <workbook-id>/data.duckdb
//! ```
//!
//! **Online** (`POST /api/admin/backups`), each workbook is copied by a reader connection
//! with `COPY FROM DATABASE` inside one transaction, so the copy holds exactly the state of
//! one revision while edits continue. Workbooks are copied one after another: the backup
//! is consistent per workbook, not across workbooks (they are independent). **Offline**
//! (`alephgrid --backup-to`) refuses to run while a server holds the data directory, then
//! checkpoints and copies each file.
//!
//! **Restore** (`alephgrid --restore-from`) only writes into an empty or missing data
//! directory. It verifies every checksum first, copies into a staging directory, opens each
//! restored workbook (which also migrates an older format) and checks its revision and
//! identity against the manifest, and only then moves the staging directory into place.
//! Trashed workbooks, scratch files, runtime records and sign-in sessions' liveness are not
//! part of a backup (restored sessions still expire on time). A format-1 backup (before
//! spaces) carries `workspaces.json` instead of the control database; restoring it lets the
//! next start migrate its workspaces to spaces.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::state::{read_meta, Shared, WorkbookMeta, DB_FILE, META_FILE};

pub const BACKUP_FORMAT: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct BackupManifest {
    pub format: u32,
    pub created_at_ms: u64,
    pub server_version: String,
    /// SHA-256 of `control.duckdb` (format 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub control_sha256: Option<String>,
    pub workbooks: Vec<BackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct BackupEntry {
    pub id: String,
    pub name: String,
    /// Revision the copy holds.
    pub revision: u64,
    pub storage_format: u32,
    pub bytes: u64,
    pub sha256: String,
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(crate::runtime::hex(&h.finalize()))
}

fn entry(meta: &WorkbookMeta, db: &Path, revision: u64) -> Result<BackupEntry> {
    let conn = duckdb::Connection::open(db)?;
    let storage_format = alephgrid_core::storage::format_of(&conn)?;
    drop(conn);
    Ok(BackupEntry {
        id: meta.id.clone(),
        name: meta.name.clone(),
        revision,
        storage_format,
        bytes: std::fs::metadata(db)?.len(),
        sha256: sha256_file(db)?,
    })
}

/// Copy the control database into the backup, from one transaction.
fn control(store: &crate::auth::Store, dest: &Path) -> Result<String> {
    let path = dest.join("control.duckdb");
    store.backup_to(&path)?;
    sha256_file(&path)
}

fn finish(dest: &Path, workbooks: Vec<BackupEntry>, control_sha256: String) -> Result<BackupManifest> {
    let manifest = BackupManifest {
        format: BACKUP_FORMAT,
        created_at_ms: alephgrid_core::storage::now_ms(),
        server_version: env!("CARGO_PKG_VERSION").into(),
        control_sha256: Some(control_sha256),
        workbooks,
    };
    // Written last: a backup without a manifest is incomplete and is never restored.
    crate::runtime::write_durably(&dest.join("manifest.json"), &serde_json::to_vec_pretty(&manifest)?)?;
    Ok(manifest)
}

fn prepare(dest: &Path) -> Result<()> {
    if dest.exists() && std::fs::read_dir(dest)?.next().is_some() {
        bail!("{} is not empty; back up into a new directory", dest.display());
    }
    std::fs::create_dir_all(dest)?;
    Ok(())
}

/// Back up every workbook of a running server, each from one snapshot.
pub fn backup_online(state: &Shared, dest: &Path) -> Result<BackupManifest> {
    prepare(dest)?;
    let result = (|| {
        let mut entries = Vec::new();
        for listing in state.list()? {
            let id = listing.meta.id.clone();
            let handle = state.get(&id)?;
            let dir = dest.join(&id);
            std::fs::create_dir_all(&dir)?;
            let db = dir.join(DB_FILE);
            let revision = state.snapshot_to(&handle, &id, &db)?;
            let meta = handle.meta.lock().unwrap().clone();
            crate::state::write_meta(&dir, &meta)?;
            entries.push(entry(&meta, &db, revision)?);
        }
        // After the workbooks: every space a copied workbook names is in this copy.
        let sum = control(&state.auth.store, dest)?;
        finish(dest, entries, sum)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    result
}

/// Back up a data directory no server is using.
pub fn backup_offline(data_dir: &Path, dest: &Path) -> Result<BackupManifest> {
    backup_offline_keyed(data_dir, dest, &alephgrid_auth::KeySource::Default)
}

/// [`backup_offline`] with the server's master key, so a control database still at an older
/// schema is migrated under the right key.
pub fn backup_offline_keyed(data_dir: &Path, dest: &Path, key: &alephgrid_auth::KeySource) -> Result<BackupManifest> {
    let control = data_dir.join(".control");
    std::fs::create_dir_all(&control)?;
    let lock = std::fs::File::create(control.join("controller.lock"))?;
    if lock.try_lock().is_err() {
        bail!("a Alephgrid server is using {}; use its online backup (POST /api/admin/backups) or stop it first", data_dir.display());
    }
    prepare(dest)?;
    let result = (|| {
        let mut entries = Vec::new();
        for e in std::fs::read_dir(data_dir)? {
            let src = e?.path();
            if crate::state::is_hidden(&src) || !src.join(META_FILE).exists() {
                continue;
            }
            let meta = read_meta(&src)?;
            let dir = dest.join(&meta.id);
            std::fs::create_dir_all(&dir)?;
            let db = dir.join(DB_FILE);
            let revision = {
                let conn = duckdb::Connection::open(src.join(DB_FILE))?;
                conn.execute_batch("CHECKPOINT;")?;
                let rev = if alephgrid_core::storage::format_of(&conn)? >= 2 { alephgrid_core::storage::revision(&conn)? } else { 0 };
                drop(conn);
                rev
            };
            alephgrid_core::storage::copy_durably(&src.join(DB_FILE), &db)?;
            alephgrid_core::storage::copy_durably(&src.join(META_FILE), &dir.join(META_FILE))?;
            entries.push(entry(&meta, &db, revision)?);
        }
        let store = crate::auth::Store::open_keyed(&control.join("control.duckdb"), &[dest.to_path_buf()], key)?;
        crate::state::migrate_to_spaces(data_dir, &store)?;
        let sum = self::control(&store, dest)?;
        drop(store);
        finish(dest, entries, sum)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    result
}

/// Restore a backup into an empty (or missing) data directory. Writes nothing unless
/// every check passes.
///
/// A backup holds no master key (`.control/keys/master.key`), so a copied backup alone cannot
/// check or plant a credential. Sessions, service tokens, agent connections and invitations
/// keep working only when the restored directory gets the old key: copy it into
/// `<data dir>/.control/keys/` before the first start, or start with the same
/// `--master-key-file`. Without it people sign in again and tokens are made again.
pub fn restore(src: &Path, data_dir: &Path) -> Result<BackupManifest> {
    restore_keyed(src, data_dir, &alephgrid_auth::KeySource::Default)
}

/// [`restore`] with the master key the restored server will use.
pub fn restore_keyed(src: &Path, data_dir: &Path, key: &alephgrid_auth::KeySource) -> Result<BackupManifest> {
    let manifest: BackupManifest = serde_json::from_slice(
        &std::fs::read(src.join("manifest.json")).with_context(|| format!("{} has no manifest.json; it is not a complete backup", src.display()))?,
    )
    .context("unreadable manifest")?;
    if !(1..=BACKUP_FORMAT).contains(&manifest.format) {
        bail!("backup format {} is not supported (this version reads 1 to {BACKUP_FORMAT})", manifest.format);
    }
    if manifest.format >= 2 {
        let expected = manifest.control_sha256.as_deref().context("the manifest has no checksum for control.duckdb")?;
        let sum = sha256_file(&src.join("control.duckdb"))?;
        if sum != expected {
            bail!("the backup's control database is damaged: checksum {sum} does not match {expected}");
        }
    }
    if data_dir.exists() && std::fs::read_dir(data_dir)?.next().is_some() {
        bail!("{} is not empty; restore only into an empty data directory", data_dir.display());
    }
    // 1. Every file is exactly what was backed up.
    for e in &manifest.workbooks {
        if !crate::state::valid_id(&e.id) {
            bail!("invalid workbook id {:?} in the manifest", e.id);
        }
        let db = src.join(&e.id).join(DB_FILE);
        let sum = sha256_file(&db)?;
        if sum != e.sha256 {
            bail!("the backup of workbook {} ({}) is damaged: checksum {sum} does not match {}", e.id, e.name, e.sha256);
        }
        if e.storage_format > alephgrid_core::storage::FORMAT {
            bail!("workbook {} needs a newer Alephgrid (storage format {})", e.id, e.storage_format);
        }
    }
    // 2. Copy into a staging directory next to the target, then check each workbook opens
    //    at the revision the manifest says, bound to its own id.
    let parent = data_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent)?;
    let staging = parent.join(format!(".alephgrid-restore-{}", alephgrid_core::storage::now_ms()));
    let result = (|| -> Result<()> {
        // A new directory of its own: create_dir fails if anything is already there (SEC.14).
        std::fs::create_dir(&staging).with_context(|| format!("cannot create the staging directory {}", staging.display()))?;
        for e in &manifest.workbooks {
            for f in [DB_FILE, META_FILE] {
                let from = src.join(&e.id).join(f);
                // Only plain files are restored: a link could point anywhere (SEC.14).
                if std::fs::symlink_metadata(&from).map(|m| !m.file_type().is_file()).unwrap_or(true) {
                    bail!("workbook {}'s {f} in the backup is not a plain file", e.id);
                }
            }
            let to = staging.join(&e.id);
            std::fs::create_dir_all(&to)?;
            alephgrid_core::storage::copy_durably(&src.join(&e.id).join(DB_FILE), &to.join(DB_FILE))?;
            alephgrid_core::storage::copy_durably(&src.join(&e.id).join(META_FILE), &to.join(META_FILE))?;
            // workbook.json must name the workbook the manifest and the database are bound to (SEC.02).
            let meta: WorkbookMeta = serde_json::from_slice(&std::fs::read(to.join(META_FILE))?)
                .with_context(|| format!("workbook {} has an unreadable workbook.json", e.id))?;
            if meta.id != e.id {
                bail!("workbook {}'s workbook.json names a different workbook ({:?})", e.id, meta.id);
            }
            // Opened with the engine locked down: nothing in the file runs with file or network access (SEC.01).
            let wb = alephgrid_core::Workbook::open_locked(&to.join(DB_FILE), &alephgrid_core::storage::Lockdown::default())
                .with_context(|| format!("restored workbook {} does not open", e.id))?;
            let revision = wb.revision()?;
            if revision != e.revision {
                bail!("restored workbook {} is at revision {revision}, the manifest says {}", e.id, e.revision);
            }
            wb.bind_identity(&e.id)?;
            wb.checkpoint()?;
            drop(wb);
            // A migration during the check leaves a pre-migration copy; it belongs to the backup, not the restore.
            for v in 1..alephgrid_core::storage::FORMAT {
                let _ = std::fs::remove_file(to.join(format!("data.duckdb.v{v}.bak")));
            }
        }
        if manifest.format >= 2 {
            std::fs::create_dir_all(staging.join(".control"))?;
            alephgrid_core::storage::copy_durably(&src.join("control.duckdb"), &staging.join(".control").join("control.duckdb"))?;
            crate::auth::Store::open_keyed(&staging.join(".control").join("control.duckdb"), &[], key).context("the restored control database does not open")?;
        } else if src.join("workspaces.json").exists() {
            alephgrid_core::storage::copy_durably(&src.join("workspaces.json"), &staging.join("workspaces.json"))?;
        }
        if data_dir.exists() {
            std::fs::remove_dir(data_dir)?; // empty, checked above
        }
        std::fs::rename(&staging, data_dir).with_context(|| format!("moving the restored data into {}", data_dir.display()))?;
        alephgrid_core::storage::sync_dir(&parent);
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    Ok(manifest)
}

/// Free bytes on the file system holding `dir`, when the platform says.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `st` a writable statvfs.
    let rc = unsafe { libc::statvfs(path.as_ptr(), &mut st) };
    (rc == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

/// An online backup on disk.
#[derive(Debug, Clone, Serialize)]
pub struct BackupListing {
    pub name: String,
    pub created_at_ms: u64,
    pub workbooks: usize,
    pub bytes: u64,
}

/// The complete backups under `root`, newest first.
pub fn list(root: &Path) -> Result<Vec<BackupListing>> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return Ok(out) };
    for e in entries {
        let dir = e?.path();
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let Some(ms) = name.strip_prefix("backup-").and_then(|m| m.parse::<u64>().ok()) else { continue };
        let Ok(bytes) = std::fs::read(dir.join("manifest.json")) else { continue };
        let Ok(manifest) = serde_json::from_slice::<BackupManifest>(&bytes) else { continue };
        let size = manifest.workbooks.iter().map(|w| w.bytes).sum();
        out.push(BackupListing { name, created_at_ms: ms, workbooks: manifest.workbooks.len(), bytes: size });
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.created_at_ms));
    Ok(out)
}

/// Remove all but the newest `keep` complete backups under `root` (and any incomplete one
/// older than the newest). Returns how many were removed.
pub fn prune(root: &Path, keep: usize) -> Result<usize> {
    let all = list(root)?;
    let mut removed = 0;
    for b in all.iter().skip(keep.max(1)) {
        std::fs::remove_dir_all(root.join(&b.name))?;
        removed += 1;
    }
    Ok(removed)
}

// ------------------------------------------------------------- keys in a backup (EA.12.3)

/// The file in a backup holding the master and receipt keys, wrapped under a passphrase.
pub const KEYS_FILE: &str = "keys.sealed";

#[derive(Serialize, Deserialize)]
struct SealedKeys {
    format: u32,
    kdf: String,
    m_kib: u32,
    t: u32,
    p: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Serialize, Deserialize)]
struct KeyBundle {
    master: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipts: Option<String>,
    /// The post-quantum receipt key's seed (`receipts.mldsa.key`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipts_pq: Option<String>,
}

fn passphrase_key(passphrase: &str, salt: &[u8], m_kib: u32, t: u32, p: u32) -> Result<zeroize::Zeroizing<[u8; 32]>> {
    if passphrase.chars().count() < 12 {
        bail!("the backup passphrase must be at least 12 characters");
    }
    let params = argon2::Params::new(m_kib, t, p, Some(32)).map_err(|e| anyhow::anyhow!("argon2 parameters: {e}"))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = zeroize::Zeroizing::new([0u8; 32]);
    a.hash_password_into(passphrase.as_bytes(), salt, &mut out[..]).map_err(|e| anyhow::anyhow!("deriving the backup key: {e}"))?;
    Ok(out)
}

/// Write the master key (and the receipt key, if there is one) into `dest/keys.sealed`,
/// encrypted with AES-256-GCM under a key derived from `passphrase` with Argon2id.
pub fn write_keys(dest: &Path, control_dir: &Path, key: &alephgrid_auth::KeySource, passphrase: &str) -> Result<()> {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
    let master = key.provider(control_dir)?.master().context("loading the master key")?;
    let read = |name: &str| -> Result<Option<String>> {
        match std::fs::read(control_dir.join("keys").join(name)) {
            Ok(b) => Ok(Some(alephgrid_auth::hex(&zeroize::Zeroizing::new(b)))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {name}")),
        }
    };
    let receipts = read("receipts.key")?;
    let receipts_pq = read("receipts.mldsa.key")?;
    let bundle = zeroize::Zeroizing::new(serde_json::to_vec(&KeyBundle { master: alephgrid_auth::hex(&master[..]), receipts, receipts_pq })?);
    let (m_kib, t, p) = (64 * 1024, 3, 1);
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
    getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
    let k = passphrase_key(passphrase, &salt, m_kib, t, p)?;
    let sealing = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &k[..]).map_err(|_| anyhow::anyhow!("sealing key"))?);
    let mut data = bundle.to_vec();
    sealing.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(KEYS_FILE.as_bytes()), &mut data).map_err(|_| anyhow::anyhow!("sealing failed"))?;
    let sealed = SealedKeys {
        format: 1,
        kdf: "argon2id".into(),
        m_kib,
        t,
        p,
        salt: alephgrid_auth::hex(&salt),
        nonce: alephgrid_auth::hex(&nonce),
        ciphertext: alephgrid_auth::hex(&data),
    };
    let path = dest.join(KEYS_FILE);
    std::fs::write(&path, serde_json::to_vec_pretty(&sealed)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The keys in a backup's `keys.sealed`: `(master key as hex, receipt key bytes)`.
/// The keys in a backup: the master key (hex), the receipt key and the post-quantum receipt
/// key, when present.
pub type BackedUpKeys = (zeroize::Zeroizing<String>, Option<zeroize::Zeroizing<Vec<u8>>>, Option<zeroize::Zeroizing<Vec<u8>>>);

pub fn read_keys(src: &Path, passphrase: &str) -> Result<BackedUpKeys> {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
    let sealed: SealedKeys = serde_json::from_slice(&std::fs::read(src.join(KEYS_FILE)).with_context(|| format!("{} has no {KEYS_FILE}", src.display()))?)?;
    if sealed.format != 1 || sealed.kdf != "argon2id" {
        bail!("{KEYS_FILE} uses format {} / {}, which this version cannot read", sealed.format, sealed.kdf);
    }
    if sealed.m_kib > 1024 * 1024 || sealed.t > 16 || sealed.p > 16 {
        bail!("{KEYS_FILE} asks for unreasonable key derivation parameters");
    }
    let salt = alephgrid_auth::unhex(&sealed.salt).context("salt")?;
    let nonce_bytes: [u8; 12] = alephgrid_auth::unhex(&sealed.nonce).and_then(|n| n.try_into().ok()).context("nonce")?;
    let mut data = alephgrid_auth::unhex(&sealed.ciphertext).context("ciphertext")?;
    let k = passphrase_key(passphrase, &salt, sealed.m_kib, sealed.t, sealed.p)?;
    let opening = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &k[..]).map_err(|_| anyhow::anyhow!("sealing key"))?);
    let plain = opening
        .open_in_place(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(KEYS_FILE.as_bytes()), &mut data)
        .map_err(|_| anyhow::anyhow!("the passphrase does not open {KEYS_FILE}"))?;
    let bundle: KeyBundle = serde_json::from_slice(plain)?;
    let receipts = bundle.receipts.map(|r| alephgrid_auth::unhex(&r).map(zeroize::Zeroizing::new).context("receipt key")).transpose()?;
    let receipts_pq = bundle.receipts_pq.map(|r| alephgrid_auth::unhex(&r).map(zeroize::Zeroizing::new).context("post-quantum receipt key")).transpose()?;
    Ok((zeroize::Zeroizing::new(bundle.master), receipts, receipts_pq))
}

/// Restore a backup and, when it holds `keys.sealed` and a passphrase is given, its keys:
/// the restored control database is opened under the backed-up master key, and both keys are
/// written to `<data dir>/.control/keys/` (unless the server is told to use another key).
pub fn restore_with_keys(src: &Path, data_dir: &Path, key: &alephgrid_auth::KeySource, passphrase: Option<&str>) -> Result<BackupManifest> {
    let Some(passphrase) = passphrase.filter(|_| src.join(KEYS_FILE).exists()) else {
        return restore_keyed(src, data_dir, key);
    };
    let (master, receipts, receipts_pq) = read_keys(src, passphrase)?;
    let manifest = restore_keyed(src, data_dir, &alephgrid_auth::KeySource::Value(master.clone()))?;
    let keys = data_dir.join(".control").join("keys");
    std::fs::create_dir_all(&keys)?;
    let write = |name: &str, bytes: &[u8]| -> Result<()> {
        let path = keys.join(name);
        let _ = std::fs::remove_file(&path);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        std::io::Write::write_all(&mut o.open(&path)?, bytes)?;
        Ok(())
    };
    if matches!(key, alephgrid_auth::KeySource::Default) {
        write("master.key", &zeroize::Zeroizing::new(alephgrid_auth::unhex(&master).context("master key")?))?;
    }
    if let Some(r) = receipts {
        write("receipts.key", &r)?;
    }
    if let Some(r) = receipts_pq {
        write("receipts.mldsa.key", &r)?;
    }
    Ok(manifest)
}
