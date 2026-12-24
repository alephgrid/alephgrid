# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version may change
the storage format; such versions migrate workbooks on open and keep the old file (see
docs/OPERATIONS.md, Upgrades). Only the latest release receives fixes.

## 0.5.1 - 2026-12-24

- Sign-in tokens are checked with newer versions of the `jsonwebtoken` and `rsa` libraries. This
  closes the advisory GHSA-c38w-74pg-36hr.
- Code that nothing used is removed.
- The page that asks you to connect an agent by OAuth opens again. In 0.5.0 it answered "not found",
  so an agent could not be connected that way.

## 0.5.0 - 2026-12-24

The first release since 0.1.0. Large Tables and ordinary cells now live on the same sheets, and
agents can work in them. An agent's change applies at once only when it is small, additive and
undoable as one step. Everything else waits for a person. Each change of an agent gets a signed
receipt.

Everything you run yourself stays free, single sign-on, the audit log and every governance feature
included.

### Read before upgrading

- **Workbooks are upgraded one way.** A workbook moves from storage format 9 to 14 when 0.5.0 first
  opens it. **0.1.0 cannot open it again.** The old file is kept beside it as `data.duckdb.v<N>.bak`.
  Back up first. To go back, restore the backup into an empty folder and start 0.1.0 there; later
  changes are lost.
- **Each Table gets a sheet.** Tables of older workbooks each get a new sheet at the end.
- **The control database moves to schema 2** at the first start and keeps
  `control.duckdb.schema1.bak`. Nobody is signed out.
- **There is a master key.** Stored secrets are hashed under it. It is made at the first start in
  `.control/keys/master.key`, unless you give one. Backups leave it out unless you use
  `--include-keys`. Keep a copy elsewhere, or people sign in again after a restore and tokens are
  made again.
- **Lake connections do not use the server's own identity.** With accounts on, connections with
  `credential_chain`, S3 Tables or Glue catalogs, and Lance files on the server's disk, stop working
  until the server runs with `--allow-lake-server-identity`. Only an administrator adds them then.
- **Service tokens only read.** Tokens made as `editor` read too. `--legacy-writing-tokens` lets them
  write for this release only, and records each change in the audit log.
- **Local mode is stricter.** With `--auth local`, only the browser window the server opened, or one
  opened with `alephgrid open`, can change data. `--unsafe-trust-loopback` keeps the old behaviour.
- **Scripts that use a session cookie** must send the `X-Alephgrid-CSRF` header and the server's
  `Origin` with every change. Bearer tokens are not affected.
- **Static agent tokens (`agc_…`)** work only from the server's own computer. Remote agents sign in
  through the server. `--allow-static-agent-tokens-remote` accepts the tokens from anywhere.
- **Sign-ins** end after 120 minutes without use (`--session-idle-minutes`). Deciding on an agent's
  change needs a sign-in at most 60 minutes old (`--step-up-minutes`).
- Unknown `/api`, `/oauth`, `/scim` and `/.well-known` addresses answer 404, not the web page.

### What behaves differently

- **On a team server, an agent that read text waits.** Any value with more than three letters counts,
  and so do the samples in a workbook's description. Its changes then wait for a person until the
  connection was idle for 30 minutes. Expect more to approve than the limits alone suggest. An owner
  can choose otherwise for a workbook.
- **Connected Tables are read-only** unless an owner turns on write-back.
- **`REGEXEXTRACT` returns the whole match.** It also takes `return_mode` and `case_sensitivity`.
- **The only visible sheet cannot be deleted** while hidden sheets exist.
- **Your own functions keep working** when a new built-in function has the same name, but they get no
  new version. Rename them to change them.
- **Script links in imported files are dropped** (`javascript:`, `vbscript:` and `data:`).
- **Signing out clears the SQL text** kept in that browser.

### New: one sheet for everything

- A Table is a block on a sheet, with ordinary cells and formulas beside it. Formulas read it by
  address, range, column or name.
- A formula typed next to a Table's rows can become a calculated column.
- Slow results are worked out in the background. Old values are marked until new ones arrive.
- One undo history covers Tables and cells, and keeps the last 200 steps.
- A new look, light and dark, menus that open from the keyboard, and layouts for narrow windows.
- A new Home for a server without accounts: cards with the first cells, search, rename, duplicate,
  download, and delete with undo.

### New: an assistant in the workbook

- **Ask** opens a chat beside the sheet. It answers questions and makes changes with the same tools and
  the same limits as an agent that connects over MCP. Deletions and large overwrites wait for you.
