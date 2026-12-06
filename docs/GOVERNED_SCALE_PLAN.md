# Governed changes at scale: plan

What people who would buy the product asked for (a persona panel, December 2026), and how each
piece is built so that it still works on billion-row tables and on a cluster. Feature ids
(F01...) refer to the panel's list.

## Rules every track keeps

- Work is set-based: a check, a lock or a mask is a SQL predicate or view that DuckDB runs. No
  per-row loops in Rust, no full-table copies on the change path.
- Cost follows the size of the change, not the size of the table.
- Policy and governance state that must agree across nodes lives in the control database
  (`store.rs`; shared in a cluster). Workbook-local facts (locks, checks, labels) live in the
  workbook, so they travel with backups and history.
- Agents still never commit. Every new path that applies a change goes through
  `capture_change` and leaves a receipt.
- Defaults keep today's behavior: no policy rules means one person decides, with separation of
  duties.

## Track A: the change path at scale (foundation)

**A1. Capture only the rows a change can touch.** Today `capture_change` copies every target
table before running the change, then diffs the copy against the table. Cost is O(table).

- `UPDATE ... WHERE p` and `DELETE ... WHERE p`: snapshot `SELECT * FROM t WHERE p` only. The
  rows a change can modify are a subset of the rows matching `p`. The diff runs against that
  snapshot.
- `INSERT` and `AppendRows`: no snapshot; inserted rows are those whose `_rf_id` is not in the
  table before the change. Record the id high-water mark (or the row count and id set bound)
  before running.
- `CreateTableFromQuery` and `ImportFile`: the table is new; no snapshot.
- Anything the planner cannot scope (a WHERE with a subquery that reads the target, for
  example) falls back to today's full snapshot, with a size limit and a clear refusal above it.
- Result: proposal and apply cost O(rows matched + rows changed).

*Built.* Each target of a capture has a scope (`changeset.rs`, `Scope`). An `UPDATE` or
`DELETE` copies only the rows it targets: the statement's own condition is evaluated once,
into its staging table, and the change copies those rows just before it writes
(`Workbook::scope_rows`). An `INSERT` or appended rows copy nothing: rows at or above the
table's id counter (`_rf_tables.next_id`, never reused) are the new ones. A new table copies
nothing. Descriptions, and anything else that cannot be scoped, copy the whole table, up to
2,000,000 rows (`FULL_SNAPSHOT_MAX_ROWS`); above that the change is refused and the message
says why. After the change, a row count check (rows now = rows before + inserted − deleted)
catches a change that reached beyond its scope; the capture then runs again with whole-table
copies. Counts, samples and the digest are the same as with whole-table copies, so a scoped
preview and an apply agree. Test: `crates/alephgrid-core/src/tests/changesets.rs`.

**A2. Batch approval (F01, part).** Approve several pending changesets in one sign-off. They
apply in creation order per workbook under one lease; each gets its own receipt; the batch
stops at the first one that is stale or fails, and says which.

*Built.* `POST /api/changesets/approve {items: [{workbook, changeset}]}` (at most 50;
`governance/changesets.rs`, `approve_batch`). Every workbook must allow the person to decide,
else the whole batch is refused ("not found" for a workbook they cannot see). Each changeset
goes through exactly the single approval path (rights, separation of duties, the space's rules,
checks, locks, the digest the person saw) and gets its own receipt. Order: per workbook by
creation time, workbooks by their oldest changeset. The batch stops at the first changeset that
is refused, goes stale or fails; the reply lists each changeset's outcome (`applied`, `pending`
when a rule still needs more approvals, the failing state, or `not_decided` after the stop) and
`stopped` says which and why. A person with a passkey signs the list once
(`POST /api/passkeys/batch-challenge`; the challenge covers every `workbook|changeset|digest`
line), and a `decision` receipt keeps that signature with the list. Change from the plan: each
changeset is applied in its own write job on the workbook, one after the other, not all under
one lease; another writer may commit between two of them, which the digest check already
covers. UI: the review inbox has a checkbox per change (and `x` on the focused row), "Approve N
selected…", a sign-off sheet that lists them, and a report of what happened to each.

## Track B: approval policy (F01, F02, F13, F22)

**B1. Tie-out checks as gates (F13).** A workbook keeps named checks: a read-only query that
returns one row with a boolean `ok` and an optional `message` (for example: the sum of
`amount` equals the control total). Checks run inside the change's transaction, after the
change, before commit:

