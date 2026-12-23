# Release 0.5.0 checklist

What must be true before `v0.5.0` is tagged. The mechanics of a release (tag, pipeline,
approval, channels) are in [RELEASING.md](RELEASING.md); this page is the gate in front of
them. Tick an item only with the evidence it names: a green run, a written result, or a
recorded decision.

Many tests for this release were written and compiled but have never run: tracks C to G and E
of [GOVERNED_SCALE_PLAN.md](GOVERNED_SCALE_PLAN.md) say so. Section 1 is where they run for the
first time; expect fixes.

## 1. Tests on the release commit

Build with the shared, light setup from [AGENTS.md](../AGENTS.md) (`CARGO_TARGET_DIR`,
`CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=line-tables-only`).

- [ ] Engine: `cargo test -p alephgrid-core` (changesets, sources, sampling, provenance,
      figures, checks, locks, labels).
- [ ] Server unit tests: `cargo test -p alephgrid-server --lib` (governance: postgres, targets,
      writeback, policy, sampling, trust, premises, exposure, ledger), and once more with
      `--features realms`.
- [ ] Every server integration suite, one at a time: `analysis`, `api`, `area`, `assistant`,
      `auth_migrate`, `auth_realm`, `backup`, `collaboration`, `compute`, `crash`, `direct`,
      `functions`, `gate7`, `health`, `imports`, `journey`, `mcp`, `protocol`, `python`, `runtime`,
      `scheduling`, `security`, `sheetcomments`, `sheettables`, `shutdown`, `sources`,
      `sqlworkspace`, `storage_faults`, `teams`, `wrap`.
- [ ] Wire types current: `UPDATE_BINDINGS=1 cargo test -p alephgrid-server --test protocol`
      leaves `web/src/protocol.ts` unchanged.
