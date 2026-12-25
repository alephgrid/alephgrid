# Change targets: where approved changes are written

An approved changeset to a linked table can be written to the table's source first, then
recorded in the workbook. Every source goes through one interface (`ChangeTarget`,
`crates/alephgrid-server/src/governance/targets.rs`) and the same ledger steps
(`writeback.rs`): an intent row before the source is touched, the source's own commit id
handed to the ledger before it commits, a marker where the source can keep one, and a
reconciler for crashes. What differs is what each source can promise. This page states it,
and so do the review page, the sign-off sentence and the dialog that turns write-back on.

Tests for these targets compile but have not run against the real services yet (see
"Testing" below).

## What each target promises

| Target | All or nothing | Each row only if unchanged | Exactly once | Evidence in the receipt |
|---|---|---|---|---|
| Postgres | Yes: one transaction | Yes: every before-image in the `WHERE` | With the marker table `alephgrid.applied` | Transaction id, WAL position |
| Snowflake | Yes: one transaction that aborts on any error | Yes, at READ COMMITTED with table locks | With the marker table `ALEPHGRID.APPLIED` | Query ids per statement; a Time Travel check of the before-state |
| BigQuery | Yes: one multi-statement transaction | Yes, under snapshot isolation with table locks | With the marker table `alephgrid.applied` | Job id (chosen before the job exists) |
| Salesforce | Up to 200 records: one composite request. Over 200: no | Checked by a read just before the write; up to 24 records also by `If-Unmodified-Since` | With the custom object `Ledger_Apply__c` | Record ids |
| Google Sheets | Yes for one request (a batch update) | Checked by a read just before the write; no conditional write exists | With an `_alephgrid` sheet (in the same batch) | The request; a digest of the values read |
| Excel online | Yes for one rectangle of cells (one request) | Checked by a read just before the write, and the file's change tag again right before it; no conditional write exists | With an `_alephgrid` sheet (written after the data, so it proves a write but its absence proves nothing) | The request; the file's change tag |

MySQL, MariaDB and Redshift are read only ([MYSQL.md](MYSQL.md), [REDSHIFT.md](REDSHIFT.md)): the server has no
code that writes to them, takes no write credential for them, and refuses to turn write-back on.

What none of them does: undo an irreversible action, write schema changes, or see writes that
skipped the ledger.

Limits per changeset: Postgres 100,000 rows; Snowflake 5,000 (the rows travel inside one
statement of at most about 900 KB); BigQuery 20,000 (one request of at most 9 MB); Salesforce
2,000 records; spreadsheets 10,000 rows (Excel online also at most 200,000 cells in its one
rectangle). A proposal over the limit is refused when it is made.

## Connections

All of them are lake connections of a space (space owners add them, people only). Settings are
structured fields; hosts come only from those fields and fixed suffixes, and are checked like
lake endpoints (no private, loopback or link-local address unless the server runs with
`--allow-private-lake-endpoints`). The client connects only to the address it checked. The read
credential and the write credential are sealed apart; the write credential is opened only by
the apply path and its reconciler. Agents and the web never see either. Agents may list what a
connection reaches (`browse_lake`) but never send it a query (`query_lake` refuses).

