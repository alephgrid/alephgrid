//! The Python runtime and its isolated workers (phase 8, docs/PYTHON_FUNCTIONS.md).
//!
//! * A **runtime** is a directory with `runtime.json` (made by [`create::create`]): the
//!   interpreter to run, the paths it must read, its packages and their hashes. Its id is a
//!   hash of that manifest; function versions record it.
//! * A **worker** is one process per batch, started under an OS sandbox ([`Isolation`]) with
//!   a cleared environment in a private, empty directory: it reads only the runtime and that
//!   directory, writes nowhere, has no network and cannot start processes. Wall time, CPU,
//!   memory and output are limited; a watchdog kills it when one is passed or the job is
//!   cancelled.
//! * At most `workers` run at once on the server ([`Slots`]).

pub mod create;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use alephgrid_core::external::{CallResult, FunctionRuntime, RuntimeIdentity, WorkerFailure, WorkerFailureKind, WorkerJob};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Why a Windows server refuses a Python runtime.
pub const NOT_ON_WINDOWS: &str = "Python functions are not available on Windows yet: their workers have no sandbox there. Run Alephgrid on macOS, Linux, WSL or Docker to use them";

pub const MANIFEST: &str = "runtime.json";
const RUNNER: &str = include_str!("runner.py");

/// `runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// `3.12.9`.
    pub python: String,
    pub implementation: String,
    pub platform: String,
    /// The interpreter binary, run directly (no launcher that would start another process).
    pub executable: PathBuf,
    /// Everything the interpreter reads: its prefix, libraries it links, the packages.
    pub read_paths: Vec<PathBuf>,
    /// Added to `sys.path` (the installed packages).
    pub site_packages: Vec<PathBuf>,
    pub packages: Vec<Package>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// SHA-256 of the wheel it was installed from.
    pub sha256: String,
}

impl Manifest {
    /// `py-` and 16 hex digits of the SHA-256 of the canonical manifest.
    pub fn id(&self) -> String {
        let digest = Sha256::digest(serde_json::to_vec(self).expect("serializable"));
        format!("py-{}", crate::runtime::hex(&digest[..8]))
    }

    pub fn load(dir: &Path) -> Result<Manifest> {
        let path = dir.join(MANIFEST);
        if !path.exists() {
            bail!("{} is not a Python runtime (no {MANIFEST}); make one with `alephgrid python-runtime create`", dir.display());
        }
        let m: Manifest = serde_json::from_slice(&std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?)
            .with_context(|| format!("{} is not a runtime manifest", path.display()))?;
        if m.format != 1 {
            bail!("{} has format {}; this server reads format 1", path.display(), m.format);
        }
        Ok(m)
    }
}

pub fn write_manifest(dir: &Path, m: &Manifest) -> Result<()> {
    crate::runtime::write_durably(&dir.join(MANIFEST), &serde_json::to_vec_pretty(m)?)
}

/// How workers are kept from the rest of the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Isolation {
    /// macOS Seatbelt (`sandbox-exec`) with a deny-by-default profile.
    Seatbelt,
    /// Linux bubblewrap: new namespaces (no network), read-only binds, an empty read-only /tmp,
    /// and a seccomp filter (installed by the runner) refusing new programs and processes.
    Bubblewrap(PathBuf),
    /// No OS sandbox: allowed only when asked for (`--python-isolation none`, local mode).
    None,
}

impl Isolation {
    /// The sandbox this host offers, if any.
    pub fn detect() -> Option<Isolation> {
        if cfg!(target_os = "macos") && Path::new("/usr/bin/sandbox-exec").exists() {
            return Some(Isolation::Seatbelt);
        }
        if cfg!(target_os = "linux") {
            for dir in ["/usr/bin", "/bin", "/usr/local/bin"] {
                let p = Path::new(dir).join("bwrap");
                if p.exists() {
                    return Some(Isolation::Bubblewrap(p));
                }
            }
        }
        None
    }

    pub fn name(&self) -> &'static str {
        match self {
            Isolation::Seatbelt => "seatbelt",
            Isolation::Bubblewrap(_) => "bubblewrap",
            Isolation::None => "none",
        }
    }
}

