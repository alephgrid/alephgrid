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

**Browser tests.** CircleCI splits the spec files over the machines by the time each file took in
earlier runs of the job, so that every machine is busy for about as long. It finds the times by the
file's name below `web/e2e` (`journey.spec.ts`), which stands as `classname` in the test report. The
first run on a new branch may have no times yet. It then splits the files by name, which is slower
but runs the same tests.

`entries.spec.ts` is too long for one machine, so it runs in four parts. The splitter treats each
part as a file of its own, with a time of its own (`entries.spec.ts:part-1-of-4`). `PARTS` in
`tools/e2e_shares.py` names such files. **Only a file whose tests need nothing from one another may
stand there**: each part starts its own server. After the number of parts changes, one run has no
times for them.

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
  * Somebody used *Rerun failed tests*. It gives the machines only some of the files. Use *Rerun
    workflow from failed* instead.
  * The test program stopped before its end, so its report is missing or short. The step of the
    tests says why.
* Tests of a file in `PARTS` that fail in CI, but pass when the whole file runs, can depend on each
  other. Make them independent, or take the file out of `PARTS`.

To repeat a run, always use *Rerun workflow from failed*.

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

In the cold run DuckDB took 16.4 of the 23.0 minutes of `rust-build`. The scopes `server`, `web`
and `docs` are still to be measured.

Use **check** for pull requests, and **nightly** (or the schedule) after changes to storage,
collaboration or recovery. The release tier repeats the nightly checks on the tagged commit.

## What has actually run

Implemented is not the same as executed. As of 7 November 2026, and 29 December 2026 for the pr
tier:

| Tier | Implemented | Executed on CircleCI |
|---|---|---|
| pr (`check`) | yes | yes: the scope `all` passed on 29 Dec with the test gate and the fuzz targets (pipelines 366, 370, 372, 374 and 378, 824 browser tests in Chromium; 374 and 378 with the job `server-binary`, 378 with the documentation tests). A branch with three tests that fail on purpose ended red in exactly those jobs and machines, and each check named its test (pipeline 379; the branch is deleted). Not yet with the scopes `server`, `web` and `docs` |
| nightly | yes (7 Nov) | not yet: no schedule set up and not started by hand since these jobs were added |
| release | yes (test jobs and artifact check added 7 Nov) | never (needs the `release` context and a tag) |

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
* A release restores no cache that a branch's job can have written: npm packages and crates come
  from the registries, checked against the lock files. Its test jobs share a cargo cache under the
  pipeline's own id, and the jobs that make the published files use no cache.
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
  off.
* GitHub → Settings → Rules: a tag ruleset on `refs/tags/v*` so only maintainers can create,
  move or delete release tags.
* Prefer a token that can only push packages (`write:packages`) for the image, and a
  fine-grained token with *Contents: write* on this repository for the GitHub release, over
  one classic token with `repo` scope.
