# What Alephgrid guarantees, and what it does not

Alephgrid is a spreadsheet that agents can work in, with a ledger of what they change. A small
change that can be undone applies at once. For any other, a person signs off on the exact
effect, and it commits only if that data is unchanged. Both carry a signed receipt and an undo.

This page says how far each part of that sentence holds, for each place a change can be
written, and where it stops. If a promise here and the code disagree, the code is the bug
report: please open an issue.

Status: written for 0.5.0. The local workbook and Postgres are built. Snowflake, BigQuery,
Salesforce, Google Sheets and Excel online are built but have not yet run against the real
services (see "Built, not yet tested" below). HubSpot is planned.

## Words used on this page

- **Direct change**: a small change of an agent that applied at once, as one undoable step.
- **Changeset**: a change that waits for a person. The server runs it once inside a transaction that it
  then rolls back, so the person sees the real effect without anything being written.
- **Effect digest**: a SHA-256 over the effect: every row the change inserts, updates or
  deletes, with its values. The person approves this digest.
- **Apply only if unchanged**: on approval the change runs again and is kept only if three
  guards pass:
  1. the effect digest equals the reviewed one (the change still does exactly what was
     shown);
  2. at an external target, each written row still holds the before-image the review saw
     (compare and set, under a row lock);
  3. the evidence the agent read but did not change has not moved (premise pins), and every
     tie-out check and period lock still holds.
- **Marker**: a row committed in the target in the same transaction as the change, keyed by
  the changeset. A second attempt fails on it, so a change applies at most once.
- **Receipt**: an entry in the receipt ledger: canonical JSON, chained by SHA-256 to the entry
  before it, signed with Ed25519 and ML-DSA-65.
- **Revert**: a new change that takes the old one back, cell by cell, only where each cell
  still holds what the change left. It never overwrites later work. If something changed
  since, Revert refuses and says what.

## Who decides

- An agent's change applies at once only when the server's policy says it is small, additive
  and undoable as one step. Everything else waits for a person. The agent cannot choose the
  path. Service tokens only read. The agent of a person who can only view never writes.
- The server measures the change by running it in a transaction. A direct change deletes
  nothing, overwrites at most 1,000 filled cells and fills at most 1,000,000 empty ones, counted
  per person and workbook over ten minutes, whatever keys the person's agents use. A repeated
  `operation_id` applies once. [MCP.md](MCP.md) has the full list.
- When an agent has read free text, the step says so. On a team server its changes wait then,
  unless an owner chooses otherwise. In local mode they still apply within the same limits. With
  either setting a change that writes a formula with an outside address, or a new web or mail
  address that becomes a link, waits.
- On a team server every change waits until an owner of the space allows direct changes in that
  workbook. An owner can lower the limit or make everything wait, and nobody can raise it.
- A direct change is one step. It can be undone until later work is in the way or it is older
  than the undo steps the workbook keeps. Its receipt says `direct`, with the step, the agent,
  the person it works for, what changed and the effect digest.
- What a direct change does not promise: nobody read it first. It can be wrong within its
  limits, and formulas that read its cells show the result at once.
- The person an agent acts for cannot approve its proposals, unless a space owner allows
  self-approval. Local mode has one person, so there it is that person.
- Deciding needs a recent sign-in (`--step-up-minutes`, 60 by default). A person with a
  passkey signs each decision with it; the receipt holds the signature over the workbook, the
  changeset, the effect digest and the decision.
- An owner can approve in advance, within limits, for agents that have earned it. An
  `auto_approve` approval rule is off until an owner adds one, and it must name a track
  record: a kept rate and a least number of decided outcomes, which the proposing agent's
  earned record must meet on every column the change touches (with decay, when the space
  sets a half-life). An agent below it goes to the next rule. The rule never applies to
  deletes, to changes to sheets, to runs that read free text, to changes that fail a check, to changes above its
  row ceiling (1,000 by default, at most 100,000), to changes past an exposure budget, or to
  changes written back to an external source. Its receipt names the rule, the rule's digest,
  the bar and the records that met it, and a person can revert what it applied.