/// Limits of one worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct Limits {
    pub timeout_ms: u64,
    pub cpu_ms: u64,
    pub memory_bytes: u64,
    pub output_bytes: u64,
    /// Workers running at once on the server.
    pub workers: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { timeout_ms: 30_000, cpu_ms: 30_000, memory_bytes: 512 << 20, output_bytes: 16 << 20, workers: 2 }
    }
}

/// Worker places, taken in turn.
struct Slots {
    free: Mutex<u64>,
    cv: Condvar,
}

impl Slots {
    fn acquire(&self, cancel: &AtomicBool) -> std::result::Result<SlotGuard<'_>, WorkerFailure> {
        let mut free = self.free.lock().unwrap();
        while *free == 0 {
            if cancel.load(Ordering::SeqCst) {
                return Err(WorkerFailure { kind: WorkerFailureKind::Cancelled, message: "cancelled".into() });
            }
            free = self.cv.wait_timeout(free, Duration::from_millis(50)).unwrap().0;
        }
        *free -= 1;
        Ok(SlotGuard(self))
    }
}

struct SlotGuard<'a>(&'a Slots);

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.cv.notify_one();
    }
}

pub struct PythonRuntime {
    pub dir: PathBuf,
    pub manifest: Manifest,
    id: String,
    pub isolation: Isolation,
    pub limits: Limits,
    /// Where workers' private directories are made.
    scratch: PathBuf,
    slots: Slots,
    /// Workers started (for tests and status).
    pub started: AtomicU64,
}

