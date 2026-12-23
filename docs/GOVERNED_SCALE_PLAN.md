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
- Agents commit only through `governance/direct.rs` (small, undoable changes). Every other path that applies a change goes through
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
removed, changes to the table are refused until the lock is replaced.

Paths without undo copies are covered too (December 2026): find and replace applies as an SQL
change and its undo is checked against the rows it restores; refreshing a materialized or linked
table must leave the locked rows' values as they were (compared by values: a refresh gives rows
new ids), else it is refused and nothing changes; a transform writes a new table and may not
replace one with locked rows; while a lock holds rows, stored columns cannot be added, removed
or retyped and the table cannot be dropped, while renaming a column or the table is allowed and
the lock follows. New locks record a values-only proof (`v2:`), so a rename keeps it. Still not
covered: table cells that follow sheet values; Verify shows a change made through them.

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
`tainted`, `agents` (connection ids) and `amount` (`table`, `column`, `at_least`, `at_most`:
the largest absolute value of the column among the rows the change adds, changes before or
after, or deletes). Amounts are valued at proposal on exactly the rows the digest covers,
through the same valuations as exposure budgets (F3), so rules still read no rows. An amount
that could not be valued (a missing or non-numeric column, a rule added after the proposal)
satisfies `at_least` and fails `at_most`: a stricter rule still applies and a looser one does
not. An `auto_approve` rule whose bounds fail (deletes,
taint, a failing check, more rows than its ceiling, at most 100,000) does not apply; the next
rule is asked, and the review page says why it was skipped. Period locks refuse such a change
before any rule is asked.

