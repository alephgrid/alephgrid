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
//!
//! **Scheduled** (`--backup-every 6h`): the server makes an online backup on that interval
//! into `--backup-dir` (default `<data dir>/.backups`) and keeps the newest `--backup-keep`.
//! The last attempt is shown in Administration, `/readyz` (`backups`), the metrics and the
//! diagnostics bundle; every attempt is in the audit log (`backup_created`, `backup_failed`).
//!
//! **Verify** (`alephgrid backup verify DIR [--deep]`, `GET /api/admin/backups/{name}/verify`)
//! checks a backup against its manifest without restoring it: every checksum, that every
//! file is a plain file, and that each `workbook.json` names its workbook; `--deep` also opens
//! a copy of each workbook and checks its revision.
//!
//! **Content addressing** (docs/SECURITY.md, "Content-addressed packs and backups"): the
//! manifest lists every file with its SHA-256, its Merkle root over 64 KiB chunks and its proof
//! up to the backup's content id (the root over every file's entry), so one file can be
//! checked alone; an online backup's directory is `backup-<ms>-<content id prefix>`, and the
//! evidence key signs the manifest (`manifest.sig.json`). Older backups still verify and
//! restore.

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
    /// Every file with its SHA-256, its Merkle root (over 64 KiB chunks) and its proof up to
    /// `content_id`, so any one file can be checked alone (content addressing). Empty in
    /// backups made before.
    #[serde(default)]
    pub files: Vec<BackupFile>,
    /// The Merkle root over the files' entries (`path\nbytes\nroot\n`, in path order): the
    /// backup's content id. An online backup's directory is named after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_id: Option<String>,
}

/// One file of a content-addressed backup.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct BackupFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub root: String,
    pub index: u64,
    pub proof: Vec<String>,
}

/// SHA-256 (hex), Merkle root (hex) and length of a file, in one read.
pub fn file_digests(path: &Path) -> Result<(String, String, u64)> {
    let f = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let (root, sha, n) = alephgrid_auth::merkle::file_root(std::io::BufReader::with_capacity(1 << 20, f))?;
    Ok((alephgrid_auth::hex(&sha), alephgrid_auth::hex(&root), n))
}