/// In a child between fork and exec: mark every descriptor above 2 close-on-exec. The engine
/// opens the files it reads (a running import's, of any workbook) without that mark, and a
/// worker must not get them. Marked, not closed: the parent learns of a failed exec through one.
/// Only async-signal-safe calls.
#[cfg(unix)]
unsafe fn keep_only_stdio() {
    // One call for all of them (Linux 5.11).
    #[cfg(target_os = "linux")]
    if libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC) == 0 {
        return;
    }
    #[cfg(target_os = "macos")]
    let top = libc::getdtablesize();
    #[cfg(not(target_os = "macos"))]
    let top = libc::sysconf(libc::_SC_OPEN_MAX).clamp(256, 1 << 20) as libc::c_int;
    for fd in 3..top {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags != -1 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

fn failure(kind: WorkerFailureKind, message: impl Into<String>) -> WorkerFailure {
    WorkerFailure { kind, message: message.into() }
}

impl PythonRuntime {
    /// Load the runtime in `dir`, with `isolation` (None: the host's sandbox), and check
    /// that a worker starts and reports the manifest's Python version.
    pub fn load(dir: &Path, isolation: Option<Isolation>, limits: Limits, scratch: &Path) -> Result<PythonRuntime> {
        if cfg!(windows) {
            bail!(NOT_ON_WINDOWS);
        }
        let manifest = Manifest::load(dir)?;
        let isolation = match isolation {
            Some(i) => i,
            None => Isolation::detect().ok_or_else(|| {
                anyhow::anyhow!("no sandbox is available for Python workers (sandbox-exec on macOS, bwrap on Linux); install one, or turn Python functions off")
            })?,
        };
        std::fs::create_dir_all(scratch)?;
        let rt = PythonRuntime {
            dir: dir.to_path_buf(),
            id: manifest.id(),
            manifest,
            isolation,
            limits,
            scratch: scratch.to_path_buf(),
            slots: Slots { free: Mutex::new(limits.workers.max(1)), cv: Condvar::new() },
            started: AtomicU64::new(0),
        };
        rt.self_test()?;
        Ok(rt)
    }

    fn self_test(&self) -> Result<()> {
        let job = WorkerJob {
            function: "VERSION".into(),
            version: 0,
            source: "import sys\ndef version(x):\n    return '%d.%d.%d' % sys.version_info[:3]\n".into(),
            entry: "version".into(),
            arguments: vec!["x".into()],
            returns: alephgrid_core::external::ResultType::Text,
            context: alephgrid_core::external::CallContext::Sheet,
            calls: vec![vec![alephgrid_core::external::WorkerValue::Null]],
        };
        let out = self.run(&job, &AtomicBool::new(false)).map_err(|e| anyhow::anyhow!("the Python runtime in {} does not start: {e}", self.dir.display()))?;
        match out.first() {
            Some(CallResult::Text(v)) if *v == self.manifest.python => Ok(()),
            other => bail!("the Python runtime in {} reports {other:?}, its manifest says Python {}", self.dir.display(), self.manifest.python),
        }
    }

    /// The command that starts a worker in `work` under the sandbox.
    fn command(&self, work: &Path) -> Result<Command> {
        let exe = &self.manifest.executable;
        let script = work.join("runner.py");
        let python_args = ["-I", "-S", "-B", "-u"];
        let mut cmd = match &self.isolation {
            Isolation::Seatbelt => {
                let profile = work.join("sandbox.sb");
                std::fs::write(&profile, seatbelt_profile(&self.manifest, work))?;
                let mut c = Command::new("/usr/bin/sandbox-exec");
                c.arg("-f").arg(&profile).arg(exe).args(python_args).arg(&script);
                c
            }
            Isolation::Bubblewrap(bwrap) => {
                let mut c = Command::new(bwrap);
                // No `--new-session`: the worker gets its own session before bwrap starts
                // (`setsid` below), which detaches it from any terminal just the same and keeps
                // every process of the sandbox in one process group that a kill can reach.
                c.args(["--unshare-all", "--die-with-parent", "--cap-drop", "ALL", "--clearenv"]);
                // An empty /tmp first: the binds below may lie under /tmp (a runtime kept there)
                // and must stay visible, so they are mounted inside it, not hidden by it.
                c.args(["--tmpfs", "/tmp"]);
                for dir in ["/usr", "/lib", "/lib64", "/bin", "/etc/ld.so.cache"] {
                    if Path::new(dir).exists() {
                        c.arg("--ro-bind").arg(dir).arg(dir);
                    }
                }
                for p in self.manifest.read_paths.iter().chain(std::iter::once(exe)) {
                    c.arg("--ro-bind").arg(p).arg(p);
                }
                c.arg("--ro-bind").arg(work).arg("/work");
                // Workers have no files (docs/PYTHON_FUNCTIONS.md): /tmp is read-only too, as
                // on macOS, where the profile denies every write.
                c.args(["--remount-ro", "/tmp", "--proc", "/proc", "--dev", "/dev", "--chdir", "/work"]);
                // The runner installs a seccomp filter before any function code: no programs
                // and no processes (threads only), as macOS's profile allows (8.03).
                c.arg(exe).args(python_args).arg("/work/runner.py").arg("--forbid-processes");
                c
            }
            Isolation::None => {
                let mut c = Command::new(exe);
                c.args(python_args).arg(&script);
                c
            }
        };
        cmd.env_clear().current_dir(work).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        let limits = self.limits;
        // SAFETY: only async-signal-safe calls (setsid, setrlimit) between fork and exec.
        #[cfg(unix)]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(move || {
                // A new session and process group, led by the worker, with no controlling
                // terminal (so no keystrokes can be pushed into one). Everything the worker
                // starts, including the processes inside bwrap's namespaces, stays in this
                // group, and `kill_worker` ends them all.
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                keep_only_stdio();
                let set_both = |resource, soft: u64, hard: u64| {
                    let lim = libc::rlimit { rlim_cur: soft as libc::rlim_t, rlim_max: hard as libc::rlim_t };
                    libc::setrlimit(resource, &lim);
                };
                let set = |resource, value: u64| set_both(resource, value, value);
                // The CPU limit backs up the wall-clock watchdog below. With soft and hard equal,
                // Linux sends SIGKILL right as the limit is reached, which for a busy loop is the
                // same moment the watchdog's timeout falls due, so the kill read as a crash. A
                // second of headroom lets the watchdog answer first, and a hard limit above the
                // soft one makes the kernel send SIGXCPU (recognised below) before SIGKILL.
                let cpu = limits.cpu_ms.div_ceil(1000).max(1) + 1;
                set_both(libc::RLIMIT_CPU, cpu, cpu + 1);
                set(libc::RLIMIT_CORE, 0);
                set(libc::RLIMIT_NOFILE, 256);
                // Enforced by Linux; macOS ignores it, and the watchdog samples instead.
                #[cfg(target_os = "linux")]
                set(libc::RLIMIT_AS, limits.memory_bytes.saturating_add(256 << 20));
                Ok(())
            });
        }
        Ok(cmd)
    }

    /// Run one worker on `input`; its stdout, within the limits.
    fn run_worker(&self, input: Vec<u8>, cancel: &AtomicBool) -> std::result::Result<Vec<u8>, WorkerFailure> {
        let _slot = self.slots.acquire(cancel)?;
        let work = private_dir(&self.scratch).map_err(|e| failure(WorkerFailureKind::Unavailable, format!("{e:#}")))?;
        let _cleanup = RemoveOnDrop(work.clone());
        std::fs::write(work.join("runner.py"), RUNNER).map_err(|e| failure(WorkerFailureKind::Unavailable, e.to_string()))?;
        let mut cmd = self.command(&work).map_err(|e| failure(WorkerFailureKind::Unavailable, format!("{e:#}")))?;
        let mut child = cmd.spawn().map_err(|e| failure(WorkerFailureKind::Unavailable, format!("could not start a Python worker: {e}")))?;
        self.started.fetch_add(1, Ordering::Relaxed);
        let pid = child.id() as i32;
        let mut stdin = child.stdin.take().expect("piped");
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let max = self.limits.output_bytes;
        let over = Arc::new(AtomicBool::new(false));
        let mut stdout = child.stdout.take().expect("piped");
        let over2 = over.clone();
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() as u64 + n as u64 > max {
                            over2.store(true, Ordering::SeqCst);
                            break;
                        }
                        out.extend_from_slice(&buf[..n]);
                    }
                }
            }
            out
        });
        let mut stderr = child.stderr.take().expect("piped");
        let errors = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut out);
            // Drain the rest so the worker never blocks on a full pipe.
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            out
        });
        let started = Instant::now();
        let timeout = Duration::from_millis(self.limits.timeout_ms);
        let mut killed: Option<WorkerFailure> = None;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {}
                Err(_) => break None,
            }
            let reason = if cancel.load(Ordering::SeqCst) {
                Some(failure(WorkerFailureKind::Cancelled, "cancelled"))
            } else if started.elapsed() > timeout {
                Some(failure(WorkerFailureKind::Timeout, format!("the function ran for more than {} s", timeout.as_secs_f64())))
            } else if over.load(Ordering::SeqCst) {
                Some(failure(WorkerFailureKind::Output, format!("the function wrote more than {} bytes of results", max)))
            } else if resident(pid).is_some_and(|r| r > self.limits.memory_bytes) {
                Some(failure(WorkerFailureKind::Memory, format!("the function used more than {} MiB of memory", self.limits.memory_bytes >> 20)))
            } else {
                None
            };
            if let Some(r) = reason {
                kill_worker(&mut child);
                killed = Some(r);
                break child.wait().ok();
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = writer.join();
        let out = reader.join().unwrap_or_default();
        let err = errors.join().unwrap_or_default();
        if let Some(k) = killed {
            return Err(k);
        }
        if over.load(Ordering::SeqCst) {
            return Err(failure(WorkerFailureKind::Output, format!("the function wrote more than {max} bytes of results")));
        }
        match status {
            Some(s) if s.success() => Ok(out),
            Some(s) => {
                if cpu_limit_hit(&s) {
                    return Err(failure(WorkerFailureKind::Timeout, format!("the function used more than {} s of CPU", (self.limits.cpu_ms.div_ceil(1000).max(1) + 1) as f64)));
                }
                let text = String::from_utf8_lossy(&err);
                let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                Err(failure(WorkerFailureKind::Crashed, format!("the Python worker stopped ({s}){}", if last.is_empty() { String::new() } else { format!(": {last}") })))
            }
            None => Err(failure(WorkerFailureKind::Crashed, "the Python worker could not be waited for")),
        }
    }
}