- It runs on your own provider key. Anthropic is the only provider in this release. The key is stored
  encrypted, and each person has their own.
- Nothing is sent before you add a key and send a message or a question. Then the provider gets your
  messages, the names, types and sample values of the workbook's Tables, and the cells and rows the
  assistant reads. docs/SECURITY.md has the full list.
- **Write SQL** in the SQL workspace turns a question into a query. The query runs only when you press
  Run. The box never hands over a statement that changes data.
- A person keeps at most ten chats. Chats are in memory and end when the server stops. The changes and
  their undo stay.
- An owner can turn the assistant off in a workbook. `--no-assistant` turns it off for the server. On a
  server with accounts it is off in each workbook until an owner turns it on.

### New: tools for cells

docs/SHEET_TOOLS.md describes them with their limits.

- Allowed values with dropdowns, for lists, numbers, dates and text. Refuse a value or mark it.
- Color scales and bars, beside the color rules by condition.
- Locked sheets and ranges. A lock holds for people and agents.
- Groups of rows and columns that fold.
- Remove duplicates, and split text to columns, in cells and in Tables.
- The formula engine knows 574 function names, up from 497. It calculates 546. The other 28 refuse
  with a reason, because they need the network or another program. New ones are `GROUPBY`, `PIVOTBY`, `AGGREGATE`, `QUERY`, `SPLIT`,
  `FLATTEN`, `ARRAYFORMULA`, `FORECAST.ETS` and others.
- Functions are checked against published examples and independent calculations. All 2,395 verified
  cases pass. The [formula scoreboard](docs/FORMULA_SCOREBOARD.md) has each function, and the cases
  in dispute. Some functions give another result than
  before, because they were wrong: see docs/UPSTREAM.md.
- Show formulas, and trace what a cell reads and what reads it.
- Links, notes, sparklines, and pictures over the cells or in one.
- Goal seek.
- A format painter.
- Charts on the sheet, over cells or a Table's grouped data. New types: histogram, and mixed bars and
  lines. A second axis at the right.
- Summarize groups a Table and writes the result beside it or on a new sheet.
- Your own functions in a panel, with tests and versions. They can be renamed and deleted, but not
  while something uses them. Arguments can have types. SQL functions work in cells.

### New: data in and out

- **Get data**, one dialog for files, pasted rows, databases and SQL queries, with a look at the first
  rows.
- **Connected Tables.** A Table from Postgres stays connected and read-only. Refresh it when you ask
  or on a schedule: every 5 minutes or more, or daily. A refresh can be cancelled.
- **MySQL and MariaDB.** Tables, views and queries become connected Tables, read only. Tried with
  MySQL; not yet with MariaDB. See docs/MYSQL.md.
- **Write-back.** An owner can let a connected Table take changes. What people type waits in the
  workbook. *Review and send* writes all of it in one transaction, or none. If a row changed at the
  source, you see both values and choose. Approved changes of agents are written the same careful
  way. This is for Postgres. Snowflake, BigQuery, Salesforce, Google Sheets and Excel online have
  write-back too, but it is experimental and has not run against the real services.
- **Experimental:** Snowflake, BigQuery, Salesforce, Google Sheets, Excel online, Iceberg catalogs,
  Parquet on S3, Lance, Athena, Databricks SQL and Amazon Redshift. They show with
  `--features warehouses`. Redshift is read only and has never run against a real cluster.
- **ADBC drivers** for PostgreSQL and Flight SQL, when the operator names a driver.
- **Arrow and Feather** files can be imported, and Tables exported as Arrow.
- **OpenDocument** files (`.ods`) can be imported and exported.
- **Excel files** now carry allowed values, color rules, locks, groups, links, notes, sparklines and
  pictures.
- CSV files whose numbers have a decimal comma are read as numbers.

### New: agents that write

- **Tools** to write and format cells, add sheets and columns, sort and filter, make charts and
  summaries, delete, and undo (docs/MCP.md).
- **The server decides, not the agent.** It runs the change and measures it. A change applies at once
  when it deletes nothing, overwrites at most 1,000 filled cells and fills at most 1,000,000 empty
  ones, counted per person and workbook over ten minutes. Deletions always wait.
- **On a team server every change waits** until an owner of the space allows direct changes in that
  workbook.
- **After an agent read text,** small changes still apply on your own computer, and the step says
  what was read. On a team server they wait. A change that could carry data out of the workbook, such
  as a new web address, waits in both.