*Owner's decision (December 2026): approval in advance only for agents that earned it.* An
`auto_approve` rule stays off by default and must name a track record (`trust`: `min_rate`, 0.5
to 1, and `min_outcomes`, 1 to 1,000). It applies only when the proposing agent's earned record
(G2, with decay when the space sets a half-life) meets the bar on every column the change
touches (`*` for rows added or deleted); otherwise it is skipped with the reason ("kept 91% of
the time, below the rule's 98%") and the next rule decides. A stored rule without a bar approves
nothing; one cannot be saved without it. The `change` receipt holds `earned_trust`: the bar and
the records that met it. Rules also match `premise_moved` (the evidence moved since the read:
a premise no longer holds, or its tables changed even where its rows still hold; checked again
at the decision) and `unread_rows` (read proof, I1), and a `require` rule may set
`require_read`: approval is refused while the change touches rows its agent never read.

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
- Lake sources and sheets (December 2026): owners label a lake connection's columns
  (`lake_labels`, `GET/PUT /api/spaces/{id}/lake/{conn}/labels`); an agent's `query_lake` reads
  `src` through a view that masks the columns above its label (the raw view is unreachable).
  Sheet ranges carry labels (`_rf_sheet_labels`): cells pasted from labelled table columns take
  the highest label, a labelled range copied elsewhere carries it, people label ranges
  (`PUT /api/workbooks/{id}/sheet-labels`), and `read_sheet` masks them, hiding formula values
  while any range is masked for the agent.
- Left for later: masking for service tokens; a per-space default label for new connections; a
  broadcast so other open grids redraw label tags at once (they do on the next table open);
  labels on sheet values copied from tables by `table_to_sheet` and sheets made from queries.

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
by name. Since track H, packs are signed by the evidence key, apart from the receipt key. Packs
also hold `policy/exposure_usage.json` (every budget of the space, of its connections and of the
people they act for, what each used, and every usage row by changeset) and
`policy/trust_and_approvers.json` (trust settings and approver scorecards). Backups are copied
off the host to an S3-compatible bucket when configured (`offsite.rs`,
[OPERATIONS.md](OPERATIONS.md#backups)). Not done yet: scheduled backups of realms other than
`default`.

## Track F: evidence, key figures and exposure (December 2026)

A second panel (ideas N02, N12, N13) asked for three things: a change must not be applied
when the data its agent read has moved; every change must show the money it moves; and each
agent needs a limit, in business terms, on what all its changes together may move.

**F1. Premise pins (N02).** *Built.* Every pinned agent read (`run_query`,
`run_saved_query`, `preview_table`, `read_sheet`, `run_analysis`; `fetch_result` pages a read
already pinned) becomes a premise of the connection's run, kept in the control database
(`agent_premises`, so a labelled run spans a cluster): the request (SQL normalized for
people), the tables it read with their data revisions (formula lookups included), the
workbook revision, the row count, and a keyed digest of the masked result (HMAC under the
server's key, rows in any order, so a digest of a one-number result cannot be guessed back).
Values are never kept, except the numbers of a one-row result the agent gave a `tolerance`
(0.02 is 2%), sealed under the server's key. A read that kept fewer rows than it matched is
pinned by its tables only (`coarse`). The latest read of the same request replaces the
earlier one; a run keeps at most 200, for 7 days.

- Proposal: the run's premises for the workbook (the newest 25, `MAX_PREMISES`) are checked
  and attach to the changeset in its effect, outside the digest (`effect.premises`, no storage
  format change). A premise that moved since it was read refuses the proposal and says which.
  Receipts carry `premises_digest`.
- Check (`governance/premises.rs`, `evaluate`): set-based first. A premise whose tables'
  data revisions did not move holds without reading a row. Only the others run again, through
  the same code as the tool, under the masks of the label recorded with the premise, each
  stopped after 5 seconds, all of a changeset's after 20; a premise that cannot be checked in
  time counts as moved (fail closed). Then the digest is compared, or the numbers against the
  tolerance. `Reader::table_changes` names what moved the tables: the changeset (title,
  proposer) and the person who approved it, or the edit and who made it.
- Approval: inside the write job that applies the change, just before its transaction (no
  other change can commit in between), every premise is checked again. One that moved makes
  the changeset `stale` with the evidence named, and the checks are stored on it. Batch
  approval goes through the same path.
- People: the review page shows "Evidence this change relied on": each read, then and now,
  and what moved it (with links to the changesets). Approve is off while evidence moved. The
  inbox says when approving a change would move the evidence of other pending changes.
- Agents: `changeset_status` carries `premises` with their checks. What moved the data shows
  as the table, the revision and whether a changeset did it, never a person or another
  agent's changeset. The stale `reason` names the read the same way.
- The `premise_moved` fact for approval rules is built (B3). Not done: ordering batch approvals
  by premise links, a conformance scenario in the governed-changes spec, and attributing sheet
  edits that moved a `read_sheet` premise (it is re-read, but the edit is not named).

**F2. Key figures and the AI-off view (N12).** *Built.* People who decide pin key figures per
workbook: a saved query without parameters (the first value of its first row) or a sheet cell
(`_rf_key_figures` in the workbook, made by the first pin like labels; no storage format
bump). Pinning checks the figure gives a number, is audited, written to the workbook history
and leaves a receipt. At most 10 per workbook.

- Preview (`Workbook::preview_change_measured`): each figure is computed before the change on
  the writer's connection outside the transaction, stopped after 5 seconds (a figure that runs
  out of time is shown as too expensive and not computed after), and after the change inside
  the preview's transaction, after the tie-out checks (sheet figures after the table cells
  follow the change). Stored in `effect.figures`, outside the digest. Applying does not
  recompute them.
- The review page shows the moves above the redline (`−$1.24M Q1 commit`, from and to), the
  sign-off sheet lists them, and inbox rows show the largest one.
- Explain the move (`GET /api/workbooks/{id}/figures/{figure}/explain?since=`): the period's
  changes are grouped by writer (an agent connection for applied changesets, a person, or
  imports and refreshes); each group is taken back through the undo rules in a scratch
  transaction that always rolls back (`Workbook::figures_without`), and the figure computed
  there. A writer's share is the figure now minus the figure without its changes; the start of
  the period is the figure without all of them; what the shares do not add up to is "not
  split" (changes that interact, and changes that cannot be taken back). The dialog draws a
  waterfall; each bar lists its changes with receipt links and Revert for an agent's applied
  change.
- AI-off view (`GET /api/workbooks/{id}/figures/ai-off?since=`): every figure as reported,
  without all changes agents' changesets applied in the period, without each agent's, and
  without each of the newest 20 changesets.
- Costs: one scratch transaction per group, each figure stopped after 5 seconds, a view after
  30 seconds (groups left are marked not computed). Only the last 50 table changes keep the
  undo copies needed to take them back; older or larger changes, sheet edits and schema changes
  are named, not guessed. Scratch transactions run in the workbook's write job, so they hold
  other writers for their duration.
- Not done: attaching a backup read-only to reach further back than the undo store, splitting
  by model family, and a stable baseline from period locks.

**F3. Exposure budgets (N13).** *Built.* A space owner gives an agent connection budgets
(`exposure_budgets` in the control database; `GET`/`PUT /api/agents/{id}/exposure`, people
only, recent sign-in, receipt with each budget's digest), each for one workbook:

- `total`: an aggregate over the diff of a table, for example
  `sum((coalesce(new.qty, 0) - coalesce(old.qty, 0)) * coalesce(new.unit_cost, old.unit_cost))`.
  `old` is a changed or deleted row before the change, `new` a changed or inserted row after
  it, joined by row id (stored columns only).
- `per_key`: a row expression summed per value of a key column (`new.price / old.price - 1`
  by `sku`); each key has the limit, which catches ratcheting (five 4% cuts).
- `figure`: a pinned key figure's move.

Each has a direction (increases, decreases or both count), a limit, a rolling window in days,
a unit, and an action: `refuse` the proposal, or `block_approval`. Expressions pass the SQL
policy, must stay inside their parentheses (no `;`, comments or unbalanced parentheses) and
run on the table before they are saved (`Reader::check_valuation`).

- The preview runs each valuation inside its transaction on exactly the rows the effect
  digest covers (`effect.valuations`, outside the digest), each stopped after 10 seconds; a
  per-key valuation keeps the 1,000 largest keys. The applied effect equals the previewed
  one, so its value does too.
- Usage (`exposure_usage`, `exposure_keys`): what each pending or applied changeset of the
  connection moved in the budget's direction, within the window. The check and the reservation
  are one control-database transaction that first locks the budget rows, so splitting a change
  does not help and two nodes cannot both spend the end of a budget. A change's usage follows
  its state (`Store::decide_proposal`): rejected, withdrawn, stale, failed and reverted changes
  give their share back. A later change in the other direction does not.
- A value that cannot be computed counts as past the budget (fail closed). A proposal past a
  `refuse` budget is refused with a plain reason and nothing is recorded; past a
  `block_approval` budget it is recorded but approval is refused while it stays past (checked
  again at each decision), and an automatic approval rule does not apply it.
- People: Agent connections → Exposure lists budgets with a meter of what the connection used;
  the review page says what the change uses of each budget ("uses $41k of $250k a week: $120k
  used by the agent's other changes, $161k with this one").
- Agents: proposals return `exposure`; `list_controls` lists the budgets and use. Amounts are
  left out when the workbook has columns masked for the connection.
- Budgets per person acted for (December 2026): an owner gives budgets to a person (owner key
  `person:<user>`, `GET/PUT /api/spaces/{id}/people/{user}/exposure`); every change of every
  connection acting for them counts, reserved with the connection's own budgets (a refusal by
  one gives back the other's reservation). Evidence packs hold the usage (D2).
- Not done: budgets per model family, and approval rules that require more approvers past a
  budget (today: refuse or block).

Masking holds throughout: premises are rerun under the masks they were read with and store
only keyed digests; figure values and exposure amounts are not shown to an agent with masked
columns in the workbook.

## Track G: review that scales and trust that is earned (N05, N09)

From the second persona panel (December 2026). Both features keep the rules above: a person
still decides every change, and cost follows the change, not the table.

**G1. Sampled sign-off (N05).** A `require` rule can carry a sampled check: a tolerable error
rate and a confidence (for example 2% at 95%), from a row count up (default 1,000). A change of
that size is approved after a person checked a random sample of its rows, row by row. No decoy
values are ever shown: every sampled row is a real row of the change.

*Built.*

- Rule: `PolicyRule.sample` (`tolerable_rate` 0.001 to 0.2, `confidence` 0.8 to 0.999,
  `min_rows`, optional `strata_column` and `bands`, 2 to 10). Only on `require` rules; rules match
  tables, so a sampled check can be set per table. UI: *Approval rules…*, "Check a random sample
  from rows".
- When: once the proposal is recorded, its effect digest is fixed. Only then does the server make
  a 32-byte random seed and append a `sample` receipt with the changeset, the digest, the plan and
  `sha256(seed)` (the commitment). Then it draws. The agent cannot know the seed when it proposes,
  and it never sees the seed, the sampled rows or the marks before a decision (`changeset_status`
  says only how many rows a person checks). A rule added later is covered: the review page offers
  *Draw the sample* (`POST /api/workbooks/{id}/changesets/{cs}/sample`, people who decide).
- Draw (`alephgrid_core::sampling`, `Workbook::draw_sample`): the changeset's operation runs
  again inside a transaction that is rolled back, through the same capture as a preview, and the
  effect digest must equal the proposal's (otherwise the change would go stale and nothing is
  drawn). The population is the rows the change updates, inserts or deletes, by `_rf_id`. Each
  row's key is `sha256(seed ":" kind ":" _rf_id)`. Strata are the kind of change times bands of
  the strata column: `ntile(bands)` of a numeric column (value after the change; before it for
  deletes; empty values apart), the 7 most common values of a text column plus `other`, or none.
  Stratum h of N_h rows takes `min(N_h, ceil(n * N_h / N))` rows with the smallest keys. It is
  one set-based pass in DuckDB over the changed rows; a change of N ≤ n rows is checked whole.
- Math: attribute sampling with a zero-acceptance plan. n is the smallest n with
  `(1 - p)^n <= 1 - c` (149 rows for 2% at 95%). With k rows marked wrong, the exact one-sided
  Clopper-Pearson bounds on the error rate at confidence c decide: upper bound within p:
  *accept*; lower bound above p: *reject*; otherwise *full review*. Every stratum is sampled at
  least at the rate n/N, so the bound for a simple random sample of n rows holds (slightly
  conservative). When every row was checked, the rate is exact: accept with no wrong row,
  reject otherwise.
- Review: `PUT /api/workbooks/{id}/changesets/{cs}/sample {marks: [{kind, id, verdict, reason?}]}`
  (people who decide; never the person the agent acts for). The review page lists the sampled rows
  in the redline's marks with *Correct* and *Wrong…*, the progress, and the result in words with
  the math one click away. Approve stays off until every row is marked; *reject* keeps it off;
  *full review* asks the approver to confirm they checked every row (`full_review: true`), which
  the receipt records.
- Receipt: the decision receipt (applied, an approval of k of N, or a rejection) holds `sample`:
  the revealed seed, the commitment and the receipt that holds it, the plan, the population count
  and digest (SHA-256 over `kind:id:band` of every changed row, sorted), the strata, every sampled
  row id with its mark, and the evaluation. An auditor checks `sha256(seed)` against the
  commitment, rebuilds the population from the workbook history, and draws the same rows.
- Storage: `changeset_samples` in the control database (the seed stays there until a decision
  reveals it). Batch approval goes through the same gate, so a batch stops at a change whose
  sample is not done.
- Tests: `alephgrid-core` `sampling::tests` (plan size, bounds, decisions) and
  `tests/changesets.rs` (`a_seed_draws_the_same_stratified_sample_again`); the server gate in
  `governance::sampling::tests`.
- Monetary-unit sampling (`method: amount`, `amount_column`): rows are drawn in proportion to the
  absolute amount (after the change; before it for deletes). Rows at or above the sampling
  interval (total / n) are always checked; the rest by the smallest keys `-ln(u)/amount`, with u
  from the first 8 bytes of `sha256(seed:kind:id)`. A wrong row counts its whole amount; the bound
  is the wrong certain amount plus the Poisson upper limit for k wrong rows in n, times the rest's
  share. Plan: the smallest n with `-ln(1 - c)/n <= p` (150 for 2% at 95%). Rows without an
  amount are never drawn and are counted apart.
- Sequential sampling (`stages`, 1 to 4): when the marks leave the result open, a person draws
  the next look (`POST …/sample/expand`): the same seed and keys, so earlier rows and marks stay
  (an amount sample keeps its first threshold). Look s is evaluated at `1 - (1 - c)/s`
  (Bonferroni), so the overall risk stays at most `1 - c`. A `sample` receipt records each look.
- Left for later: splitting the rows marked wrong into their own changeset.

**G2. Earned trust and the overwrite guard (N09).** Every writer (an agent connection, a
person, a sync) earns a record per column from what happened to what it wrote. An owner can let
the record decide: a change that would overwrite values set by a writer with a better record on
the column is refused or flagged.

*Built.*

- Outcomes: `approved` (applied, by a person or a rule; each is also a write), `rejected`,
  `superseded` (the agent revised it: shown, not counted), `reverted` (applied, then taken
  back), `overwritten` (a person replaced what it wrote within the space's window, default 30
  days), and `written` (a person's or a sync's own edits). Column `*` stands for rows added or
  deleted. Kept = writes − reverted − overwritten, out of writes + rejected; a record counts from
  5 outcomes (owner-set). A writer without one counts as below any writer with one.
- Cell provenance (storage format 12, `alephgrid_core::provenance`): `_rf_provenance` holds the
  last writer of each cell a table change set, `(table, row id, column)` or `(table, row id, *)`
  for every cell of an added row. It is kept where every table change records its undo copies, so
  people's edits, SQL changes, added rows and applied changesets are covered. An applied
  changeset's cells are its agent's, with the changeset id, whoever approved it. The work is one
  set-based pass over the cells a change sets; a change of more than 1,000,000 cells, or one too
  large to undo, forgets the table's provenance instead, so no stale writer is reported. Undo
  forgets what the undone change wrote. Renames follow the table and the column.
- Outcome log: `_rf_outcomes` in the workbook, written in the same transaction: `written` per
  column and change, and `overwritten` when a person sets cells another writer set (grouped by
  that earlier write, with its revision and time). Pruned with the history (10,000 revisions).
- Counters (`governance/trust.rs`, control database): `trust_counters` per workbook, table,
  column and writer; `trust_labels` makes each outcome count once (keyed by the changeset, or
  `rev:<n>` outside changesets); `trust_watermarks` per workbook. Decisions label at once
  (apply, rejection, revert, a revision that supersedes). The workbook's outcome log is read past
  the watermark when a change in that workbook is proposed or reviewed. No ledger or history scan:
  a proposal costs the new outcomes since the last read plus one counter lookup per column and
  writer. Overwrite and revert labels also go to the receipt ledger (kind `outcome`).
- Guard (`trust_policy`, per space: `off` by default, `flag` or `refuse`; the window and the
  minimum outcomes): the preview computes which values of other writers the change overwrites
  (`effect.overwrites`, per column and writer; not part of the digest; agents never see who).
  `refuse` turns a contested change away at proposal with a plain reason and records nothing;
  `flag` records it, tells the agent a reviewer sees it as contested, and the review page lists
  the contested values with both records. `GET/PUT /api/spaces/{id}/trust` (PUT: owners, people
  only, recent sign-in, a `decision` receipt). UI: space *Settings → Overwrite guard…*.
- Where people see it: the review page's *Track record* ("this agent's changes to `status` were
  kept 97% of the time (33 of 34)") and *Contested* sections; Agent connections shows each
  connection's record in its row and per column under *Record* (`GET /api/agents/{id}/trust`).
- A revision may supersede only a changeset of the same connection; another id is "not found".
- Tests: `alephgrid-core` `tests/changesets.rs` (`provenance_follows_writers_and_outcomes`), the
  rate and comparison in `governance::trust::tests`.
- Decay (December 2026): owners set a half-life per space (`half_life_days`, 0 to 3,650; 0 is
  off, the default). The rate decisions use weighs each outcome by `0.5^(age / half-life)`,
  computed from the labels' times when a record is read; whether a record is established still
  counts outcomes whole.
- Approver scorecards: every person's decision is kept (`approver_decisions`) with what happened
  later to an approved change (reverted, overwritten within the window); `GET
  /api/spaces/{id}/approvers` (owners, auditors) and evidence packs.
- Rule conditions on a writer's record: `auto_approve` rules (B3).
- Left for later: imported outcome tables (appeal results), and a per-cell badge in the redline.

## Track I: what an agent read (N03, December 2026)

**I1. Read proof.** *Built.* Every changeset commits to exactly which rows its agent read in its
run, and approval covers the commitment.

- Leaves (`alephgrid_core::readproof`, `governance/readproof.rs`): every pinned read
  (`run_query`, `run_saved_query`, `preview_table`, `run_analysis`) records a leaf in the control
  database (`agent_reads`): the tool, the request's SHA-256, the revision, and per table the
  coverage, the row count and the SHA-256 of a roaring bitmap of the returned `_rf_id`s. Row ids
  only: masked values never enter it, in clear or otherwise. Bitmaps are kept 30 days.
- Which rows: a table page's ids; a query's parse tree gets each base table's `_rf_id` added to
  its select list (`rows` coverage, as many rows as the agent was given; a result the server cut
  shorter keeps the first rows' ids), or, with aggregates, `DISTINCT` or `GROUP BY`, the ids of
  rows its joins and `WHERE` pass (`filter`); CTEs, subqueries in `FROM`, set operations, table
  functions, tables a subquery reads, reads of more than 1,000,000 rows, and analyses count their
  tables whole (`table`, honest and coarse). The rewrite runs under the same masked views as the
  read, in a snapshot; when the workbook moved since the read, its tables count whole.
- Root: the run's newest 200 reads of the workbook form an RFC 9162-shaped Merkle tree (leaf
  `SHA-256(0x00 || leaf)`, node `SHA-256(0x01 || left || right)`). The root joins the effect
  digest's inputs (`reads|<root>`), so an approval, a passkey signature and an apply all cover
  it; the apply and a sample draw recompute the digest with it.
- Proposal: the capture names rows the change updates or deletes that no read returned
  (`effect.reads.unread`, count and up to 20 ids per table). `because: [{table, ids}]` cites
  rows the change relies on; a cited row the run never read refuses the proposal.
- Rules: `match.unread_rows` (true or false) and `require_read` on `require` rules (B3).
- Receipts carry `read_root`, the number of reads and the unread rows; read receipts carry each
  leaf's hash. `GET /api/workbooks/{id}/changesets/{cs}/reads` returns the leaves, whether the
  root recomputes, each leaf's inclusion proof, and the row ids while kept.
- Runs live in the control database (`agent_runs`), so a run id, its taint and its reads are the
  same on every node of a cluster.
- Not done: proof of rows read through sheets and lake handles, and an offline checker for the
  inclusion proofs in the evidence pack's Python checker.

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

**Track E as built (December 2026).** Tests are written and compile; none has run yet (see
the test phase). Changes from the plan, and why:

- Live reads are **linked tables**, not external tables the engine queries. The engine never
  reaches the network, so the server reads the source and the workbook keeps a copy that is
  refreshed. Filters and sorts run on that copy, at the engine's speed, and agents read it like
  any table, so masking, read budgets and premise pins apply without new code. The cost is
  freshness: it shows everywhere the table does.
- The client is in the server, not DuckDB's Postgres scanner: a pure-Rust client
  (`tokio-postgres` over rustls with the ring provider, versions pinned), so the TCP connection
  goes to an address the server checked, TLS is verified, and only SQL the server builds is
  ever sent.

E1, live reads (`governance/postgres.rs`, `governance/sources.rs`,
`alephgrid_core::sources`):

- Connection: a lake connection of kind `postgres` (space owners, people only): `host`, `port`,
  `database`, `user`, `sslmode` (`verify-full`, the default, or `disable`), an optional
  `ca_cert` (PEM), and the read password sealed like every lake secret. Never a URI: the host
  field takes a host name or an IP address and nothing else. Private, loopback and link-local
  addresses are refused at creation and again before every connection unless the server runs
  with `--allow-private-lake-endpoints`; `sslmode disable` needs that flag too (a server
  without accounts on loopback may reach its own private addresses, see SECURITY.md). The host is
  resolved once per connection, every address checked, and the TCP connection made to the
  checked address, so DNS cannot move it in between. Each session sets `search_path` to
  `pg_catalog`, UTC, a statement timeout (120 s), a lock timeout (10 s) and, for reads,
  `default_transaction_read_only`. `query_lake` refuses Postgres connections: agents never send
  SQL to a source. `browse_lake` and `POST …/lake/{conn}/test` list the tables and views the
  read credential may select.
- Link (`POST /api/workbooks/{id}/sources {connection, schema, table, name?, updated_column?}`,
  editors, people only): the server describes the table (columns, `format_type` types, primary
  key from `pg_index`), reads it in one `REPEATABLE READ READ ONLY` transaction (snapshot marker
  from `pg_current_snapshot()`, or `txid_current_snapshot()` before Postgres 13; the row count;
  then pages of 5,000 rows ordered by the key, `WHERE (k) > (last k)`; a view without a key
  through a cursor in the same snapshot), every value as the source's own text, into
  newline-delimited JSON and then Parquet (types mapped: integers, `real`, `double precision`,
  `numeric(p,s)` up to 38 digits, `boolean`, `date`, `timestamp`, `timestamptz`, `time`, `uuid`;
  everything else, and any column with a value its type cannot hold, stays as the source's
  text). At most 10,000,000 rows. The workbook imports the file as a new table and records the
  link in `_rf_sources` (made by the first link; no storage format change): connection, source
  table, columns with source types and key, snapshot marker, source row count, when and by whom.
  A `read` receipt pins the source, snapshot and row count. The link follows renamed tables and
  columns and goes with a dropped table.
- Query (`query` in place of `table`, Postgres only, needs SQL to be allowed): the result of one
  `SELECT` over the tables of one schema. The query is checked by the SQL policy and never sent
  to the source: the server reads the tables it names in one snapshot and runs it over those
  copies in the reader process. Such a link has no key: it is refreshed whole and never written
  back.
- Files (an `s3` connection): `schema` is the bucket and `table` a Parquet file or `folder/*.parquet`
  as the listing gives it. Read whole at each refresh, never written back.
- Preview (`POST /api/workbooks/{id}/sources/preview {connection, schema, table | query}`,
  editors, people only): the columns with their types and at most 50 rows; nothing is added.
- Refresh (`POST /api/workbooks/{id}/sources/{link}/refresh {full?}`, editors, people): the
  source's columns must still match the link (else: link it again). With a key, only changed
  rows are read when possible: by the owner's updated-at column (`>=` the last read's largest
  value, and a whole read at least once a day, for rows a late commit dated earlier), else by
  `xmin` against the last snapshot (Postgres 13 and later, tables only, fewer than 2^31
  transactions since), else whole. The workbook merges by key in one change
  (`Workbook::refresh_source`): rows that differ are updated, new keys added, and a whole read
  deletes keys the source no longer has. Rows that did not change keep their ids, so pending
  changesets on them stay valid. An incremental merge must leave exactly the source's row count
  (deletes are invisible to it); otherwise it is taken back and the table read whole. Without a
  key the rows are replaced. Like refreshing a materialized table, a refresh keeps no undo
  copies and period locks do not stop it.
- **Drift** (writes that skipped the ledger): the workbook keeps the source's rows as the last
  read saw them, one MD5 per key and link (`_rf_source_rows`, made by the first read, no storage
  format change; written when a table is linked and by every refresh). A refresh compares what
  it reads with that baseline, not with the copy, so people's own edits to the copy are never
  taken for changes at the source. Rows whose hash moved, keys that appeared and (on whole
  reads) keys that went, minus rows that equal what one of the ledger's own write-backs or
  reverts left there in the last day (`_rf_writebacks`, cast as the read was), are drift: who
  changed them and when is unknown, which rows is known. The refresh's outcome and its `read`
  receipt carry `drift` (counts and up to 100 keys); a refresh that finds any sets the link's
  flag (`source_links.drift`, shown as "changed at source" in the explorer and as a note with
  the keys in *Linked tables…* until an editor dismisses it with
  `DELETE …/sources/{link}/drift`), writes a `source_drift` audit event naming the rows, logs a
  warning and posts `source.drift` (counts only) to `--notify-webhook` when one is set. Links
  made before this have no baseline; detection starts with their next whole read. Set-based:
  hashes and anti-joins in the engine, cost O(rows read). Not done: change data capture from the
  source's log, which would also name the writer and the time.
- Schedule (`PUT …/sources/{link}/schedule {every_minutes}`, 5 to 10,080, editors): the server
  task wakes every 30 seconds, claims a due link with a conditional update in the control
  database (`source_links.next_refresh_at`, so two nodes never run the same one) and refreshes it
  as a bulk job on the workbook's write lane (`sched.rs`). A node that does not hold the workbook
  gives the claim back. Scheduled reads that change nothing leave no receipt.
- Freshness: `GET /api/workbooks/{id}/sources` lists each link with its control facts (schedule,
  last refresh, last error). The explorer marks linked tables and the footer shows "Linked · read
  3 min ago" for the open one; *Linked tables…* (File menu, command palette) refreshes,
  schedules, unlinks and, for owners, turns write-back on.

E2, governed write-back:

- Owners turn it on per linked table (`PUT …/sources/{link}/writeback {enabled}`: space owners,
  people only, recent sign-in, a `decision` receipt). Turning it on checks the source now: a
  table, not a view, with the same columns and primary key, type names the server will cast to,
  and a write credential that signs in. The write credential is a second user with its own
  password (`write_user` in the connection, the password sealed under a purpose of its own in
  `lake_connections.write_secret`), set at creation or with
  `PUT /api/spaces/{id}/lake/{conn}/write-credential`; listings say only whether one is set.
- Proposal: when the target writes back, the preview also collects every row the change writes,
  by key, with its before- and after-image as text (`WritebackRows`). The source's rules refuse
  it at once, with nothing recorded: a key column changed, a new row without a key, more than
  100,000 rows. The digest of those rows is kept with the proposal (`source_digest`). An
  automatic approval rule never applies such a change; the agent is told it writes to the
  source on approval.
- Apply (`governance/writeback.rs` `apply`, the one path every approval and batch approval
  takes). There is no atomic commit across the control database, the workbook file and the
  source, and no two-phase commit (most targets have no prepare phase, and Postgres advises
  applications against it). Every write follows one order instead, an outbox:
  1. **Intent.** A row in `source_writebacks` (status `intent`: attempt id, changeset, kind,
     who, the reviewed rows' digest) commits in the control database before the source is
     touched.
  2. **Workbook transaction.** The change runs again; its effect must equal the reviewed one,
     every check must pass, and the changeset is marked applied. Nothing is committed yet.
  3. **Source transaction** (READ COMMITTED, or SERIALIZABLE when the owner chose it for the
     table; `lock_timeout` 10 s, `statement_timeout` 300 s, and `transaction_timeout` 540 s on
     Postgres 17 and later): the idempotency marker first, in `alephgrid.applied` (a second
     attempt for the same changeset fails on its key: exactly once; the table is required, see
     below); then the rows the change only read (below); then the rows that change are
     locked in primary-key order (`FOR NO KEY UPDATE` for updates, which does not block
     foreign-key checks, `FOR UPDATE` for deletes), so two writers never wait on each other in a
     circle; then the conditional writes, each with its whole before-image
     (`UPDATE t SET c = $1 WHERE key = $k AND col IS NOT DISTINCT FROM $before …` over every
     column, so a change to any cell of the row, not only the changed ones, counts as moved;
     `DELETE` likewise), up to 500 rows one statement each, larger changes loaded into a
     temporary table with `COPY` and applied with one `UPDATE … FROM` and one `DELETE … USING`.
     New rows go in many per statement, leaving NULLs to the source's defaults. Every write has
     `RETURNING`, so the receipt and a later revert have the rows exactly as the source holds
     them (defaults and triggers included). At READ COMMITTED a conditional write re-checks its
     WHERE against the newest committed row after waiting for a concurrent writer, so the rows
     it writes are sound. **Rows the change only read** are checked in the same transaction:
     premise pins (F1) re-run reads against the workbook's copy, which can lag the source by a
     refresh interval, so the source transaction also re-reads, by key, every row of the linked
     tables of the same connection that the change's premises read or its SQL names (the
     written table included, its written rows left out), up to 100,000 rows per table, loaded
     with `COPY` into a temporary table, locked `FOR SHARE` in key order and compared with the
     copy column by column; a table read whole must also have as many rows. At SERIALIZABLE the
     locks are left out and the source's serializable snapshot isolation tracks the reads (and
     catches rows that appeared); a serialization failure runs the transaction again. A row
     that differs makes the changeset stale ("the data this change relied on moved at the
     source"). Tables of other connections, views and larger tables are checked only in the
     copy. A serialization failure or deadlock runs the whole
     transaction again, at most three times. Any row that moved (a count that differs from the
     review, a key already taken, a unique violation) rolls the source back; the changeset goes
     stale with the keys that moved, and nothing is written there or here. The rows must also
     have the reviewed digest. Before `COMMIT`, the source transaction id is recorded on the
     intent (`pg_current_xact_id()`, a 64-bit `xid8`, from Postgres 13; `txid_current()`
     before); if that fails, the source rolls back. Then `COMMIT`.
  4. **Workbook commit, then settle.** The workbook commits and the intent is settled
     `applied`. The `change` receipt carries `source`: the transaction id, its commit time, the
     rows written, the method, the reviewed rows' digest, the digest of the rows the source
     returned, whether a marker was written, the WAL position right after the commit, which
     evidence the ledger holds (`marker row and transaction id`), and which guards ran
     (`guards`: the effect digest, the whole-row compare-and-set, the isolation, the rows read
     checked at the source and those checked only in the copy, the marker). The record and the
     rows the source returned are kept in the workbook (`_rf_writebacks`, made by the first
     write-back, no storage format change) in the same transaction as the change.
  - **The marker is required.** Turning write-back on checks that `alephgrid.applied` exists
    with its columns and a unique key on (workbook, changeset), that the write user may insert
    into and read it and that the read user may read it (the reconciler asks with the read
    credential); otherwise write-back stays off and the refusal gives the DDL. An apply that
    finds it gone writes nothing and leaves the changeset pending. With the marker the
    reconciler's answer never expires, and a new row without a natural key is applied at most
    once.
- If the source commits and the workbook's commit then fails, the changeset is marked `failed`
  with a reason that says the source has the change, the intent is settled `unreconciled`, the
  server logs it at error level, writes an audit event (`writeback_unreconciled`) and a `change`
  receipt with the source transaction, and marks the link to reconcile: the scheduler reads the
  table whole at once, which brings the source's rows into the workbook. A source that cannot
  be reached or a lock held elsewhere leaves the changeset pending, so a person can approve it
  again. A connection lost while `COMMIT` was in flight leaves the intent open (in doubt).
- The reconciler (`writeback.rs` `settle`, run with the refresh schedule every 30 seconds, so
  also right after a start) settles every intent open for more than ten minutes, asking the
  source with the read credential: the marker is there, or `pg_xact_status` (`txid_status`
  before Postgres 13) says the transaction committed → the change is recorded in the workbook
  now, exactly once (the apply finds the
  committed attempt and does not write the source again; if the workbook's copy moved
  meanwhile, the table is read whole from the source instead); it aborted, or no transaction id
  was ever recorded (it is recorded before `COMMIT`) → the intent is closed and the changeset
  stays pending; still in progress → wait; the source no longer knows (its status was
  discarded) → the table is read whole and the case is logged as an error. Every settlement is
  a `decision` receipt from `reconciler`. The marker table is required, so the answer does not
  expire with the source's transaction status.
- Revert of a written-back change is a compensating change through the same pipeline: an intent
  (kind `revert`, its own marker key `<changeset>:revert`), the inverse rows built from what the
  source returned at apply (kept in the workbook, `_rf_writebacks`; an earlier version kept them
  in `writebacks/<changeset>.json` in the workbook's directory, still read),
  each row taken back only where every cell still holds what the change left, at the source
  first, then the workbook's own undo in the same workbook transaction
  (`Workbook::revert_changeset_writeback`). If a row moved at the source, nothing is reverted,
  there or here. The revert receipt names the source transaction.
- **Revert by three-way merge** (local changes and written-back ones alike): base = what the
  change left, theirs = before it, ours = now. `GET …/changesets/{cs}/revert-plan` computes, in
  the engine and set-based over the change's undo copies, every conflict per cell: a cell it set
  that holds another value now (with the value before the change, what it wrote and what is
  there now), a row it touched that was deleted since, a row it deleted that is back or whose
  place another row took, and, for a written-back change, every row that no longer holds at the
  source what the change left there (`at_source`, from a dry run of the inverse rows). The rows
  without a conflict are untouched. The plan's digest covers the revision and the conflicted
  rows. When there is none, Revert works as before. Otherwise the review page lists the
  conflicts and offers "Revert the N untouched rows"; `POST …/revert {plan_digest}` recomputes
  the plan inside the write job and refuses (nothing changes) if its digest is not the one the
  person saw, then takes back only the untouched rows: at the source first, through the same
  intent, marker key and whole-row conditional writes as any revert (a row that moved since the
  plan refuses it all), then here in the same workbook transaction. The conflicting rows stay
  exactly as they are, for a person. The changeset becomes `partly_reverted` (`reverted` when
  nothing conflicted), with a reason that counts what was left; the revision counts as taken
  back (no redo). The `decision` receipt carries `three_way`: the plan's digest, the counts and
  the first 20 conflicts. Keys are matched as text between the source and the copy. The source's
  dry run checks the first 1,000 rows; a move beyond them is caught by the conditional writes,
  which then refuse.
- **Revert a whole agent run.** Every changeset now records its run: the agent's `run` label,
  or the session's run id (one idle window of a connection), in the changeset and in the inbox
  index. `POST /api/runs/revert/plan {connection, run}` lists the run's applied changesets in
  the workbooks the person may decide on, newest first, each with its three-way revert plan
  (conflicts and untouched rows), and a digest over the list. `POST /api/runs/revert
  {connection, run, digest}` (people who decide, recent sign-in) recomputes the list and refuses
  if its digest is not the one the person saw, then reverts each changeset newest first through
  the single revert path (its own intent, source write-back and receipt) and stops at the first
  one with a conflict or a refusal, saying which; the older ones stay applied. A `decision`
  receipt (`run_reverted`) lists every changeset and its outcome. The review page of an applied
  change from a run offers *Revert this run…*. The inbox index keeps a connection's newest 200
  proposals, so a run is found among those.
- People: the review page says "This writes to *connection: schema.table* on approval" (or that
  the change touches only the workbook's copy, which the next refresh replaces), the sign-off
  sheet and its sentence say it again, inbox rows and the batch sign-off name the source, and
  the receipt card shows the source transaction, the evidence and, after a revert, the
  transaction that took it back.
- Tests: `alephgrid-core` `tests/sources.rs` (merge by key, ids kept, an incremental merge that
  misses deletes taken back, renames, the capture's rows, the source's rules, the four apply
  outcomes: applied, stale, pending, committed at the source only, and a revert that the source
  refuses or takes); the server's `governance::postgres::tests` (type names checked before they
  reach SQL, type mapping, every statement's text including locks and `RETURNING`, the plan,
  COPY escaping, how incremental reads are chosen), `governance::targets::tests` (digest,
  inverse, a revert built from the source's own rows) and `governance::writeback::tests`; and an
  end-to-end test against a real Postgres, run when `ALEPHGRID_TEST_POSTGRES_URL` is set
  (conditional write, moved row, commit status, preview, revert, digest check, the marker
  refusing a second attempt, a temporary-table change).
- Not done: write-back from people's own cell edits (they change the copy only), conflict
  resolution beyond "stale, propose again", sheets reading linked tables live, Postgres
  connections on behalf of a person, `RETURNING old.*` on Postgres 18 (the conditional WHERE
  already proves the before-image), and moving `source_links` and `source_writebacks` with a
  space to another realm (write-back is then off and the schedule gone until set again; the
  rows needed to revert travel inside the workbook).

### Change targets

Where an approved change is written is one small interface
(`governance/targets.rs`, `ChangeTarget`), so the ledger, the review and the receipts do not
depend on what holds the data. Postgres is the first implementation (`PostgresTarget`).

- `describe()`: columns with types and key, and a snapshot marker (where the target is now).
- `preview(rows)`: check reviewed rows against the target without writing: the rows' digest
  (`rows_digest`, the same on every target) and which rows moved.
- `apply(rows, reviewed_digest, intent)`: write the rows in one unit of work, each only if its
  before-image still holds, all or nothing, with an idempotency marker where the target allows
  one, refusing rows whose digest is not the reviewed one. Before it commits, it hands its own
  commit id to the ledger (`Intent::record`); a failure there rolls it back. Returns the commit
  id, its time, the counts, the method, the evidence and the rows as the target holds them now
  (`TargetCommit`).
- `revert(applied, intent)`: a compensating change through the same path, the `inverse` rows
  (inserts deleted, deletes inserted, updates taken back) built from the rows the target
  returned, each conditional on every cell still holding the value the apply left.
- `applied(changeset)` and `status(commit_id)`: what the reconciler asks after a crash: does the
  target hold this changeset's marker, did this commit commit.
- `evidence_details()` and `evidence_check(workbook, changeset, commit_id)` (defaults: none):
  facts particular to the target and how an auditor checks a commit there.

**Source evidence in receipts.** Every receipt that touched an external target carries
`source_evidence`, one shape for all targets (`targets.rs`, `SourceEvidence`): `target`,
`connection`, `object`, `commit_id` (Postgres: the `xid8` transaction id; later a warehouse
query or job id, a record store's request id), `committed_at` by the target's clock,
`log_position` (Postgres: the WAL position right after the commit), `snapshot` (reads),
`evidence` (how the ledger knows: `marker row and transaction id`, `transaction status`,
`snapshot marker and row count`), `check` (the query an auditor runs at the source) and
`details` (Postgres: server version, database, marker table, isolation). It is in the `change`
receipt of an applied write-back, the `decision` receipt of its revert, the receipt of a write
the workbook could not record, every reconciler settlement (`recovered: true`) and the `read`
receipts of linking and refreshing. The same record is kept in the workbook
(`_rf_writebacks`), so the evidence travels with it. Tamper evidence then rests on two systems:
an auditor checks the receipt against the source's own marker row and transaction status.

A target sees rows, never the operation: every changed row by key, before- and after-image as
text (`WritebackRows`). Errors keep one meaning everywhere: `SourceMoved` makes the changeset
stale, `SourceUnavailable` leaves it pending, `InDoubt` leaves the intent for the reconciler,
anything else fails it; `SourceCommitted` is the one case where the target and the workbook
disagree, recorded loudly and reconciled. The claim this supports, and no more: every source
change has a durable intent written first, is applied at most once, is applied only if the
reviewed rows are unchanged, and is either receipted or settled by the reconciler.

How the next targets map to it:

- **The workbook itself**: today's path, unchanged. `describe` is the table and its data
  revision; `preview` is the capture; `apply` is `apply_changeset` (digest check, then commit);
  `revert` is the undo rules. The local path has the same shape as a remote one: approvals,
  budgets, receipts and the inbox live in the control database, and a DuckDB transaction writes
  one database, so the control database and a workbook file cannot commit together. The
  changeset's own state commits with the data in the workbook (`_rf_changesets`, invariant 3), so
  the workbook says by itself whether a change landed; what can be lost in a crash between the
  two commits is the control side (the inbox entry's state, the receipt). The same intent,
  marker and reconciler pattern applies, and is built (`governance/intents.rs`):
  1. **Intent.** Every apply (a person's approval, a batch, an automatic rule) and every revert
     writes a row in `changeset_intents` (attempt, changeset, kind, who, the effect digest, the
     node and the process) before its workbook job runs. A second apply or revert of the same
     changeset is refused while one is open, here or at its source.
  2. **Marker.** The workbook's `_rf_changesets` row commits with the data.
  3. **Settle.** After the inbox index and the receipt are written, the intent is settled with
     the outcome and the receipt's number. A job that fails settles it `not_applied` (the
     workbook rolled back); one whose outcome is ambiguous settles nothing.
  4. **Reconciler** (at start and every 30 seconds): an intent is settled once its job is no
     longer running (a guard held by the job says so on this process; an earlier process's
     intents at start; another node's after its job time limit and five minutes). It reads the
     changeset in the workbook: applied, stale, failed or reverted → the inbox index is brought
     in line and the missing receipt written by `reconciler`, flagged `recovered`, never a second
     apply; still pending → `not_applied`. An intent whose write to a source is still open waits
     for the write-back reconciler.

  **Outcome unknown.** An apply whose result is ambiguous is never sent again automatically. A
  write-back whose connection was lost while the source committed leaves the changeset in state
  `unknown` (it cannot be approved again) and the intent `unknown`; a job that ended in a panic
  leaves the intent `unknown`. The review page says "Outcome unknown" (approve and revert wait,
  the page looks again every 10 seconds), the inbox marks the row and leaves it out of batch
  approval, agents' `changeset_status` says not to propose it again, and exposure budgets count
  it. The write-back reconciler asks the source after a minute (intents with a transaction id)
  or ten minutes: committed → recorded in the workbook exactly once; not committed → back to
  `pending` with a reason, for a person to approve again; the source no longer knows → `failed`,
  and the table is read whole. The local reconciler then writes the missing receipt.
- **Warehouses** (Snowflake, BigQuery, Databricks): `describe` from the information schema and
  the table's version (a time-travel id or snapshot id); `apply` loads the rows into a staging
  table and runs one `MERGE` whose `ON` matches the key and every before-image, inside one
  transaction where the engine has them (a multi-statement transaction, or a single `MERGE`
  checked by its affected-row count), with a marker row in the same transaction; the commit id
  is the query or job id, and `status` asks the engine's job history.
- **SaaS record stores** (Salesforce and the like): `describe` from the object's metadata, the
  snapshot marker from `SystemModstamp`; `apply` checks each record's modstamp and fields against
  the before-image, then writes with the store's batch or composite API, all or none where it
  offers that; the commit id is the job or request id. Where the store cannot write all or
  nothing, or keep a marker, the target says so in `describe` and the review page warns before
  approval.

**Built (December 2026): Snowflake, BigQuery, Salesforce, Google Sheets and Excel online**
(`connectors.rs`, `snowflake.rs`, `bigquery.rs`, `salesforce.rs`, `sheets.rs`, with
`outbound.rs` for checked HTTPS). Their tests compile; none has run against the services yet.
Changes from the sketch above, and why:

- One `MERGE` became `UPDATE … FROM`, `DELETE …` and an insert where the key is absent, each
  with its own row count checked inside the transaction (a `MERGE` gives one count for all
  three).
- Snowflake's transaction is one Snowflake Scripting block (sessions do not survive between
  SQL API requests); the staging table is made before `BEGIN`, since DDL commits silently. The
  commit id the ledger records first is the attempt's query tag, asked of the marker table and
  the query history; Time Travel only proves the before-state after the commit.
- BigQuery's job id is chosen by the server, so the ledger records it before the job exists. A
  lock conflict runs again as a new transaction after 60 and then 120 seconds.
- Salesforce is all or nothing only up to 200 records (one composite request); larger changes
  are several requests, taken back where possible when one fails, and recorded as committed at
  the source when not. Up to 24 records also carry `If-Unmodified-Since`.
- Spreadsheets (Google Sheets, Excel online) were added: a cell range with a header row and a
  chosen key column is a linked table. Neither API has a conditional write; the review page
  says an edit made between the last check and the write is overwritten.
- Every review page, sign-off sentence and write-back dialog states the target's guarantee
  (`connectors::guarantee`). The whole ladder, setup and test variables: docs/CHANGE_TARGETS.md.

## Track H: tamper evidence anyone can check (December 2026)

A signed hash chain proves only that the server's story is consistent with itself. Track H adds
what lets others hold the server to it, without breaking a receipt or pack made before.

**H1. Receipt log.** An RFC 9162 Merkle tree over every receipt, written in the receipt's own
transaction as complete subtrees (`log_nodes`), with C2SP checkpoints signed by a checkpoint
key of their own: at every sign-off and every minute while receipts arrive; sealed hourly with
ML-DSA-65 and SLH-DSA too. C2SP tiles, inclusion and consistency proofs are public (hashes
only). The hash chain stays as a compatibility view; older receipts join the tree at start.

**H2. Inclusion proofs for the approver.** A proof bundle per receipt (Download proof on the
receipt card), checked offline by `alephgrid receipts verify-proof`; the browser keeps the last
checkpoint it saw and verifies a consistency proof to the published one.

**H3. Witnesses.** `alephgrid witness` (init, watch, serve, poll) cosigns only consistent
checkpoints (C2SP tlog-witness, `cosignature/v1`); `--witness` and `--witness-quorum` make the
server publish only cosigned checkpoints; `--anchor-url` can point at a witness's `/anchor`.

**H4. Public anchors, hash only.** RFC 3161 time-stamps (`--tsa-url`) and OpenTimestamps
calendars (`--ots-calendar`) for sealed checkpoints; tokens checked on arrival and on every
self-verification; pending OpenTimestamps proofs upgraded hourly.

**H5. COSE and SCITT.** Receipts as COSE_Sign1 signed statements (Ed25519 and ML-DSA-65),
inclusion proofs as COSE receipts, checkpoints and pack manifests as COSE_Sign1; checked by the
offline verifiers.

**H6. Separate keys.** Receipts, checkpoints, evidence and a root key (SLH-DSA, hash-based) that
signs the key list at `/.well-known/alephgrid/signing-keys.json` and every rotation; rotation
(`alephgrid keys rotate-signing`) is a receipt, and verifiers follow it.

**H7. Self-verification.** Every hour: chain, log, signatures and anchors; a full pass daily;
`/readyz` (`ledger`), metrics, Administration → Receipt log and a webhook alert on failure.

**H8. Content addressing.** Evidence packs (format 2) and online backups named by the Merkle root
over their files, with per-file roots and proofs in a signed manifest, so one file can be
checked alone.

**Track H as built (December 2026).** All eight parts are in: `alephgrid-auth` holds the pure
parts (`merkle`, `note`, `cbor`, `cose`, `slh`) with published test vectors (RFC 6962/9162
trees, the Go signed-note example, RFC 8949 CBOR, a COSE_Sign1 cross-checked with OpenSSL); the
server holds `governance/{tlog,witness,anchors,signing,selfcheck}.rs`. Details:
[SECURITY.md](SECURITY.md#tamper-evidence). Scale: an append adds about two rows to `log_nodes`
and `log2(n)` lookups; a proof costs `log2(n)^2` lookups at worst; a checkpoint is one Ed25519
signature, a sealed one an SLH-DSA signature too (a background task, hourly). Evidence packs
carry one range proof for the whole period (`log2(n)` hashes), not one proof per receipt.
Not done yet: post-quantum witness keys, registration with an outside SCITT service, keeping
the root key in a KMS or offline, checking the TSA certificate chain inside Alephgrid (OpenSSL
does it), comparing an OpenTimestamps commitment with a Bitcoin block inside Alephgrid (`ots
verify` does it), drift detection for writes that skip the ledger.

## Later

Excel round trip with live formulas (F09) is built: [SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md#excel-round-trip).
Approval notifications by email or chat (F24),
untrusted-input marking in review (F19), credential lifecycle policy (F17), lineage (F05).

## Order

1. Tracks A+B (one stream: they share the change path), C and D in parallel.
2. Merge, then track E (built: see "Track E as built").
3. Test phase: unit, integration and browser tests for every track, then a load test of the
   change path on a 100-million-row table.