| Kind | Fields | Read credential | Write credential |
|---|---|---|---|
| `snowflake` | `account` (identifier, not a URL), `warehouse`, `database`, `role`, `user`, `auth` | `key_pair` (PKCS#8 private key), `pat` (programmatic access token), or `on_behalf_of` | `write_user` with `write_auth` `key_pair` or `pat`, optional `write_role` |
| `bigquery` | `project`, `location` (default `US`), `auth` | `service_account` (JSON key) or `on_behalf_of` (`workload_identity_provider`, optional `impersonate`) | A second service account key |
| `salesforce` | `instance` (the My Domain host), `api_version`, `auth`, `login_host`, `user` | `jwt_bearer` (consumer key and private key, as `user`) or `client_credentials` | `write_user` with its key (JWT bearer), or a second connected app |
| `google_sheets` | `spreadsheet_id`, `auth` | `oauth` (a Google account; consent in the browser) or `service_account` | A second consent with write access, or a second key |
| `excel_online` | `drive` (`me` or a drive id), `item_id`, `auth` (`oauth`) | A Microsoft account (consent in the browser) | A second consent with write access |

Reading as each person (`on_behalf_of`) uses the server's workload identity token
(`/.well-known/jwks.json`, issuer = `--public-url`): Snowflake accepts it through an External
OAuth security integration that trusts that issuer (map the token's `sub`, `user:<id>`, to the
Snowflake user); BigQuery exchanges it at Google's security token service through a workload
identity pool provider. Scheduled refreshes have no person, so they need a connection
credential. Writes always use the sealed write credential.

Google and Microsoft accounts: the operator registers one OAuth client per provider and starts
the server with `--google-oauth-client-id`/`--google-oauth-client-secret` and
`--microsoft-oauth-client-id`/`--microsoft-oauth-client-secret` (and
`--microsoft-oauth-tenant`, default `organizations`). The redirect address is
`<public URL>/api/lake/oauth/callback`. A space owner presses *Connect account…* (read) or
*Connect for write-back…* (write, recent sign-in) in Lake connections; the consent opens in a
new tab with PKCE, the state is sealed by the server and names the owner, and the refresh token
is sealed in the connection. Scopes: `spreadsheets.readonly` or `spreadsheets` for Google;
`Files.Read.All` or `Files.ReadWrite.All` (with `offline_access`) for Microsoft. Microsoft
rotates refresh tokens; the server seals the new one each time.

## Linking

*Link a table…* in a workbook (editors, people) lists what the read credential reaches:
- Snowflake: tables and views of the database, with declared (not enforced) keys.
- BigQuery: tables of the project's datasets; the declared key comes from the table.
- Salesforce: queryable objects; the key is `Id`, or an external id field (needed to add
  records).
- Google Sheets and Excel online: the sheets. A linked table is a cell range on one sheet: its
  first row holds the column names (filled and distinct), the person names the key column
  (values filled and distinct). Leave the end row off (`A1:F`) so new rows are read and written.
  Column types are inferred: all numbers, all true or false, else text.

The server reads the table, every value as text, into Parquet with mapped types, and the
workbook brings it in as a linked table with a `read` receipt. Refresh reads it whole again and
merges by key. Pins and how to replay a read: a Snowflake read by its query id (Time Travel
reads the same rows); a BigQuery read by its job id and start time (`FOR SYSTEM_TIME AS OF`); a
Salesforce read by the largest `SystemModstamp` and the row count; a Google Sheets read by a
digest of its values; an Excel online read by the file's change tag.

## Write-back, per target

### Snowflake

One Snowflake Scripting block per write (sessions do not survive between SQL API requests):
`TRANSACTION_ABORT_ON_ERROR = TRUE` and `LOCK_TIMEOUT = 120` for the session; the staging table
(`CREATE TEMPORARY TABLE`) and its rows **before** `BEGIN`, because DDL commits an open
transaction silently; then `BEGIN TRANSACTION`, the marker (`MERGE` that must insert exactly one
row), `UPDATE … FROM` and `DELETE … USING` matching the key and every before-image
(`EQUAL_NULL`; typed columns through a cast, timestamps to the microsecond), new rows where
their key is absent, each statement's `SQLROWCOUNT` checked (any difference raises and the
handler rolls back), `COMMIT`. Values are literals with quotes and backslashes doubled.

The ledger records the attempt's query tag before the request is sent. The reconciler asks the
marker table, then the write user's query history by that tag (seven days). After a commit, the
first rows written are counted in `BEFORE(STATEMENT => <update query id>)`: the receipt says
whether they held their before-images, which an auditor can check without the ledger.

Snowflake does not enforce keys: a row someone inserts at the same moment can duplicate a new
row's key. New rows get NULL, not column defaults, for empty cells.

Marker table (optional, recommended):