/// The files list and content id of `files` (`(path, bytes, sha256, root)`).
fn address(mut files: Vec<(String, u64, String, String)>) -> (Vec<BackupFile>, String) {
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<String> = files.iter().map(|(p, n, _, r)| alephgrid_auth::merkle::file_entry(p, *n, &alephgrid_auth::merkle::unhex_hash(r).unwrap_or_default())).collect();
    let (root, proofs) = alephgrid_auth::merkle::content_id(&entries);
    let out = files
        .into_iter()
        .zip(proofs)
        .enumerate()
        .map(|(i, ((path, bytes, sha256, root), p))| BackupFile { path, bytes, sha256, root, index: i as u64, proof: p.iter().map(|h| alephgrid_auth::merkle::b64(h)).collect() })
        .collect();
    (out, alephgrid_auth::hex(&root))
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

/// A connection to a workbook file, to read its format and revision, with the engine locked
/// down before anything in the file is read (SEC.01): the file may come from an archive or a
/// data directory someone else could write to.
fn open_db(path: &Path) -> Result<duckdb::Connection> {
    alephgrid_core::storage::connect_locked(path, &alephgrid_core::storage::Lockdown::default())
}

/// Files of a backup as `(path in the backup, bytes, sha256, root)`.
type FileList = Vec<(String, u64, String, String)>;

fn entry(meta: &WorkbookMeta, db: &Path, revision: u64, files: &mut FileList) -> Result<BackupEntry> {
    let conn = open_db(db)?;
    let storage_format = alephgrid_core::storage::format_of(&conn)?;
    drop(conn);
    let (sha256, root, bytes) = file_digests(db)?;
    files.push((format!("{}/{DB_FILE}", meta.id), bytes, sha256.clone(), root));
    let meta_path = db.with_file_name(META_FILE);
    let (msha, mroot, mbytes) = file_digests(&meta_path)?;
    files.push((format!("{}/{META_FILE}", meta.id), mbytes, msha, mroot));
    Ok(BackupEntry { id: meta.id.clone(), name: meta.name.clone(), revision, storage_format, bytes, sha256 })
}

/// Copy the control database into the backup, from one transaction.
fn control(store: &crate::auth::Store, dest: &Path, files: &mut FileList) -> Result<String> {
    let path = dest.join("control.duckdb");
    store.backup_to(&path)?;
    let (sha, root, bytes) = file_digests(&path)?;
    files.push(("control.duckdb".into(), bytes, sha.clone(), root));
    Ok(sha)
}

/// Write the manifest (last: a backup without one is incomplete), with the content id over
/// every file, and, with `signer`, `manifest.sig.json`: the evidence key's signatures over
/// `alephgrid-backup\n` + the manifest's SHA-256.
fn finish(dest: &Path, workbooks: Vec<BackupEntry>, control_sha256: String, files: FileList, signer: Option<&crate::governance::ledger::Ledger>) -> Result<BackupManifest> {
    let (files, content_id) = address(files);
    let manifest = BackupManifest {
        format: BACKUP_FORMAT,
        created_at_ms: alephgrid_core::storage::now_ms(),
        server_version: env!("CARGO_PKG_VERSION").into(),
        control_sha256: Some(control_sha256),
        workbooks,
        files,
        content_id: Some(content_id),
    };
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    if let Some(l) = signer {
        let statement = format!("{SIGNED_STATEMENT}{}", alephgrid_auth::hex(&Sha256::digest(&bytes)));
        crate::runtime::write_durably(&dest.join(SIG_FILE), &serde_json::to_vec_pretty(&l.sign_evidence(&statement)?)?)?;
    }
    crate::runtime::write_durably(&dest.join("manifest.json"), &bytes)?;
    Ok(manifest)
}

/// What the evidence key signs over a backup's manifest (followed by its SHA-256).
pub const SIGNED_STATEMENT: &str = "alephgrid-backup\n";
/// The signature file of a backup.
pub const SIG_FILE: &str = "manifest.sig.json";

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
        let mut files = FileList::new();
        for listing in state.list_all()? {
            let id = listing.meta.id.clone();
            let handle = state.get(&id)?;
            let dir = dest.join(&id);
            std::fs::create_dir_all(&dir)?;
            let db = dir.join(DB_FILE);
            let revision = state.snapshot_to(&handle, &id, &db, crate::state::ReadFor::server().bulk())?;
            let meta = handle.meta.lock().unwrap().clone();
            crate::state::write_meta(&dir, &meta)?;
            entries.push(entry(&meta, &db, revision, &mut files)?);
        }
        // After the workbooks: every space a copied workbook names is in this copy.
        let sum = control(&state.auth.store, dest, &mut files)?;
        finish(dest, entries, sum, files, state.auth.ledger.as_ref())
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
        let mut files = FileList::new();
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
                let conn = open_db(&src.join(DB_FILE))?;
                conn.execute_batch("CHECKPOINT;")?;
                let rev = if alephgrid_core::storage::format_of(&conn)? >= 2 { alephgrid_core::storage::revision(&conn)? } else { 0 };
                drop(conn);
                rev
            };
            alephgrid_core::storage::copy_durably(&src.join(DB_FILE), &db)?;
            alephgrid_core::storage::copy_durably(&src.join(META_FILE), &dir.join(META_FILE))?;
            entries.push(entry(&meta, &db, revision, &mut files)?);
        }
        let store = crate::auth::Store::open_keyed(&control.join("control.duckdb"), &[dest.to_path_buf()], key)?;
        crate::state::migrate_to_spaces(data_dir, &store)?;
        let sum = self::control(&store, dest, &mut files)?;
        drop(store);
        // Signed when the server's evidence key exists (made at its first start).
        let signer = if control.join("keys").join("evidence.key").exists() { crate::governance::ledger::Ledger::open(&control).ok() } else { None };
        finish(dest, entries, sum, files, signer.as_ref())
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
        if let Some(problem) = id_problem(&e.id) {
            bail!(problem);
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
    // As the server makes its data directory: on Windows, what is missing above it is private too.
    #[cfg(windows)]
    alephgrid_auth::private::create_dir(&std::fs::DirBuilder::new(), &parent).with_context(|| format!("creating {}", parent.display()))?;
    std::fs::create_dir_all(&parent)?;
    let staging = parent.join(format!(".alephgrid-restore-{}", alephgrid_core::storage::now_ms()));
    // Outside what is cleaned up: a directory that was there is not ours to remove.
    make_staging(&staging, data_dir).with_context(|| format!("cannot create the staging directory {}", staging.display()))?;
    let result = (|| -> Result<()> {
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

/// Make the new directory `staging`, which becomes the restored `data_dir`: on Windows open to
/// the current user only, on Unix with the ordinary mode, or a stricter one that `data_dir` has.
/// The system refuses it if anything is already there, so it is always our own (SEC.14).
fn make_staging(staging: &Path, data_dir: &Path) -> std::io::Result<()> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    if let Ok(there) = std::fs::metadata(data_dir) {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        b.mode((there.permissions().mode() & 0o777) | 0o700);
    }
    #[cfg(windows)]
    let _ = data_dir;
    alephgrid_auth::private::create_new_dir(&b, staging)
}

/// What is wrong with a workbook's id in a manifest, which names a directory; `None` when it
/// can be used.
fn id_problem(id: &str) -> Option<String> {
    if crate::state::valid_new_id(id) {
        return None;
    }
    let why = if crate::names::is_device(id) { "Windows reserves this name for a device" } else { "an id has 1 to 64 letters, digits, - and _" };
    Some(format!("invalid workbook id {id:?} in the manifest: {why}"))
}

/// Free bytes on the file system holding `dir`, when the platform says.
#[cfg(windows)]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = std::path::absolute(dir).ok()?.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `path` is zero-terminated and `free` writable; the totals are not asked for.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Free bytes on the file system holding `dir`, when the platform says.
#[cfg(not(windows))]
pub fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `st` a writable statvfs.
    let rc = unsafe { libc::statvfs(path.as_ptr(), &mut st) };
    (rc == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

/// An online backup on disk.
#[derive(Debug, Clone, Serialize, TS)]
pub struct BackupListing {
    pub name: String,
    pub created_at_ms: u64,
    pub workbooks: u32,
    pub bytes: u64,
}

/// The complete backups under `root`, newest first.
pub fn list(root: &Path) -> Result<Vec<BackupListing>> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return Ok(out) };
    for e in entries {
        let dir = e?.path();
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // `backup-<ms>`, or `backup-<ms>-<content id prefix>` (named by its Merkle root).
        let Some(ms) = name.strip_prefix("backup-").and_then(|m| m.split('-').next()).and_then(|m| m.parse::<u64>().ok()) else { continue };
        let Ok(bytes) = std::fs::read(dir.join("manifest.json")) else { continue };
        let Ok(manifest) = serde_json::from_slice::<BackupManifest>(&bytes) else { continue };
        let size = manifest.workbooks.iter().map(|w| w.bytes).sum();
        out.push(BackupListing { name, created_at_ms: ms, workbooks: manifest.workbooks.len() as u32, bytes: size });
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

// ------------------------------------------------------------- online and scheduled backups

/// Where online backups go: `--backup-dir`, or `<data dir>/.backups`.
pub fn root(config: &crate::state::Config) -> PathBuf {
    config.backup_dir.clone().unwrap_or_else(|| config.data_dir.join(crate::state::BACKUPS))
}

/// The last online backup attempts, as Administration and the diagnostics show them.
#[derive(Debug, Clone, Default, Serialize, TS)]
pub struct BackupStatus {
    /// Seconds between scheduled backups (`--backup-every`); absent: only on request.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub every_seconds: Option<u64>,
    /// Newest backups kept (`--backup-keep`).
    #[ts(type = "number")]
    pub keep: u64,
    /// Whether backups go to a directory set with `--backup-dir`.
    pub custom_dir: bool,
    /// `schedule` or `manual`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_trigger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_attempt_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_success_ms: Option<u64>,
    /// The newest backup this server made (`backup-<ms>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub last_duration_ms: Option<u64>,
    /// Why the last attempt failed (cleared by the next success).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
    /// Attempts that failed in a row.
    pub consecutive_failures: u32,
    /// When the next scheduled backup is due.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_due_ms: Option<u64>,
    /// Copies off the host (`--backup-s3-*`; `offsite.rs`), when configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub offsite: Option<crate::offsite::OffsiteStatus>,
}

impl BackupStatus {
    pub fn new(config: &crate::state::Config) -> BackupStatus {
        BackupStatus {
            every_seconds: config.backup_every.map(|d| d.as_secs()),
            keep: config.backups_kept as u64,
            custom_dir: config.backup_dir.is_some(),
            offsite: config.backup_s3.as_ref().map(|t| crate::offsite::OffsiteStatus { target: crate::offsite::target_text(t), ..Default::default() }),
            ..Default::default()
        }
    }
}

/// A backup a running server made.
#[derive(Debug, Clone, Serialize)]
pub struct Made {
    pub name: String,
    pub path: PathBuf,
    pub manifest: BackupManifest,
    /// Older backups removed to keep `--backup-keep`.
    pub removed: usize,
}

/// Make an online backup now (`trigger`: `manual` or `schedule`), keep the newest few, and
/// record the attempt: status, metrics, audit log. One at a time; a manual one not too soon
/// after the last, and only with room on the disk (SEC.11).
pub fn run_online(state: &Shared, trigger: &'static str, by: Option<&crate::auth::Principal>) -> Result<Made> {
    let Ok(_running) = state.backup_running.try_lock() else {
        bail!(crate::auth::conflict("a backup is already running; wait for it to finish"));
    };
    if trigger == "manual" {
        if let Some(at) = *state.last_backup.lock().unwrap() {
            let wait = state.config.backup_interval.saturating_sub(at.elapsed());
            if !wait.is_zero() {
                bail!(crate::auth::conflict(format!("the last backup finished moments ago; try again in {} s", wait.as_secs().max(1))));
            }
        }
    }
    let started = std::time::Instant::now();
    let at_ms = alephgrid_core::storage::now_ms();
    {
        let mut st = state.backup_status.lock().unwrap();
        st.last_attempt_ms = Some(at_ms);
        st.last_trigger = Some(trigger.to_string());
    }
    let root = root(&state.config);
    let result = (|| -> Result<Made> {
        std::fs::create_dir_all(&root).with_context(|| format!("creating the backup directory {}", root.display()))?;
        let needed: u64 = state.list_all()?.iter().map(|w| crate::state::database_bytes(&state.workbook_dir(&w.meta.id))).sum();
        if let Some(free) = free_bytes(&root) {
            if free < needed + needed / 10 + (64 << 20) {
                bail!(alephgrid_core::limits::TooLarge(format!(
                    "not enough free disk for a backup: it needs about {} MiB, {} MiB are free",
                    needed >> 20,
                    free >> 20
                )));
            }
        }
        let staged = format!("backup-{at_ms}");
        let made = root.join(&staged);
        let manifest = backup_online(state, &made);
        *state.last_backup.lock().unwrap() = Some(std::time::Instant::now());
        let manifest = manifest?;
        // Named by its content id (the first 32 hex digits; the whole id is in the manifest).
        let name = match &manifest.content_id {
            Some(id) => format!("backup-{at_ms}-{}", &id[..32.min(id.len())]),
            None => staged,
        };
        let dest = root.join(&name);
        if dest != made {
            std::fs::rename(&made, &dest).with_context(|| format!("naming the backup {name}"))?;
            alephgrid_core::storage::sync_dir(&root);
        }
        let removed = prune(&root, state.config.backups_kept)?;
        // A copy off the host, in the background (offsite.rs).
        crate::offsite::after_backup(state, name.clone(), dest.clone());
        Ok(Made { name, path: dest, manifest, removed })
    })();
    let elapsed = started.elapsed();
    let outcome = if result.is_ok() { "ok" } else { "failed" };
    state.metrics.inc("alephgrid_backups_total", &[("trigger", trigger), ("result", outcome)]);
    {
        let mut st = state.backup_status.lock().unwrap();
        st.last_duration_ms = Some(elapsed.as_millis() as u64);
        match &result {
            Ok(m) => {
                st.last_success_ms = Some(at_ms);
                st.last_name = Some(m.name.clone());
                st.last_error = None;
                st.consecutive_failures = 0;
            }
            Err(e) => {
                st.last_error = Some(format!("{e:#}"));
                st.consecutive_failures += 1;
            }
        }
    }
    let (action, detail) = match &result {
        Ok(m) => {
            state.metrics.observe("alephgrid_backup_seconds", &[], elapsed);
            let bytes: u64 = m.manifest.workbooks.iter().map(|w| w.bytes).sum();
            ("backup_created", serde_json::json!({ "trigger": trigger, "name": m.name, "workbooks": m.manifest.workbooks.len(), "bytes": bytes, "removed": m.removed, "seconds": elapsed.as_secs() }))
        }
        Err(e) => ("backup_failed", serde_json::json!({ "trigger": trigger, "error": format!("{e:#}") })),
    };
    match by {
        Some(p) => state.auth.audit(p, action, None, None, None, detail),
        None => {
            let a = crate::auth::store::Audit { actor: "system", action, denied: result.is_err(), detail, ..Default::default() };
            if let Err(e) = state.auth.store.audit(&a) {
                tracing::error!("recording audit event {action}: {e:#}");
            }
        }
    }
    result
}

/// Wait after a failed scheduled backup before the next try.
fn retry_after(every: std::time::Duration) -> std::time::Duration {
    every.min(std::time::Duration::from_secs(30 * 60))
}

/// Run scheduled backups (`--backup-every`) until shutdown. The first one runs a minute after
/// start when the newest backup is older than the interval (or there is none), else when it
/// falls due.
pub fn start_schedule(state: &Shared) -> Option<tokio::task::JoinHandle<()>> {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let every = state.config.backup_every.filter(|d| !d.is_zero())?;
    let s = state.clone();
    Some(tokio::spawn(async move {
        let newest = list(&root(&s.config)).ok().and_then(|l| l.first().map(|b| b.created_at_ms));
        let age = newest.map(|t| Duration::from_millis(alephgrid_core::storage::now_ms().saturating_sub(t)));
        let mut wait = match age {
            Some(a) if a < every => every - a,
            _ => every.min(Duration::from_secs(60)),
        };
        loop {
            s.backup_status.lock().unwrap().next_due_ms = Some(alephgrid_core::storage::now_ms() + wait.as_millis() as u64);
            let until = std::time::Instant::now() + wait;
            loop {
                if s.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let left = until.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    break;
                }
                tokio::time::sleep(left.min(Duration::from_secs(5))).await;
            }
            let st = s.clone();
            wait = match tokio::task::spawn_blocking(move || run_online(&st, "schedule", None)).await {
                Ok(Ok(made)) => {
                    tracing::info!("scheduled backup {} made: {}, {} older removed", made.name, alephgrid_core::words::counted(made.manifest.workbooks.len() as u64, "workbook"), made.removed);
                    every
                }
                Ok(Err(e)) if matches!(e.downcast_ref::<crate::auth::Denied>(), Some(crate::auth::Denied::Conflict(_))) => Duration::from_secs(60),
                Ok(Err(e)) => {
                    let again = retry_after(every);
                    tracing::warn!("scheduled backup failed: {e:#}; trying again in {} min", again.as_secs() / 60);
                    again
                }
                Err(e) => {
                    tracing::warn!("scheduled backup stopped: {e}");
                    retry_after(every)
                }
            };
        }
    }))
}

/// The backups' health for `/readyz` and the metrics: `off` (no schedule), `ok`, `failed`
/// (the last attempt failed) or `stale` (no backup in two intervals).
pub fn health(state: &Shared) -> &'static str {
    let Some(every) = state.config.backup_every.filter(|d| !d.is_zero()) else { return "off" };
    let (failures, last) = {
        let st = state.backup_status.lock().unwrap();
        (st.consecutive_failures, st.last_success_ms)
    };
    if failures > 0 {
        return "failed";
    }
    let now = alephgrid_core::storage::now_ms();
    let slack = 10 * 60 * 1000;
    let newest = last.or_else(|| list(&root(&state.config)).ok().and_then(|l| l.first().map(|b| b.created_at_ms)));
    match newest {
        Some(t) if now.saturating_sub(t) <= 2 * every.as_millis() as u64 + slack => "ok",
        _ if now.saturating_sub(state.started_at_ms) <= every.as_millis() as u64 + slack => "ok",
        _ => "stale",
    }
}

/// A `--backup-every` value: a number with `s`, `m`, `h` or `d` (`6h`, `30m`, `1d`), at least a
/// minute.
pub fn parse_every(s: &str) -> std::result::Result<std::time::Duration, String> {
    let t = s.trim();
    let (num, unit) = t.split_at(t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len()));
    let n: u64 = num.parse().map_err(|_| format!("{s:?} is not an interval like 6h, 30m or 1d"))?;
    let secs = match unit.trim() {
        "" | "s" => n,
        "m" | "min" => n * 60,
        "h" => n * 3600,
        "d" => n * 86_400,
        other => return Err(format!("unknown unit {other:?} in {s:?}: use s, m, h or d")),
    };
    if secs < 60 {
        return Err("back up at most once a minute (--backup-every 1m or more)".into());
    }
    Ok(std::time::Duration::from_secs(secs))
}

