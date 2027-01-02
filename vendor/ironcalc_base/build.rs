// At build time, we grab the release version from the git tag.
// This is used by INFO("release")
use std::process::Command;

fn run_git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    // Alephgrid: this copy lies below the root of its repository, so ask git where `HEAD` is.
    // Cargo runs the script again on every build when a path it watches does not exist.
    //
    // Only `HEAD` is watched. `refs` and `packed-refs` are shared by every worktree of a
    // repository, so watching them built the engine, and all that uses it, again after any
    // commit, fetch or tag anywhere. `HEAD` changes when another branch or commit is checked out.
    // A new commit on the same branch does not run the script again, so `INFO("release")` can
    // name the commit before it until the next full build. A release is built from a fresh
    // checkout of its tag and is exact.
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(path) = run_git(&["rev-parse", "--git-path", "HEAD"]) {
        if std::path::Path::new(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    // Prefer exact tag
    let version = run_git(&["describe", "--tags", "--exact-match"])
        .or_else(|| run_git(&["describe", "--tags", "--dirty", "--always"]))
        .unwrap_or_else(|| "unknown".into());

    println!("cargo:rustc-env=GIT_VERSION={}", version);
}
