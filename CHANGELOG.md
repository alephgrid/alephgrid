# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version may change
the storage format; such versions migrate workbooks on open and keep the old file (see
docs/OPERATIONS.md, Upgrades). Only the latest release receives fixes.

## 0.2.0 - not yet released

Agents can now change data, and every change goes through a person. An agent connected over
MCP proposes a change. Alephgrid runs it inside a transaction and rolls it back, so a person
reviews the real effect as a redline. On sign-off the change runs again and commits only if it
does exactly what was reviewed and the data it relied on has not moved. Each change gets a
hash-chained, signed receipt and can be reverted without overwriting later work. Postgres
tables can be linked into a workbook, and approved changes written back to them under the same
rules. What each target guarantees, and what it does not: docs/GUARANTEES.md.

Everything you run yourself stays free, single sign-on, the audit log and every governance
feature included.

### Read before upgrading

- **Storage format 12.** Workbooks migrate from format 9 when they first open (10: changesets,
  descriptions and regions; 11: tie-out checks and period locks; 12: who wrote each cell). The
  old file is kept as `data.duckdb.v<N>.bak`. There is no downgrade: back up first.
- **Control database schema 2 and a master key.** Sessions, service tokens, agent connections
  and invitations are now stored as `HMAC-SHA256(pepper, SHA-256(secret))`, with the pepper
  derived from a master key: `.control/keys/master.key`, made at first start, or
  `--master-key-file`, `ALEPHGRID_MASTER_KEY`, `--master-key-keychain`, `--master-key-command`
  or `--master-key-kms`. The control database migrates in place on first start and keeps
  `control.duckdb.schema1.bak`; nobody is signed out. Backups do not include the master key:
  keep a copy elsewhere and put it back after a restore, or everyone signs in again and tokens
  are made again.
- **Service tokens only read.** Tokens made as `editor` now act as viewers; the server says at
  start how many there are. `--legacy-writing-tokens` keeps them writing for this release only,
  and records each change they make in the audit log as unreviewed automation.
- **Local mode is stricter.** With `--auth local`, only the browser window the server opened (or
  one opened with `alephgrid open`) can make changes; other programs on the machine read.
  `--no-browser` skips opening one. `--unsafe-trust-loopback` keeps the old behaviour.
- **Scripts that use a session cookie** must send the `X-Alephgrid-CSRF` header and this
  server's `Origin` with every change. Bearer tokens are unaffected. The `Bearer` scheme is
  matched in any case, and an `Authorization` header with another scheme is refused instead of
  falling back to the cookie.
- **Static agent tokens (`agc_…`) work at `/mcp` only from the server's own machine.** Remote
  MCP clients sign in through the server's OAuth flow; `--allow-static-agent-tokens-remote`
  accepts static tokens from anywhere.
- **Sessions** end after 120 idle minutes (`--session-idle-minutes`). On https the cookie is
  `__Host-alephgrid_session`. Deciding on an agent's change needs a sign-in at most 60 minutes
  old (`--step-up-minutes`).
- Unknown `/api`, `/oauth`, `/scim` and `/.well-known` addresses answer 404 instead of the web
  app's page. Error messages the server sends with a refusal start with a capital letter.

### Agents propose, people decide

- **Revert a whole agent run.** *Revert this run…* on the review page lists every applied
  change of the agent's run (its label, or its session), newest first, with what would conflict,
  and reverts them as one reviewed operation: newest first, each with its own receipt, stopping
  at the first conflict. A receipt records the run revert.
- **Revert by three-way merge.** When later work touched some rows a change wrote, Revert no
  longer refuses outright: the review page lists the conflicts per cell (before, what the change
  wrote, now) and offers to revert only the untouched rows, at the source first for a
  written-back change. The conflicts stay for a person; the change shows as partly reverted and
  the receipt names the plan.
- **Apply intents and a local reconciler.** Every approval and revert records an intent in the
  control database before the workbook changes. If the server stops, a request is dropped or a
  job fails between the workbook's commit and the control side, a reconciler (at start and every
  30 seconds) reads the workbook's own record and writes the missing inbox state and receipt,
  flagged `recovered`. A change is never applied twice.