// ------------------------------------------------------------------- verify

/// What checking a backup against its manifest found.
#[derive(Debug, Clone, Serialize, TS)]
pub struct Verified {
    pub name: String,
    pub format: u32,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    pub workbooks: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Whether the backup holds the keys, sealed under a passphrase.
    pub keys: bool,
    /// Whether each workbook was also opened (`--deep`).
    pub deep: bool,
    /// The content id its files add up to (backups made from version 0.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_id: Option<String>,
    /// The evidence key's signature over the manifest: `valid`, `invalid`, `not checked` (no
    /// key given) or `none`.
    pub signature: String,
    /// Empty when the backup is complete and unchanged.
    pub problems: Vec<String>,
}

impl Verified {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

fn plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).map(|m| m.file_type().is_file()).unwrap_or(false)
}

/// Check the backup in `src` against its manifest without restoring it. A backup that cannot
/// be read at all is an error; everything else wrong is listed in `problems`.
pub fn verify(src: &Path, deep: bool) -> Result<Verified> {
    verify_with(src, deep, None)
}

/// [`verify`], also checking the manifest's signature with `evidence_key` (an
/// `evidence.pub` document).
pub fn verify_with(src: &Path, deep: bool, evidence_key: Option<&serde_json::Value>) -> Result<Verified> {
    let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let manifest_path = src.join("manifest.json");
    if !plain_file(&manifest_path) {
        bail!("{} has no manifest.json; it is not a complete backup", src.display());
    }
    let manifest: BackupManifest = serde_json::from_slice(&std::fs::read(&manifest_path)?).context("unreadable manifest")?;
    let mut problems = Vec::new();
    if !(1..=BACKUP_FORMAT).contains(&manifest.format) {
        problems.push(format!("backup format {} is not supported (this version reads 1 to {BACKUP_FORMAT})", manifest.format));
    }
    if manifest.format >= 2 {
        let control = src.join("control.duckdb");
        match manifest.control_sha256.as_deref() {
            None => problems.push("the manifest has no checksum for control.duckdb".into()),
            Some(_) if !plain_file(&control) => problems.push("control.duckdb is missing or not a plain file".into()),
            Some(expected) => match sha256_file(&control) {
                Ok(sum) if sum == expected => {}
                Ok(sum) => problems.push(format!("control.duckdb is damaged: checksum {sum} does not match {expected}")),
                Err(e) => problems.push(format!("control.duckdb: {e:#}")),
            },
        }
    } else if !src.join("workspaces.json").exists() {
        problems.push("a format-1 backup without workspaces.json".into());
    }
    let scratch = if deep {
        let dir = std::env::temp_dir().join(format!("alephgrid-verify-{}-{}", std::process::id(), alephgrid_core::storage::now_ms()));
        std::fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Some(dir)
    } else {
        None
    };
    for e in &manifest.workbooks {
        if let Some(problem) = id_problem(&e.id) {
            problems.push(problem);
            continue;
        }
        let db = src.join(&e.id).join(DB_FILE);
        let meta = src.join(&e.id).join(META_FILE);
        if !plain_file(&db) || !plain_file(&meta) {
            problems.push(format!("workbook {} ({}): {DB_FILE} or {META_FILE} is missing or not a plain file", e.id, e.name));
            continue;
        }
        match sha256_file(&db) {
            Ok(sum) if sum == e.sha256 => {}
            Ok(sum) => {
                problems.push(format!("workbook {} ({}) is damaged: checksum {sum} does not match {}", e.id, e.name, e.sha256));
                continue;
            }
            Err(err) => {
                problems.push(format!("workbook {}: {err:#}", e.id));
                continue;
            }
        }
        match std::fs::read(&meta).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<WorkbookMeta>(&b)?)) {
            Ok(m) if m.id == e.id => {}
            Ok(m) => problems.push(format!("workbook {}'s workbook.json names a different workbook ({:?})", e.id, m.id)),
            Err(err) => problems.push(format!("workbook {} has an unreadable workbook.json: {err:#}", e.id)),
        }
        if e.storage_format > alephgrid_core::storage::FORMAT {
            problems.push(format!("workbook {} needs a newer Alephgrid (storage format {})", e.id, e.storage_format));
            continue;
        }
        if let Some(dir) = &scratch {
            // A copy is opened, never the backup itself (opening may migrate a file).
            let copy = dir.join(format!("{}.duckdb", e.id));
            let opened = alephgrid_core::storage::copy_durably(&db, &copy).and_then(|_| {
                let lock = alephgrid_core::storage::Lockdown { allowed: vec![dir.clone()], settings: Vec::new() };
                let wb = alephgrid_core::Workbook::open_locked(&copy, &lock)?;
                let revision = wb.revision()?;
                wb.bind_identity(&e.id)?;
                Ok(revision)
            });
            match opened {
                Ok(r) if r == e.revision => {}
                Ok(r) => problems.push(format!("workbook {} opens at revision {r}, the manifest says {}", e.id, e.revision)),
                Err(err) => problems.push(format!("workbook {} does not open: {err:#}", e.id)),
            }
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    if let Some(dir) = &scratch {
        let _ = std::fs::remove_dir_all(dir);
    }
    // Content addressing: every file's root, the content id over them, the directory's name,
    // and the evidence key's signature over the manifest.
    let mut content_id = None;
    if !manifest.files.is_empty() {
        let mut entries = Vec::new();
        for f in &manifest.files {
            if f.path.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
                problems.push(format!("unsafe file name {:?} in the manifest", f.path));
                continue;
            }
            let p = src.join(&f.path);
            if !plain_file(&p) {
                problems.push(format!("{} is missing or not a plain file", f.path));
                continue;
            }
            match file_digests(&p) {
                Ok((sha, root, n)) if sha == f.sha256 && root == f.root && n == f.bytes => entries.push(alephgrid_auth::merkle::file_entry(&f.path, n, &alephgrid_auth::merkle::unhex_hash(&root).unwrap_or_default())),
                Ok(_) => problems.push(format!("{} does not match its checksum or Merkle root", f.path)),
                Err(e) => problems.push(format!("{}: {e:#}", f.path)),
            }
        }
        let id = alephgrid_auth::hex(&alephgrid_auth::merkle::content_id(&entries).0);
        match &manifest.content_id {
            Some(c) if *c == id => content_id = Some(id),
            _ => problems.push("the files do not add up to the backup's content id".into()),
        }
        if let (Some(id), Some(suffix)) = (&content_id, name.strip_prefix("backup-").and_then(|n| n.split_once('-')).map(|(_, s)| s)) {
            if !id.starts_with(suffix) {
                problems.push("the backup's name is not its content id".into());
            }
        }
    }
    let signature = match (std::fs::read(src.join(SIG_FILE)), evidence_key) {
        (Err(_), _) => "none",
        (Ok(_), None) => "not checked",
        (Ok(b), Some(key)) => {
            let statement = format!("{SIGNED_STATEMENT}{}", alephgrid_auth::hex(&Sha256::digest(std::fs::read(&manifest_path).unwrap_or_default())));
            let sig: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
            let ok = sig["statement"].as_str() == Some(statement.as_str())
                && key["public_key"].as_str().is_some_and(|k| crate::governance::ledger::verify_statement(k, statement.as_bytes(), sig["sig"].as_str().unwrap_or("")).is_ok());
            if !ok {
                problems.push("the manifest's signature does not verify with the evidence key".into());
            }
            if ok { "valid" } else { "invalid" }
        }
    };
    let keys = src.join(KEYS_FILE).exists();
    if keys {
        match std::fs::read(src.join(KEYS_FILE)).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<SealedKeys>(&b)?)) {
            Ok(k) if k.format == 1 && k.kdf == "argon2id" => {}
            Ok(k) => problems.push(format!("{KEYS_FILE} uses format {} / {}, which this version cannot read", k.format, k.kdf)),
            Err(err) => problems.push(format!("{KEYS_FILE} is unreadable: {err:#}")),
        }
    }
    Ok(Verified {
        name,
        format: manifest.format,
        created_at_ms: manifest.created_at_ms,
        workbooks: manifest.workbooks.len() as u32,
        bytes: manifest.workbooks.iter().map(|w| w.bytes).sum(),
        keys,
        deep,
        content_id,
        signature: signature.to_string(),
        problems,
    })
}