- **The Agent panel** shows what an agent did and what waits for you. Approve, reject, undo, stop, or
  make it read-only.
- **A change that waits** shows its real effect: the server runs it and takes it back. On approval it
  runs again, and is kept only if it does exactly what was reviewed and the data it relied on has not
  moved. Later, a revert takes it back without writing over newer work, one change or a whole run.
- **`alephgrid mcp --serve DIR`** gives one local agent a folder of workbooks without a separate server.

### New: control for teams

Most of these screens show only with `--features review`, `governance` or `teams`.

- A review page and an inbox. Approval rules for each space: several people, a block, or approval in
  advance within limits for agents that earned it. Rules can match amounts. A rule can ask for a
  check of a random sample first.
- Checks that must hold after every change, closed periods, key figures, and limits on what all of an
  agent's changes may move.
- Column labels, masked columns for agents, daily read budgets, and an audit of every agent read.
- People with a passkey sign each decision.
- An auditor role, evidence packs that can be checked without a server, assurance reports and a
  report for access reviews.

### New: receipts

- Agent reads, applied changes and decisions go into a chained and signed ledger. Its signatures are
  Ed25519 and ML-DSA-65. `alephgrid receipts verify` checks an export offline.
- A public log of the receipts, with checkpoints that independent witnesses can sign
  (`alephgrid witness`), and optional time stamps. The server checks all of it every hour.
- `/verify/r/<hash>` lets anyone with the link check a receipt in the browser, without names.

### New: identity and operations

- Remote agents sign in through OAuth 2.1. Agents without a person present can sign in with a key.
- Single sign-on can be set up in Administration. SCIM 2.0, and a list of devices to sign out.
- The master key can be in a file, the keychain, a command or AWS KMS. `alephgrid keys` replaces it.
- Scheduled backups, with an optional copy to an S3-compatible store. `alephgrid backup verify`.
- A cluster of servers with a shared Postgres control database (`--control-db`).
- An install script for Linux and macOS services, metrics, OpenTelemetry spans, notices by email and
  webhook, and commands for scripts. docs/CLI.md lists every command and flag.

### Security

Two reviews of the code were made for this release, by reading. They found nothing critical. The
two serious findings are fixed, and so are the others, except where the list says otherwise.

- What an agent has read stays on record when it starts a new run, and the assistant's reading counts
  for as long as its chat lives.
- An agent cannot push other people's steps out of the undo history.
- Links and formulas that could carry data out wait for a person after an agent read text. Number
  formats that would show another value than the cell holds wait too.
- *Review and send* writes only what the person saw. If something changed since, it asks again.
- A person who typed a change does not count as its second approver.
- Connections cannot use the server's own cloud identity or disk unless its operator allows it.
- Small spreadsheet files that would unpack to a very large size are refused.
- Locks hold for undo, redo and very large pastes.
- Reads from a source stop at a size limit. Tries of a connection, and goal seeks, are limited.
- **Still open:** the S3 and Iceberg readers look a host name up again after it was checked. Limit the
  server's outgoing network, as docs/OPERATIONS.md describes. The Flight SQL server you connect to
  must be one you trust. That an agent has read text is kept for each connection, so a second key of
  the same person starts clean.
- **Not reviewed for this release:** the Python sandbox, OpenID Connect, passkeys and most of OAuth.

### Fixed

- `alephgrid file.csv` opens the file again.
- Choosing another sheet before the first one finished opening could leave the first one's rows under
  the second tab.
- Going back while a workbook loads no longer draws the workbook over the page you went to.
- Excel files whose comments are stored in an unusual place are no longer refused.

### Known limits

- Ordinary cells end at row 1,048,576. Tables go on.
- One formula can read at most 100,000 cells of a Table one by one. Totals and lookups over whole
  columns have no such limit.
- Excel files do not get charts or comments. OpenDocument files leave out more; the dialog says what.
- Write-back needs a primary key. It is tried with Postgres only. Snowflake, BigQuery, Salesforce,
  Google Sheets and Excel online have not run against the real services. MySQL, MariaDB, Redshift,
  ADBC sources and S3 files cannot be written.
- Redshift has not been tried with a real cluster.
- Scheduled backups cover only the default realm.
- The assistant has been tried with a stand-in for the provider, not with a real key.
- Agents over MCP were tried with scripted clients.
- Deleted pictures still count towards a workbook's 100 MB of pictures.
- Tried mainly in Chrome. Not tried with a screen reader or on touch devices.

docs/GUARANTEES.md says what each target promises, and what it does not.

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