- **Outcome unknown.** A write-back whose connection was lost while Postgres committed is marked
  "outcome unknown" instead of being retried: the review page and the inbox say so, approving
  and reverting wait, agents are told not to propose it again, and the reconciler asks the
  source and settles it.
- **Changesets.** MCP tools `propose_sql_change` (an `INSERT`, `UPDATE` or `DELETE` on one
  table), `propose_table_from_query`, `propose_append_rows`, `propose_descriptions`,
  `propose_table_from_lake` and `propose_publish`, with `changeset_status`, `list_changesets` and
  `withdraw_changeset`. A proposal is previewed by running it and rolling back, and recorded
  with its effect: rows inserted, updated and deleted, samples, and a SHA-256 effect digest.
  `operation_id` makes retries safe; a revision can supersede a rejected changeset.
- **Apply only if unchanged.** Approval reruns the change and commits only if its effect digest
  equals the reviewed one; otherwise the changeset goes stale and nothing is written. Revert
  takes an applied change back through the undo rules, refused when later work touched the
  same cells.
- **Review.** A review page with the change as a redline (added, deleted and changed cells),
  the agent's reasoning, the operation and the evidence; an inbox across workbooks with batch
  approval of up to 50 changes; a sign-off sheet that says in one sentence what applies; a
  receipt card once decided. Review links open the change over the workbook.
- **Who decides.** A space's deciding role (owners by default). The person an agent acts for
  cannot approve its proposals unless the space allows self-approval. People with a passkey
  sign each decision with it, and the receipt carries the signature over the effect digest.
- **Agent connections** have scopes (`read`, `propose`) and act for a person; a connection is
  suspended when that person loses access. Runs that read free text are marked, and their
  changesets carry a banner in review.
- **`alephgrid mcp --serve DIR`** serves a data directory to one local agent over stdio and
  prints (or, with `--open`, opens) the page to review its proposals.
- **MCP protocol.** 2025-11-25 first, with output schemas on every tool; stateless transport
  (no `Mcp-Session-Id`); 2026-07-28 accepted. A call that needs a missing scope gets
  `insufficient_scope`. The server announces the draft `dev.alephgrid/changesets` extension
  (docs/spec/governed-changes.md).
- **Descriptions** for tables and columns in schema cards, set by people, proposed by agents,
  or imported from a dbt `manifest.json`.
- **A guided tour** of fourteen steps on the real screens, from sample data to a change by a
  built-in Sample agent that you review, sign, check the receipt of and revert. The hub's Get
  started panel lists the three steps from data to a signed change.

### Controls

- **Approval rules per space**, first match wins: `require` several people with a role,
  `block`, or `auto_approve` within limits (off until an owner adds a rule; never deletes,
  runs that read free text, failing checks, write-back, or more rows than its ceiling). Rule
  changes need an owner with a recent sign-in and leave a receipt. Rules can match amounts,
  for example "two approvers when any payment touched is 10,000 or more": the largest value
  of a column among the rows a change touches, valued on the reviewed rows.
- **Sampled sign-off.** A rule can ask that a large change be approved after a person checks a
  random sample of its rows. The seed is committed in the receipt ledger after the change is
  proposed; the decision receipt reveals it with the rows, the marks and the math.
- **Tie-out checks**: named read-only queries that must hold after every change; a failing
  check blocks approval and an apply that meets one writes nothing.
- **Period locks** with proofs: rows dated on or before a day refuse changes from agents and
  people alike.
- **Premise pins**: every agent read becomes evidence of what its run proposes next. If that
  data moves before approval, the change goes stale and the reason names the read.
- **Key figures and the AI-off view**: pinned numbers each change shows the move of; "Explain
  the move" splits a figure's change by writer; the AI-off view shows each figure without
  agents' changes.
- **Exposure budgets**: rolling limits on what all of an agent's changes together may move,
  over a table's changes, per key, or on a key figure.