- at proposal: results are stored on the changeset and shown in review;
- at apply: every check must pass, or nothing commits (the `keep` predicate).

Checks go through the same SQL policy as people's queries and have a time limit. Their cost is
whatever aggregate the owner wrote; DuckDB runs it.

*Built.* Checks live in `_rf_checks` (storage format 11; `crates/alephgrid-core/src/checks.rs`).
A check returns at least one row with a boolean `ok` and, optionally, `message`; it passes when
every row says `ok`. Saving one checks its shape (policy, no parameters, a boolean `ok`). The
capture runs every check after the change and before anything is kept, each stopped after 10
seconds; a check that errs or times out fails, and the checks after it are marked "not run"
(the engine takes the transaction back after an error). Results are stored with the effect
(`effect.checks`, not part of the digest). Apply keeps the change only when the digest matches
and every check passes; otherwise the changeset goes `stale`, and the reason names the check.

- People: `GET/POST /api/workbooks/{id}/checks`, `PUT/DELETE /api/workbooks/{id}/checks/{check}`
  (editors, people only, audited, in the workbook history), `POST /api/workbooks/{id}/checks/run`
  (what the checks say now). In the workbook: *Checks and locks…* in the command palette. The
  review page lists the results; Approve is disabled while one fails.
- Agents: the changeset (`propose_*`, `changeset_status`) carries `checks`, and the proposal's
  note says when one fails. `list_controls` (read scope) shows the checks and what they say now.

**B2. Period locks (F22).** A lock is `(table, date column, through date)`. Inside the change's
transaction, the engine counts rows in the snapshot (before) and in the changed rows (after)
whose date is on or before the lock. Any count above zero refuses the change. Counting runs
over the scoped snapshot from A1, so it is cheap. Locking records a proof: a digest over the
locked rows, in a receipt. "Verify lock" recomputes the digest later and shows whether the
locked rows changed.

*Built.* Locks live in `_rf_period_locks` (storage format 11; `crates/alephgrid-core/src/locks.rs`).
The count runs where every table change already records its undo copies (`undo_begin` with the
rows a change targets, `undo_finish` with the rows it changed or added), so one check covers
agents' changesets and people's cell edits, added and deleted rows and SQL changes; undo and
revert check both copies. The cost is a count over the rows the change touches. A refusal is a
policy refusal (`not_allowed`) that names the table, the day and how many rows: a proposal is
refused, an apply fails and writes nothing. The date column is a date, a timestamp without time
zone, or text written `YYYY-MM-DD`; rows without a date are not locked. If the column is
removed, changes to the table are refused until the lock is replaced. Not covered (they do not
record undo copies): find and replace, data transforms, refreshing a materialized table, table
cells that follow sheet values, and schema changes. Verify shows a change made through them.

- People: `GET/POST /api/workbooks/{id}/locks`, `DELETE /api/workbooks/{id}/locks/{lock}` (people
  who decide, recent sign-in; each writes a `decision` receipt with the table, day, row count and
  digest), `GET /api/workbooks/{id}/locks/{lock}/verify` (recomputes the proof: `intact`,
  `rows_now`, `digest_now`). In the workbook: *Checks and locks…*.
- Agents: `list_controls` lists the locks with the checks.

**B3. Policy rules and routing (F01, F02).** A space keeps an ordered list of rules. Each rule
matches on changeset facts that are already computed (tables, kinds of change, row counts,
changed columns, taint, proposer) and has one action:

- `auto_approve`: bounded. It never applies to deletes, tainted runs, locked periods or failed
  checks, and has a row ceiling (default 1,000). The receipt names the rule and its digest.
  Revert works as usual.
- `require`: needs N distinct approvers with a role. None of them may be the person the agent
  acts for. The changeset applies when the Nth approval arrives.
- `block`: refuse at proposal.

First match wins; no match falls back to one approver. Rule changes need an owner, step-up
re-authentication, and leave a receipt. Rules live in the control database; evaluating them
is O(rules) on metadata, never on rows.

*Built.* `crates/alephgrid-server/src/governance/policy.rs`; tables `policy_rules` and
`changeset_approvals` in the control database. A rule matches on `tables`, `kinds` (`insert`,
`update`, `delete`, `create`, `descriptions`), `min_rows`/`max_rows`, `columns` (columns whose
values an update sets: `changed_columns`, computed with the effect, not part of the digest),
`tainted` and `agents` (connection ids). An `auto_approve` rule whose bounds fail (deletes,
taint, a failing check, more rows than its ceiling, at most 100,000) does not apply; the next
rule is asked, and the review page says why it was skipped. Period locks refuse such a change
before any rule is asked.

