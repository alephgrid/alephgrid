# Releasing

A release is built, tested and packaged by CircleCI from a version tag, waits in CircleCI
for a maintainer's approval, and only then becomes public. Nothing runs on a push. The last
release is 0.5.1.

| Channel | What users run | Built by |
|---|---|---|
| GitHub Releases | download `alephgrid-VERSION-TARGET.tar.gz`, `.zip` for Windows (+ `SHA256SUMS`, SBOMs), or run `tools/install.sh` or `tools/install.ps1` | `release-linux-*`, `release-macos`, `release-windows`, `release-sbom` |
| Docker | `docker run -p 7878:7878 ghcr.io/alephgrid/alephgrid` | `release-docker` (`Dockerfile.release`, from the tested binaries) |
| npm (also pnpm, yarn, bun) | `npx alephgrid` · `npm i -g alephgrid` | `release-npm` (`tools/release/npm.mjs`) |
| PyPI (also pipx, uv) | `uvx alephgrid` · `pipx install alephgrid` · `pip install alephgrid` | `release-pypi` (`tools/release/pypi.py`) |
| Homebrew (once the tap exists) | `brew install alephgrid/tap/alephgrid` | by hand after the release (`tools/release/homebrew.sh`, see "Homebrew") |

Every archive, image, npm package and wheel holding the binary carries `LICENSE`, `NOTICE` and
`THIRD-PARTY-NOTICES.md` (written by `tools/licenses.py`; the image keeps them in
`/usr/share/doc/alephgrid/`). Archives and SBOMs are checksummed but **not yet signed**:
signatures (for example Sigstore/cosign for the image and the archives) are deferred.