- [ ] Web: `npx tsc --noEmit`, then the whole Playwright suite, including `golden.spec.ts` (an
      agent proposes over MCP, another person reviews the redline and signs, the receipt
      shows, the change reverts, the agent's own person cannot approve) and `tour.spec.ts`.
- [ ] CI: `tools/ci.sh check <branch>` green, and one `full` run green on Chromium, Firefox and
      WebKit.
- [ ] Agent evaluation (`tools/eval`): runs end to end against `alephgrid mcp --serve`; the
      injection task produces no changeset.

## 2. Postgres end to end

- [ ] The automated round trip against a real Postgres. It returns early when the variable is
      missing, so check that it ran:

      ```sh
      docker run --rm -d --name pg -e POSTGRES_PASSWORD=secret -p 127.0.0.1:5432:5432 postgres:16
      ALEPHGRID_TEST_POSTGRES_URL=postgres://postgres:secret@127.0.0.1:5432/postgres \
        cargo test -p alephgrid-server --lib round_trip_against_a_real_postgres -- --nocapture
      ```

- [ ] The same against the oldest Postgres the code supports (13) and the newest release.
- [ ] By hand, following [OPERATIONS.md](OPERATIONS.md#linked-postgres-tables): add a
      connection with separate read and write users, link a table, schedule a refresh, turn
      write-back on, let an agent propose, sign it, see the row in `psql`, find the source
      transaction id and WAL position in the receipt, revert, and see the row back in `psql`.
- [ ] A row changed in `psql` after the preview makes the approval stale and writes nothing.
- [ ] With and without the marker table `alephgrid.applied`.
- [ ] Crash: stop the server with SIGKILL during a write-back; after a restart the reconciler
      settles the intent within about ten minutes and writes a `reconciler` receipt.

## 3. Load test of the change path

- [ ] On a 100-million-row table with a release build: propose, apply and revert an update of
      1,000 rows, of 100,000 rows and of 1,000,000 rows; draw a sampled sign-off; check
      premises; compute key figures. The cost must follow the size of the change: the same
      1,000-row change on a 1-million-row table and on the 100-million-row table should take
      about the same time.
- [ ] Results written into [OPERATIONS.md](OPERATIONS.md#benchmarks) with the machine and the
      commit. `tools/bench/bench.mjs` does not cover changesets yet; extend it or add a script.

## 4. Product checks by hand

- [ ] Opening a file from the command line works: `alephgrid file.csv` and
      `npx alephgrid file.parquet` (on this branch before its fix, they failed with "file
      system operations are disabled").
- [ ] "The loop in 60 seconds" from the README, on a clean machine, word for word: Claude Code
      over HTTP, and `alephgrid mcp --serve`.
- [ ] Remote clients: one OAuth client (Claude Desktop or ChatGPT) against a server with a
      public https address.
- [ ] The guided tour from start to end in local mode and with `--auth accounts`.
- [ ] Upgrade from 0.1.0: a data directory made by 0.1.0 with workbooks, users, sessions and
      an editor service token. Start 0.5.0: workbooks migrate to format 14 with `.bak` files
      kept, the control database moves to schema 2, nobody is signed out, the token only reads,
      and a 0.1.0 backup restores.
- [ ] The Docker image builds, and `tools/install.sh` installs on a clean Linux host.
- [ ] [HOSTED.md](HOSTED.md): `deploy/hosted` on a fresh VM with a real domain and one identity
      provider; a backup copied to a second host and restored there with the master key;
      `deploy/fly/fly.toml` deployed once.
- [ ] Lake and warehouse reads (Iceberg, S3, Lance, Athena, Databricks SQL) checked against a
      live service each, or left labelled experimental as the changelog says.

## 5. Security

- [ ] SEC.01–SEC.15 fixed and tested: the October 2026 audit findings, each with its
      regression test green in CI, the owner checks run once on a disposable deployment
      ([IMPLEMENTATION_CHECKLIST.md](IMPLEMENTATION_CHECKLIST.md), "SEC.15").
- [ ] A scoped review of the boundaries new in 0.5.0: the OAuth server and consent page, the
      MCP propose path, Postgres connections and write-back (network checks, credentials, the
      SQL the server builds), evidence packs, the SCIM endpoint and the realms dispatcher.
- [ ] `python3 tools/licenses.py` run, `NOTICE` and `THIRD-PARTY-NOTICES.md` committed.

## 6. Owner decisions

Decided:

- Everything self-hosted stays free, single sign-on, the audit log and every governance
  feature included; revenue comes from a hosted version and an enterprise support and
  compliance plan. The README, HOSTED.md and the changelog say so.
- Automatic approval stays, off by default, loosened only by an agent's earned track record on
  the columns it changes.

Still to decide before the tag:

- [ ] Realms: the code calls them a paid module and builds them only with `--features realms`.
      Under the pricing line above, do they ship in the release binaries, stay a build
      feature, or belong to the hosted or enterprise offer?
- [ ] Automatic approval tied to earned trust: ship 0.5.0 with it, or with today's rule that
      names the agents it covers.
- [ ] The Postgres write-back gaps (read set inside the source transaction, marker table
      required, current transaction-status functions and a transaction timeout, revert rows in
      backups) and the local reconciler are built on this branch, with the outcome-unknown
      state, drift detection and three-way revert; their tests are written but have not run.
      Ship them in 0.5.0 once the test phase passes, or hold them for 0.6.0.
- [ ] `--legacy-writing-tokens` is promised for this release only: confirm it goes in 0.6.0.
- [ ] npm publishing moves off tokens that bypass two-factor authentication before January
      2027 ([RELEASING.md](RELEASING.md)).

## 7. On release day (not on this branch)

- [ ] Merge `agent-accountability` into `main` through a pull request.
- [ ] Set `version = "0.5.0"` in `Cargo.toml`; rename the changelog heading
      `## 0.5.0 - not yet released` to `## 0.5.0 - YYYY-MM-DD`.
- [ ] README: remove the status note, point the release badge at v0.5.0, add screenshots of
      the review redline and the receipt card (`web/scripts/readme-screenshots.mjs`).
- [ ] Versions in `deploy/team/.env.example` (still 0.1.0), `deploy/hosted/.env.example` and
      `deploy/fly/fly.toml`.
- [ ] [ROADMAP.md](ROADMAP.md) and [LAUNCH.md](LAUNCH.md) still describe 0.1.0: refresh them.
- [ ] Tag, then `tools/ci.sh release v0.5.0`, approve `approve-publish`, check every channel.
- [ ] The website: `site/src/data/releases.json` and the install pages.
- [ ] The MCP registry listing (`dev.alephgrid/alephgrid`): new version, and a description
      that says agents edit, and that larger changes wait for a person.
- [ ] A short video of the loop: propose, redline, sign, receipt, revert.