- Every changeset carries a read proof: a Merkle root over which rows its agent's run read,
  by row id, with no values. The root is part of the digest a person approves; a rule can
  refuse a change to rows the agent never read.
- Approval rules can also ask for several people, or for a person to check a random sample of
  a large change before approving it. See [MCP.md](MCP.md) and
  [GOVERNED_SCALE_PLAN.md](GOVERNED_SCALE_PLAN.md), tracks B and G.

## The claim for an external target

There is no two-phase commit between the ledger and a target. Most targets have no prepare
phase, and Postgres advises applications against using it. Every write follows one order
instead: an intent written first, the change and a marker in one target transaction, the
receipt, and a reconciler for anything a crash interrupted. What that supports, and no more:

> Every source change has a durable intent written first, is applied at most once, is applied
> only if the reviewed rows are unchanged, and is either receipted or settled by the
> reconciler.

It does not mean the ledger and the target commit as one transaction. If the target commits
and the workbook then fails, the two disagree for a short time. The server records that
loudly (an error in the log, an audit event, a receipt with the source transaction) and
reads the table again from the source.

## Per target

### Built

| | Local workbook | Postgres (linked table with write-back) |
|---|---|---|
| **Apply only if unchanged** | The change runs again in the workbook's single write lane and is kept only if its effect digest equals the reviewed one, every check passes, no period lock is touched and the agent's evidence has not moved. One writer per workbook, so applies are serial. | One Postgres transaction at READ COMMITTED (or SERIALIZABLE, if the owner chose it for the table). Rows are locked in primary-key order, and each write is conditioned on the row's whole before-image, so a change to any cell of the row counts as moved. Any row that moved rolls the transaction back and the changeset goes stale. A serialization failure or deadlock reruns it, at most three times. |
| **Data the change only read** | Premise pins are checked again inside the write job, just before the transaction; nothing else can commit in between. | Premise pins are checked against the workbook's linked copy, and the same rows are checked again inside the Postgres transaction: every row of the linked tables of the same connection that the change's premises read or its SQL names (up to 100,000 rows per table) is locked `FOR SHARE` and compared with the copy, or read under SERIALIZABLE. A row that differs makes the change stale. Tables of other connections and larger tables are checked only in the copy, and the receipt says which. |
| **At most once** | The changeset's state commits with the data in the same transaction, so a second apply finds it applied. | The marker table `alephgrid.applied` is required: write-back cannot be turned on without it, and an apply that finds it gone writes nothing. A second attempt fails on the marker's key, new rows without a natural key included. |
| **All or nothing** | One DuckDB transaction for the data, its history entry and the changeset's state. | One Postgres transaction for the source. The workbook commits after it; see "The claim for an external target" above. |
| **After a crash** | The workbook says by itself whether the change landed. The control side (the inbox entry's state and the receipt) commits separately and can be lost in a crash between the two commits. An intent is recorded in the control database before every apply and revert; a reconciler (at start and every 30 seconds) reads the workbook's record and writes the missing inbox state and receipt, flagged `recovered`, never a second apply. An apply whose outcome is ambiguous is marked "outcome unknown" and never resent. | An intent row is committed before Postgres is touched, and the Postgres transaction id is recorded on it before `COMMIT`. A reconciler runs every 30 seconds and settles intents open for more than ten minutes (one minute when a transaction id was recorded) by asking Postgres: the marker row, or the transaction's status (`pg_xact_status`). A connection lost while Postgres committed leaves the change "outcome unknown" until then: never resent, approval waits. Write transactions are bounded by `transaction_timeout` on Postgres 17 and later. |
| **Evidence in the receipt** | Revisions before and after, effect digest, operation, proposer, approvers and how they signed in, the rule that applied, the digest of the evidence read, key figures moved. | The same, plus the source transaction id and commit time, the WAL position after the commit, the rows written, the method, the digest of the reviewed rows and of the rows Postgres returned, whether a marker was written, and which guards ran, in a `source_evidence` field shaped the same for every target, with the query an auditor runs in Postgres. An auditor can check the change there without trusting the ledger. |
| **Revert** | A compensating change through the table undo rules. When later work changed some of the same cells or rows, the review page lists the conflicts per cell and offers to revert only the untouched rows (three-way); the conflicts stay for a person. Refused, with the reason, when the change is not a row change the undo store keeps (a change that made a new table, for example), when it touched more than 1,000,000 rows, or when it is older than the workbook's last 50 undoable changes. | A compensating change at the source first, each row only where every cell still holds what the change wrote, then in the workbook. If rows moved here or at the source, the same three-way offer applies: the untouched rows are taken back there first, then here; a row that moved after the plan refuses it all. It needs the rows Postgres returned, kept inside the workbook (`_rf_writebacks`), so backups and realm moves carry them. A whole agent run can be reverted, newest change first, stopping at the first conflict. |
| **Limits** | A change may touch up to 1,000,000 rows. | Up to 100,000 rows per change. Tables only, with a primary key. A change may not alter a key column or add a row without a key. Automatic approval rules never apply such a change. |

Also built, and experimental: an agent can propose publishing a workbook table to an Iceberg
catalog. On approval the table is created in a staging namespace, then promoted to its target
name at that exact snapshot, each step with a receipt. It creates new tables only; it never
changes existing rows, and Revert does not apply to it.

The local workbook path has run in the test suites since the changeset work began. The
Postgres path is new in 0.5.0; its end-to-end test against a real Postgres is a release gate
([RELEASE_CHECKLIST.md](RELEASE_CHECKLIST.md)). How to set it up:
[OPERATIONS.md](OPERATIONS.md#linked-postgres-tables).

### Built, not yet tested

These implement the same interface (`ChangeTarget` in
`crates/alephgrid-server/src/governance/targets.rs`): describe, preview, apply only if
unchanged, revert, and the two questions the reconciler asks. Their unit tests pass and their
end-to-end tests compile; none has run against the real service yet. The guarantees differ
because the systems differ; each review page, sign-off sentence and write-back dialog states
the target's own. Setup, details and test variables: [CHANGE_TARGETS.md](CHANGE_TARGETS.md).

| Target | Apply only if unchanged | At most once | All or nothing | Evidence | Revert | What we promise |
|---|---|---|---|---|---|---|
| Snowflake | One Snowflake Scripting block: the session aborts the transaction on any error; the staging table is made before the transaction starts, because DDL commits an open transaction; `UPDATE` and `DELETE` match the key and the whole before-image, new rows only where the key is absent, each row count checked | Marker row in `ALEPHGRID.APPLIED`, in the same transaction | Yes, per transaction; DML takes table-level locks | Query ids; after the commit, Time Travel (`BEFORE(STATEMENT => …)`) checks the before-image of the first rows | Conditional inverse through the same block | Atomic, compare and set, at read committed. Snowflake does not enforce keys: a row someone adds at the same moment can duplicate a new row's key |
| BigQuery | One script job with a multi-statement transaction; a no-op `DELETE` takes the table's lock first; each statement's row count checked. A concurrent update aborts it; it runs again as a new transaction after 60 seconds, then 120 | Marker row in `alephgrid.applied` | Yes, under snapshot isolation, with table locks | Job id, chosen by the server and recorded before the job exists | Conditional inverse | Atomic, compare and set |
| Salesforce | Each record read again just before the write and compared with its before-image; up to 24 records also carry `If-Unmodified-Since`. A short window remains for larger requests | A `Ledger_Apply__c` record with a unique external id, in the same request | Per composite request of up to 200 records. A larger change is several requests; a failed one makes the server take back the ones before where it can, else the change is recorded as committed at the source | Record ids | A compensating request with the same conditions | Atomic up to 200 records; larger changes are not atomic |
| Google Sheets | The range read again just before the write; each row found by its key and compared; formulas never written | A row in an `_alephgrid` sheet, in the same batch | Yes, one batch update | A digest of the values read; the request | Conditional, through the same path | Atomic per request; an edit made between the check and the write is overwritten (no conditional write exists) |
| Excel online | As Google Sheets, plus the file's change tag read again right before the write | A row in an `_alephgrid` sheet, written after the data | Yes, one rectangle of cells in one request | The file's change tag; the request | Conditional, through the same path | Atomic per request; an edit in the last moment is overwritten (no conditional write exists) |

### Planned

| Target | Apply only if unchanged | At most once | All or nothing | Evidence | Revert | What we expect to promise |
|---|---|---|---|---|---|---|
| HubSpot | Read, compare and write record by record. There is no optimistic concurrency to rely on. | In the ledger only | No. A batch can partly succeed | Per-record responses; a reconcile after every apply | Best-effort compensation | Not atomic: an outcome per record, warned before approval |

Multi-target changes (Postgres and a CRM in one changeset, say) will be steps with
compensations in reverse order. A compensation can itself be refused by its condition, so the
ledger will need a "partly applied, compensation refused" state before such changes exist.

## What is not promised

- **Irreversible actions.** Alephgrid does not send email, move money, call webhooks for
  agents or deploy anything on approval. Such actions could be approved on their exact payload
  and run at most once, but never undone: the only remedy is a new action, such as a refund.
  If they are ever added, they will be labelled as irreversible before approval.
- **Writes that skip the ledger.** A receipt exists only for changes that went through
  Alephgrid. Other applications writing to Postgres, a person's own cell edits, imports and
  refreshes leave no changeset (people's edits are in the workbook history and the audit log).
  People's edits to a linked table change the workbook's copy only; the next refresh replaces
  them. A refresh flags rows that changed at the source without a write-back of the ledger (drift): which rows are known, not who or when, and no receipt covers them.
- **Semantic conflicts.** The guards catch changed values, not changed meaning. If someone
  raised a price by 5% and an agent's reviewed change raises it by 10% on the same row, the
  agent's change goes stale. If the two touch different rows or columns, both apply. Tie-out
  checks, premise pins and key figures narrow this, but business rules that no check states
  are not enforced.
- **Schema changes.** Changesets change rows. They do not add, drop, rename or retype columns
  in Postgres or any other target. An agent can propose a new table in a workbook, not an
  altered one. When a linked table's columns change at the source, link it again. Use your
  migration tool for schema changes.
- **Values, not rows untouched.** "Unchanged" means the values still match. A value that went
  from A to B and back to A passes the check. What gets overwritten is still exactly what was
  reviewed, so this is safe, but the receipt says "values unchanged", not "rows untouched".
- **Power loss.** Acknowledged changes are expected to survive a host crash if the storage
  honours flushes. That has not been tested. See [DURABILITY.md](DURABILITY.md).
- **Scale.** The change path's cost follows the size of the change, not of the table. A load
  test on a 100-million-row table is a release gate and has not been published yet.

## Tamper evidence: how it works

- **The receipt ledger.** Every agent read, applied change and decision, and each rule, lock
  and evidence pack, appends an entry to the `receipts` table in the control database. Each
  entry holds canonical JSON of what happened, the hash of the entry before it, and its own
  hash, `SHA-256(prev "\n" body)`. Editing or reordering any entry, or removing one from the
  middle, breaks the chain. Removing the newest entries does not; see the limits below.
- **Two signatures.** Each entry is signed over its hash with Ed25519 and with ML-DSA-65
  (FIPS 204). The receipt keys are separate from the master key, so rotating the master key
  keeps old receipts verifiable. The public keys are served at
  `/.well-known/alephgrid/receipts.pub`.
- **Offline verification.** An instance admin exports the ledger; anyone checks it without
  the server:

  ```sh
  curl -s https://grid.example.com/.well-known/alephgrid/receipts.pub > receipts.pub
  alephgrid receipts verify ledger.jsonl --public-key receipts.pub
  ```

- **Evidence packs.** Owners and auditors export a workbook's or a space's receipts,
  changesets with redlines, decisions, history and audit events for a period, with a signed
  manifest and a checker that needs only Python 3. Receipts outside the pack's scope appear as
  signed stubs, so the chain can be checked without showing other workbooks' activity
  ([SECURITY.md](SECURITY.md#evidence-packs)).
- **Signed decisions.** A passkey signature in a decision receipt lets anyone holding the
  passkey's registration receipt check, offline, that this person approved exactly this
  effect digest.
- **The receipt log.** Every receipt is also a leaf of a Merkle tree (RFC 9162). Checkpoints
  of the tree (its size and root) are signed with a checkpoint key of their own at every
  sign-off and every minute while receipts arrive; one an hour is sealed with ML-DSA-65 and
  SLH-DSA (hash-based) signatures too. Anyone can fetch the published checkpoint, the tiles and
  proofs at `/log/…` (hashes only) and check that an older checkpoint is a prefix of a newer one.
- **Proofs for the approver.** The review page's receipt card downloads a proof bundle: the
  receipt, a checkpoint that includes it and the inclusion proof, checked offline with
  `alephgrid receipts verify-proof`. The page also checks, in the browser, that the log only
  grew since that browser last looked.
- **Witnesses.** `alephgrid witness`, run by the customer, cosigns a checkpoint only when a
  consistency proof shows it extends the one it cosigned before. With `--witness-quorum N` the
  server publishes only checkpoints N witnesses cosigned.
- **Public time stamps.** With `--tsa-url` and `--ots-calendar`, each sealed checkpoint's hash
  (and nothing else) is time-stamped by an RFC 3161 authority and committed to Bitcoin through
  OpenTimestamps.
- **Keys per use.** Receipts, checkpoints and evidence packs have keys of their own; a root key
  (SLH-DSA) signs the list at `/.well-known/alephgrid/signing-keys.json`, and every rotation is
  itself a receipt.
- **Self-verification.** Every hour the server checks the chain, the log, the signatures and
  the anchors; a failure shows in `/readyz` and the metrics and goes to `--notify-webhook`.
- **Anchors.** With `--anchor-url`, the server posts the chain's signed head and the newest
  checkpoint every `--anchor-minutes` (10) when it moved. Whoever keeps those heads can later
  show that history before them was not rewritten; a witness can take them too. It is off by
  default.
- **Evidence from the target.** A Postgres write-back receipt names the source transaction and
  WAL position, so an auditor can check the target directly. Tamper evidence then rests on two
  systems, not one.

Details: [SECURITY.md](SECURITY.md#tamper-evidence).

## Tamper evidence: its limits

A hash chain signed by the operator proves that the operator's story is consistent. Checkpoints
that others hold, and check, are what make it hold against the operator.

| Threat | Caught today? |
|---|---|
| Accidental corruption of the ledger | Yes: the chain breaks, and the hourly self-verification says so |
| Someone edits the database without the keys | Yes: signatures fail |
| The operator, who holds the keys, rewrites old history | Yes, against anyone holding an earlier checkpoint: a witness, an approver's proof bundle, a browser that saw the log, or a public time stamp. Without any of them, no |
| History cut short after the last checkpoint someone holds | Only for receipts whose checkpoint someone holds; a sign-off gets a checkpoint at once |
| The operator shows different histories to different people | Yes, when people rely only on checkpoints cosigned by a quorum of independent witnesses (`--witness-quorum`) |
| A write that never went through the ledger | No receipt exists. On a linked table, the next refresh flags the rows (drift detection), without who or when |
| A forged receipt time | Bounded: a sealed checkpoint's public time stamp shows its receipts existed by then. Entries still carry the server's clock |

Other limits:

- The signing keys are files in the data directory (`.control/keys/`). Anyone who can read them
  can sign. The master key can live in a KMS or a keychain; the signing keys cannot yet, and the
  root key is not kept offline yet.
- A pack or a ledger proves only what the keys' holder signed. Get the keys from a source you
  trust (`signing-keys.json`, checked against the root key), and keep a copy from before any
  dispute.
- Witnesses use Ed25519 cosignatures; post-quantum witness keys are not supported yet. A
  witness you do not run yourself is only as independent as whoever runs it.
- The time-stamp authority's certificate chain and the Bitcoin block of an OpenTimestamps proof
  are checked with `openssl ts -verify` and `ots verify`, not inside Alephgrid.
