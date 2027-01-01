# Releasing

A release is built, tested and packaged by CircleCI from a version tag, waits in CircleCI
for a maintainer's approval, and only then becomes public. Nothing runs on a push. The last
release is 0.7.0.

| Channel | What users run | Built by |
|---|---|---|
| GitHub Releases | download `alephgrid-VERSION-TARGET.tar.gz`, `.zip` for Windows (+ `SHA256SUMS`, SBOMs, signatures), or run `tools/install.sh` or `tools/install.ps1` | `release-linux-*`, `release-macos`, `release-windows`, `release-sbom`, `release-sign` |
| Docker | `docker run -p 127.0.0.1:7878:7878 ghcr.io/alephgrid/alephgrid` | `release-docker` (`Dockerfile.release`, from the tested binaries) |
| npm (also pnpm, yarn, bun) | `npx alephgrid` · `npm i -g alephgrid` | `release-npm` (`tools/release/npm.mjs`) |
| PyPI (also pipx, uv) | `uvx alephgrid` · `pipx install alephgrid` · `pip install alephgrid` | `release-pypi` (`tools/release/pypi.py`) |
| Homebrew | `brew install alephgrid/tap/alephgrid` | by hand after the release (`tools/release/homebrew.sh`, see "Homebrew") |
| winget, Scoop | nothing yet: the files are ready, not published | by hand after the release (`tools/release/windows_packages.sh`, see [winget and Scoop](#winget-and-scoop)) |

Every archive, image, npm package and wheel holding the binary carries `LICENSE`, `NOTICE` and
`THIRD-PARTY-NOTICES.md` (written by `tools/licenses.py`; the image keeps them in
`/usr/share/doc/alephgrid/`). Archives and SBOMs are checksummed, and the archives, the checksums and
the image are signed: see [Signatures](#signatures).

Targets: Linux x86_64 and arm64 (built on Debian 11, so they need glibc 2.31 or newer: Debian
11+, Ubuntu 20.04+, RHEL 9), macOS Apple silicon and Intel (macOS 11+), Windows x86_64 (tested
on Windows Server 2022). macOS binaries are not yet signed or notarized. If macOS blocks the
first run: on macOS 14 or earlier, right-click → Open; on macOS 15 or later, System Settings →
Privacy & Security → Open Anyway. Or run `xattr -d com.apple.quarantine alephgrid`.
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

## Signatures

Releases after 0.7.0 are signed with [Sigstore](https://www.sigstore.dev) and its tool `cosign`.
There is no key to keep. CircleCI gives the job a short-lived identity token. Sigstore gives a
certificate for it that is valid for minutes, and cosign signs with it. The certificate names this
project on CircleCI. Sigstore keeps each signature in a public log, with the ids of the organization
and the project, the repository, and the branch or tag. The log cannot be edited.

| What | Signed by | Where the signature is |
|---|---|---|
| `SHA256SUMS`, which lists every archive and SBOM | `release-sign` | `SHA256SUMS.sigstore.json` in the GitHub release |
| each archive, the Windows zip too | `release-sign` | `<archive>.sigstore.json` in the GitHub release |
| the Docker image, by digest | `release-docker` | in the registry, beside the image |

[OPERATIONS.md](OPERATIONS.md#check-who-built-a-download) has the commands that people type to verify,
and says what a signature does not show. Signatures do not silence the warnings of macOS and Windows.
npm packages and PyPI wheels are not signed.

**What stops a release.** `release-sign` runs after every test and check, and the draft waits for it.
Each signature is verified as soon as it is made, with the values that people use. If anything fails,
there is no draft. The job hands on only the signatures. `release-draft` compares the checksums again. It
stops if a file is not the one that was signed, or if there is a file that no checksum covers.

After the approval, `release-publish-github` fetches every file of the draft and compares it with the
signed list of the same run, because people with write access can edit a draft. It stops on any
difference and on any extra file. It does not compare the notes. If it stops, nothing is published:
the image, npm and PyPI wait for it. Find out who changed the draft, put the signed files back, and
re-run the job. The image, npm and PyPI jobs compare the
archives with the signed list before they use them. `release-docker` pushes the image without a tag,
signs it, and only then sets the tags, one at a time and `latest` last. If signing fails there, `latest`
stays where it was.

**What a signature does not show.** The identity names the project on CircleCI, not a release. Anyone who
may start a build of this project, and any code that runs in one, can sign with it. The certificate also
names the branch or tag, and says `ssh-rerun` for a job that was re-run with SSH. That finds a signature
made from a branch in the ordinary way. It does not stop a person with access who wants to deceive: a job
of a tag can be re-run, and CircleCI can take the configuration from another place than the code. cosign
has no option to check these two fields. So [who can start builds](#once-who-can-release) matters.

### Who signs

The issuer and the identity stand in `tools/release/sign.sh`, `README.md` and `docs/OPERATIONS.md`. They
were filled in on 31 December 2026, as `sign-check` printed them. `release-check` stops a release when the
three files do not agree.

The values change if the project is set up again on CircleCI. Then:

1. In `tools/release/sign.sh`, put a word in place of each id, so that `sign-check` reads the new ones
   from the job. Run `tools/ci.sh sign-check my-branch`. It signs a throwaway file, and an image in a registry of its
   own, and verifies both. It publishes nothing, but the public log keeps its entries.
2. Its step "Sign and verify a file" prints the two values, and the certificate. The certificate
   must show the same ones.
3. Put the three ids into the three files, and run it again. The last step must say that the
   documents name the same signer.

Name the old values in OPERATIONS.md for the older releases, but as values, not as a command:
`release-check` wants the present signer in every `cosign verify` command there. Run `sign-check` also after an update of
cosign.

### When Sigstore is down

`release-sign` fails, and nothing is drafted. Look at <https://status.sigstore.dev>. Wait, then choose
*Rerun workflow from failed* in CircleCI: it takes the files that are already built. `release-docker`
runs after the approval, so there the GitHub release, npm and PyPI can be public before the image is.
Rerun it the same way. There is no switch to release without signatures.

Signing again is safe. It makes a new certificate and a new entry in the log, and the earlier ones stay
valid. Verifying a file needs only the file and its `.sigstore.json`; cosign may fetch Sigstore's public
keys the first time.

## Once: accounts and secrets

1. **npm:** there are six packages: `alephgrid` (the launcher) and one binary package per platform,
   `alephgrid-linux-x64`, `alephgrid-linux-arm64`, `alephgrid-darwin-arm64`, `alephgrid-darwin-x64`
   and `@alephgridhq/win32-x64`. The first five are owned by a maintainer's npm account (two-factor
   authentication is required to publish) and can be shared with the `alephgridhq` organization's
   teams. The Windows package belongs to that organization, because npm refuses the name
   `alephgrid-win32-x64`. The names were claimed with `0.0.0` placeholders: the first five on
   7 November 2026, the Windows one later. `@alephgridhq/win32-arm64` is claimed too, but no release
   publishes it yet. CircleCI publishes the six packages with npm trusted publishing, so no npm token
   has to be stored. Each package needs one setting on npm: see
   [npm: trusted publishing](#npm-trusted-publishing).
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
   `GITHUB_TOKEN`, `GITHUB_USER` (the token's GitHub username) and `PYPI_TOKEN`. Until trusted
   publishing has worked once it can also hold `NPM_TOKEN`. Restrict the context as
   [Once: who can release](#once-who-can-release) says before adding the tokens.
5. After the first image is pushed, make the package public: GitHub → alephgrid → Packages →
   alephgrid → Package settings → Change visibility → Public.

## npm: trusted publishing

The job `release-npm` publishes in one of two ways. Its output says which.

- **`NPM_TOKEN` is not set:** trusted publishing. CircleCI gives the job a short-lived identity
  token, and npm accepts it because the package names this project as its trusted publisher.
- **`NPM_TOKEN` is set in the `release` context:** the job publishes with that token and does not
  try trusted publishing. This is the way back until trusted publishing has worked once. The token
  must be allowed to publish all six packages, the one of the `alephgridhq` organization too. It
  bypasses two-factor authentication, and npm stops direct publishing with such tokens in January
  2027.

If there is no `NPM_TOKEN` and CircleCI gives no identity token, the job stops before it publishes
anything. If neither way works, a maintainer can [publish by hand](#publish-by-hand).

A pre-release goes under the dist-tag `next`. Every other version gets `latest`, which is what
`npx alephgrid` installs. See [Pre-releases](#pre-releases).

npm refuses to make a stable version `latest` when a higher one is already published. A patch
release for an older line therefore fails in this job and must be published
[by hand](#publish-by-hand) with a dist-tag of its own, for example `--tag release-0.6`.

### Set it up on npm

Do this for each of the six packages, `@alephgridhq/win32-x64` too, on the website or on the command
line. On the website: npmjs.com → the package → Settings → Trusted publisher → CircleCI. Fill in:

| Field | Where to find it |
|---|---|
| Organization id | CircleCI → Organization settings → Overview |
| Project id | CircleCI → Project settings → Overview |
| Pipeline definition id | CircleCI → Project settings → Project setup |
| VCS origin | `github.com/alephgrid/alephgrid` |
| Context id (optional on npm, set it here) | CircleCI → Organization settings → Contexts → `release` |
| Allowed actions | allow publish |

Set the context id. Without it, a job of any branch in this project could ask for an identity token
and publish. With it, npm accepts only a job that has the `release` context, and that context is
restricted to the maintainers.

On the command line, with npm 11.15 or later, signed in as an owner of the package:

```bash
npm trust circleci <package> \
  --org-id <organization id> \
  --project-id <project id> \
  --pipeline-definition-id <pipeline definition id> \
  --vcs-origin github.com/alephgrid/alephgrid \
  --context-id <context id> \
  --allow-publish
```

A new entry must publish within 2 days, or it expires
([npm's page on trusted publishers](https://docs.npmjs.com/trusted-publishers), read 29 December
2026). Add the entries when the release is ready to go, not earlier.

### Prove it once

Only a real publish proves the setup. Use a pre-release.

1. Check first that a way back exists: a copy of the token in a password manager (CircleCI does not
   show a stored value again), or a maintainer who can [publish by hand](#publish-by-hand). Then
   remove `NPM_TOKEN` from the `release` context. While it is there, the job does not use trusted
   publishing. Do not revoke the token on npm yet.
2. Add the trusted publisher to all six packages.
3. Within 2 days, release a pre-release version `X.Y.Z-rc.N` as in [Each release](#each-release).
   Approval also publishes it on GitHub, Docker and PyPI, as [Pre-releases](#pre-releases) says.
4. Check that the output of `release-npm` says "trusted publishing". Check that
   `npm view alephgrid dist-tags` shows the new version under `next` and the old one under `latest`.
   Run `npx alephgrid@next --version`.

If it fails:

- **"This command requires you to be logged in to https://registry.npmjs.org/"** means here that the
  package has no entry on npm, or that its entry does not match this job. npm does not say which
  field is wrong. Revoke the entry (`npm trust list <package>` shows its id, then
  `npm trust revoke --id <id> <package>`), add it again and re-run the job.
- **A mistake in the job's own shell** needs a fix on `main` and the next `-rc.N` tag. A re-run
  takes the configuration from the same tag, so it repeats the mistake.
- **To go back,** put `NPM_TOKEN` into the context again and re-run the job.

A re-run skips the packages that are already published. Do not re-run with SSH: the context refuses
such a job (step 2 of [Once: who can release](#once-who-can-release)).

### After it works

1. Make sure that `NPM_TOKEN` is gone from the `release` context.
2. Revoke the token on npm.
3. On npm, in the settings of each package, turn off publishing with tokens.

CircleCI cannot give npm a provenance statement, so the packages have none.

The job installs its own npm, because the one that comes with Node 22 is too old. Version and
checksum are pinned in `release-npm` in `.circleci/config.yml`
([CI.md](CI.md#release-safety) says how to update them).

### Publish by hand

For when CircleCI cannot publish to npm. It needs no stored token: an owner of the packages signs in
with `npm login` and confirms with two-factor authentication. Use npm 11 or later
(`npx -y npm@11 publish …` works): it refuses a pre-release without a tag, and a version lower
than the highest one published. Older versions of npm publish both as `latest`.

First decide the tag, and give it to every `npm publish` below:

- a stable release that is the newest one: no tag;
- a pre-release (`X.Y.Z-rc.N`): `--tag next`;
- a patch for an older line: a tag of its own, for example `--tag release-0.6`.

Then, in a clean checkout of the tag:

1. Download the five archives (four `.tar.gz` and the Windows `.zip`) and `SHA256SUMS` of the release
   from GitHub into `dist/`, and compare the checksums of the five archives. The file also lists other
   files of the release, which are not needed here.
2. Build the packages: `node tools/release/npm.mjs X.Y.Z dist npm-out`. It needs `unzip`.
3. In each of the five folders `npm-out/cli-*`, run `npm publish --access public` with the tag.
   Start with the Windows package, in `npm-out/cli-win32-x64`. Leave out a package that already has this
   version.
4. Wait until npm serves all five:

   ```bash
   node tools/release/npm_wait.mjs X.Y.Z alephgrid-linux-x64 alephgrid-linux-arm64 \
     alephgrid-darwin-arm64 alephgrid-darwin-x64 @alephgridhq/win32-x64
   ```

5. Last, in `npm-out/alephgrid`, run `npm publish --access public` with the tag.

Once a package of a version was published by hand, finish that version by hand. A re-run of the
CircleCI job compares contents, and can stop on a package that was built on another machine.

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
   review, and no force pushes. A code owner's review cannot be required yet: that needs a file
   `.github/CODEOWNERS`, and the repository has none. Until then, look closely at every change to
   `.circleci/`, `.config/`, `tools/release/`, `tools/ci.sh`, `tools/test_gate.py`,
   `tools/test_shares.py` and `tools/e2e_shares.py`.
5. **CircleCI → Project settings → Advanced:** *Pass secrets to builds from forked pull requests*
   off. This also keeps identity tokens from forks. With it on, a fork could change the configuration
   and sign as this project.
6. **Who can start pipelines:** everyone with write access to the GitHub repository, and every
   holder of a CircleCI token of such a person or of the project. Keep both lists to people who
   need them, and delete project API tokens nobody uses. **All of them can also sign as this project.**
   `release-sign` has no context, so that the publishing tokens stay away from the signing tool, and a
   job needs none to get an identity token. So the restrictions of the `release` context (1 and 2) do
   not limit who can sign.

Check it once: start a pipeline on a branch as somebody outside the group, with a job that names
the `release` context. The workflow must end as "Unauthorized". Check again when a maintainer leaves.

In the repository, `release-check` stops a release whose tag is not on `main`. It catches
mistakes; it is read from the tag, so it does not replace the settings.

## Each release

1. On `main`, set the version in `Cargo.toml` (`[workspace.package] version`) and rename the
   changelog's "Unreleased" heading to `## X.Y.Z - YYYY-MM-DD`. Run
   `python3 tools/licenses.py` so `NOTICE` and `THIRD-PARTY-NOTICES.md` match the locked
   dependencies (the check's `repo-checks` job fails when they do not). Merge that pull request.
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
     last: `release-windows-duckdb` compiles DuckDB and hands it on in the workspace,
     `release-windows` checks its SHA-256 and builds the rest (measured without a cache on
     25 December 2026: 40 and 35 minutes);
   * on Windows, also runs every Rust suite: `windows-build` builds the program, `windows-compile`
     the tests, and `windows` runs them on three machines. Each of the first two stops after about
     50 minutes and keeps what it compiled. If one runs out of time, re-run the workflow from the
     failed job: it goes on from there. Only DuckDB, when it was cut off in the middle, starts
     again. Another machine installs the npm package, the wheel and the zip (with
     `tools/install.ps1`) from the built files (`release-windows-install`);
   * writes CycloneDX SBOMs (`release-sbom`): `alephgrid-VERSION-TARGET.cdx.json` for the Rust
     crates linked into each binary (cargo-cyclonedx, pinned) and `alephgrid-VERSION-web.cdx.json`
     for the web bundle (`npm sbom` production dependencies, none today, plus vite's
     module-preload helper and the font files, added by `tools/release/web_sbom.mjs`). The
     C/C++ libraries inside DuckDB are not in cargo's graph; they are listed in
     `THIRD-PARTY-NOTICES.md`;
   * after all of that, signs `SHA256SUMS` and the archives (`release-sign`, see
     [Signatures](#signatures));
   * creates a **draft** GitHub release with the archives, the SBOMs, `SHA256SUMS` and the signatures
     (drafts are visible only to maintainers);
   * stops at **`approve-publish`**.
5. Check the draft on GitHub → Releases: notes, files, sizes. Download one archive, `SHA256SUMS` and
   their `.sigstore.json` files, and type the `cosign verify-blob` commands from
   [OPERATIONS.md](OPERATIONS.md#check-who-built-a-download). Read the tag in the certificate, as it says
   there. Run the archive's program.
6. In CircleCI, approve `approve-publish`. First the GitHub release is published, if the draft
   still holds exactly the signed files. Then, in parallel: the
   image `ghcr.io/alephgrid/alephgrid:X.Y.Z` and `:latest` is pushed for amd64 and arm64 and signed (a
   [pre-release](#pre-releases) leaves `:latest` alone), the npm packages are published (see
   [npm: trusted publishing](#npm-trusted-publishing); the platform packages first, Windows before
   the others, so that a mistake in its setup on npm stops the job at once; then the job waits,
   up to 15 minutes, until npm serves all of them; then `alephgrid`; already published
   versions are skipped, so the step can be re-run), and the five wheels are uploaded to PyPI (a
   wheel already there with the same bytes is skipped; any other file under that name stops the
   job). PyPI versions follow PEP 440: `X.Y.Z` stays `X.Y.Z`, `X.Y.Z-rc.N` becomes `X.Y.ZrcN`.
7. Check: `npx alephgrid@X.Y.Z --version`, `uvx alephgrid@X.Y.Z --version`,
   `docker run --rm ghcr.io/alephgrid/alephgrid:X.Y.Z --version`, and the `cosign verify` command for the
   image from [OPERATIONS.md](OPERATIONS.md#check-who-built-a-download). On Windows, also the
   `tools/install.ps1` line from [OPERATIONS.md](OPERATIONS.md#windows).

If a build fails before approval, fix it on `main`, move the tag only if nothing was published
(`git tag -d vX.Y.Z && git push --delete origin vX.Y.Z`, then tag again), and re-run step 4: the
draft is replaced. Once published, a version is never replaced: release X.Y.Z+1.

## The Windows part alone

`tools/ci.sh windows-release my-branch` runs the Windows part of a release on a branch: release build,
smoke tests, zip, SBOM, the artifact check, installing each package from the built files, and the
Windows tests as a release runs them, compiled without a cache. It publishes nothing and uses no
secrets. Run it after a change to the packaging or to the dependencies.
Unlike a release, it keeps a cache of the compiled DuckDB for the program, and starts from it next time.

To try that build, open the job `release-windows` in CircleCI and choose *Artifacts*. The zip is
`windows-zip/alephgrid-VERSION-x86_64-pc-windows-msvc.zip`, and its checksum is beside it. It is there
once that job is green, also when a later job fails. CircleCI deletes artifacts after a time.
This zip is for trying only. Do not pass it on: it can be built from a cache that any branch can write.

## Pre-releases

A version with a hyphen is a pre-release. Use the form `X.Y.Z-rc.N`; `tools/ci.sh release` takes no
other. The steps are those of [Each release](#each-release), with this version in `Cargo.toml`, the
changelog heading and the tag. The jobs see the hyphen, so there is nothing else to set. Each
version is public and cannot be replaced, but nobody gets it without asking for it:

| Channel | What a pre-release publishes | What stays as it was |
|---|---|---|
| GitHub | a release marked "Pre-release" | the latest release |
| Docker | the image tag `X.Y.Z-rc.N` | the image tag `latest` |
| npm | all six packages under the dist-tag `next` | the dist-tag `latest` |
| PyPI | the wheels as `X.Y.ZrcN` | what pip, pipx and uv install by default: the newest stable version |
| Homebrew | nothing: `tools/release/homebrew.sh` refuses it | the formula and the tap |
| winget, Scoop | nothing: `tools/release/windows_packages.sh` refuses it | the files in `packaging/` |

The website and the MCP registry listing are updated by hand. Leave both alone for a pre-release,
and the version numbers in `deploy/` and the documents too.

To try one: `npx alephgrid@next`, `uvx alephgrid@X.Y.ZrcN`,
`docker run --rm ghcr.io/alephgrid/alephgrid:X.Y.Z-rc.N --version`, or
`sh tools/install.sh --version X.Y.Z-rc.N`. On Windows, the `tools/install.ps1` line from
[OPERATIONS.md](OPERATIONS.md#windows) takes `X.Y.Z-rc.N` too.

The stable release afterwards needs its own section `## X.Y.Z - YYYY-MM-DD` in the changelog. The
one of the pre-release does not count for it. On npm the dist-tag `next` still names the old
pre-release then; it may be left.

## Homebrew

The formula installs the release's own archives, so nothing is built. Its source is
`packaging/homebrew/`, which has the layout of the tap repository `alephgrid/homebrew-tap`:
`README.md` and `Formula/alephgrid.rb`. The tap repository exists. A maintainer updates it by hand.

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

Check it: `tools/ci.sh tap-check main`. On a Mac in CircleCI it installs the formula from the public tap,
runs the formula's own test, and prints the installed version. It fails if that is not the version
of `packaging/homebrew/` on the branch, so a tap that was not updated shows. It prints what
`brew audit --strict` finds, and does not fail for that. It publishes nothing and needs no secret. By
hand: `brew update && brew install alephgrid/tap/alephgrid && brew test alephgrid/tap/alephgrid`.

The script refuses pre-releases and a checksum file that lacks one of the four archives. Edit the
formula's text in the script, not in the written file. Homebrew treats a formula without bottles as
a build from source, so it stops on a Mac with outdated Apple command line tools, although nothing
is compiled. Bottles in the tap would remove that limit (open item).

## winget and Scoop

Both packages install the release's own Windows zip, for 64-bit Intel and AMD processors. They do not
sign the program, so Smart App Control can still block it. **Neither is published yet.** Do not tell
people to use them before the steps below are done.

**The winget files of 0.7.0 are not sent to Microsoft.** The first ones will be those of 0.7.1. A person can
start Alephgrid 0.7.0 in the program's own folder. Then the workbooks are in that folder, and winget deletes
them with the program. We saw this in the check. winget has no setting against it, so the program has to take
care of it, from 0.7.1 on.

After a stable release is public, on a branch from `main` (the same one as for Homebrew is fine):

```bash
v=X.Y.Z
curl -fsSL -o /tmp/SHA256SUMS "https://github.com/alephgrid/alephgrid/releases/download/v$v/SHA256SUMS"
curl -fsSL -o /tmp/SHA256SUMS.sigstore.json "https://github.com/alephgrid/alephgrid/releases/download/v$v/SHA256SUMS.sigstore.json"
```

**Check the signature before the script runs.** A person who can edit a release can replace the zip and the
list together. In `/tmp`, use the `cosign` command for `SHA256SUMS` and the `jq` command after it from
[OPERATIONS.md](OPERATIONS.md#check-who-built-a-download). Go on only after `Verified OK`, and only if the
certificate names `refs/tags/vX.Y.Z` of this version. 0.7.0 has no signature; signatures start with the
release after it.

```bash
tools/release/windows_packages.sh "$v" /tmp/SHA256SUMS
tools/ci.sh windows-packages-check my-branch    # after the push
```

Never replace a file of a published release. winget and Scoop would then refuse the install, because the
checksum is another one. Make a new version.

The script refuses pre-releases, and a checksum file that does not list the zip exactly once. Edit the
texts in the script, not in the written files. The check has two jobs, `scoop-check` and `winget-check`.
Each must end with a line that starts with `PROVEN`. Then merge the branch. `winget-check` installs twice:
without administrator rights, as in a normal terminal, and with them and `--scope machine`.
Both jobs also make workbooks inside the program's own folder, and look for them after a removal.

| Package | Where it goes | Who does it |
|---|---|---|
| winget | a pull request to Microsoft's public repository `microsoft/winget-pkgs`, one for each version | the owner, step by step in [packaging/winget/README.md](../packaging/winget/README.md). The first time, Microsoft asks for a contributor agreement |
| Scoop | a public repository `alephgrid/scoop-bucket`, which does not exist yet | the owner decides whether to create it. Then a maintainer copies the file |

**The Scoop bucket.** The repository needs the file in a folder `bucket`, and a short README. With a clone
next to this repository:

```bash
git -C ../scoop-bucket pull
mkdir -p ../scoop-bucket/bucket && cp packaging/scoop/alephgrid.json ../scoop-bucket/bucket/
git -C ../scoop-bucket add bucket/alephgrid.json
git -C ../scoop-bucket commit -m "alephgrid $v"
git -C ../scoop-bucket push
```

The file also says how to find a new release and its checksum (`checkver`, `autoupdate`). So the bucket
could follow releases by itself, with the scheduled job that Scoop offers for buckets
([ScoopInstaller/GithubActions](https://github.com/ScoopInstaller/GithubActions)). That job is not set up.
It would trust the release page: `autoupdate` reads the checksum there and checks no signature. Without the
job, copy the file after each release.

**Lines for the README and OPERATIONS.md, for later.** Add each one only after somebody typed it on a
Windows computer and it worked:

```powershell
winget install --id Alephgrid.Alephgrid -e
```

Put this sentence with the winget line: "Use a normal terminal, not one started with *Run as
administrator*. If you have only an administrator's terminal, add `--scope machine`, also when you remove it."

winget leaves Windows' mark for downloaded files on the program. Started from a terminal, it runs without
a question. We saw this only on Windows Server 2022, not on Windows 10 or 11.

```powershell
scoop bucket add alephgrid https://github.com/alephgrid/scoop-bucket
scoop install alephgrid/alephgrid
```

To remove it: `winget uninstall --id Alephgrid.Alephgrid -e`, or `scoop uninstall alephgrid`. Scoop keeps
the downloaded zip until `scoop cache rm alephgrid`. winget leaves a folder for the version in
`%TEMP%\WinGet`, without the zip and the program.

**Workbooks.** They stay in the folder where you started Alephgrid. The program's own folder is the
exception:

* **Scoop** keeps them. The file names the folder `alephgrid-data` in `persist`, so what is made inside
  `scoop\apps\alephgrid\current` is really in `scoop\persist\alephgrid`
  ([Scoop's page](https://github.com/ScoopInstaller/Scoop/wiki/Persistent-data)). An update and
  `scoop uninstall alephgrid` leave it. `scoop uninstall --purge alephgrid` deletes it. Scoop makes this
  folder in every install. It is empty if you always start Alephgrid somewhere else. `scoop-check` fails
  if a workbook is lost.
* **winget** deletes them, as said above. `winget-check` shows it and does not fail yet.

Stop Alephgrid before an upgrade. `scoop-check` tests an update from an invented older version with the same
program. Nobody has tested one between two real versions, or any with winget. Do that with the next release,
with workbooks, before you tell people to use these packages.

## Locally

The packaging scripts run anywhere, with a binary standing in for a release build:

```bash
tools/release/smoke.sh target/debug/alephgrid 0.7.0
tools/release/package.sh 0.7.0 aarch64-apple-darwin target/debug/alephgrid dist
node tools/release/npm.mjs 0.7.0 dist npm-out      # needs all five archives in dist, or name targets after npm-out
python3 tools/release/pypi.py 0.7.0 dist wheels --target aarch64-apple-darwin   # default: all five
tools/release/homebrew.sh 0.7.0 dist/SHA256SUMS /tmp/alephgrid.rb   # needs the four checksums
tools/release/windows_packages.sh 0.7.0 dist/SHA256SUMS /tmp/windows-packages   # needs the Windows zip's checksum
python3 -m venv /tmp/ag && /tmp/ag/bin/pip install wheels/*.whl && /tmp/ag/bin/alephgrid --version
```