- **Earned trust and the overwrite guard**: each writer earns a record per column from what
  happened to what it wrote; owners can flag or refuse agent changes that overwrite values a
  better-kept writer set.
- **Column labels and masked reads**: `public` to `restricted`; agents read columns above their
  connection's label masked (empty, a keyed hash or the last four characters), and may not
  use them in proposals.
- **Read budgets and the read audit**: rows and bytes per connection per day
  (`--agent-read-rows-per-day`, `--agent-read-bytes-per-day`); every agent read is audited
  with tables, columns, rows and bytes, never values.

### Receipts and evidence

- **Source evidence in receipts.** Every receipt that wrote to or read from a linked table's
  source carries `source_evidence`: the source's transaction id, its commit time, the WAL
  position, how the ledger knows and how to check it in the source database. The fields are
  the same for every kind of target. The review page shows them on the receipt.
- **Receipt ledger.** Every agent read, applied change and decision is appended to a ledger in
  the control database: canonical JSON, chained by SHA-256, signed with Ed25519 and ML-DSA-65.
  The public keys are at `/.well-known/alephgrid/receipts.pub`. `alephgrid receipts verify`
  checks an export offline; `alephgrid receipts export` writes JSONL or OpenLineage events.
- **Anchoring.** `--anchor-url` posts the chain's signed head every `--anchor-minutes` (10).
- **Public receipt page.** `/verify/r/<hash>` lets anyone with the link check a change or
  decision receipt in the browser, without signing in. The page shows no names, and no internal
  ids either: from this version a receipt's log entry (`alephgrid-receipt/v2`) holds a salted
  fingerprint of its space, workbook and actor, and the salt stays with the receipt. Receipts
  written earlier keep their v1 entries, which name those ids.
- **Evidence packs.** Owners and auditors export a workbook's or a space's receipts,
  changesets with redlines, decisions, approvals, rules, checks, locks, history and audit
  events for a period, with a signed manifest, a README and a Python checker
  (`alephgrid evidence verify`).
- **Auditor role**: reads like a viewer and may export evidence packs.
- **Controls report** for access reviews: roles, agent connections, service tokens with last
  use, configuration changes and backup history, as JSON or CSV.

### Data where it lives

- **Linked Postgres tables.** Space owners add Postgres connections (structured fields, TLS
  verified by default, private addresses only with `--allow-private-lake-endpoints`). Editors
  link a table or view into a workbook; the server reads it by primary key and refreshes it,
  only changed rows when it can, on request or on a schedule.
- **Write-back.** With write-back on for a linked table, an approved change is written to
  Postgres first, in one transaction, each row locked and written only if it still holds the
  reviewed before-image; then the workbook commits. An intent is recorded before Postgres is
  touched, the marker table `alephgrid.applied` (required before write-back can be turned on)
  makes it apply at most once, a reconciler settles writes a crash interrupted, and the receipt
  names the source transaction and WAL position. Transaction ids use `pg_current_xact_id()` and
  `pg_xact_status()` on Postgres 13 and later, and write transactions set
  `transaction_timeout` on Postgres 17 and later. Revert takes the change back at the source
  first, from the rows Postgres returned, which are kept inside the workbook so backups and
  realm moves carry them. A separate write credential is used only for this.
- **Write-back checks what a change read.** The rows a change was computed from (its evidence
  and the tables its SQL names, on the same Postgres connection) are checked again inside the
  write transaction, locked `FOR SHARE` or, if the owner chooses, at `SERIALIZABLE`; a source
  that moved since the last refresh refuses the write. The receipt says which guards ran.
- **Drift detection on linked tables.** A refresh compares what it reads with the source as the
  last read saw it and flags rows that changed there without a write-back of the ledger: which
  rows, never who or when. The explorer marks the table, *Linked tables…* lists the keys until
  an editor dismisses it, the audit log records `source_drift`, and `--notify-webhook` gets a
  `source.drift` event.