impl FunctionRuntime for PythonRuntime {
    fn identity(&self) -> RuntimeIdentity {
        RuntimeIdentity {
            kind: "python".into(),
            id: self.id.clone(),
            version: self.manifest.python.clone(),
            packages: self.manifest.packages.iter().map(|p| format!("{}=={}", p.name, p.version)).collect(),
        }
    }

    fn parallelism(&self) -> usize {
        self.limits.workers.max(1) as usize
    }

    fn run(&self, job: &WorkerJob, cancel: &AtomicBool) -> std::result::Result<Vec<CallResult>, WorkerFailure> {
        if job.calls.is_empty() {
            return Ok(vec![]);
        }
        let site: Vec<String> = self.manifest.site_packages.iter().map(|p| p.to_string_lossy().to_string()).collect();
        let input = serde_json::to_vec(&serde_json::json!({
            "source": job.source,
            "entry": job.entry,
            "returns": job.returns,
            "context": job.context,
            "site": site,
            "calls": job.calls,
        }))
        .map_err(|e| failure(WorkerFailureKind::Crashed, e.to_string()))?;
        let out = self.run_worker(input, cancel)?;
        #[derive(Deserialize)]
        struct Reply {
            results: Vec<CallResult>,
        }
        let line = out.split(|b| *b == b'\n').find(|l| !l.is_empty()).unwrap_or(&[]);
        let reply: Reply = serde_json::from_slice(line).map_err(|e| failure(WorkerFailureKind::Crashed, format!("the Python worker answered something else: {e}")))?;
        if reply.results.len() != job.calls.len() {
            return Err(failure(WorkerFailureKind::Crashed, format!("the Python worker answered {} results for {} calls", reply.results.len(), job.calls.len())));
        }
        Ok(reply.results)
    }
}