```sql
CREATE SCHEMA IF NOT EXISTS ALEPHGRID;
CREATE TABLE ALEPHGRID.APPLIED (WORKBOOK TEXT, CHANGESET TEXT, ATTEMPT TEXT, DIGEST TEXT, APPLIED_AT TIMESTAMP_LTZ);
GRANT SELECT, INSERT ON ALEPHGRID.APPLIED TO ROLE <write role>;
GRANT SELECT ON ALEPHGRID.APPLIED TO ROLE <read role>;
```

### BigQuery

One script job whose id the server chooses (`alephgrid_<attempt>_<try>`), recorded in the
ledger before the job exists: the staging table (`CREATE TEMP TABLE … AS SELECT * FROM
UNNEST(@rows)`, the rows as one query parameter, never in the text) before the transaction;
`BEGIN TRANSACTION`; `DELETE … WHERE FALSE` on the table (and the marker table) to take its
write lock first; the marker (inserted only if absent, exactly one row); `UPDATE … FROM`,
`DELETE … WHERE EXISTS` and new rows where the key is absent, each matching every before-image
(`IS NOT DISTINCT FROM`) with `@@row_count` checked; `COMMIT TRANSACTION`, with a handler that
rolls back and raises.

A transaction that meets another writer fails at once ("concurrent update"). It runs again as a
new transaction, with a new job id, after 60 seconds and then 120; the workbook waits
meanwhile. Then the change stays pending. The reconciler asks `jobs.get`: no job means nothing
ran (the id is recorded before the insert).

```sql
CREATE SCHEMA IF NOT EXISTS alephgrid;
CREATE TABLE alephgrid.applied (workbook STRING, changeset STRING, attempt STRING, digest STRING, job STRING, applied_at TIMESTAMP);
```

### Salesforce

Every record the change touches is read again just before the write and compared field by
field with its reviewed before-image (`SystemModstamp` included when linked). Then:
- up to 24 records: one composite request with `allOrNone: true`, one subrequest per record
  with `If-Unmodified-Since` (the record's `SystemModstamp` rounded up to the next second; a
  record changed since fails with 412 and nothing is written);
- 25 to 200 records: one composite request with `allOrNone: true` carrying sObject Collections
  (all or nothing; the per-record check is the read just before);
- **over 200 records: not all or nothing.** The change goes in requests of 200, each all or
  nothing. If a later one fails, the ones before are taken back with the same conditional path
  where the records still hold what the change wrote. If that is refused too, the change is
  recorded as committed at the source, the changeset fails with that reason, and the table is
  read again.

Marker: a custom object `Ledger_Apply__c` with text fields `Changeset_Key__c` (unique, external
id), `Attempt__c`, `Digest__c`, `Workbook__c`. One marker record per request goes in that
request; a second attempt fails on the key. Without it the reconciler cannot tell whether an
in-doubt write landed and reads the table again instead.

### Google Sheets

The range is read again just before the write (values, and formulas to protect them), every
touched row found by its key and compared with its before-image, new keys checked absent. Then
one `spreadsheets.batchUpdate`, which applies whole or not at all: changed cells (typed values,
never text a person would type, so nothing becomes a formula), new rows below the last data row
(adding grid rows when needed), deleted rows removed from the range's columns only, bottom up,
and the marker row in the `_alephgrid` sheet when the spreadsheet has one. Cells holding
formulas are never written. Google Sheets has no conditional write: an edit made between that
read and the write is overwritten.

Marker: add a sheet named `_alephgrid` (it may be hidden). Each write appends
`workbook, changeset, attempt, digest, time`.

### Excel online

The file's change tag is read, then the range (values and formulas) is checked as above. The
write is one `PATCH` of one rectangle, from the first row the change touches to the last; rows
below a deleted row move up inside it, and the vacated rows at the bottom are cleared. Formulas
in the rectangle are written back as they are; a change that would overwrite or move a formula
is refused, and so is text that starts with `=`, `+`, `-` or `@`, which could be read as a
formula. One kind of text with `+` in front is let through: a plain phone number, `+` and then 7 to
15 digits with only single spaces, dots, hyphens and one pair of parentheses between them. It is
sent with an apostrophe in front, the mark for text, so it is never worked out. The change tag is read again right before the
`PATCH`; if it moved, nothing is written and the change stays pending. Microsoft Graph has no
conditional write: an edit in that last moment is overwritten. A marker row in `_alephgrid`
follows the write in its own request.