- **Lake and warehouse reads** (experimental): Iceberg catalogs, S3 Parquet and Lance through a
  sandboxed reader process with every read pinned to a snapshot, Athena and Databricks SQL, and
  reads on behalf of a person through this server's workload identity. Lake endpoints on
  private networks are refused unless `--allow-private-lake-endpoints` is set.
- **Regions**: a table, a result or a pinned lake source drawn inside a sheet.

### Identity and security

- An OAuth 2.1 authorization server for remote MCP clients (client ID metadata documents,
  PKCE, a consent page, rotating refresh tokens); headless agents that sign in with a key
  (`private_key_jwt`); optional DPoP-bound tokens.
- Single sign-on set up by an instance admin in Administration as well as by flags; SCIM 2.0
  provisioning; a device list with sign-out per session.
- Master key providers: a file, the OS keychain, a command, or AWS KMS.
  `alephgrid keys rotate-master` and `alephgrid keys compromise` with the server stopped;
  `POST /api/admin/keys/rotate` for single purposes on a running server. Offline backups can
  carry the keys, encrypted under a passphrase (`--include-keys`).
- Every operation is authorized through one command layer with risk classes; failed sign-ins
  are throttled across restarts.
- Cluster mode: a shared PostgreSQL control database (`--control-db`), each workbook served by
  the node that holds it, and signed messages between nodes for access changes. Realms, separate
  tenants on one server, in builds made with the `realms` feature.
- `--notify-webhook` posts signed events when an agent proposes or a person decides.

### Operations

- **Scheduled backups**: `--backup-every`, `--backup-dir`, `--backup-keep`; each attempt shows
  in Administration, `/readyz`, the metrics and the audit log. `alephgrid backup verify` checks
  backups against their manifests.
- **Install script**: `tools/install.sh --version X.Y.Z` installs a release as a systemd or
  launchd service after checking its SHA-256. The Compose files back up on a schedule.
- **Scripts**: `alephgrid list|schema|query|result|tools|call` with `--json`, and an OpenAPI
  document at `/api/openapi.json` with each route's access and risk class.
- **Metrics** for agent tool calls, the changeset funnel, decision latency and backups.
- **Docs**: GUARANTEES.md (what each target promises), HOSTED.md (running it for others),
  deploy/hosted (Compose with Caddy, an nginx example) and deploy/fly.

### Interface

- A new visual system for review and records: warm paper and graphite, one accent for focus,
  colours kept for added, deleted, changed and signed; bundled fonts, never fetched; one
  spacing scale; one date format on every screen; layouts that work on a phone.

### Fixed

- `alephgrid file.csv` opens the file again. The server copies it into the workbook's upload
  directory first, as for an upload, so the engine imports it with file access still off.
- Choosing another table tab before the first finished opening could leave the first table's
  rows under the second one's tab.
- Going back while a workbook loads no longer draws the workbook over the page you went to.

### Not done in this release

See docs/GUARANTEES.md for the full list. In short: rows a change read from linked tables of
another connection, or from tables over 100,000 rows, are checked only in the workbook's copy;
drift detection names rows, not who changed them (no change data capture); scheduled backups
cover only the default realm; tamper evidence has no Merkle log or witnesses yet.

## 0.1.0 - 2026-11-08

The first release of Alephgrid: an open-source, self-hosted spreadsheet for data that doesn't
fit in a spreadsheet. Open a CSV or Parquet file with tens of millions of rows, scroll,
sort, filter and edit it in your browser, and build ordinary Excel-style sheets next to it —
with formulas that read the big tables directly. Everything runs in one Apache-2.0 binary on a
DuckDB file on your machine; your data never leaves it. There are no seats, tiers or paywalls.

### Install

- `npx alephgrid` (also pnpm dlx / yarn dlx / bunx)
- `uvx alephgrid` (also `pipx install alephgrid` / `pip install alephgrid`)
- `docker run -p 7878:7878 -v alephgrid-data:/data ghcr.io/alephgrid/alephgrid`
- Downloads for Linux (x86_64, arm64) and macOS (Apple silicon, Intel) with `SHA256SUMS`,
  attached to this release. On Windows, use Docker or WSL.
