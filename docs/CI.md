# Continuous integration (CircleCI, on demand)

CI runs **only when someone asks for it**. A push or pull request makes CircleCI create a
pipeline with every parameter off, so no workflow runs and no credits are used. A run is
started from the CircleCI app or with `tools/ci.sh`. Before a pull request, the local checks
in [CONTRIBUTING.md](../CONTRIBUTING.md) still apply.

The tiers are those of [TEST_STRATEGY.md](TEST_STRATEGY.md#tiers). Every one fails on any
failing test: nothing is retried or allowed to fail, and `tools/test_gate.py` (run in every
tier) refuses unlisted skips, forgiving test commands, retries, and options that leave tests out.

| Tier (workflow) | Started by | What it does |
|---|---|---|
| **pr** (`pr`, `pr-server`, `pr-web`, `pr-docs`) | `run_check = true` (`tools/ci.sh check`), with a [scope](#scope) | in full, for the scope `all`: web type check and bundle; every Rust test of the workspace (protocol drift, authorization, reconnect, crash, backup/restore, disk-full on a tmpfs, property and fuzz targets at their per-change bounds); clippy with warnings as errors; licence notices up to date (`tools/licenses.py --check`); the test gate; the tests of the scope rule (`tools/test-ci-scope.sh`); the install script's settings tests (`tools/test-install-settings.sh`); browser journeys in Chromium |
| **nightly** | the CircleCI schedule (below), or `run_nightly = true` (`tools/ci.sh nightly`; `run_full` still works) | everything in pr with the scope `all`, plus browser journeys in Firefox and WebKit; the install check (`tools/release/smoke.sh` on the built binary: empty data directory, UI served, workbook created, CSV imported); 2,000-case property tests; fuzz targets up to 200,000 cases or 5 minutes each; every `alephgrid-server` test five times; targeted mutation testing (`tools/mutants.py`) |
| **release** | `run_release = true`, `release_version`, on a tag (`tools/ci.sh release vX.Y.Z`) | every nightly job on the tagged commit, then binaries, SBOMs and the artifact check (`tools/release/verify.sh`); the draft release waits for all of them, then (after approval) GitHub release, Docker image, npm and PyPI; see [RELEASING.md](RELEASING.md) |
| **windows** | `run_windows = true` (`tools/ci.sh windows`) | the native Windows port alone, on a Windows VM: client type check and bundle, build, smoke test (`tools/windows_smoke.py`), every Rust suite (`tools/windows_tests.sh`), on four machines: three share the library tests, the fourth has the smoke test and the server's suites; the job stops at the first failing stage and after about an hour |
| **windows-release** | `run_windows_release = true` (`tools/ci.sh windows-release`) | the Windows part of a release, on a branch: release build with the C++ runtime linked in, smoke tests, zip, SBOM, artifact check, then the npm package, the wheel and `tools/install.ps1` installed from the built files on another machine (`tools/release/windows_install.sh`); the job `release-windows` keeps the zip as an artifact. Beside it, the Windows tests in the form of a release: `windows-build` builds the program without a cache, `windows-compile` the tests, then `windows` runs them. Publishes nothing |
| **sign-check** | `run_sign_check = true` (`tools/ci.sh sign-check`) | signs a throwaway file, and an image in a registry inside the job, with the scripts of a release; verifies both, checks that a changed file is refused and that a tag is not set after a digest changed, and prints who the certificate names ([RELEASING.md](RELEASING.md#signatures)). Publishes nothing, but Sigstore's public log keeps its entries |
| **windows-packages-check** | `run_windows_packages_check = true` (`tools/ci.sh windows-packages-check`) | on a Windows machine, with the Scoop and winget files of the branch: compares them with the official schemas and the released zip, then installs the public release, starts it, reads its page, removes it and shows what is left. Two jobs, `scoop-check` and `winget-check` ([RELEASING.md](RELEASING.md#winget-and-scoop)). Publishes nothing |
| **tap-check** | `run_tap_check = true` (`tools/ci.sh tap-check`) | installs the public Homebrew formula on a Mac, runs its test, checks the version, and shows what `brew audit --strict` finds ([RELEASING.md](RELEASING.md#homebrew)). Publishes nothing |

The nightly long runs are three jobs side by side, each well inside the job time limit:
`long-props` (2,000-case property tests as four shards of 500 with nightly-changing seeds
printed in the log, scratch workbooks on a RAM disk, since each case opens a workbook and
file I/O sets the pace), `long-fuzz` and `long-server` (every
`alephgrid-server` test once on each of five machines). Together they need well over an hour,
which one job could not hold (the first nightly run, 7 November, timed out that way).
Each browser's journeys run in shares on several machines for the same reason: on one machine
they came close to the one-hour job limit. The pr tier uses six machines, the nightly and release
tiers two for each browser.

## How the jobs work

The configuration is [.circleci/config.yml](../.circleci/config.yml). Rust jobs run on an Ubuntu
24.04 VM (the disk-full tests mount a tmpfs, and Python function tests need bubblewrap).

| Job | Waits for | What it does |
|---|---|---|
| `web` | | type check and bundle |
| `repo-checks` | | the checks that compile nothing: test gate, scope rule, install script, licence notices |
| `server-binary` | `web` | compiles the server binary for the browser tests and the install check |
| `rust-build` | `web` | compiles all test programs, once, and saves the cargo cache |
| `rust-test` | `rust-build` | runs the tests on four machines |
| `clippy` | `web` (in a release: `rust-build`) | clippy |
| `e2e` | `server-binary` | browser journeys against the server binary, on several machines |
| `e2e-shares` | `e2e` | checks that every browser test ran exactly once |

The jobs run side by side, so one failure does not hide the others.

**Server binary.** The browser tests need only the server, which compiles much faster than the test
programs. So it has a job of its own, and the browser tests start as soon as it is done. They also
do not have to fetch the large archive of test programs. `rust-build` hands the Rust tests the
server that was built with them, as `ci-tests/alephgrid`. The two jobs must not hand on the same
path: a later job that comes after both could not attach the workspace.

**Rust tests.** `rust-build` packs the test programs into one archive with
[cargo-nextest](https://nexte.st) and hands it on. The four `rust-test` machines unpack it and
compile nothing. They have no Rust toolchain. Each test runs in its own process, and one run
reports every failure. The settings are in [.config/nextest.toml](../.config/nextest.toml).

Every test runs exactly once. `tools/test_shares.py` checks it twice:

* In `rust-build` it lists all tests, the tests to run, and the share of each machine. The job
  fails if a test is in no share or in two. The log shows the counts.
* On each machine, after the tests, it compares the test report with that machine's share. The
  job fails if a test is missing, extra or run twice, or if one failed.

cargo-nextest does not run documentation tests, so `rust-build` runs them with
`cargo test --workspace --doc`. On 29 December 2026 the workspace had none.

The long nightly jobs still use `cargo test`.

**Browser tests.** `tools/e2e_shares.py` splits the spec files over the machines, so that every
machine is busy for about as long. It reads how many minutes each file took from
[web/e2e/minutes.json](../web/e2e/minutes.json). It takes the longest file first and gives it to the
machine with the least so far. Every machine works out the same split by itself and runs its own
share. The split depends only on the commit, so it is the same on a new branch as on an old one.

`entries.spec.ts` is too long for one machine, so it runs in four parts. Each part counts as a file
of its own, with minutes of its own (`entries.spec.ts:part-1-of-4`). `PARTS` in
`tools/e2e_shares.py` names such files. **Only a file whose tests need nothing from one another may
stand there**: each part starts its own server.

A file without minutes never breaks a run. It counts with the median of all files, and the log names
it. When a file is cut into another number of parts, its earlier minutes are spread over them. But a
`minutes.json` that is missing or not valid stops every browser machine before any test.
Firefox and WebKit have no minutes of their own yet, so they use those of Chromium.

*To refresh the minutes:* do it when the machines drift apart, or after adding a slow file or changing
`PARTS`. The log of the job `e2e-shares` prints the minutes of every machine. In a green run the
job's *Artifacts* tab has a file `minutes.json`: the whole file, with the minutes of that run. Put it
in place of `web/e2e/minutes.json` and commit it. It has two decimals, where the first version in the
repository has one. A commit of this file alone gets the scope `web`, so `tools/ci.sh check` then runs
the browser tests with the new split. A nightly run also records Firefox and WebKit; a run of the
pr tier keeps what the file says about them. `python3 tools/e2e_shares.py split 6` prints the split
for six machines.

`tools/e2e_shares.py` checks that every browser test runs exactly once:

* Each machine prints its files and parts. Before it runs them, it lets Playwright list all tests.
  It fails if they are not in exactly the spec files that the script finds, so a pattern in
  `web/playwright.config.ts` cannot leave a file out. A spec file that does not load therefore stops
  every machine.
* After the tests, each machine fails if a test of a whole file is missing, extra or run twice, if
  a test failed, or if it was given nothing. It prints the minutes of each file.
* The `e2e-shares` job then compares all machines with the spec files in the repository. For a file
  that runs in parts, it compares the tests of all parts with the full list. It prints the minutes
  of each machine, so an uneven split is easy to see. It does not start when a browser test failed.

**When one of these checks fails.** The checks on the test machines run after failing tests too.
Read the line they print:

* `every planned test ran exactly once; 2 failed`: a fault in the product or in a test. The failed
  tests are named below it. Fix them as usual.
* `NOT every planned test ran exactly once`, or a failure of `e2e-shares`: a fault in CI, not in the
  product. The lines below it name the tests. Look for one of these causes:
  * A test's title changes between the listing and the run, for example because it holds a time or a
    random number. Give it a fixed title.
  * The machines did not work out the same split. They must all run the same commit.
  * The test program stopped before its end, so its report is missing or short. The step of the
    tests says why.
* Tests of a file in `PARTS` that fail in CI, but pass when the whole file runs, can depend on each
  other. Make them independent, or take the file out of `PARTS`.

To repeat a run, use *Rerun workflow from failed*. It runs the failed job again on all of its
machines, each with the same share as before. *Rerun failed tests* is not for these jobs: it needs
CircleCI's own splitter, which they do not use. A machine always runs its whole share, whichever way
it was started.

**Caches.** The cargo cache holds the registry and the compiled dependencies, by `Cargo.lock` and
`rust-toolchain.toml`. DuckDB's long C++ build so happens once per dependency change. Our own
crates are left out of the cache and compiled in every run. Clippy has its own cache, because it
keeps other files than a build does. CircleCI never overwrites a cache, so only the first run
after a dependency change saves one.

The step "Keep only the dependencies for the cache" (`rust-save`) names our own crates, one `-p` for
each. When you add or remove a crate, change that list. A crate that is missing there stays in the
cache.

`server-binary` and `rust-build` read the same cargo cache, and only `rust-build` saves it. The
server alone can need its dependencies with other features than the whole workspace does. So
before it saves, `rust-build` also builds the server alone. It skips that when the cache already
holds both, which the file `target/cached-for` in the cache says.

**Results.** Test results show per test in CircleCI's *Tests* tab. Playwright traces and
screenshots of failing browser tests are kept as artifacts. Shrunk failing inputs of the property
and fuzz targets (`proptest-regressions/`) are kept as artifacts of the long runs; commit them so
every later run replays them.

## Scope

`tools/ci.sh check` runs only what the change can break. It compares the branch on GitHub with the
place where it left `main`, looks at the changed files, and prints the scope and the reason. The
widest scope of any file wins.

| Scope (workflow) | When only these changed | What runs |
|---|---|---|
| `docs` (`pr-docs`) | Markdown files, `docs/`, `plugins/`, `.claude-plugin/`, `LICENSE`, `NOTICE` | `repo-checks` |
| `web` (`pr-web`) | `web/`, and anything above | `repo-checks`, `web`, the server build, browser journeys. No Rust tests, no clippy |
| `server` (`pr-server`) | `crates/alephgrid-server/`, and anything above | everything except the tests of the `alephgrid-core` package |
| `all` (`pr`) | anything else | everything |

These files are always `all`, though their folder is not: every `Cargo.toml` and `Cargo.lock`,
Markdown inside `crates/alephgrid-core`, `crates/alephgrid-auth`, `vendor/` and `tools/`, and the
files outside the crates that Rust tests read (`web/src/protocol.ts`,
`web/src/verify/vector.json`, `docs/samples/`). A Markdown file inside `crates/alephgrid-server`
is `server`.

The rule may run too much, never too little:

* A path that no rule names is `all`. So is a change that cannot be worked out, and `main` itself.
* A moved file counts under its old and its new name.
* `repo-checks` works the scope out again from the commit it checks. It fails if the run was
  started with a narrower scope, by hand or because someone pushed in between. Start it again,
  with `--all` if need be. A branch that is already merged has no changes left, so use `--all`
  there too.
* `tools/test-ci-scope.sh` tests the rule.

Its limits: the rule knows folders, not code. **A new test that reads a file outside its own crate
needs that file added** to `scope_of_file` in `tools/ci.sh`, and to its test. The scope `web`
relies on the browser journeys to notice a page that the server can no longer serve. The nightly
and release tiers ignore the scope and run everything.

## Setting it up (once)

1. **Sign in to CircleCI with GitHub** at <https://circleci.com>, choosing the `alephgrid`
   organization. If the organization restricts third-party access, an organization owner
   approves CircleCI under GitHub → organization Settings → Third-party access.
2. **Add the project.** In CircleCI open *Projects*, find `alephgrid`, choose *Set Up Project*,
   and pick *Use the `.circleci/config.yml` in my repo* on branch `main`.
3. **Check that pushes run nothing.** Push any branch: the pipeline appears with no workflows.
   That is expected. To hide even those empty pipelines:
   * Projects connected through the **CircleCI GitHub App**: Project settings → *Triggers*,
     remove the GitHub push trigger. Runs are then started only by hand or through the API.
   * Projects connected through the **GitHub OAuth app**: leave it; empty pipelines cost nothing.
4. **Create a personal API token** for `tools/ci.sh`: CircleCI → User settings → *Personal API
   Tokens* → *Create New Token*. Put it in your shell profile, not in the repository:

   ```bash
   export CIRCLECI_TOKEN=<the token>   # in your shell profile
   ```

   For a GitHub App project, also add the two values from Project settings → *Overview* and
   *Pipelines*:

   ```bash
   export CIRCLECI_PROJECT_SLUG=circleci/<organization id>/<project id>
   export CIRCLECI_DEFINITION_ID=<pipeline definition id>
   ```

5. **Start the first run** (it builds DuckDB from scratch, so it is the slowest):

   ```bash
   tools/ci.sh check main
   ```

6. **Turn on the nightly tier** (optional; it uses credits every night). In CircleCI open
   Project settings → *Triggers* (projects connected through the GitHub App: Project
   settings → *Project Setup* → *Add trigger* → *Schedule*), add a schedule on branch `main`,
   once a day at a quiet hour, and give it the pipeline parameter `run_nightly` = `true`.
   The `nightly` workflow also starts for any pipeline whose `pipeline.trigger_source` is
   `scheduled_pipeline`. A schedule cannot be set in `.circleci/config.yml`. Check the first
   scheduled pipeline shows the `nightly` workflow. Failures are reported by CircleCI's
   usual notifications (Project settings → *Notifications*).

7. **Apply for CircleCI's open-source plan** (the repository is public) for more free credits.

## Running it

```bash
tools/ci.sh check              # PR tier on the current branch (pushed), Chromium only
tools/ci.sh check --all        # the same without a scope: everything
tools/ci.sh scope              # show the scope of the current branch and why; starts nothing
tools/ci.sh nightly my-branch  # the nightly tier, on a named branch
tools/ci.sh sign-check         # sign and verify a throwaway file and image
tools/ci.sh tap-check          # install the Homebrew formula on a Mac
tools/ci.sh windows-packages-check   # install the Scoop and winget packages on Windows
tools/ci.sh status             # workflows of the latest pipeline, with a link
tools/ci.sh status 42          # of pipeline 42
```

Or in the CircleCI app: open the project, choose *Trigger Pipeline*, pick the branch, add a
parameter of type boolean named `run_check` (or `run_nightly`) with value `true`, and start it.
Without a `scope` parameter everything runs.

## Cost notes

Each run uses credits: a VM with 4 CPUs for the Rust and browser jobs. The first run, and the
first after `Cargo.lock` changes, compiles DuckDB and takes longest; later runs restore it from
the cache. In that first run DuckDB compiles three times, side by side: in `server-binary`,
`rust-build` and `clippy`. A release starts without a cache, so there it compiles twice for the
tests (`clippy` waits for the cache of `rust-build`).

More machines make a run shorter, not cheaper: each one also has to start, fetch its files and
install its tools. The savings come from compiling the tests once, from smaller caches, and from
the scope. The archive of the test programs is large, and every job after `rust-build` fetches it,
because a job gets everything the jobs before it handed on. Only `rust-test` reads it. In the
nightly tier the long runs and the mutation tests fetch it for nothing. In a release so do `clippy`,
the draft release and the publishing jobs. The archive step of `rust-build` prints its size: 2.7 GB in pipeline 378, beside a server
binary of 495 MB.

Measured on 29 December 2026, one run each, with the scope `all` and warm caches unless said.
Minutes; a job on several machines counts from its start to the end of its last machine.

| Layout | Pipeline | Whole run | `rust-build` | `rust-test` | `clippy` | `e2e-chromium` |
|---|---|---|---|---|---|---|
| before: one machine for the Rust tests, two for the browser | 350 | 50 | 12.0 | 37.2 | 21.4 | 33.6 |
| tests compiled once, four machines each; cold caches | 366 | 56 | 23.0 | 7.9 | 14.4 | 32.2 |
| browser files split by time over six machines | 370 | 29.3 | 8.1 | 8.7 | 1.9 | 19.9 |
| the longest browser file in four parts | 372 | 22.4 | 7.9 | 8.1 | 1.8 | 13.1 |
| the server binary in a job of its own | 374 | 16.6 | 7.8 | 8.2 | 1.9 | 11.2 |
| the same, with the documentation tests and the stricter checks | 378 | 16.9 | 8.1 | 8.1 | 1.9 | 11.4 |
| browser shares from the minutes kept in the repository; first run of a new branch | 396 | 18.4 | 8.3 | 9.4 | 1.9 | 11.2 |

In the cold run DuckDB took 16.4 of the 23.0 minutes of `rust-build`.

The smaller scopes, one run each, on 29 December 2026:

| Scope | Pipeline | What ran | Minutes |
|---|---|---|---|
| `docs` | 383 | `repo-checks` only | 0.4 |
| `web` | 385 | no Rust tests, no clippy | `server-binary` 2.5, `e2e-chromium` 23.2 |
| `server` | 387 | everything but the engine's own tests | `rust-test` 4.5, `e2e-chromium` 23.3 |

`e2e-chromium` took twice as long in 385 and 387 as in 378. Up to then CircleCI split the files by
its own record of earlier times, which it keeps for each branch. A new branch has none, so it split
them by name, and one machine had 22 minutes of tests while another had 4. A whole check then
took about 27 minutes. That is why the minutes now stand in the repository.

Use **check** for pull requests, and **nightly** (or the schedule) after changes to storage,
collaboration or recovery. The release tier repeats the nightly checks on the tagged commit.

## What has actually run

Implemented is not the same as executed. As of 7 November 2026, and 29 December 2026 for the pr
tier:

| Tier | Implemented | Executed on CircleCI |
|---|---|---|
| pr (`check`) | yes | yes: the scope `all` passed on 29 Dec with the test gate and the fuzz targets (pipelines 366, 370, 372, 374 and 378, 824 browser tests in Chromium; 374 and 378 with the job `server-binary`, 378 with the documentation tests). A branch with three tests that fail on purpose ended red in exactly those jobs and machines, and each check named its test (pipeline 379; the branch is deleted). The scopes `docs` (383), `web` (385) and `server` (387) passed too; 385 and 387 showed the uneven split on new branches. The split by `web/e2e/minutes.json` passed as the first run of a new branch (pipeline 396: six browser machines with 9.2 to 9.7 minutes of tests each) |
| nightly | yes (7 Nov) | not yet: no schedule set up and not started by hand since these jobs were added |
| windows-release | yes (25 Dec) | yes, on 25 December 2026 (pipeline 172, without a cache), and on 30 December 2026 with the scoped npm name. The Windows tests in the form of a release ran twice that day. The first run passed (pipeline 437). In the second, one job that built the program and the tests ran out of time (pipeline 441), so it is now two jobs. They passed without a cache on 31 December 2026 (pipeline 452): `windows-build` 32.8 minutes, `windows-compile` 18.6, the tests on three machines 31.5, and the three machines compiled nothing again |
| sign-check | yes (31 Dec) | yes, on the branch that added it: the file and the image were signed and verified, and the documents name the same signer. A release has not signed anything yet |
| windows-packages-check | yes (1 Jan 2027) | yes, on 1 January 2027, on the branch that added it (pipelines 579, 586 and 602), with 0.7.0: both jobs passed. Scoop and winget installed, started and removed the program, winget without administrator rights and with them. 586 and 602 showed that both delete workbooks that 0.7.0 keeps inside the program's own folder. From 0.7.1 on, the program keeps them in the home folder, and the jobs fail if one is lost. That part runs for the first time with files for 0.7.1 |
| tap-check | yes (31 Dec) | yes, on the same branch, with the formula of 0.6.0: installed, tested, no audit findings |
| release | yes (test jobs and artifact check added 7 Nov) | yes: `v0.7.0-rc.1` (pipeline 538) and `v0.7.0` (pipeline 554), both before the signing jobs were added |

Run locally on 7 Nov: the test gate, `tools/mutants.py` (9 killed, 1 known survivor), the fuzz targets (64 cases each; then up to 5,000 cases
or 2 minutes each), `tools/release/verify.sh` against packaged stand-in archives (and its
failure on a tampered archive). Update this table when a tier first runs.

## Release safety

The release workflow holds publishing tokens, so a few things are checked in the repository
and a few must be set by the owner once.

In the repository:

* `tools/ci.sh release vX.Y.Z` releases only if the tag on GitHub names the same commit as
  the tag in your checkout, and that commit is on `main`. The `release-check` job checks the
  second part again, for a release started another way.
* A release restores none of the caches that runs share: npm packages and crates come from the
  registries, checked against the lock files. The jobs that make the published files restore no cache
  at all. A name with the pipeline's id would not be enough: any branch's job can save a cache under
  that name with something added, CircleCI takes it too, and unpacks all of it before a step can
  check it. Only the test jobs of a release share cargo caches named by the pipeline's id. They make
  nothing that is published.
* `release-windows` gets the compiled DuckDB from `release-windows-duckdb` through the workspace, and
  unpacks it only if its SHA-256 matches. The later jobs of the workflow download that file too and do
  not use it. Only `tools/ci.sh windows-release` lets `release-windows-duckdb` start from a cache that
  other runs share. That saves time, and it publishes nothing.
* `rustup-init.exe` for the Windows jobs is downloaded at a pinned version and started only if its
  SHA-256 matches. Version and hash are `rustup_version=` and `rustup_sha256=` in the command
  `windows-setup`; while one is empty, every Windows job stops. The hash is in
  `https://static.rust-lang.org/rustup/archive/<version>/x86_64-pc-windows-msvc/rustup-init.exe.sha256`.
  Update both together.
* Node for the Windows jobs is unpacked only if its SHA-256 matches. Version and hash stand in the
  command `windows-setup`; the hash is the line of `node-v<version>-win-x64.zip` in
  `https://nodejs.org/dist/v<version>/SHASUMS256.txt`. Update both together.
* The Rust test runner (`cargo-nextest`) is downloaded at a pinned version and unpacked only if its
  SHA-256 matches. Version and hash stand in one place, the `nextest-setup` command in
  `.circleci/config.yml`. The test programs reach the test machines through the workspace of the
  same workflow, never through a cache. To move to another version, in its own pull request:
  1. On the runner's GitHub releases page, open the release `cargo-nextest-<version>`. Next to
     `cargo-nextest-<version>-x86_64-unknown-linux-gnu.tar.gz` is a file with the same name and
     `.sha256` at the end. It holds the hash.
  2. Download the archive too, and compare: `sha256sum` must print the same hash.
  3. Put version and hash into `v=` and `sha256=`.
  4. Run `tools/ci.sh check --all`. `tools/test_shares.py` reads the runner's JSON list of tests and
     uses its `slice` partition, so read the release notes for changes to either.
* `cosign`, which signs the release, is downloaded at a pinned version and installed only if its SHA-256
  matches. Both stand in the command `cosign-setup`; the hash is the line of `cosign-linux-amd64` in
  the release's `cosign_checksums.txt`. Update both together, and run `tools/ci.sh sign-check` on that
  branch. `release-sign` has no context, so the tool runs without the publishing tokens there. In
  `release-docker` it needs the login to the registry. The other tokens are taken out of its environment.
* Third-party images in the release jobs run by digest, before the registry token is given to
  docker: `tonistiigi/binfmt` (arm64 emulation) and `moby/buildkit` (the image builder). To
  update one, look up the new digest (`docker buildx imagetools inspect tonistiigi/binfmt:latest`)
  and change it in `.circleci/config.yml` in its own pull request.
* `release-sbom` installs `cargo-cyclonedx` at a pinned version with `--locked` and holds no
  secrets. Update the version in its own pull request.
* npm: a version already on npm is skipped only when its `dist.integrity` equals this build's
  package (a re-run). Anything else under that name and version stops the job before the main
  `alephgrid` package is published, so it can never depend on a package someone else uploaded.
  Reserve the platform package names before the first release. The main package is published only
  once npm serves every platform package (`tools/release/npm_wait.mjs`).
* `release-npm` installs its own npm, pinned by version and checksum and with install scripts off.
  It downloads the package, compares its sha512 and stops when it differs. To update, change `v=`
  and `sha512=` together, in their own pull request. The registry lists the checksum as
  `dist.integrity`; the pin is the part after `sha512-`.
* PyPI: `release-pypi` installs `twine` and everything it depends on from
  `tools/release/pypi-requirements.txt`, by version and hash (`--require-hashes`), and runs `twine check --strict` before uploading. A wheel already on PyPI is skipped
  only when its sha256 equals this build's (a re-run; `SOURCE_DATE_EPOCH` from the tagged commit
  makes the wheels byte-identical); any other file under that name stops the job. Update the
  requirements file in its own pull request.

Once, by the owner (not visible in the repository; step by step in
[RELEASING.md](RELEASING.md#once-who-can-release)):

* CircleCI → Organization settings → Contexts → `release` → restrict it to a security group
  holding only the maintainers.
* CircleCI → Project settings → Advanced: *Pass secrets to builds from forked pull requests*
  off. This also keeps identity tokens, and so signatures, from forks.
* GitHub → Settings → Rules: a tag ruleset on `refs/tags/v*` so only maintainers can create,
  move or delete release tags.
* Prefer a token that can only push packages (`write:packages`) for the image, and a
  fine-grained token with *Contents: write* on this repository for the GitHub release, over
  one classic token with `repo` scope.