/// A new directory only this process can enter.
fn private_dir(root: &Path) -> Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = root.join(format!("w{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    #[cfg_attr(windows, allow(unused_mut))]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    alephgrid_auth::private::create_dir(&b, &dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(std::fs::canonicalize(&dir)?)
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Resident memory of `pid` (and, on Linux, the processes under it).
#[cfg(target_os = "macos")]
fn resident(pid: i32) -> Option<u64> {
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info`.
    unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, &mut info as *mut _ as *mut libc::c_void, size);
        (n == size).then_some(info.pti_resident_size)
    }
}

#[cfg(target_os = "linux")]
fn resident(pid: i32) -> Option<u64> {
    fn one(pid: i32) -> u64 {
        let pages: u64 = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok().and_then(|s| s.split_whitespace().nth(1)?.parse().ok()).unwrap_or(0);
        // SAFETY: sysconf has no preconditions.
        pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64
    }
    fn tree(pid: i32, depth: u32) -> u64 {
        let mut total = one(pid);
        if depth < 4 {
            if let Ok(children) = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                for c in children.split_whitespace().filter_map(|c| c.parse().ok()) {
                    total += tree(c, depth + 1);
                }
            }
        }
        total
    }
    Some(tree(pid, 0))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn resident(_pid: i32) -> Option<u64> {
    None
}

/// The deny-by-default Seatbelt profile of a worker: read the runtime and `work`, write
/// nothing, no network, run only the interpreter.
fn seatbelt_profile(m: &Manifest, work: &Path) -> String {
    let q = |p: &Path| format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""));
    let mut reads: Vec<PathBuf> = m.read_paths.clone();
    reads.push(work.to_path_buf());
    for system in ["/System/Library", "/usr/lib", "/private/var/db/dyld"] {
        reads.push(PathBuf::from(system));
    }
    // Directories above what it reads may be looked up (stat), not read.
    let mut ancestors = std::collections::BTreeSet::new();
    for p in reads.iter().chain(std::iter::once(&m.executable)) {
        let mut cur = p.parent();
        while let Some(a) = cur {
            ancestors.insert(a.to_path_buf());
            cur = a.parent();
        }
    }
    let read_rules: Vec<String> = reads.iter().map(|p| format!("(subpath {})", q(p))).collect();
    let meta_rules: Vec<String> = ancestors.iter().map(|p| format!("(literal {})", q(p))).collect();
    format!(
        "(version 1)
(deny default)
(allow sysctl-read)
(allow process-exec (literal {exe}))
(allow file-read* (literal \"/\") (literal \"/dev/null\") (literal \"/dev/urandom\") (literal \"/dev/random\") {reads})
(allow file-read-metadata {meta})
(allow file-write* (literal \"/dev/null\"))
",
        exe = q(&m.executable),
        reads = read_rules.join(" "),
        meta = meta_rules.join(" "),
    )
}

/// End a worker and everything it started: its whole process group (see `setsid` in
/// `command`). Killing only the first process is not enough under bwrap: the sandboxed Python
/// can outlive it (it was found still running, and holding the output pipe open, until its CPU
/// limit 30 s later), which delayed a cancelled call's reply by as long.
fn kill_worker(child: &mut std::process::Child) {
    #[cfg(unix)]
    let pid = child.id() as libc::pid_t;
    // SAFETY: signals the worker's own process group; `pid` leads it, and it has not been
    // waited for yet, so the id cannot have been reused.
    #[cfg(unix)]
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = child.kill();
}

/// Whether the worker was stopped by its CPU-time limit: SIGXCPU directly, or through the
/// sandbox wrapper, which exits with 128 + the signal number.
#[cfg(unix)]
fn cpu_limit_hit(s: &std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    s.signal() == Some(libc::SIGXCPU) || s.code() == Some(128 + libc::SIGXCPU)
}

#[cfg(not(unix))]
fn cpu_limit_hit(_: &std::process::ExitStatus) -> bool {
    false
}

#[cfg(all(test, unix))]
mod cpu_limit_tests {
    #[test]
    fn the_cpu_limit_is_recognised_directly_and_through_the_sandbox() {
        use std::os::unix::process::ExitStatusExt;
        assert!(super::cpu_limit_hit(&std::process::ExitStatus::from_raw(libc::SIGXCPU)));
        assert!(super::cpu_limit_hit(&std::process::ExitStatus::from_raw((128 + libc::SIGXCPU) << 8)));
        assert!(!super::cpu_limit_hit(&std::process::ExitStatus::from_raw(1 << 8)));
        assert!(!super::cpu_limit_hit(&std::process::ExitStatus::from_raw((128 + libc::SIGKILL) << 8)));
        assert!(!super::cpu_limit_hit(&std::process::ExitStatus::from_raw(libc::SIGKILL)));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    #[test]
    fn a_python_runtime_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for isolation in [None, Some(super::Isolation::None)] {
            let e = super::PythonRuntime::load(dir.path(), isolation, super::Limits::default(), dir.path()).err().unwrap();
            assert_eq!(e.to_string(), super::NOT_ON_WINDOWS);
        }
    }
}

#[cfg(all(test, unix))]
mod descriptor_tests {
    /// A worker gets no file the server has open, however it was opened. Without
    /// `keep_only_stdio` the shell below reads the file.
    #[test]
    fn a_worker_inherits_no_open_file() {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other-space.csv");
        std::fs::write(&path, "secret\n").unwrap();
        // As DuckDB opens a file it only reads: without the close-on-exec mark.
        let file = std::fs::File::open(&path).unwrap();
        let fd = file.as_raw_fd();
        unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
        let run = |keep: bool| {
            let mut c = std::process::Command::new("/bin/sh");
            c.arg("-c").arg(format!("cat /dev/fd/{fd} 2>/dev/null; echo done"));
            if keep {
                unsafe {
                    c.pre_exec(|| {
                        super::keep_only_stdio();
                        Ok(())
                    })
                };
            }
            String::from_utf8(c.output().unwrap().stdout).unwrap()
        };
        assert_eq!(run(true), "done\n");
        assert_eq!(run(false), "secret\ndone\n", "the test's file can be inherited");
    }
}
