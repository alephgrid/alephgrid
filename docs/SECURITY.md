# Security model and hardening

How Alephgrid treats what it is given, and the limits that keep one request from taking the
server down. Each protection here has a regression test (`crates/alephgrid-core/src/tests/security.rs`,
`crates/alephgrid-server/tests/security.rs`, `web/e2e/security.spec.ts`). To report a problem,
see [SECURITY.md](../SECURITY.md).

## Workbook files are untrusted input

A workbook is a DuckDB file, and a file can carry views and macros. It may come from a backup
archive someone else made or from a data directory someone else could write to.

* **The engine is locked down before anything in the file is read.** Every workbook is opened
  with extension installs and loads off and external access disabled; the only directories it
  may read or write are the workbook's own scratch directories. The settings are applied as
  the connection's first statements, before format detection, migration or the sheets are
  read, and SQL cannot re-enable them (`storage::Lockdown`, `Workbook::open_locked`).
  Restoring a backup and duplicating a workbook open the copy the same way, and a backup reads
  each workbook file's format and revision on a locked-down connection.
* **What is stored is checked again when it is read back.** A SQL formula column is checked
  with the same rules as when it was written before it reaches a query; one that fails reads
  as empty. A SQL function from the registry is checked again before it becomes a macro.
* **A workbook's id is its directory's name.** `workbook.json` must name the directory it is
  in, or the workbook does not open; restore refuses an archive whose `workbook.json` names a
  different workbook than its manifest. Paths are never built from an id read out of a file:
  a lake result handle must name its own file, and a realm whose name (from the control
  database) is not a plain name is not opened.
* **Restore copies only plain files** (no links) into a staging directory of its own, which is
  always a new one. On Windows only the user who restores can open it. An id in the manifest that
  Windows reads as a device, such as `con`, is refused.
* **The name of an uploaded or imported file never opens a device.** A file whose name Windows
  reads as a device (`con.csv`) or cannot hold (`a:b.csv`) is kept on disk under another name, on
  every system. People see the name that was sent. A new realm cannot have a device's name.
  The runtime spec that a `workbook.json` names is read only if its id has the form that the server
  gives (`rs-` and 16 hex digits).
* **The control database is opened the same way.** `control.duckdb` (users, roles, tokens) can
  come from an archive too: no extensions, and files only in `.control/` and `.backups/`.

## The data folder on Windows

Windows has access lists where macOS and Linux have file modes. Where this documentation says that a
file is 0600 or a folder is 0700, on Windows:

* **Key files** and other private files are created with an access list that names only the account
  that runs the server, and takes nothing from the folder above. So do the folders made for them.
* **A data folder that the server creates** is private in the same way.
* **A data folder that already exists keeps its own access list.** The server does not change it. If
  other accounts can read the folder, they can read your workbooks, but not the key files. Let the
  server create the folder, or set its access list yourself.
* **The drive must keep access lists.** The server refuses to start on FAT and exFAT drives, because a
  key file there could be read by everyone.
* Administrators of the computer can always take access. This is the same as root elsewhere.