## Reconciling

Commit ids the ledger holds: `tag:<attempt>` (Snowflake), `job:<location>:<job>` (BigQuery),
`sf:<attempt>` (Salesforce), `sheet:<attempt>` (Google Sheets, Excel online). The reconciler
asks with the write credential (the history it asks about is the write user's own). When a
target cannot say (no marker, history gone), the intent is settled `unknown` and the table is
read whole again, so the workbook shows what the source holds.

What the write path shares with Postgres, for every kind here: the local apply intent and its
reconciler, the "outcome unknown" state when a commit was lost in flight (never resent;
approval waits), `source_evidence` in receipts (the commit id, the commit time, and the
target's own details under `details.commit`; `evidence_details` and `evidence_check` are
default methods of `ChangeTarget`, empty until a target fills them in), drift detection on
refresh (every refresh of these kinds is a whole read, so deletes are seen too), the three-way
revert (its source side is the target's own `preview` of the inverse rows) and the run revert.
The rows a change only read are checked again inside the transaction for Postgres only; for
these kinds they are checked in the workbook's copy (premise pins), and the receipt's `guards`
list them under `reads_in_copy_only`.

## Testing

Unit tests (`cargo test -p alephgrid-server --lib governance::`) check the statements and
requests each target builds, the concurrency rules (abort on error, staging before `BEGIN`,
count checks, the 60-second retry, the 200-record limit, formulas left alone) and the shared
parts (hosts, the SubjectPublicKeyInfo of a key, value comparison, consent addresses).

End-to-end tests run only when their variable names a test account (each is a JSON object):

| Variable | Fields | What it does |
|---|---|---|
| `ALEPHGRID_TEST_SNOWFLAKE` | `account`, `warehouse`, `database`, `user`, `private_key_file` | Creates `ALEPHGRID_TEST.ORDERS`, reads it, applies, previews, refuses a second apply, reverts, drops it |
| `ALEPHGRID_TEST_BIGQUERY` | `project`, `location`, `key_file` | Creates `alephgrid_test.orders` (the dataset must exist), applies, checks the job status, refuses a moved row |
| `ALEPHGRID_TEST_SALESFORCE` | `instance`, `user`, `consumer_key`, `private_key_file` | Changes one Account's Description and takes it back |
| `ALEPHGRID_TEST_GOOGLE_SHEETS` | `spreadsheet_id`, `key_file` | Overwrites `Sheet1!A1:C3`, applies, previews, reverts |
| `ALEPHGRID_TEST_EXCEL` | `drive`, `item_id`, `access_token` | Overwrites `Sheet1!A1:C3`, writes one rectangle, reads it back |

Example: `ALEPHGRID_TEST_SNOWFLAKE='{"account":"acme-dev","warehouse":"WH","database":"DEV","user":"ALEPHGRID_TEST","private_key_file":"/path/key.p8"}' cargo test -p alephgrid-server --lib round_trip_against_a_real_snowflake`.

## Not done

- Incremental refresh for these kinds (each refresh reads the whole table).
- Excel online with an application identity (only delegated accounts), and Google Sheets
  revisions as preconditions (the Sheets API has none; the Drive revision would need a wider
  scope).
- Salesforce through an Apex endpoint with `SELECT … FOR UPDATE` (one transaction with locked
  reads), suggested as stronger than `If-Unmodified-Since` but not verified.
- Images after a warehouse write: the receipt keeps the reviewed after-images; a revert of a
  column the workbook keeps as text may then be refused as moved when the warehouse spells the
  value differently.

## Optional: another tool in front of the database

Write-back works by itself; nothing else is needed. If your database already sits behind a
separate change gate such as Chopmark, leave write-back off, make an editable copy of the table,
and hand the changed rows to that gate as its own instructions describe. Alephgrid does not
include, start or check such a tool.