- Proposal: `block` refuses it and records nothing. `auto_approve` records the changeset, then
  applies it through the same `apply_changeset` as a person (actor `policy:<rule id>`); the
  `change` receipt carries `decided_by.policy` with the rule id, name and digest, and
  `auto_approved: true`. People revert it as usual.
- Decision: rules are asked again with the current list, so a stricter rule also covers
  changesets already pending. `require`: each approval is checked (role, separation of duties
  whatever the self-approval setting, the reviewed digest) and stored with the digest; before
  the Nth, nothing applies, the person gets a `decision` receipt ("approval k of N"), and the
  changeset stays `pending`. The Nth applies it; the `change` receipt lists every approver.
  `block`: approval is refused. Rejection needs one person, as before.
- People: `GET/PUT /api/spaces/{id}/policy` (the whole ordered list; PUT is owners only, people
  only, recent sign-in; a `decision` receipt with each rule's digest and the list's digest). UI:
  space *Settings → Approval rules…*; the review page shows the rule that applies and the
  approvals so far, and the button says "Approve (k of N)".
- Agents: `changeset_status` of a pending changeset carries `policy` (rule, approvals needed,
  approvals so far). Local mode has one person, so rules that need two approvals never complete
  there.

## Track C: what agents may read (F15, F16)

**C1. Column labels and masking (F15).** Columns carry a label: `public`, `internal`,
`confidential` or `restricted`. An agent connection has a highest label it may read (default
`internal`). For agent reads, the engine binds each table name to a view that replaces columns
above the label with a mask (NULL, a hash, or the last 4 characters). Views are lazy: no copy,
filters still push down. The same rewrite covers `run_query`, `read_sheet`, descriptions and
samples returned to agents. An agent's proposal may not use a masked column in its SQL.

**C2. Read budgets and read audit (F16).** Each connection has a daily budget of rows and
bytes returned. Counters live in the control database (one budget across the cluster). Every
agent read is audited with tables, columns, rows and bytes. Passing the budget refuses further
reads and sends an alert through the notify webhook.

**Track C as built.** Both parts are in (tests written, not yet run: see the test phase).

- Labels: `_rf_labels` in the workbook, made by the first label set (no storage format bump),
  with the mask per column (`null`, `hash`, `last4`); they follow renamed tables and columns.
  The hash key is random, made by the server at the first label set, kept in `_rf_meta`.
  `GET`/`PUT /api/workbooks/{id}/labels` (editors set; tokens never). The grid shows a quiet
  tag in the header; the column menu has Label… and Labels of this table….
- Connections: `max_label` (default `internal`), `read_rows_per_day`, `read_bytes_per_day` on
  `agent_connections`; set at creation or with `PATCH /api/agents/{id}` (raising the label needs
  a recent sign-in). Result handles hash the masks they were read under.
- Engine: `alephgrid_core::labels`. A read for an agent (`Reader::run_query_as`,
  `explain_query_as`, `analyze_as`) computes the masked columns in its snapshot (formula columns
  inherit the labels they read), rewrites the parse tree so every table reference names a view,
  verifies the rewritten SQL from scratch and runs it under `NOT MATERIALIZED` CTEs. With nothing
  masked, the read is exactly a person's. `Reader::check_proposal` refuses proposals that name
  masked columns, by name or implicitly (`*`, whole rows, positions, natural joins, PIVOT).
- Budgets: `agent_read_usage` in the control database (atomic add per connection and UTC day;
  one alert per day claimed with a conditional update). Server defaults:
  `--agent-read-rows-per-day` (1,000,000) and `--agent-read-bytes-per-day` (1 GB). Results are
  counted once when pinned; schema cards, lake previews and changeset samples are counted as
  they are returned. Audit actions: `agent_read`, `agent_read_budget_exhausted`,
  `column_labels_set`, `agent_connection_changed`. Webhook event:
  `agent.read_budget_exhausted`.
- Left for later: labels on lake sources and on sheet cells; masking for service tokens; a
  per-space default label for new connections; a broadcast so other open grids redraw label tags
  at once (they do on the next table open).

## Track D: running it and proving it (F29, F21, F30)

**D1. Low-ops install (F29).** A container image and compose file, a one-command install script
(download, checksum, service unit), and scheduled backups using `backup.rs`
(`--backup-dir`, `--backup-every`, `--backup-keep`) with a `backup verify` command.

