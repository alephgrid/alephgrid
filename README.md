<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/alephgrid-horizontal-inverse.svg">
    <img src="assets/brand/alephgrid-horizontal-primary.svg" alt="Alephgrid" width="360">
  </picture>
</p>

<p align="center">
  <strong>The open-source ledger for changes AI agents make to business data.</strong><br>
  A person signs off on the exact rows, the change commits only if that data is unchanged,<br>
  and every change carries a signed receipt and an undo.
</p>

<p align="center">
  <a href="https://alephgrid.dev"><img alt="Website: alephgrid.dev" src="https://img.shields.io/badge/website-alephgrid.dev-047857"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-0B7A53"></a>
  <a href="https://github.com/alephgrid/alephgrid/releases/tag/v0.1.0"><img alt="Release: v0.1.0" src="https://img.shields.io/badge/release-v0.1.0-047857"></a>
  <img alt="Built with Rust and TypeScript" src="https://img.shields.io/badge/built%20with-Rust%20%2B%20TypeScript-555">
</p>

> **Status.** The sign-off loop on this page ships in 0.2.0, which is being prepared
> ([checklist](docs/RELEASE_0.2_CHECKLIST.md)). The published 0.1.0 packages let agents read
> but not propose changes to data. To try the loop today, [build from source](#from-source).

An agent connects over the [Model Context Protocol](docs/MCP.md) and reads your tables. When
it wants to change something, it proposes. Alephgrid runs the change inside a transaction and
rolls it back, so a person sees the real effect as a redline: every row added, changed or
deleted, with old and new values. The person signs off. Alephgrid runs the change again and
keeps it only if it does exactly what was reviewed and the data it read has not moved. Then it
writes a receipt, hash-chained and signed, and keeps what it needs to take the change back.

It runs on your laptop or your own server, as one binary. Your data stays there. The review
surface is a spreadsheet that handles tens of millions of rows, so a person can check a change
against the data around it.

## The loop in 60 seconds

```bash
npx alephgrid                 # or: uvx alephgrid · opens http://127.0.0.1:7878 in your browser
```

1. **Data.** The first visit starts a guided tour with sample data. Or drop in your own CSV,
   Parquet, JSON or XLSX file.
2. **Connect an agent.** In the hub, open a space's menu → **Agent connections…** → create a
   connection and copy its token. Then, for Claude Code:

   ```bash
   claude mcp add --transport http alephgrid http://127.0.0.1:7878/mcp \
     --header "Authorization: Bearer agc_…"
   ```

3. **It proposes.** Ask the agent for a change. With the tour's "Sample: invoices" workbook,
   for example: "Mark the invoices that appear in the payments table as paid." It reads, then
   calls `propose_sql_change`. Nothing is written. The reply has a review link.
4. **Review the redline.** Open **Review**. You see each changed row, the agent's reasoning,
   the reads it relied on, the checks, and the key figures the change moves.
5. **Sign off.** **Approve…** opens a sign-off sheet that says in one sentence what will apply.
   **Sign and apply**. If the data moved since the preview, nothing is written and the change
   goes stale.
6. **Receipt.** The page shows "Signed and applied" with the revisions, the effect digest and
   the receipt number.
7. **Revert.** **Revert** takes the change back as a new change, only where each cell still
   holds what the change wrote. Later work is never overwritten.

For a local agent that should start its own server, one line does it:

```bash
claude mcp add alephgrid -- npx -y alephgrid mcp --serve ./agent-data --open
```

`mcp --serve` serves that data directory to the one agent over stdio, gives it a one-day
connection that may read and propose, and opens the app in your browser to review what it
proposes.

To put an MCP server you already use under review, start it through `alephgrid wrap` with a
wrap hook's token. Reads pass through; writes become changesets a person approves, and
Alephgrid applies them, never the wrapped server:

```bash
claude mcp add shop-db --env ALEPHGRID_WRAP_TOKEN=agw_... -- \
  alephgrid wrap --server http://127.0.0.1:7878 -- \
  npx -y @modelcontextprotocol/server-postgres postgresql://readonly@localhost/shop
```

Add `--dry-run` to see how each of its tools is treated. Setup, rules and a Claude Desktop
example: [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md#wrap-any-mcp-server).

### The guided tour

The first time you open an empty library, a fourteen-step tour starts on the real screens. It
points at one control at a time and moves on when you use it: sample data (10 million
flights), a query, an agent connection with its MCP setup, then a change proposed by a
built-in "Sample agent" to a small invoices workbook, which you read as a redline in Review,
sign off, check the receipt of, and revert. The sample change is a normal pending changeset;
nothing is applied until you sign it. With `--auth accounts` it goes into a space of your own
that allows self-approval. Skip it at any time; Help > Take the tour starts it again.

## What Alephgrid guarantees

| | |
|---|---|
| **A person decides** | Agents read and propose. They never commit, and service tokens only read. The person an agent acts for cannot approve its proposals unless a space owner allows it. Deciding needs a recent sign-in; a passkey signs the decision when the person has one. |
| **Exactly what was reviewed** | Approval reruns the change and commits only if its effect digest (SHA-256 over every row it touches) equals the reviewed one, every tie-out check passes, no period lock is touched, and the agent's evidence has not moved. Otherwise nothing is written. |
| **Only if the data is unchanged** | In a workbook, applies are serial in one write lane. In Postgres, each written row is locked and conditioned on its whole before-image, the rows the change was computed from are checked again, all in one transaction, and a change applies at most once. |
| **A receipt** | Every agent read, applied change and decision is appended to a hash-chained ledger, signed with Ed25519 and ML-DSA-65. Anyone verifies it offline: `alephgrid receipts verify`. Auditors get evidence packs with a checker that needs only Python. |
| **An undo** | Revert is a compensating change, cell by cell. When later work touched some of the same cells, it lists the conflicts and takes back only the untouched rows; the rest stay for a person. For Postgres, it reverts at the source first. A whole agent run can be reverted at once. |

Where changes can be written today: **workbook tables** and **Postgres tables** linked into a
workbook with write-back turned on. Snowflake, BigQuery, Salesforce, Google Sheets, Excel
online and HubSpot are planned; each will state its own guarantee, and some will be weaker.

What it does not promise: no undo for irreversible actions, no receipt for writes that skip
it, no protection from conflicts in meaning that no check states, no schema changes. The full
table per target, and how far tamper evidence goes, is in
**[docs/GUARANTEES.md](docs/GUARANTEES.md)**.

## Controls

- **Approval rules per space**: ask for several people, refuse some changes, or approve in
  advance, within limits, for agents that have earned it. Automatic approval is off by default
  and never applies to deletes, to failing checks or to writes to an external source.
- **Sampled sign-off**: approve a large change after checking a random sample of its rows,
  drawn from a seed committed after the change was proposed.
- **Evidence (premise pins)**: every read an agent makes is pinned; if that data moves before
  approval, the change goes stale and the page says which read moved.
- **Key figures**: pin the numbers that matter; each change shows how it moves them, and an
  "AI-off" view shows each figure without the agents' changes.
- **Exposure budgets**: limit what all of an agent's changes together may move, in business
  terms, over a rolling window.
- **Tie-out checks and period locks**: queries that must hold after every change; closed
  periods nobody can edit.
- **Column labels and masked reads**, **read budgets**, **earned trust** per writer and column,
  an **auditor role**, **evidence packs** and a **controls report**.

Details: [docs/MCP.md](docs/MCP.md) and [docs/GOVERNED_SCALE_PLAN.md](docs/GOVERNED_SCALE_PLAN.md).

## What it is not

- **Not a gateway.** A gateway decides whether an agent may call a tool. Alephgrid decides what
  the change is, whether it is still valid when it commits, and how to prove and undo it. It
  sits behind gateways as the place changes are committed.
- **Not an AI.** There is no model inside. Agents bring their own, and what they read goes to
  their provider under its terms.
- **Not a log of everything agents do.** It records changes to structured data it can diff,
  apply on a condition and take back.

## Install

```bash
npx alephgrid                                       # npm, or: pnpm dlx / yarn dlx / bunx alephgrid
uvx alephgrid                                       # PyPI, or: pipx install alephgrid / pip install alephgrid
docker run -p 7878:7878 -v alephgrid-data:/data ghcr.io/alephgrid/alephgrid
```

or download `alephgrid-VERSION-TARGET.tar.gz` for Linux (x86_64, arm64) or macOS (Apple
silicon, Intel) from GitHub Releases and check it against `SHA256SUMS` (not yet signed). On
Windows, use Docker or WSL. The npm and PyPI packages hold the same binary (PyPI ships wheels
only; Linux needs glibc 2.31+ and pip 20.3+).

`alephgrid --demo-rows 10000000` adds a 10-million-row demo table. The Docker image starts with
accounts on: its log prints a one-time setup code for `/setup`.

### From source

Requires Rust 1.89+ (rustup installs the pinned toolchain from `rust-toolchain.toml`) and Node 20+.

```bash
git clone https://github.com/alephgrid/alephgrid && cd alephgrid
(cd web && npm install && npm run build)       # build the UI (embedded into the binary)
cargo build --release
./target/release/alephgrid --demo-rows 1000000
```

The first build compiles DuckDB from source, which takes several minutes.

### For a team, or hosted

```bash
sh tools/install.sh --version X.Y.Z --public-url https://grid.example.com   # a systemd service on 127.0.0.1
cd deploy/team && cp .env.example .env && docker compose up -d               # accounts, HTTPS through Caddy
```

With `--auth accounts`, people sign in with a password or single sign-on (OpenID Connect), and
spaces grant them roles ([docs/TEAMS.md](docs/TEAMS.md)). Without it (the default on your own
machine), there is no sign-in, the server only listens on 127.0.0.1, and only the browser
window it opened (or `alephgrid open`) can make changes; other programs on the machine only
read. Running it for others, backups, upgrades and restores:
[docs/OPERATIONS.md](docs/OPERATIONS.md). Running it for people who will not run a server, with
TLS, single sign-on, backups and what is not ready for many tenants:
[docs/HOSTED.md](docs/HOSTED.md).

### Options

| Flag | Env | Default |
|------|-----|---------|
| `--data-dir` | `ALEPHGRID_DATA_DIR` | `./alephgrid-data` |
| `--host` / `--port` | `ALEPHGRID_HOST` / `ALEPHGRID_PORT` | `127.0.0.1` / `7878` |
| `--auth local\|accounts` | `ALEPHGRID_AUTH` | `local`: no sign-in, loopback only |
| `--public-url` | `ALEPHGRID_PUBLIC_URL` | how people reach the server; needed for single sign-on and remote agents; https makes cookies Secure |
| `--oidc-issuer`, `--oidc-client-id` | `ALEPHGRID_OIDC_*` (secret: `ALEPHGRID_OIDC_CLIENT_SECRET`) | no single sign-on (an admin can also set it up in Administration) |
| `--session-hours`, `--session-idle-minutes` | `ALEPHGRID_SESSION_*` | 12 hours; ends after 120 idle minutes |
| `--step-up-minutes` | `ALEPHGRID_STEP_UP_MINUTES` | 60: deciding on an agent's change needs a sign-in this recent |
| `--backup-every`, `--backup-dir`, `--backup-keep` | `ALEPHGRID_BACKUP_*` | no scheduled backups; `.backups` in the data directory; 5 kept |
| `--master-key-file`, `--master-key-kms`, `--master-key-keychain`, `--master-key-command` | `ALEPHGRID_MASTER_KEY_*`, or the key itself in `ALEPHGRID_MASTER_KEY` | `.control/keys/master.key`, made at first start; back it up apart from the data |
| `--anchor-url` | `ALEPHGRID_ANCHOR_URL` | off: where to post the receipt chain's signed head every 10 minutes |
| `--witness`, `--witness-quorum` | `ALEPHGRID_WITNESSES`, `ALEPHGRID_WITNESS_QUORUM` | none: witnesses (`alephgrid witness`) that cosign the receipt log's checkpoints; 1 cosignature needed once one is set |
| `--tsa-url`, `--ots-calendar` | `ALEPHGRID_TSA_URL`, `ALEPHGRID_OTS_CALENDARS` | off: public time stamps of sealed checkpoints (hash only) |
| `--verify-every` | `ALEPHGRID_VERIFY_EVERY` | 1h: the server checks its receipts, log, signatures and anchors |
| `--notify-webhook` | `ALEPHGRID_NOTIFY_WEBHOOK` | off: events when an agent proposes or a person decides |
| `--agent-read-rows-per-day`, `--agent-read-bytes-per-day` | `ALEPHGRID_AGENT_READ_*` | 1,000,000 rows and 1 GB per connection per day |
| `--allow-private-lake-endpoints` | `ALEPHGRID_ALLOW_PRIVATE_LAKE_ENDPOINTS` | off: Postgres and lake connections must be public hosts |
| `--space-storage`, `--space-workbooks`, `--space-jobs`, `--space-open-workbooks`, `--space-compute-memory` | `ALEPHGRID_SPACE_*` | no limits (admins can set them per space) |
| `--memory-budget` | `ALEPHGRID_MEMORY_BUDGET` | 80% of RAM (or of the container's limit), shared by all open workbooks; spills to disk beyond it |
| `--threads` | `ALEPHGRID_THREADS` | all cores |
| `--disable-sql` | `ALEPHGRID_DISABLE_SQL` | SQL allowed; when set, every operation that runs user-written SQL is refused |
| `--no-browser` | `ALEPHGRID_NO_BROWSER` | opens a browser at start in local mode |
| `--demo-rows N` | | generate a demo workbook |

`alephgrid --help` lists every option. Commands:

| Command | What |
|---|---|
| `alephgrid mcp --url URL` (token in `ALEPHGRID_AGENT_TOKEN`) | connect an MCP client over stdio to a running server |
| `alephgrid mcp --serve DIR [--open]` | serve a data directory to one local agent over stdio, with the review page |
| `alephgrid wrap [--dry-run] -- CMD…` (token in `ALEPHGRID_WRAP_TOKEN`) | run a stdio MCP server under review: reads pass, writes become changesets |
| `alephgrid open` | open a browser window that can make changes (local mode) |
| `alephgrid list\|schema\|query\|result\|tools\|call … --json` | the agent tools from a shell, for scripts and CI |
| `alephgrid receipts verify FILE --public-key KEY` | check an exported receipt ledger offline |
| `alephgrid evidence verify PACK.zip --public-key KEY` | check an evidence pack offline |
| `alephgrid backup verify DIR [--deep]` | check backups against their manifests |
| `alephgrid keys rotate-master` | rotate the master key with the server stopped |

## The spreadsheet underneath

<p align="center">
  <img src="assets/screenshots/bigtable-light.png" alt="A 10,000,000-row flights table sorted by flight number and scrolled past row five million; the footer reads 10,000,000 rows and a notice says the sort took 0.7 seconds" width="100%">
</p>

Review needs the data in front of you, so Alephgrid is also a spreadsheet for data that does
not fit in a spreadsheet. Open a CSV or Parquet file with tens of millions of rows, then
scroll, sort, filter, edit and add calculated columns in your browser. Next to those big
tables, build ordinary sheets with formatting, charts and Excel formulas such as `XLOOKUP` and
`SUMIFS`, and point those formulas straight at the big tables. Everything runs on a DuckDB file
on your machine.

| | |
|---|---|
| <img src="assets/screenshots/workbook-light.png" alt="A sheet totalling a 20,000-row orders table with SUMIFS, formatted as currency and percentages, with a column chart of revenue by region"> | <img src="assets/screenshots/analyze-light.png" alt="The Analyze pane beside the orders table: a pivot of the sum of amount by region with a column chart"> |
| **Sheets with Excel formulas** that read whole tables | **Pivots and charts** from the Analyze pane, no SQL |
| <img src="assets/screenshots/sql-dark.png" alt="Dark theme: the 10,000,000-row flights table with the SQL workspace docked under the grid; a GROUP BY carrier query returned 8 rows in 21 ms"> | <img src="assets/screenshots/import-light.png" alt="Importing subscriptions.csv: each column with its detected type and sample values, above a preview of the first rows"> |
| **SQL when you want it**, docked under the grid (dark theme) | **Imports reviewed** column by column before they commit |

| | |
|---|---|
| **Import** | CSV/TSV (auto-detected), Parquet, JSON/JSONL, gzip as tables; **XLSX as editable sheets**. Drag and drop. Streamed, reviewed in a side pane with column types and samples |
| **Tables** | Virtual canvas grid for any number of rows; typed edits, insert and delete rows; add, rename and delete columns; calculated columns (`=[fare_usd] / [distance_mi]`); multi-column sort and filters over the whole table; saved views |
| **Linked Postgres tables** | Link a Postgres table or view into a workbook; it refreshes by key on a schedule, and approved changes can be written back ([operations](docs/OPERATIONS.md#linked-postgres-tables)) |
| **Sheets** | Excel formulas, cross-sheet references, named ranges, dynamic arrays, `LET` / `LAMBDA`; formatting, merged cells, frozen panes, charts, colour rules, comments; XLSX import and export |
| **Table formulas** | `=SUMIFS(orders[amount], orders[region], A2)` in a sheet cell runs as one query over the whole table, not one lookup per row ([table formulas](docs/TABLE_FORMULAS.md)) |
| **Analysis and SQL** | Summaries, pivots, joins, charts and column profiles without SQL; a SQL workspace with saved and live queries when you want it |
| **Functions** | Reusable functions as sheet formulas, SQL expressions or sandboxed [Python](docs/PYTHON_FUNCTIONS.md), with tests and versions |
| **Teams** | Organizations, spaces, owner/editor/auditor/viewer roles, invitations, password or OpenID Connect sign-in, passkey-signed decisions, SCIM, quotas, audit log, backups and an administration screen ([teams](docs/TEAMS.md)) |

The full inventory, including what is partial or not planned, is in
[docs/SPREADSHEET_FEATURES.md](docs/SPREADSHEET_FEATURES.md).

### Measured (20M-row table, 9 columns, debug build, 8-core / 8 GB laptop)

Indicative timings from one machine, not capacity limits; none are published yet.

| Operation | Time |
|---|---|
| Reopen the workbook after a restart | 3 ms (no rehydrate) |
| Fetch 100 rows at row 0 / 10M / 19.99M | 3–11 ms |
| Filter `carrier = DL AND origin = SEA` (125k matches) | 34 ms |
| Sort 20M rows by a float column | 0.95 s |
| Sum/avg/min/max of a column over all 20M rows | 28 ms |
| GROUP BY carrier via SQL | 39–57 ms |
| Edit 1 cell / paste 1,000 cells | 3 ms / 43 ms |

Reproduce with `alephgrid --demo-rows 20000000` and `docs/bench.mjs`. Release-build results
and a load test of the change path are not published yet.

## How it is built

* **DuckDB underneath.** Every workbook is one DuckDB file: columnar, compressed and parallel
  across cores. A change, its history entry and its changeset's state commit in one
  transaction. The engine never reaches the network.
* **IronCalc for sheets**, stored in the same workbook file.
* **Rust server** (axum, HTTP and WebSocket) with the UI embedded, MCP at `/mcp`, its own OAuth
  2.1 server for remote agents; **TypeScript client** with a canvas grid, no framework. Wire
  types are generated from Rust, and a test fails when they drift.
* **The receipt ledger** lives in the control database, apart from the workbooks. Its keys are
  apart from the master key, so old receipts verify after the master key rotates.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and the draft open spec for governed changes
over MCP, [docs/spec/governed-changes.md](docs/spec/governed-changes.md).

## Documentation

Start at [docs/README.md](docs/README.md). The most used pages:

| For | Read |
|---|---|
| Agents and their owners | [MCP](docs/MCP.md) · [Guarantees](docs/GUARANTEES.md) · [Governed changes plan](docs/GOVERNED_SCALE_PLAN.md) |
| Running a server | [Operations](docs/OPERATIONS.md) · [Hosted](docs/HOSTED.md) · [Teams](docs/TEAMS.md) · [Security](docs/SECURITY.md) · [Durability](docs/DURABILITY.md) |
| Spreadsheet users | [Features](docs/SPREADSHEET_FEATURES.md) · [Keyboard](docs/KEYBOARD.md) · [Table formulas](docs/TABLE_FORMULAS.md) · [Functions](docs/FUNCTIONS.md) · [Analysis](docs/ANALYSIS.md) |
| Contributors | [Contributing](CONTRIBUTING.md) · [Architecture](docs/ARCHITECTURE.md) · [Protocol](docs/PROTOCOL.md) · [Test strategy](docs/TEST_STRATEGY.md) |

## Development

```bash
cargo run -p alephgrid-server -- --demo-rows 1000000   # API on :7878
cd web && npm run dev                                  # UI with hot reload on :5173 (proxies to :7878)
cargo test -p alephgrid-server --test teams            # one suite at a time; see AGENTS.md
```

```
crates/alephgrid-core     the engine: DuckDB tables, formulas, IronCalc sheets, changesets
crates/alephgrid-server   the binary: HTTP, WebSocket, MCP, identity, governance, receipts, embedded UI
crates/alephgrid-auth     key derivation and keyed hashes (no HTTP, no database)
web/                      TypeScript client (canvas grid, review, UI) and browser tests
docs/                     user, operator and contributor documentation
```

README screenshots are generated from the running product by
[`web/scripts/readme-screenshots.mjs`](web/scripts/readme-screenshots.mjs).

## Roadmap

Next: the 0.2.0 release, with the test phase for what closed the write-path gaps
[GUARANTEES.md](docs/GUARANTEES.md) listed (the read set checked at the source, the marker
table, the local reconciler, outcome unknown, drift detection, three-way revert), and testing
the tamper evidence others can check (a Merkle log of receipts with checkpoints that a witness
you run cosigns, and public time stamps), then new change targets in the order teams using
Alephgrid ask for them.

## Free to run, and how the project is paid for

Everything you run yourself is free: single sign-on, the audit log and every governance
feature included. Run it inside your own network and check every receipt yourself. The project
plans to earn from a hosted version and an enterprise support and compliance plan.

[Apache-2.0](LICENSE). Use it, host it and build on it, commercially or not.

## Community

* Questions, ideas and bugs: [GitHub issues](https://github.com/alephgrid/alephgrid/issues)
  (for a bug, include steps to reproduce).
* Security problems: please report privately; see [SECURITY.md](SECURITY.md).
* Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Everyone taking part follows the
  [code of conduct](CODE_OF_CONDUCT.md).

Alephgrid was started by [Sparsh Prakash](https://sparsh.build) and is built with its contributors.