- From source: see the [README](https://github.com/alephgrid/alephgrid#from-source).

Docs: [alephgrid.dev/docs](https://alephgrid.dev/docs/getting-started/)

### Sheets

- Excel-syntax formulas on an Excel-compatible engine ([IronCalc](https://github.com/ironcalc/IronCalc)):
  `XLOOKUP`, `SUMIFS`, dynamic arrays, `LET`, `LAMBDA`, cross-sheet references, named ranges,
  autocomplete and argument help. Compatibility is tracked publicly:
  [formula compatibility](https://alephgrid.dev/docs/reference/formulas/).
- Formatting (bold to number formats, borders, merged cells), frozen panes, row/column sizing
  and hide/unhide, all kept through XLSX import and export; zoom 50–200%.
- Charts (column, bar, line, area, scatter, pie) with a preview before they are saved, colour
  rules and scales, allowed-value lists, comments with replies.
- Keyboard-first editing: fill handle that continues series, paste special, find and replace
  across sheets, range sort and filters, undo/redo. Full list:
  [keyboard shortcuts](https://alephgrid.dev/docs/reference/keyboard/).

### Big tables

- A virtual grid over any number of rows: opening a workbook reads nothing into memory, sorts
  build a permutation instead of a copy, calculated columns compute only what you look at.
- Typed edits, insert/delete rows, add/rename/delete columns, multi-column sort, header value
  filters with counts, saved views.
- **Table formulas**: `=SUMIFS(orders[amount], orders[region], A2)` in a sheet cell runs as one
  query over the whole table, not one lookup per row.
- The Analyze pane: summaries, pivots, joins, charts and column profiles without SQL;
  deduplicate, split, trim and convert types with previews.

### Import and export

- CSV/TSV (auto-detected), Parquet, JSON/JSONL and gzip as tables; XLSX as editable sheets.
  Streamed, with column types and samples reviewed before commit.
- Export any table or filtered view as CSV, Parquet or JSON lines; sheets as XLSX with a
  report of anything XLSX cannot hold.

### SQL, when you want it

- A dockable SQL workspace — schema browser, autocomplete, `$parameters`, cancellable
  previews, saved and live queries with versions, tables from queries. It reads the workbook's
  own tables only, stays closed until opened, and `--disable-sql` turns it off server-wide.

### Your own functions

- Reusable functions as sheet formulas, SQL expressions or sandboxed Python (macOS Seatbelt /
  Linux bubblewrap, no network, fail-closed), with tests, published versions, pinning and
  rollback.

### Collaboration, teams and administration

- Several people on one workbook see each other's edits live, with a change history in which
  table changes can be taken back.
- `--auth accounts`: organizations, spaces, owner/editor/viewer roles (also from
  identity-provider groups), invitations, service tokens, password or OpenID Connect sign-in,
  quotas, audit log, backups and an administration screen.
- Per-workbook compute that sleeps when idle and wakes when opened; admins grant larger sizes
  with `--profile`.

### Agents (MCP)

- Read-only [Model Context Protocol](https://alephgrid.dev/docs/agents-mcp/) access per space
  or workbook, over Streamable HTTP (`/mcp`) or stdio (`alephgrid mcp`): schema cards, catalog
  search, reads, read-only SQL, saved queries and analyses — every result with a
  content-hashed receipt. Listed in the official MCP registry as `dev.alephgrid/alephgrid`.

### Security

- Ships the remediation from the 31 October 2026 security audit. Reporting:
  [SECURITY.md](https://github.com/alephgrid/alephgrid/blob/main/SECURITY.md).

### Known limits

- Full Excel parity is a long-term target, not a claim — the
  [compatibility page](https://alephgrid.dev/docs/reference/formulas/) says exactly what is
  verified, partial and missing.
- One server process per data directory; no distributed compute or multi-writer DuckDB.
- Native Windows builds, Homebrew/WinGet packages and a Helm chart come after this release.
- Before 1.0, a minor version may migrate the storage format on open (the old file is kept).