/// `alephgrid backup verify PATH [--deep] [--json]`: PATH is one backup or a directory of
/// them (such as `.backups` or `--backup-dir`). Exits non-zero when any is damaged.
pub fn command(args: Vec<String>) -> Result<()> {
    let usage = "usage: alephgrid backup verify PATH [--deep] [--evidence-key FILE] [--json]\n  PATH: one backup (a directory with manifest.json) or a directory of backups\n  --deep: also open a copy of each workbook and check its revision\n  --evidence-key: the server's evidence.pub, to check each manifest's signature";
    let mut it = args.into_iter();
    if it.next().as_deref() != Some("verify") {
        bail!(usage);
    }
    let rest: Vec<String> = it.collect();
    let deep = rest.iter().any(|a| a == "--deep");
    let as_json = rest.iter().any(|a| a == "--json");
    let path = PathBuf::from(rest.iter().enumerate().find(|(i, a)| !a.starts_with("--") && (*i == 0 || rest[i - 1] != "--evidence-key")).map(|(_, a)| a).ok_or_else(|| anyhow::anyhow!(usage))?);
    let dirs: Vec<PathBuf> = if path.join("manifest.json").exists() {
        vec![path.clone()]
    } else {
        let mut names: Vec<PathBuf> = std::fs::read_dir(&path)
            .with_context(|| format!("reading {}", path.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("backup-")))
            .collect();
        names.sort();
        if names.is_empty() {
            bail!("{} is not a backup and holds none (backup-* directories)", path.display());
        }
        names
    };
    // `--evidence-key FILE`: the server's evidence.pub document, to check manifest signatures.
    let key: Option<serde_json::Value> = match rest.iter().position(|a| a == "--evidence-key").and_then(|i| rest.get(i + 1)) {
        Some(f) => Some(serde_json::from_slice(&std::fs::read(f).with_context(|| format!("reading {f}"))?).context("the evidence key is a JSON document (evidence.pub)")?),
        None => None,
    };
    let results: Vec<Verified> = dirs
        .iter()
        .map(|d| {
            verify_with(d, deep, key.as_ref()).unwrap_or_else(|e| Verified {
                name: d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                format: 0,
                created_at_ms: 0,
                workbooks: 0,
                bytes: 0,
                keys: false,
                deep,
                content_id: None,
                signature: "none".into(),
                problems: vec![format!("{e:#}")],
            })
        })
        .collect();
    let bad = results.iter().filter(|r| !r.ok()).count();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&results)?);
    } else {
        for r in &results {
            if r.ok() {
                println!("ok       {}: {}, {}{}{}{}{}", r.name, alephgrid_core::words::counted(r.workbooks as u64, "workbook"), alephgrid_core::words::counted(r.bytes, "byte"), if r.keys { ", keys sealed" } else { "" }, if r.deep { ", each opened" } else { "" }, r.content_id.as_deref().map(|c| format!(", content id {}", &c[..16])).unwrap_or_default(), if r.signature == "valid" { ", signed" } else { "" });
            } else {
                println!("DAMAGED  {}:", r.name);
                for p in &r.problems {
                    println!("         {p}");
                }
            }
        }
    }
    if bad > 0 {
        bail!("{bad} of {} failed verification", alephgrid_core::words::counted(results.len() as u64, "backup"));
    }
    Ok(())
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    /// SEC.01: a backup reads a workbook file's format and revision with the engine locked
    /// down, so a view stored in the file cannot read host files and SQL cannot turn access
    /// back on. What a backup needs (the format, a checkpoint) still works.
    #[test]
    fn backups_open_workbook_files_locked_down() {
        let dir = tempfile::tempdir().unwrap();
        let canary = dir.path().join("canary.txt");
        std::fs::write(&canary, "SECRET-CANARY").unwrap();
        let db = dir.path().join(DB_FILE);
        {
            let c = duckdb::Connection::open(&db).unwrap();
            c.execute_batch(&format!("CREATE VIEW peek AS SELECT content FROM read_text({});", alephgrid_core::sql::lit(&canary.to_string_lossy()))).unwrap();
            // Control: on a plain connection the view does read the file.
            let s: String = c.query_row("SELECT content FROM peek", [], |r| r.get(0)).unwrap();
            assert_eq!(s, "SECRET-CANARY");
        }
        let conn = open_db(&db).unwrap();
        let err = conn.query_row("SELECT content FROM peek", [], |r| r.get::<_, String>(0)).unwrap_err().to_string();
        assert!(err.to_lowercase().contains("disabled") || err.to_lowercase().contains("permission"), "{err}");
        assert!(conn.execute_batch("SET enable_external_access = true").is_err());
        assert_eq!(alephgrid_core::storage::format_of(&conn).unwrap(), 0);
        conn.execute_batch("CHECKPOINT;").unwrap();
    }

    #[test]
    fn intervals_parse_with_units_and_refuse_less_than_a_minute() {
        assert_eq!(parse_every("6h").unwrap().as_secs(), 6 * 3600);
        assert_eq!(parse_every("30m").unwrap().as_secs(), 1800);
        assert_eq!(parse_every("1d").unwrap().as_secs(), 86_400);
        assert_eq!(parse_every("120").unwrap().as_secs(), 120);
        assert!(parse_every("30s").is_err());
        assert!(parse_every("six hours").is_err());
        assert!(parse_every("2w").is_err());
    }

    #[test]
    fn a_damaged_backup_is_listed_with_what_is_wrong() {
        let dir = std::env::temp_dir().join(format!("alephgrid-verify-test-{}-{}", std::process::id(), alephgrid_core::storage::now_ms()));
        std::fs::create_dir_all(dir.join("abc123")).unwrap();
        std::fs::write(dir.join("control.duckdb"), b"control").unwrap();
        std::fs::write(dir.join("abc123").join(DB_FILE), b"data").unwrap();
        std::fs::write(dir.join("abc123").join(META_FILE), b"{}").unwrap();
        let manifest = BackupManifest {
            format: BACKUP_FORMAT,
            created_at_ms: 1,
            server_version: "test".into(),
            control_sha256: Some(sha256_file(&dir.join("control.duckdb")).unwrap()),
            workbooks: vec![BackupEntry { id: "abc123".into(), name: "w".into(), revision: 1, storage_format: 1, bytes: 4, sha256: "0".repeat(64) }],
            files: Vec::new(),
            content_id: None,
        };
        std::fs::write(dir.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let v = verify(&dir, false).unwrap();
        assert_eq!(v.problems.len(), 1, "{:?}", v.problems);
        assert!(v.problems[0].contains("damaged"));
        std::fs::write(dir.join("control.duckdb"), b"changed").unwrap();
        assert_eq!(verify(&dir, false).unwrap().problems.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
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
    /// The other signing keys (checkpoints, evidence, root): file name to hex.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    signing: std::collections::BTreeMap<String, String>,
}

/// The signing key files kept beside the receipt keys (docs/SECURITY.md, "Signing keys").
const SIGNING_FILES: [&str; 6] = ["log.key", "log.mldsa.key", "log.slhdsa.key", "evidence.key", "evidence.mldsa.key", "root.slhdsa.key"];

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
    let mut signing = std::collections::BTreeMap::new();
    for f in SIGNING_FILES {
        if let Some(hex) = read(f)? {
            signing.insert(f.to_string(), hex);
        }
    }
    let bundle = zeroize::Zeroizing::new(serde_json::to_vec(&KeyBundle { master: alephgrid_auth::hex(&master[..]), receipts, receipts_pq, signing })?);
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
    #[cfg(not(windows))]
    std::fs::write(&path, serde_json::to_vec_pretty(&sealed)?)?;
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(&path);
        std::io::Write::write_all(&mut alephgrid_auth::private::open_new(&std::fs::OpenOptions::new(), &path)?, &serde_json::to_vec_pretty(&sealed)?)?;
    }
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

fn keys_of(bundle: &KeyBundle) -> Result<BackedUpKeys> {
    let receipts = bundle.receipts.as_ref().map(|r| alephgrid_auth::unhex(r).map(zeroize::Zeroizing::new).context("receipt key")).transpose()?;
    let receipts_pq = bundle.receipts_pq.as_ref().map(|r| alephgrid_auth::unhex(r).map(zeroize::Zeroizing::new).context("post-quantum receipt key")).transpose()?;
    Ok((zeroize::Zeroizing::new(bundle.master.clone()), receipts, receipts_pq))
}

/// The key bundle in a backup's `keys.sealed`, opened with `passphrase`.
fn read_bundle(src: &Path, passphrase: &str) -> Result<KeyBundle> {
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
    data.iter_mut().for_each(|b| *b = 0);
    Ok(bundle)
}

/// Restore a backup and, when it holds `keys.sealed` and a passphrase is given, its keys:
/// the restored control database is opened under the backed-up master key, and the keys are
/// written to `<data dir>/.control/keys/` (unless the server is told to use another key).
pub fn restore_with_keys(src: &Path, data_dir: &Path, key: &alephgrid_auth::KeySource, passphrase: Option<&str>) -> Result<BackupManifest> {
    let Some(passphrase) = passphrase.filter(|_| src.join(KEYS_FILE).exists()) else {
        return restore_keyed(src, data_dir, key);
    };
    let bundle = read_bundle(src, passphrase)?;
    let (master, receipts, receipts_pq) = keys_of(&bundle)?;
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
        std::io::Write::write_all(&mut alephgrid_auth::private::open_new(&o, &path)?, bytes)?;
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
    for (f, hex) in bundle.signing.iter().filter(|(f, _)| SIGNING_FILES.contains(&f.as_str())) {
        write(f, &zeroize::Zeroizing::new(alephgrid_auth::unhex(hex).with_context(|| format!("signing key {f}"))?))?;
    }
    Ok(manifest)
}