**D2. Auditor evidence pack (F21).** An export for a period: receipts with the public keys to
verify them, changesets with their redlines and approvals, policy versions in force, lock
proofs and check results, as one archive with a README on how to verify it. A read-only
`auditor` role can see workbooks, history and receipts but cannot change or decide anything.

**D3. Controls evidence (F30).** An admin report: members, roles, agent connections and tokens
with last use, configuration changes and backup history, as CSV and JSON.

**Track D as built (December 2026).**

- D1: `tools/install.sh` (download for the OS and CPU, SHA-256 and version check, systemd unit
  or launchd agent, `--dry-run`, `--archive` for a local build); the Dockerfile and three
  Compose files back up on a schedule into their own volume. `--backup-dir`, `--backup-every`
  and `--backup-keep` run online backups from a server task through `backup::run_online`, the
  same path as Administration's button. Each attempt shows in Administration, `/readyz`
  (`backups`), the metrics, the diagnostics bundle and the audit log. `alephgrid backup verify`
  and `GET /api/admin/backups/{name}/verify` check a backup against its manifest.
  Operations: [OPERATIONS.md](OPERATIONS.md#install), [Backups](OPERATIONS.md#backups).
- D2: the space role `auditor` (between viewer and editor) and the capability `audit` (owners
  and auditors only). Evidence packs per workbook or space and period: the receipt chain of the
  period with out-of-scope receipts as signed stubs, the keys, changesets with redlines and
  their check results (`effect.checks`), decisions and approvals (`changeset_approvals`), the
  approval rules in force at the start, now and each change (`policy_rules`, from its
  receipts), `_rf_checks` and `_rf_period_locks` with every lock verified and every check run
  at export, history, audit events and members, with a signed manifest, a README and a Python
  checker. `alephgrid evidence verify` checks a pack. Roles: [TEAMS.md](TEAMS.md#roles); packs:
  [SECURITY.md](SECURITY.md#evidence-packs). Auditors cannot be the deciding, publishing or
  approving role of a rule.
- D3: `GET /api/admin/controls` and `/api/orgs/{id}/controls`, JSON or CSV per section, with
  each space's approval rules and their digest; rule, check and lock changes count as
  configuration changes. Administration → Controls. [SECURITY.md](SECURITY.md#controls-report).

Scale: the pack reads one workbook at a time on a reader connection (verifying locks costs what
`GET …/locks/{id}/verify` costs: one pass over the locked rows); its chain segment is bounded
(500,000 receipts) and lists stop at 100,000 items, so the cost follows the period, not the size
of the tables. Changesets are exported as stored, so columns later tracks add travel without
changes here; other workbook tables named `_rf_*check*` or `_rf_*lock*`, and per-space
`*polic*`, `*check*` or `*lock*` tables with a `space_id` in the control database, are picked up
by name. Not done yet: a pack signed by a key other than the receipt key, scheduled backups of
realms other than `default`, and pushing backups off the host (copy them with any file tool;
`backup verify` checks the copies).

## Track E: connect to where the data lives (F06, F08)

This widens the server's network surface, so it starts after tracks A to D land.

**E1. Live reads from Postgres.** Structured connection fields only (host, port, database, user,
secret reference), never raw URIs. Private addresses are refused unless
`--allow-private-lake-endpoints`. The Postgres scanner is bundled at build time; nothing is
downloaded at run time. Tables appear as external tables, filters push down, and results are
cached by (query hash, source snapshot) with their freshness shown. Scheduled refresh (F07)
materializes a table on a timer.

**E2. Governed write-back (F08).** A changeset may target an external table that has a primary
key. Apply runs in one source transaction with optimistic concurrency:
`UPDATE ... WHERE pk = $1 AND col IS NOT DISTINCT FROM $before`. If any row count differs from
the review, the source transaction rolls back and the changeset goes stale. Large changes
load keys and values into a source temp table and apply with one `UPDATE ... FROM`. The write
credential is held by the server and used only by the apply path. The receipt records the
source transaction id.

## Later

Excel round trip with live formulas (F09), approval notifications by email or chat (F24),
untrusted-input marking in review (F19), credential lifecycle policy (F17), lineage (F05).

## Order

1. Tracks A+B (one stream: they share the change path), C and D in parallel.
2. Merge, then track E.
3. Test phase: unit, integration and browser tests for every track, then a load test of the
   change path on a 100-million-row table.