Targets: Linux x86_64 and arm64 (built on Debian 11, so they need glibc 2.31 or newer: Debian
11+, Ubuntu 20.04+, RHEL 9), macOS Apple silicon and Intel (macOS 11+), Windows x86_64 (tested
on Windows Server 2022). macOS binaries are not yet signed or notarized: the first run
needs right-click → Open (or `xattr -d com.apple.quarantine alephgrid`).
The Windows program is not code-signed either; what people see is in
[OPERATIONS.md](OPERATIONS.md#windows).

The Windows program holds the C++ runtime (`-C target-feature=+crt-static`, set in the
`release-windows` job), because many machines do not have it. `tools/release/pypi.py` refuses a program
that would need it.

PyPI gets wheels only, no source distribution: building from source needs Rust, Node and
several minutes of DuckDB compilation, which an installer should not start. Each wheel holds the
binary as an installed script, so pip, pipx and uv put `alephgrid` on the PATH.
`tools/release/pypi.py` tags each wheel from its binary, never below the build baseline:
`manylinux_2_31_x86_64` / `manylinux_2_31_aarch64` (pip 20.3 or newer) and `macosx_11_0_arm64` /
`macosx_11_0_x86_64`, `win_amd64`, and refuses a Linux binary that links a library outside the manylinux set.
PyPI accepts files up to 100 MB by default; a larger wheel needs a limit increase from PyPI first.

## Once: accounts and secrets

1. **npm:** the packages are unscoped, so no npm organization is needed: `alephgrid` (the
   launcher) and one binary package per platform, `alephgrid-linux-x64`, `alephgrid-linux-arm64`,
   `alephgrid-darwin-arm64`, `alephgrid-darwin-x64` and `alephgrid-win32-x64`. They are owned by a maintainer's npm
   account (two-factor authentication is required to publish) and can be shared with the
   `alephgridhq` organization's teams. The names were claimed on 7 November 2026 with `0.0.0`
   placeholders, except `alephgrid-win32-x64`. **Before the first release with a Windows build,**
   claim that name the same way and add it to the token. Without it `release-npm` stops at that
   package, before the launcher. Create a granular access token with read and write on those six packages,
   no organization access, and "bypass two-factor authentication" (CI cannot answer a 2FA
   prompt). npm restricts tokens that bypass 2FA: direct publishing with them stops in
   January 2027, so before then the npm job must move to npm trusted publishing or another
   supported flow (open item).
2. **GitHub:** a token for the release and the image: a classic personal access token with
   `repo` and `write:packages` (GitHub Container Registry does not take fine-grained tokens).
3. **PyPI:** create a PyPI account for the project (2FA is required) and an API token. PyPI's
   trusted publishing (tokenless OIDC) supports GitHub Actions, GitLab CI/CD, Google Cloud and
   ActiveState, not CircleCI (checked 7 November 2026), so the release uses a token. A token
   scoped to one project can only be made once the project exists, and the project is created
   by its first upload: for the first release use an account-wide token, then replace it with a
   token scoped to `alephgrid` and revoke the first one. PyPI cannot reserve a name without an
   upload; `alephgrid` was free on 7 November 2026.
4. **CircleCI:** Organization settings → Contexts → create a context named **`release`** with
   `GITHUB_TOKEN`, `GITHUB_USER` (the token's GitHub username), `NPM_TOKEN` and `PYPI_TOKEN`.
   Restrict it as the next section says before adding the tokens.
5. After the first image is pushed, make the package public: GitHub → alephgrid → Packages →
   alephgrid → Package settings → Change visibility → Public.

## Once: who can release

The release jobs, their tag filters and the approval step are all written in
`.circleci/config.yml`, and CircleCI reads that file from the branch or tag being built. Whoever
can push a branch can change the file and name the `release` context in a job of their own. So the
file cannot protect the tokens. These settings do, and only the owner can make them:

1. **CircleCI → Organization settings → Contexts → `release` → Security groups:** remove "All
   members" and add one group that holds only the maintainers. CircleCI then gives the tokens only
   to a pipeline that a member of the group started, and after `approve-publish` only if a member
   approved it. (Groups are GitHub teams, for organizations connected through GitHub OAuth. A
   changed team can take hours to arrive: use *Refresh Permissions*.)
2. **The same context → Expression restrictions:** add
   `pipeline.git.tag starts-with "v" and not job.ssh.enabled`. A pipeline of a branch then gets no
   tokens, whoever starts it, and neither does a job re-run with SSH.
3. **GitHub → Settings → Rules → Rulesets → New tag ruleset**, target `refs/tags/v*`: restrict
   creations, updates and deletions, with only the maintainers in the bypass list.
4. **GitHub → Settings → Rules → a branch ruleset on `main`:** require a pull request with a
   review, and no force pushes. Require a code owner's review for `.circleci/` and
   `tools/release/`.
5. **CircleCI → Project settings → Advanced:** *Pass secrets to builds from forked pull requests*
   off.
6. **Who can start pipelines:** everyone with write access to the GitHub repository, and every
   holder of a CircleCI token of such a person or of the project. Keep both lists to people who
   need them, and delete project API tokens nobody uses.

Check it once: start a pipeline on a branch as somebody outside the group, with a job that names
the `release` context. The workflow must end as "Unauthorized". Check again when a maintainer leaves.

In the repository, `release-check` stops a release whose tag is not on `main`. It catches
mistakes; it is read from the tag, so it does not replace the settings.

## Each release

1. On `main`, set the version in `Cargo.toml` (`[workspace.package] version`) and rename the
   changelog's "Unreleased" heading to `## X.Y.Z - YYYY-MM-DD`. Run
   `python3 tools/licenses.py` so `NOTICE` and `THIRD-PARTY-NOTICES.md` match the locked
   dependencies (the check's clippy job fails when they do not). Merge that pull request.
2. Run the check: `tools/ci.sh check main`. It must be green.
3. Tag and push the tag (tags are public):

   ```bash
   git switch main && git pull
   git tag -a vX.Y.Z -m "Alephgrid X.Y.Z" && git push origin vX.Y.Z
   ```

4. Start the release: `tools/ci.sh release vX.Y.Z`. CircleCI:
   * checks that the tag, `Cargo.toml` and the changelog agree, and that the tagged commit is on
     `main`;
   * builds the five binaries (DuckDB is compiled from source), runs a smoke
     test on each native build (start, version, embedded UI, create a workbook, import a CSV)
     and packages them with checksums;
   * builds for Windows in two jobs, because an uncached build takes longer than the hour a job may
     last: `release-windows-duckdb` compiles DuckDB, `release-windows` the rest (measured without a
     cache on 25 December 2026: 40 and 35 minutes);
   * on Windows, also runs every Rust suite (`windows-compile`, then `windows`) and installs the npm
     package, the wheel and the zip (with `tools/install.ps1`) from the built files, on another
     machine (`release-windows-install`);
   * writes CycloneDX SBOMs (`release-sbom`): `alephgrid-VERSION-TARGET.cdx.json` for the Rust
     crates linked into each binary (cargo-cyclonedx, pinned) and `alephgrid-VERSION-web.cdx.json`
     for the web bundle (`npm sbom` production dependencies, none today, plus vite's
     module-preload helper and the font files, added by `tools/release/web_sbom.mjs`). The
     C/C++ libraries inside DuckDB are not in cargo's graph; they are listed in
     `THIRD-PARTY-NOTICES.md`;
   * creates a **draft** GitHub release with the archives, the SBOMs and `SHA256SUMS` (drafts
     are visible only to maintainers);
   * stops at **`approve-publish`**.
5. Check the draft on GitHub → Releases: notes, files, sizes. Download one archive and run it.
6. In CircleCI, approve `approve-publish`. Then, in parallel: the release is published, the
   image `ghcr.io/alephgrid/alephgrid:X.Y.Z` and `:latest` is pushed for amd64 and arm64, and
   the npm packages are published (the platform packages first; then the job waits, up to 15
   minutes, until npm serves all of them; then `alephgrid`; already published versions are
   skipped, so the step can be re-run), and the five wheels are
   uploaded to PyPI (a wheel already there with the same bytes is skipped; any other file under
   that name stops the job). PyPI versions follow PEP 440: `X.Y.Z` stays `X.Y.Z`, `X.Y.Z-rc.N`
   becomes `X.Y.ZrcN`.
7. Check: `npx alephgrid@X.Y.Z --version`, `uvx alephgrid@X.Y.Z --version`,
   `docker run --rm ghcr.io/alephgrid/alephgrid:X.Y.Z --version`. On Windows, also the
   `tools/install.ps1` line from [OPERATIONS.md](OPERATIONS.md#windows).

If a build fails before approval, fix it on `main`, move the tag only if nothing was published
(`git tag -d vX.Y.Z && git push --delete origin vX.Y.Z`, then tag again), and re-run step 4: the
draft is replaced. Once published, a version is never replaced: release X.Y.Z+1.

## The Windows part alone

`tools/ci.sh windows-release my-branch` runs the Windows part of a release on a branch: release build,
smoke tests, zip, SBOM, the artifact check, and installing each package from the built files. It
publishes nothing and uses no secrets. Run it after a change to the packaging or to the dependencies.
Unlike a release, it keeps a cache of the build.

## Homebrew

The formula installs the release's own archives, so nothing is built. Its source is
`packaging/homebrew/`, which has the layout of the tap repository `alephgrid/homebrew-tap`:
`README.md` and `Formula/alephgrid.rb`. The tap does not exist yet; a maintainer creates it.

After a stable release is public (step 6), on a branch from `main`:

```bash
v=X.Y.Z
curl -fsSL -o /tmp/SHA256SUMS "https://github.com/alephgrid/alephgrid/releases/download/v$v/SHA256SUMS"
tools/release/homebrew.sh "$v" /tmp/SHA256SUMS packaging/homebrew/Formula/alephgrid.rb
```

Merge that change, then copy the folder to a clone of the tap next to this repository and push it:

```bash
git -C ../homebrew-tap pull
cp -R packaging/homebrew/. ../homebrew-tap/
git -C ../homebrew-tap add README.md Formula/alephgrid.rb
git -C ../homebrew-tap commit -m "alephgrid $v"
git -C ../homebrew-tap push
```

Check it: `brew update && brew install alephgrid/tap/alephgrid && brew test alephgrid/tap/alephgrid`,
then `brew audit --strict --online --formula alephgrid/tap/alephgrid`.

The script refuses pre-releases and a checksum file that lacks one of the four macOS and Linux archives. Edit the
formula's text in the script, not in the written file. Homebrew treats a formula without bottles as
a build from source, so it stops on a Mac with outdated Apple command line tools, although nothing
is compiled. Bottles in the tap would remove that limit (open item).

## Locally

The packaging scripts run anywhere, with a binary standing in for a release build:

```bash
tools/release/smoke.sh target/debug/alephgrid 0.5.1
tools/release/package.sh 0.5.1 aarch64-apple-darwin target/debug/alephgrid dist
node tools/release/npm.mjs 0.5.1 dist npm-out      # needs all five archives in dist, or name targets after npm-out
python3 tools/release/pypi.py 0.5.1 dist wheels --target aarch64-apple-darwin   # default: all five
tools/release/homebrew.sh 0.5.1 dist/SHA256SUMS /tmp/alephgrid.rb   # needs the four macOS and Linux checksums
python3 -m venv /tmp/ag && /tmp/ag/bin/pip install wheels/*.whl && /tmp/ag/bin/alephgrid --version
```