Not available on Windows: Python functions, because their sandbox does not exist there, and keeping
the master key in the system's credential store. Both are refused with a message. The Windows
program is not code-signed yet: [OPERATIONS.md](OPERATIONS.md#windows) says how to check a download.
Releases after 0.7.0 have signatures that show who built them, on every system:
[Check who built a download](OPERATIONS.md#check-who-built-a-download).

## The browser boundary

* Every response carries `Content-Security-Policy` (scripts and connections only to this
  server, no framing, no plugins), `Referrer-Policy: no-referrer`, `X-Content-Type-Options:
  nosniff` and `X-Frame-Options: DENY`.
* Requests that change something, and WebSocket upgrades, are refused when their `Origin` is
  another site, and a change sent with a session cookie must show it comes from this server's
  own pages; the `Host` is checked too ([TEAMS.md](TEAMS.md#browser-and-network-protections)). No secret is ever put in a URL.
* The web client uses an id from the server in a URL only if it is a plain path segment
  (`[A-Za-z0-9_-]{1,64}`); a listing entry with any other id is not shown at all, so a crafted
  id such as `../trash` cannot turn one request into another.

## Bounded work

| What | Limit |
|---|---|
| A sheet evaluation | reads at most 20 M cells (`SHEET_EVALUATION_CELLS`); a range may declare at most 120 M cells and may become an array of at most 2 M; functions over ranges walk only the used area. An edit that goes over is taken back whole, with a message. A deadline or cancel stops a running evaluation too. |
| A formula | at most 8,192 characters, 100 levels of nesting and 1,000 operators, in both the sheet engine and table formulas |
| LAMBDA calls | at most 1,000 inside one another and within the evaluation's stack limit (a lambda that calls itself is `#CALC!`, not a crash); each call counts against the evaluation's budget |
| An .xlsx import | parts may expand to at most 256 MiB and 100× the file's size (at least 16 MiB is always allowed); at most 2 M cells; the preview is parsed off the workbook's writer, two at a time per server, once per upload |
| Text in the cells of an .xlsx or .ods | at most 256 MiB, with a text counted once for each cell that shows it; an .ods is counted before repeated cells and rows are copied |
| Goal seek | one at a time in a workbook, at most 200 tries, no new try after 10 seconds, sheets of at most 500,000 cells |
| Solver | one at a time in a workbook, at most 60 seconds, 200 changing cells (50 for the search) and 500 limits |
| Data tables | at most 2,500 tried values and 1.5 seconds with a change, 10 seconds when asked for |
| Undo | the newest 200 steps of people, with 500,000 cell changes, and beside them the newest 1,000 steps of agents, with 1,000,000 cell changes. An agent's steps never push out a person's; the engine keeps no queue of changes for remote copies |
| A workbook's database | `--max-workbook-size` (no limit by default): past it, operations that add data are refused (imports, agent proposals, linking or refreshing a source table included) and deleting stays possible; shown in `/api/admin/resources` |
| Demo tables | 3 per workbook and 10 M rows each over the protocol (`--demo-rows` is the operator's and not capped) |
| Online backups | one at a time, not more often than once a minute, only with free disk for them, and only the newest five kept; they can be listed and deleted |

## `--disable-sql`

Refuses every operation that runs user-written SQL: the SQL console, saved queries, tables from
queries, SQL formula columns (adding or changing one) and SQL functions (testing or publishing),
also when a saved query or SQL function is taken in from a space library. The same holds for
SQL written for governed changes: tie-out checks (adding or changing one), exposure budgets
written as an expression, and agents' SQL (`run_query`, `explain_query`, `query_lake` with a
query, and proposals written in SQL); a SQL changeset proposed before SQL was turned off cannot
be approved. Checks and saved queries written earlier still run.
Spreadsheet formulas, no-code analysis and Python functions stay available. A new column's type
must be one of the import types (`BIGINT`, `VARCHAR`, `DECIMAL(p,s)`, …), never an expression.

## Exports and spreadsheet formulas

A CSV export is the data as it is: a value such as `-5`, `+1 555` or `=x` round-trips exactly,
which is what a data tool owes its users. Spreadsheet applications may run text that starts
with `=`, `+`, `-` or `@` as a formula when such a file is double-clicked, so the export menu
also offers a CSV export for spreadsheet apps (`csv_excel`): text starting with `=`, `+`, `-`, `@`, a
tab or a carriage return gets a leading `'`, column names in the header row included; numbers
are unchanged. Hand that one to people
who will open it in a spreadsheet. Text copied from a table into a sheet always stays text,
even when it looks like a formula, and so does text in HTML from another page or app. Plain text
pasted into ordinary cells is different: what starts with `=` is entered as if it was typed.
Formulas read this workbook only and never reach the network.

Faithful CSV by default, neutralized CSV on request, is the project's current stance.

## Operator endpoints

* `GET /healthz` and `GET /readyz` need no sign-in and say only which check failed.
* `GET /metrics` answers instance admins and, when `--metrics-token` is set, a bearer of that
  token (compared in constant time); everyone else gets 401 or 403. Its label values are
  fixed in the code, so no series can carry a workbook, user, file, SQL text or secret.
* `GET /api/admin/diagnostics` (instance admins, audited) and `alephgrid diagnose` show
  secrets, identities, URLs and paths only as `set` / `not set`, and cut configured secrets,
  tokens, cookies and emails out of the log lines they include
  ([OPERATIONS.md](OPERATIONS.md#support-diagnostics)).

## What agents may change

`governance/direct.rs` is the only place that commits an agent's change without a person. The
rules it keeps, against a hostile agent:

* **The agent does not choose.** No argument of a tool says whether a change applies or waits,
  and none lowers what is measured. The change runs inside a transaction, the server counts the
  filled cells it overwrote and what it deleted, and only then commits or takes it back. The
  command layer refuses the commit without a pass that only this module can make.
* **Splitting does not help.** Overwritten cells (at most 1,000) and newly filled cells (at most
  1,000,000) add up over ten minutes per person and workbook. All keys and connections of one
  person share the count. It is stored in the workbook, in the same transaction as the change.
  An undo does not give cells back. Formatted cells add up too, at most 500,000 in ten minutes.
* **The undo stays.** Agents' steps have their own room in the undo log. A change waits when
  keeping its undo would push out the undo of an agent's step of the last 24 hours, so an agent
  cannot bury an overwrite under many later steps.
* **A format cannot lie.** A number format that shows digits or a text of its own in place of
  the value waits.
* **Retries do not help.** An `operation_id` applies once and counts once.
* **A new run label does not help.** The count belongs to the person. A stop and having read free
  text belong to the connection. None of them belongs to the label the agent chose.
* **Text can carry instructions.** The server records that an agent read text, until it has been
  idle for 30 minutes. Text is any value with more than three letters, in any script, with or
  without spaces; numbers, dates and short codes are not. It counts from every read: rows,
  ranges, samples in `describe_workbook`, stored results, descriptions, titles of changes, and
  names that read like a sentence. If the server cannot tell, the call fails. On a team server its changes wait then. In local
  mode they still apply within the limits, by default: the protection there is that a change is
  small, adds rather than deletes, and can be undone, and that the feed shows what the agent had
  read. An agent that follows an instruction in a cell can therefore make such small changes at
  once. An owner can choose `wait`; then an agent that read text cannot undo either. The mark belongs
  to one connection: a second key of the same person does not carry it. It goes when the connection
  was idle for 30 minutes. The built-in assistant keeps it for as long as its chat lives, on every
  connection: the chat still holds the text. Clearing the chat clears it. An error message that
  quotes a cell counts too, and so does a query plan with words in it that the agent did not write.
* **Data does not leave through a direct change.** After reading text, a change that writes a
  formula with an outside address (`HYPERLINK`, `IMAGE`, `WEBSERVICE`, `RTD`, `IMPORT…`) waits,
  whatever the setting: a person who clicks it, or a program that opens an exported file, would
  send what the address contains. A plain web or mail address that the sheet turns into a link of its
  cell waits too, unless a cell links to the same address already. For formulas the check reads the
  formula, not what it refers to. A defined name in an imported file that builds such a link is not
  seen, and neither is a new value for a cell that a link formula reads.
* **Formulas are a person's formulas.** They pass the same routing and limits. None can reach
  the network.
* **Roles.** The connection needs the `propose` scope, and its person must be able to edit the
  workbook at that moment. Service tokens never write. A workbook the connection cannot see is
  "not found".
* **Masked columns.** A change may not name a column masked for the connection, and nothing it
  gets back shows the cells before the change.
* **What is not covered.** Two people have two counts. A calculated column that a change adds
  counts as one addition, not as cells filled.

## What agents may read

Column labels and the connection's highest label decide which columns an agent sees masked
(MCP.md). The masking must hold against a hostile agent that writes its own SQL, so it does not
depend on the agent's cooperation:

* **One binding, checked twice.** Every agent query first passes the SQL policy above. Then
  its parse tree (DuckDB's own parser) is rewritten: each reference to a user table is renamed
  to a view `_rf_agent_view_<n>` and loses any schema or catalog. The engine turns the tree back
  into SQL, which is parsed again and checked from scratch: one statement; every table reference
  is a view or one of the query's own CTEs, unqualified; nothing else names a table. Then the
  views are defined in front of it. Any reference the engine fails to bind to a view fails; there
  is no table called `_rf_agent_view_<n>` to fall back to, and no CTE may take that name.
* **Other schemas and catalogs** (`main.t`, `db.main.t`): bound to a view of the stored columns,
  masked the same way. `information_schema`, `pg_catalog`, `system`, `temp` and attached
  databases are refused by the policy.
* **Table functions and `duckdb_*` functions**: only `range`, `generate_series` and `unnest` are
  allowed; `query()`, `query_table()`, file readers and every `duckdb_*` function are refused.
  Settings, variables, secrets and dynamic SQL functions are refused.
* **CTE tricks**: a CTE may not be named like a table (in an agent's query), like a system
  relation, or with an `_rf_` prefix. So a name the query uses for its own CTE can never resolve
  to a table, and `WITH people AS (SELECT * FROM people)` cannot reach the stored table.
* **Whole rows, `*`, `COLUMNS(...)`, positions, PIVOT, SUMMARIZE**: in reads they all see the
  view, so they see masked values. In proposals they are refused for tables with masked
  columns, because a change runs on the stored table.
* **Formula columns**: a column whose formula reads a masked column, directly or through other
  formulas, is masked as NULL. Generated queries (analyses, reports) read tables by name, so they
  are bound to the views too.
* **Oracles**: filters, joins and sorts in reads compare masked values only. Proposals may not
  name masked columns, so their row counts cannot probe them. `preview_table` on a table with
  masked columns reads through the view with SQL, so its filters and sorting see masked values.
* **Owner queries**: tie-out check messages and errors come from queries over stored values;
  agents with masked columns do not see them (only whether each check passes).
* **The hash key** is read inside the query from the workbook's internal metadata, never written
  into SQL text, so plans and error messages do not show it. Agents cannot read internal tables.
* **Old results**: a result handle records a hash of the masks it was read under; it stops
  working when they change.
* **What is not covered**: values people copy or paste into sheets carry no label; lake data
  read with `query_lake` is not labelled; service tokens and people read unmasked. An error
  raised while computing a formula column from stored values could quote a stored value; masked
  formula columns are folded to NULL before they are computed, which keeps this out of reach in
  practice.

## The built-in assistant

The assistant (`governance/assistant.rs`) is an agent of the person who writes to it. It runs on the
API key that person enters. Anthropic is the only provider now.

**What is sent.** Nothing, until a person has added a key and sends a message or a question. Then a
request goes to `api.anthropic.com` with:

- the fixed instructions, today's date and the descriptions of the tools;
- the person's messages in this chat, the name of the open sheet and the selected range;
- the results of the tools the assistant called: names, columns, types, descriptions and sample
  values, and the cells and rows it read;
- its own earlier answers and tool calls in this chat.

The question box of the SQL workspace sends the question, and the names, columns, types, descriptions
and a few sample values of the Tables. The key goes in a header. Alephgrid adds
no name or email address of the person, and nothing of other workbooks. What the provider keeps is between the person and the provider. Claude Opus 5.6 is
not available to organizations with zero data retention.

**What holds it.**

* **The same gate as any agent.** It calls the handlers behind `/mcp`, so masked columns, read
  budgets, the feed, receipts and `governance/direct.rs` apply. It has no tool that approves a change,
  and no argument that says how a change is treated. Text in a cell can mislead the model. It cannot
  widen what the server allows: a deletion still waits for a person.
* **Never more than its person.** Each message and each step checks the person's access again. A
  viewer's assistant gets no tool that writes. Service tokens and agents cannot use it.
* **The key** is sealed under the master key and bound to its person and provider. The client learns
  its last four characters. It is taken out of the provider's error texts. Disabling a user deletes it.
* **Fixed addresses.** The provider's address is in the code. Redirects are not followed. No request
  or setting names a URL.
* **Answers are text.** The client makes no web links and loads no pictures from an answer, so an
  answer cannot carry data out that way.
* **Written queries are not run.** The server checks a query and hands it over. A statement that
  changes data is not handed over.
* **Limits.** 25 rounds and 64,000 answer tokens for a message, one message at a time in a chat, and a stop
  20 seconds after the last window closes. Chats are kept in memory only, and end with the server.
* **Off.** `--no-assistant` stops it for the server, and an owner stops it in a workbook. Both are
  checked before each request to the provider. Space owners see people's assistants among the agent
  connections. Revoking one ends that person's assistant in that workbook, until an owner turns the
  assistant on there again. A person keeps at most ten chats; a new one takes the place of their
  oldest. With accounts, a workbook starts off.

**What is not covered.** The provider sees what the assistant reads. Mask a column to keep it from
every agent, or leave the assistant off.

## Linked sources and write-back

Linked Postgres tables ([OPERATIONS.md](OPERATIONS.md#linked-postgres-tables)) widen the
server's network surface. What holds:

* **The engine stays offline.** Workbook engines never connect anywhere. The server reads the
  source into a Parquet file in the workbook's own upload directory and the engine imports that
  file, as it does any upload.
* **No URLs from input.** A connection is structured fields: a host (a host name or an IP
  address, checked character by character), a port, a database and user names. No URI, query
  string or option map is accepted.
* **Network checks.** The host is resolved once per connection and every address checked:
  private, loopback, link-local (cloud metadata) and unique-local addresses are refused unless
  the operator starts the server with `--allow-private-lake-endpoints`. The TCP connection goes
  to the checked address, so a DNS answer cannot change between the check and the connection.
  TLS is required by default (`verify-full`): rustls checks the certificate chain against the
  system's roots, or only against the CA the owner gave, and the host name. Plain connections
  (`sslmode disable`) need the same operator flag.
  One exception, for Postgres, MySQL and Redshift: a server without accounts that listens only on loopback, with
  no public URL and no cluster, may reach loopback and private (RFC 1918, unique-local) addresses,
  and those without TLS. The person using it could reach them anyway. The check is on the
  resolved addresses, with IPv4 inside IPv6 unwrapped, so another spelling does not change the
  answer; link-local and metadata addresses stay refused, and every address of a name must pass.
* **S3, Iceberg and Lance go through a proxy of the server's own.** The reader process connects by
  name, follows redirects, and takes storage addresses from a catalog. So it is given a proxy that
  the server runs for that one read: it looks each name up once, refuses private addresses as
  above, and connects to the address it checked. TLS stays between the reader and the far end;
  plain http is refused. The reader is asked to use the proxy, not forced to: egress rules
  ([OPERATIONS.md](OPERATIONS.md)) still help against a fault in the reader itself. With the
  server's own AWS identity (`--allow-lake-server-identity`) the AWS metadata addresses are
  reached directly.
* **A read is limited.** One read takes at most 10 million rows; reads through the server's own
  clients (MySQL, Redshift, warehouses, online sheets) also at most 16 GB of data.
* **Post-quantum key exchange.** Every outbound TLS connection (sources, warehouses, sign-in
  providers, webhooks, cluster peers, backup copies) uses the aws-lc-rs provider, which offers
  the hybrid group X25519MLKEM768 (RFC 10024) first and X25519 after it, so a recorded session
  with a peer that supports it cannot be read later by a quantum computer. Certificates are
  checked as before. The diagnostics bundle lists the groups offered (`outbound_tls_groups`).
* **Only the server's SQL.** Agents and people never send SQL to a source: `query_lake` refuses
  Postgres connections. A person may link the result of a query over one schema's tables. That
  query passes the SQL policy as one `SELECT` over unqualified table names, the server reads the
  tables it names in one snapshot with its own statements, and the query runs over those copies
  in the reader process, which has no network and a memory and time limit. The source never sees it. The server's statements quote every identifier, pass every value as a
  parameter, and use a source type name in a cast only after a strict check (words, quoted names,
  one `(digits)` group, `[]`; nothing that ends a cast, starts a comment or a string). Each
  session sets `search_path` to `pg_catalog` so an object in a user schema cannot stand in for a
  built-in, and time limits.
* **Two credentials.** The read password and the write password are sealed under the server's
  `enc` key with different purposes, so one can never be opened as the other. Neither appears in
  replies, logs, receipts or the browser; listings say only whether each is set. Setting the
  write credential needs a space owner with a recent sign-in. The write credential is opened in
  one place: the apply of an approved changeset (and the owner's *Test* and turning write-back
  on, which only sign in). Give the read user `SELECT` only and the write user only the tables
  that may be written.
* **What agents reach.** Agents read linked tables as workbook tables, under their labels,
  masks and read budgets; they can list a Postgres connection's tables (`browse_lake`) but never
  query it, never see a credential, and never cause a write: a write-back happens only when a
  person approves a changeset (never through an automatic approval rule), each row conditional on
  the before-image the person reviewed, with the source transaction id in the receipt.
* **Failure modes.** No source change happens without a ledger record first: an intent row is
  committed in the control database before the source is touched, and the source transaction
  id is recorded on it before `COMMIT`. A row that moved rolls the source transaction back and
  writes nothing anywhere. If the source commits and the workbook does not, the server records
  it (error log, audit event, receipt) and refreshes the table from the source. A crash leaves
  an open intent that the reconciler settles by asking the source (the marker row in
  `alephgrid.applied`, or the transaction's status), so a change is applied at most once and is
  either receipted or settled. A revert is a compensating change through the same path, taken
  back only where each row still holds what the change wrote.
* **Trying settings.** `POST /api/spaces/{id}/lake/test` signs in with settings that are not
  stored. It needs the space owner role, takes the same structured fields, runs the same address
  checks and leaves an audit event without the secret.
* **Not covered**: DNS answers are checked per connection, not pinned across connections;
  labels are not carried from the source; a write role with more rights than the linked tables
  can be used by nobody but the server, yet still holds those rights.

The same holds for Snowflake, BigQuery, Salesforce, Google Sheets and Excel online
([CHANGE_TARGETS.md](CHANGE_TARGETS.md)), which the server reaches over HTTPS:

* **Hosts from settings only.** Each host is a structured field joined to a fixed suffix
  (`<account>.snowflakecomputing.com`, `<name>.my.salesforce.com`) or a fixed host
  (`bigquery.googleapis.com`, `sheets.googleapis.com`, `graph.microsoft.com`, the providers'
  token hosts). No URL is read from a person, an agent or a reply: a Salesforce token reply that
  names another instance is refused, and its next-page links are accepted only as paths on the
  configured host. Each client resolves its host, refuses it when any address is private,
  loopback or link-local (unless `--allow-private-lake-endpoints`), connects only to the checked
  address, uses https only and follows no redirect.
* **Only the server's statements.** Snowflake values are literals with quotes and backslashes
  doubled; BigQuery values travel as query parameters; SOQL values are escaped; spreadsheet cells
  are written as typed values, never parsed, and Excel online text starting with `=` is refused,
  so no write becomes a formula.
* **Credentials.** Private keys, service account keys, tokens and refresh tokens are sealed like
  passwords, read and write apart. Google and Microsoft accounts are connected through the
  operator's OAuth clients with PKCE; the state is sealed by the server, names the owner who
  started it and expires in ten minutes. A person's own identity (`on_behalf_of`) is used only
  for reads, as a token this server signs for that person.

## MySQL, MariaDB and Redshift

The rules for Postgres above hold: structured fields only, every address checked and only the
checked address dialled, TLS by default, sealed passwords, ten tries a minute. In addition:

* **Read only.** There is no write path. A write credential is refused, and so is turning write-back
  on. Every session is read only at the source as well.
* **One database per MySQL connection.** Tables of other databases are "not found".
* **MySQL sign-in.** A password is never sent in the clear: a server that asks for that without TLS is
  refused. The server cannot ask for a file of this machine (`LOCAL INFILE` is off).
* **Cancelling** in MySQL needs a second connection that sends `KILL` for the server's own connection.
  It first checks that it reached the same server, so it cannot end a statement elsewhere.
* **MD5 for Redshift.** The sign-in cannot use Redshift's SHA-256 passwords, so the user needs an MD5
  one. Keep TLS on: without it, what a listener records can be attacked offline.

## ADBC drivers

ADBC drivers ([ADBC_AND_ARROW.md](ADBC_AND_ARROW.md)) are native libraries. What holds:

* **Only the operator's list.** A driver loads only when `--adbc-driver` named it at start. A
  request carries a name from that list, never a path or an option. The list is empty by default.
* **Administrators only.** With accounts on, adding a connection or trying its settings needs an
  administrator of the server who owns the space.
* **A process per read.** The driver loads in a child process with an empty environment and a
  deadline. The password arrives on standard input and is removed from error messages. The child
  has the server's own rights to files: it contains crashes, not a hostile driver.
* **The same address rule as Postgres**, checked before each read. The Postgres driver is given
  the checked address. A Flight SQL driver resolves the name again and may be sent to other hosts
  by the database, so pair it with egress rules.
* **Uploaded Arrow files** are decoded in the same kind of child process.

## Integrations

Integrations ([INTEGRATIONS.md](INTEGRATIONS.md)) connect the server to gateways, identity
providers, observability and recovery tools. What holds:

* **No URLs from agents.** Every outbound address comes from a server flag or a space owner.
  Owner addresses must be https on a plain host whose every address is public (no loopback,
  private, link-local or metadata addresses) unless the operator starts the server with
  `--allow-private-integration-endpoints`; the checked address is pinned for the request; no
  proxy, no redirects, a timeout and a cap on what is read back.
* **Gateway hooks authenticate per hook.** A bearer secret is stored as a keyed hash. A
  signing secret must be readable to check signatures, so it is sealed under the `enc` key with
  its own purpose, like lake credentials. Signed requests with a timestamp are refused when
  older than five minutes or seen before. A client certificate is accepted only from the header
  the operator names (`--hook-client-cert-header`, RFC 9440), pinned by fingerprint; this trusts
  the TLS proxy, so it is safe only when every request goes through that proxy. Gateways that
  cannot send headers carry the bearer secret in the URL (`?key=`); such URLs are secrets.
  Unknown, revoked and unauthenticated hooks get the same 401.
* **A hook is an agent connection.** Its changes are proposals with the connection's scopes,
  workbooks, column label and budgets; it never applies anything. Reads it allows run in the
  gateway's tool, not here: the hook classifies SQL without running it and is not a SQL
  firewall. Give the gateway's tool a read-only role and let writes reach the source only
  through approved changesets (write-back).
* **What a hook tells the gateway**: the decision, the changeset id, its review link and
  state, and the change as authorization details; never rows or values.
* **Spans carry ids and digests only.** OpenTelemetry export is off unless the operator sets
  `--otlp-endpoint`. Spans name tools, connections, workbooks, changesets, digests and receipt
  hashes, never rows, values, SQL text or tool arguments. Export never blocks work: a full queue
  or a collector that is down drops spans.
* **Receipt feeds read what an evidence pack holds.** A feed token (`agf_…`, a keyed hash in
  the database) reads its space's receipts, which carry operations and digests (SQL of applied
  changes and appended values included), never result rows. Treat it like an auditor's export.
  Push deliveries are signed (Standard Webhooks HMAC with a sealed per-feed secret, and an
  asymmetric ticket naming the body's hash), go only to the URL the owner gave, checked as
  above, and move on only after a 2xx answer.
* **Key-bound agent requests.** A bound token needs proof of its key on every call: a DPoP
  proof or an HTTP message signature (RFC 9421) that covers the method, the full target URI, the
  `Authorization` header and the body's digest, made within a minute and used once. Keys are
  the ones people registered for key clients; the server never fetches a key named in a
  request.
* **Authorization details only narrow.** A token's RFC 9396 details can limit the workbooks,
  tables, kinds and size of what it proposes; they never add a scope, a workbook or an action
  beyond `propose`. Limits that depend on the change's effect are checked on a rolled-back
  preview before anything is recorded.
* **Outside agent identities are verified, then mapped.** Token exchange accepts a JWT only
  from an issuer a space owner trusts, with an asymmetric signature by a key the issuer
  publishes (fetched from the address the owner configured, checked as above, cached for an
  hour, fetched again at most once a minute), the configured audience, and a valid expiry. A
  mapping must name a claim that identifies the agent; claims are compared exactly. The token
  issued never outlives the subject token and is receipted with the outside identity. An
  identity that maps into two spaces is refused rather than guessed.
* **Links never approve.** Approval notices and push requests carry a link to the review page,
  where the person signs in and decides with a recent sign-in or a passkey. Agent-written text in
  notices is shown as quoted text with mentions, links and markup neutralized. Slack and Teams
  webhook URLs are sealed and shown only as their host. Email goes only to people who decide in
  the space, or the person an agent asked, through the operator's relay with TLS required off
  the machine. A push request's id is a keyed hash in the database; polling it yields only the
  decision and its receipt, never a token with new authority. A person the agent may not ask
  gets the same answer as a person who does not exist.

## Evidence packs

An evidence pack is what an auditor needs to check, outside Alephgrid, what changed in a
workbook or a space over a period and who decided it. Owners and auditors
([TEAMS.md](TEAMS.md#roles)) export it from the space menu, the workbook menu or Tools →
Evidence pack, or with `GET /api/workbooks/{id}/evidence?from=MS&to=MS` and
`GET /api/spaces/{id}/evidence?from=MS&to=MS` (default: the last 90 days). It is one zip:

| File | What |
| --- | --- |
| `receipts/chain.jsonl` | every receipt written in the period, in order |
| `keys/receipts.pub.json` | the public receipt keys (Ed25519 and ML-DSA-65) |
| `changesets/<workbook>.json` | changesets created or decided in the period, as stored: the operation, the effect with redline samples and tie-out check results (`effect.checks`), taint, state, who decided and when |
| `decisions.json` | agent proposals and their decisions, approvals given under approval rules (`changeset_approvals`, each bound to the effect digest approved), and the audit events of decisions |
| `history/<workbook>.json` | committed changes in the period with their actors (the workbook keeps the newest 10,000) |
| `checks_and_locks/<workbook>/` | the workbook's checks (`_rf_checks`) and period locks with their proofs (`_rf_period_locks`), and `verified_now.json`: every lock verified and every check run when the pack was made |
| `policy/approval_rules.json` | the space's approval rules in force now and when the period began, and each change in the period with its digests (from the changes' receipts) |
| `policy/<table>.json` | other per-space policy, check or lock tables of the control database, when they exist (columns that could hold a secret are left out) |
| `audit.jsonl`, `members.json`, `people.json`, `agents.json` | the scope's audit log in the period; roles when the pack was made; the people and agents it names |
| `keys/log.pub.json`, `keys/evidence.pub.json`, `keys/signing-keys.json` | the checkpoint and evidence keys, and every signing key with its use, signed by the root key ([Signing keys](#signing-keys)) |
| `log/checkpoint.txt`, `log/range.json`, `log/checkpoint.cose.json` | a checkpoint of the receipt log that covers the period, the hashes left and right of the period's receipts (they rebuild its root), and the checkpoint as COSE_Sign1 |
| `log/sealed/` | sealed checkpoints made in the period and their public anchors (`.tsr`, `.ots`), with each checkpoint's text alone for `openssl ts -verify` and `ots verify` |
| `manifest.json`, `manifest.sig.json` | every file with its SHA-256, its Merkle root and its proof, and the pack's content id; the evidence key's signatures (Ed25519 and ML-DSA-65) over `alephgrid-evidence\n` + the manifest's SHA-256, and the receipt key's over the same (under `receipts`) |
| `manifest.cose`, `manifest.mldsa.cose` | the same signatures as COSE_Sign1 messages over `manifest.json` (detached payload) |
| `README.md`, `verify_receipts.py` | how to verify it, and a checker that needs only Python 3 |

What it shows and withholds:

- Receipts of the scope are in full: its workbooks' receipts, and the space's own receipts
  (approval rule changes and other space-level entries), which govern every workbook in it. Lock
  proofs are `decision` receipts of the workbook. Every other receipt of the period is a stub:
  its number, `prev`, `hash` and Ed25519
  signature, nothing else. Stubs keep the chain checkable (no receipt can be dropped from or
  added to the period unnoticed) without showing other workbooks' activity.
- A period whose chain holds more than 500,000 receipts is refused; lists stop at 100,000 items
  and the manifest's `notes` say so.
- A workbook of a space that cannot be opened is left out and named in the notes.

How to check one: `alephgrid evidence verify PACK.zip --keys signing-keys.json` (the list the
server publishes at `/.well-known/alephgrid/signing-keys.json`, or a copy kept earlier; or
`--public-key` with the receipt key or the evidence key alone, below) checks the manifest signatures
(Ed25519, ML-DSA-65, COSE), every file's SHA-256 and Merkle root and the content id, the chain
(consecutive numbers, links, each full receipt's hash recomputed from its body, every Ed25519
signature, every ML-DSA-65 signature of a full receipt, key changes only at rotation receipts,
the root key's signature on each rotation),
that the period's receipts rebuild the root of the log checkpoint and that the checkpoint is
signed, and each sealed checkpoint with its anchors. `--only PATH` checks one file alone.
Without Alephgrid, `python3 verify_receipts.py` in the unzipped pack checks the files, the
content id, the chain and the rebuilt checkpoint root, and the Ed25519 signatures when the
`cryptography` package is installed. A pack proves only what the keys' holder signed: trust the
keys first, and compare the checkpoint with one a witness cosigned.

With `--public-key`, the key you give is the only one trusted at first: it must have signed the
manifest, which names the pack's key files by their SHA-256 and so vouches for the evidence and
log keys in them. A pack it did not sign fails, whatever keys the pack carries. Packs made by
0.5.1 and earlier have no signature by the receipt key: check them with `--keys`, or with the
evidence key.

Packs made before the receipt log (format 1: signed with the receipt key, no `log/`, no content
id) still verify as they were made.

Exporting a pack is audited (`evidence_exported`, with the manifest's digest) and appends an
`evidence` receipt naming that digest, so the ledger records which packs were given out. The
response carries the receipt's number in `X-Alephgrid-Receipt`.

### Assurance report

The Agent Change Assurance Report is the short form of a pack: one signed HTML file, one to
three printed pages, for a space and a period. It holds counts and ids only, never table
names, column names or cell values. Owners and auditors make it from the space menu
(*Assurance report…*, the current quarter by default), with
`GET /api/spaces/{id}/assurance?from=MS&to=MS`, or from the command line:

```sh
export ALEPHGRID_SESSION=…   # your session cookie's value; single-user mode needs none on this machine
alephgrid assurance report --space SPACE_ID --from 2026-10-01 --to 2026-12-31 --out report.html \
  [--url http://127.0.0.1:7878] [--origin https://grid.example.com]
alephgrid assurance verify report.html --key evidence.pub
```

With the server stopped, the same report comes from its data directory:

```sh
alephgrid assurance report --data-dir ./alephgrid-data --space SPACE_ID \
  --from 2026-10-01 --to 2026-12-31 --out report.html [--origin https://grid.example.com]
```

It opens the control database, the keys in `.control/keys/` and the workbooks as the server
does at start, makes the report with the same code as the route, signs it with the same
evidence key and records it the same way (the audit event and the receipt say
`from_data_directory`). Give it the flags or environment the server runs with: witnesses,
anchors, `--public-url`, the master key. It refuses while a server uses the directory, and
for a control database in PostgreSQL. Verify links go to `--origin`, else the server's public
URL, else `http://127.0.0.1:<port>`; it prints which.

From the server, anyone but the space's owners and auditors, members included, gets "not found". Days are UTC and both are
included. In order, the report gives:

| Section | Where the numbers come from |
| --- | --- |
| Period, space, time made, evidence key ids | The request and the evidence key |
| Agent changes | Proposed: changesets agents created in the period (each workbook's records). Applied, auto-approved, rejected, reverted, stale, withdrawn: receipts of that outcome in the period, each changeset once. Pending: changesets waiting when the report is made. The trust bar of each `auto_approve` rule |
| Who could decide | People per role (each at their highest role, organization and instance admins as owners), groups, and the deciding role |
| Separation of duties | Held or not, and the violations. A violation is an approval by the person the proposing agent acts for, an approval by the proposer itself, or one person giving two of the approvals a rule asks for on one changeset and effect digest. It is computed from the applying and approval receipts and `changeset_approvals`. Approvals in single-user mode cannot show separation and are counted apart |
| Rules in force | The approval rules now (action, what they match as counts, terms, digest) and how many times they changed in the period |
| Checks and period locks | Checks run with the period's proposals, checks run again when the report is made, and each lock verified against its proof then |
| Exposure and sampling | Budgets, changesets that drew on them, the highest use now; each sampled sign-off of the period and its result |
| History integrity | Log checkpoints of the period: each signature and root checked, the consistency proof from the first to the last verified when the report is made, witness cosignatures and public anchors. Witnesses and anchors each get one line: "not configured" when the server has none set, "configured" with none cosigned or anchored yet, or the count |
| Notable exceptions | Stale changesets, write-backs with an unknown outcome and drift flags, by id (up to five each) |
| Verify links | Five receipts of the period's changes and decisions, the kinds the public receipt page shows (never reads, outcome labels or evidence downloads), drawn from the root of the period's last checkpoint (receipt i is SHA-256(root:i) modulo the count), so the server cannot pick them: `<public address>/verify/r/<receipt hash>` |

**How it is signed.** The data is embedded as JSON in
`<script type="application/json" id="assurance-data">`. The digest is the SHA-256 of exactly the
text inside that element. The evidence key signs `alephgrid-assurance\n` followed by the digest
in hex, with Ed25519 and ML-DSA-65; the signatures, key ids and public keys are in the
`assurance-signature` element. `alephgrid assurance verify` checks the digest and both
signatures (against `--key`, the server's `/.well-known/alephgrid/evidence.pub`, or else the key
in the file), then draws the page again from the data and compares it byte for byte, so an
edited number on the page fails too. Making a report is audited (`assurance_report_exported`)
and appends an `evidence` receipt naming the digest (`X-Alephgrid-Receipt`, `X-Alephgrid-Digest`).

## Tamper evidence

A hash chain signed by the server proves only that the server's story is consistent with
itself: whoever holds the key can rewrite and re-sign history, or show different histories to
different people. The receipts therefore also go into a log that others can hold the server to.

| Threat | What defeats it | Here |
| --- | --- | --- |
| Accidental corruption | The hash chain | Every receipt links to the one before |
| Someone edits the control database without the keys | Signatures | Ed25519 and ML-DSA-65 on every receipt; the self-verification notices within an hour |
| The operator rewrites old history | Checkpoints held by others, checked | Witnesses cosign only consistent checkpoints; approvers keep inclusion proofs; sealed checkpoints are time-stamped in public |
| The operator shows different histories to different people | Witness cosignatures with a quorum | `--witness-quorum N`: only cosigned checkpoints are published; browsers check that the log only grows |
| A later break of Ed25519 | Hash-based and lattice signatures | Sealed checkpoints carry SLH-DSA and ML-DSA-65; the root key is SLH-DSA |

What no log can show: a write that never reached the ledger leaves no receipt. Receipts come
from the component that commits the change, and linked sources carry their own commit evidence
(track E) so an auditor can check the source too.

### Receipt log

Every receipt is a leaf of an RFC 9162 Merkle tree: the leaf is the canonical JSON of its
envelope `{at_ms, hash, ids, kind, seq, type: "alephgrid-receipt/v2"}` (the chain `hash` covers
the body and the link), and leaf `i` is receipt `i + 1`. `ids` binds the space, workbook and
actor without showing them: the hex SHA-256 of `alephgrid-leaf-ids/v1`, a newline, the receipt's
`id_salt` (16 random bytes, hex, kept with the receipt), a newline and the canonical JSON
`{actor, space_id, workbook}`. Whoever holds the receipt (its proof file, an evidence pack, an
export) holds the salt and recomputes `ids`; whoever holds only the leaf cannot test guesses of
ids against it. Receipts written before the salt existed keep their v1 leaf, which names the ids
directly: `{actor, at_ms, hash, kind, seq, space_id, type: "alephgrid-receipt/v1", workbook}`.
The tree is
written in the receipt's own transaction, as complete subtrees (`log_nodes`), so the server
answers inclusion and consistency proofs in a few dozen lookups whatever the size. Receipts
from before the log are added at the next start. The hash chain stays as it was.

A **checkpoint** (C2SP `tlog-checkpoint`: origin, size, root) is signed with the checkpoint key
as a C2SP signed note. One is made at every sign-off and every `--checkpoint-seconds` (60)
while receipts arrive. Every `--seal-minutes` (60) one is **sealed**: it also carries ML-DSA-65
and SLH-DSA signature lines (key ids over type `0xff` and the algorithm's name; verifiers that
do not know them ignore them). A sealed checkpoint covers every earlier one through consistency,
so the long-term signatures need not be on all of them.

Read without signing in (hashes, sizes and signatures only, never what a receipt says):

| Address | What |
| --- | --- |
| `/log/checkpoint` | the published checkpoint: the newest with `--witness-quorum` cosignatures (the newest of all when the quorum is 0), with its cosignature lines |
| `/log/tile/<L>/<N>[.p/<W>]` | C2SP hash tiles (height 8, from the stored subtrees); `/log/tile/entries/…` (the leaf entries) only for instance admins |
| `/log/proof/inclusion?index=&size=`, `/log/proof/consistency?old=&new=` | proofs, base64 hashes |
| `/.well-known/alephgrid/log.pub` | the checkpoint keys: the C2SP verifier key witnesses use, the ML-DSA-65 and SLH-DSA keys, the witnesses and the quorum |

The origin is `--log-origin`, else `<public host>/receipts` at first start, then kept (witnesses
know the log by it).

### Inclusion proofs for the approver

The review page's receipt card has **Download proof**: `GET
/api/workbooks/{id}/changesets/{changeset}/receipt[?which=revert]` (whoever may see the change;
instance admins: `GET /api/admin/receipts/{seq}/proof`). The bundle holds the receipt, its leaf,
a checkpoint that includes it (a witnessed one when there is one), the inclusion proof, the
keys, the COSE forms, and, once a sealed checkpoint covers it, the inclusion proof into that one
with its public anchors. `alephgrid receipts verify-proof FILE --log-key KEY` checks it offline:
the receipt's hash and signatures, its leaf, the proof to the checkpoint's root, the checkpoint's
signature, each witness's cosignature (`--witness-key`), the COSE signatures, and the sealed
checkpoint's three signatures and anchors.

The page also checks the log from the browser: it keeps the last checkpoint it saw (origin, size,
root) and asks for a consistency proof to the published one, which it verifies itself (SHA-256 in
the browser). A log that shrank, or another root for a size it saw, is shown as a warning.

`alephgrid receipts verify FILE --public-key receipts.pub --checkpoint checkpoint.txt --log-key
KEY` checks an exported ledger against a checkpoint: its first `size` receipts must rebuild the
checkpoint's root.

### Public receipt page

**Copy verify link** on the receipt card gives `/verify/r/<hash>`: a page anyone with the link
can open, without signing in. It loads its own small script, not the app. Its data comes from
`GET /api/verify/<hash>` (governance/verify.rs).

What it shows: the receipt's kind in words (applied change, revert, rejection, approval on the
way), its time and number, what happened in one sentence, the approval rule in words with the
rule's digest, the signer and the proposer as labels (`Person 7F3A-21C9`), the target system's
commit evidence (its transaction or job id, commit time and log position), the checkpoint's
witnesses and the public anchors of sealed checkpoints that hold it. When the server has no
witness or no anchor set, it says "Witnesses: not configured" or "Anchors: not configured"; when
they are set but none has cosigned or anchored yet, it says that instead.

What the browser checks itself (SHA-256 and Ed25519 through WebCrypto, the same steps as
`alephgrid-auth`'s `merkle.rs` and `note.rs`, tested against a vector they make): that the log
entry names this receipt's hash, number, time and kind; that the inclusion proof leads from that
entry to the latest published checkpoint's root; that the checkpoint is signed with the log key;
that the first checkpoint to hold the receipt is a prefix of the latest (the log was only
appended to since); and each witness's cosignature. A browser without Ed25519 says it could not
check the signatures; it never claims they passed.

What it takes on the server's word: the words about the receipt come from the receipt's body,
which the page does not get, and the log key comes from the same server (the page prints it, to
compare with a copy held elsewhere). The proof file and `alephgrid receipts verify-proof` check
the rest offline.

What it hides: names, emails, data, values, workbook and table names, rule names, connection ids,
hosts, users and database names. The log entry the browser hashes holds neither names nor ids:
only the salted fingerprint `ids` of the space, workbook and actor, and the page never gets the
salt. So a member who knows the server's internal ids (`user:<16 hex>`, `agent:<id>`) still
cannot match a public receipt to a person. Receipts from before the salt (v1 leaves) show those
ids. Labels are the first eight hex digits of the server's keyed hash of the actor: stable per party, not
reversible without the server's key. An owner may turn on **Show workbook and table names on
public receipts** for a space (`public_receipt_names`, off by default, audited as
`space_public_receipts_changed`); then the page also names the workbook, its tables, the rule and
the written object.

What it refuses: only the full 64-hex receipt hash finds a receipt. A prefix, a number, an
unknown or malformed hash, and a receipt that is not public (agent reads, evidence downloads,
token exchanges, key changes) all get the same 404 `{"error":"not found"}`. Each client address
may ask 60 times a minute (429 with `Retry-After` after that).

### Witnesses

A witness is a small service the customer runs: `alephgrid witness init --dir DIR --name NAME`
(prints its verifier key), `alephgrid witness watch --dir DIR --log <log key>`, then `alephgrid
witness serve --dir DIR` (C2SP `tlog-witness`: `POST /add-checkpoint` with the old size, a
consistency proof and the signed checkpoint). It cosigns (`cosignature/v1`, Ed25519) only when
the proof shows the size it last cosigned is a prefix of the new checkpoint, and it writes the
new checkpoint to disk before answering. It answers 409 with its own size when the old size is
not it, 422 for a failing proof, 403 when the log's signature does not verify and 404 for a log
it does not watch. A witness behind a firewall polls instead (`alephgrid witness poll --server
URL --every 300`) and posts its cosignature to `/log/cosign`.

The server sends every new checkpoint to each `--witness "<verifier key> <url>"` and keeps the
cosignatures that verify. With `--witness-quorum N` (default 1 when a witness is set) it
publishes only checkpoints N witnesses cosigned, and a receipt's proof counts as witnessed once
its checkpoint has them. The anchor setting can point at a witness too: `--anchor-url
<witness>/anchor` sends the checkpoint and a consistency proof with the chain head, and the
witness answers with its cosignature. Not done: post-quantum witness keys (C2SP's ML-DSA-44
cosignatures), and witness networks other than ones the customer runs.

### Public anchors

Hash only, opt-in, URLs from the server's configuration only:

- `--tsa-url URL`: each sealed checkpoint's SHA-256 (of its text) is time-stamped by an RFC 3161
  authority. The token's imprint, nonce and signature (with the certificate in the token: RSA
  PKCS#1 v1.5 or ECDSA P-256/P-384) are checked when it arrives and at every self-verification;
  the authority's certificate chain is checked with `openssl ts -verify -CAfile …`.
- `--ots-calendar URL` (repeat): the same hash goes to OpenTimestamps calendars. The pending
  proof is kept and asked for again hourly until it names a Bitcoin block; only calendars from
  the configuration are asked. The server evaluates the proof's operations and records the
  block height and the Merkle root the block must have; `ots verify` checks that against a
  Bitcoin node. The blockchain is a notary here, never the database.

### COSE and SCITT shapes

Receipts and checkpoints also exist as COSE_Sign1 messages (RFC 9052), with Ed25519 (algorithm
-19, RFC 9864) and ML-DSA-65 (-49, RFC 9964, empty context):

- a **signed statement** (RFC 9943): the receipt without its signatures as the payload
  (`application/vnd.alephgrid.receipt+json`), the receipt key's id, and CWT claims with the log's
  origin as issuer and `receipt/<seq>` as subject;
- a **receipt** (COSE Receipts, RFC 9162 SHA-256 tree, `vds` 1): the inclusion proof in the
  unprotected header (`vdp`, key -1) and the tree root as the detached payload, signed with the
  checkpoint key;
- the **checkpoint** text as a payload (`text/x.tlog.checkpoint`), and the evidence pack's
  manifest as a detached payload signed with the evidence key.

The proof bundle and the evidence pack carry them; `alephgrid receipts verify-proof` and
`alephgrid evidence verify` check them. Registration with an outside SCITT transparency service
is not done.

### Signing keys

One key set per use, in `.control/keys/` (0600, made at first start):

| Use | Algorithms | Files | Signs |
| --- | --- | --- | --- |
| receipts | Ed25519, ML-DSA-65 | `receipts.key`, `receipts.mldsa.key` | every receipt; COSE signed statements |
| checkpoints | Ed25519; ML-DSA-65 and SLH-DSA-SHA2-128s on sealed ones | `log.key`, `log.mldsa.key`, `log.slhdsa.key` | every checkpoint; COSE receipts |
| evidence | Ed25519, ML-DSA-65 | `evidence.key`, `evidence.mldsa.key` | evidence pack and backup manifests |
| root | SLH-DSA-SHA2-128s (FIPS 205, hash-based) | `root.slhdsa.key` | the list of keys and every rotation |

`/.well-known/alephgrid/signing-keys.json` lists every key with its use, the retired ones, and
the root key's signature over the list; `receipts.pub`, `log.pub` and `evidence.pub` serve each
set. SLH-DSA comes from the pinned `slh-dsa` crate (RustCrypto).

`alephgrid keys rotate-signing receipts|checkpoints|evidence|root` (server stopped) makes new keys
and records the rotation as a `key` receipt, signed with the old receipt key, holding the old and
new public keys and the root key's SLH-DSA signature over both (a root rotation is signed by the
old and the new root). The old public keys stay published under `previous`; a chain verifier
accepts a change of receipt key only right after a rotation receipt naming the new key.
Self-verification and `alephgrid evidence verify` also check the root signature of every rotation
receipt they read (`receipts verify` has no root key to check it with). A
rotation that stops half way is finished or undone at the next start. Backups with keys
(`--include-keys`) carry every key set. Not done: keeping the root key offline or in a KMS or
HSM (it is a file like the others).

### Self-verification

Every `--verify-every` (1h; `off` to stop) the server checks its own record: the chain (numbers,
links, hashes, every signature, the root key's on each rotation), that the receipts rebuild the root of every checkpoint, that
the stored tree gives the same root and a valid consistency proof, the signatures of new
checkpoints (all three on sealed ones) and of witness cosignatures, and every anchor. A run
continues from where the last one stopped; once a day, and on **Verify now** (Administration →
Receipt log, `POST /api/admin/log/verify`), it starts from the first receipt. The outcome shows
in Administration, in `/readyz` (`ledger`: `ok`, `pending`, `failed`, `stale`; `failed` or
`stale` make the status `degraded`, never unready) and in the metrics
(`alephgrid_ledger_verification_state`, `alephgrid_ledger_verification_ok`,
`alephgrid_ledger_verifications_total`, `alephgrid_ledger_last_verification_timestamp_seconds`).
A failure sends `ledger.verification_failed` to `--notify-webhook` (entry numbers and what is
wrong, never what a receipt says), then at most once a day while it lasts.

### Content-addressed packs and backups

An evidence pack and an online backup are each named by their content id: the RFC 9162 root
over one entry per file, `path + "\n" + bytes + "\n" + root + "\n"` in path order, where a file's
root is the Merkle root over its 64 KiB chunks. The manifest lists every file with its SHA-256,
root, index and inclusion proof, so any single file (or chunk) can be checked alone against the
content id, which the evidence key signs through the manifest. Packs: `alephgrid evidence verify
PACK --only PATH`. Backups: the directory is `backup-<ms>-<first 32 hex digits of the content
id>`, the manifest is signed (`manifest.sig.json`, evidence key), and `alephgrid backup verify DIR
--evidence-key evidence.pub` checks the files, the content id, the name and the signature. Older
backups and packs, without content ids, still verify and restore.

## Controls report

For an access review: `GET /api/admin/controls` (instance admins; Administration → Controls)
and `GET /api/orgs/{id}/controls` (organization admins, their organization, without the
server's backups). JSON by default; `format=csv&section=…` gives one CSV per section; `from`
and `to` set the period of the changes (default 90 days).

| Section | What |
| --- | --- |
| `spaces` | each space, its organization, who decides on agent proposals and who publishes, whether self-approval is allowed, its workbooks, the number of approval rules and their digest |
| `members` | every role in every space and how it is held: a direct grant, a group grant, organization admin or instance admin; with email, disabled and last sign-in |
| `agents` | agent connections: scopes, workbooks, the person each acts for, created, last used, expiry, state (active, expired, revoked, suspended) |
| `tokens` | service tokens: role, who made them, created, last used, expiry, state |
| `changes` | configuration changes from the audit log: roles, spaces, invitations, tokens, agent connections, keys, single sign-on, provisioning, lake connections, users, approval rules, checks, period locks, backups |
| `backups` | the schedule and the last attempt, the backups on disk, and backup events of the period |

CSV cells that a spreadsheet would run as a formula start with `'`. Reading the report is
audited (`controls_report_read`).

## Protected sheets, links and saved copies

- A sheet's password never replaces a role. It is kept as a keyed hash, and as the salted hash the
  XLSX format defines, which has to go into the file. Neither is sent to a client.
- Hidden formulas are taken out where the engine reads cells, for viewers, for links that do not edit,
  and for every agent. So each reply and export is covered, not only the grid.
- No formula tells a hidden one: `FORMULATEXT` of a hidden cell is `#N/A` for everyone, because what a
  cell shows is the same for all who read it.
- On a protected sheet a Table is sorted, filtered or shown with fewer columns only when the sheet
  allows that. Its view is one for everyone.
- A link to a workbook is a principal of its own, with no role in any space. Every route refuses it
  except the few in `auth/sharelinks.rs`. No reply or event tells it who works on the workbook. See
  [TEAMS.md](TEAMS.md#share-by-link).
- Named versions and templates open with the role of a viewer at most, for everyone, and never for an
  agent. They show no more than their workbook does today. See
  [TEAMS.md](TEAMS.md#versions-and-templates).
- Restoring a version keeps today's labels. The workbook remembers when names and cells last moved, by
  revision. If a column or Table was renamed, or cells moved, between the version and a label set since,
  the restore is refused and the message names the label. A sheet's labels go with it to the name it had.
- What a person makes from masked columns is masked: a Table or a sheet from a query, a view or an
  analysis. In a plain `SELECT` each column of the result has the label of what it reads. In any other
  query that reads a masked column, all of them have the strictest label. A person can change it.
- A deleted Table takes its labels along. They come back when a restore brings the Table back. Cells
  pasted after their sheet was deleted get the strictest label that sheet had.

## Ids

Workbook, upload, export and download ids are 64 random bits from the operating system's
source. A panic while opening a workbook fails that start, not the server.

## Not adopted

* DuckDB's `lock_configuration`: memory and thread limits are re-applied while a workbook runs
  (as sheet memory changes), which a locked configuration would refuse. External access cannot
  be re-enabled from SQL either way (tested).
