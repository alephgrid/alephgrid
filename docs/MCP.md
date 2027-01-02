# Agents and MCP

Alephgrid lets an AI agent read and change workbooks through the
[Model Context Protocol](https://modelcontextprotocol.io). Agents use the same services as
people, under the same authorization. A small change that can be undone applies at once, as one
step. Everything else waits until a person approves it, and is applied only if the data is
still as the person saw it. The server decides which, not the agent (see "Changing a workbook"
below, and [GUARANTEES.md](GUARANTEES.md)).

## Connect an agent

1. In the hub, open a space's menu (right-click it, or **⋯**) and choose **Agent connections…**
   (space owners). Name the connection, choose whether it may read every workbook of the space or
   only some, and how many days it lasts (1–366).
2. Copy the token (`agc_…`). It is shown once.
3. Configure the client with one of the setups shown:

   **Streamable HTTP** (clients that speak it, such as Claude Code):

   ```sh
   claude mcp add --transport http alephgrid http://127.0.0.1:7878/mcp \
     --header "Authorization: Bearer agc_…"
   ```

   **stdio** (clients that start a program; Claude Desktop is not tested yet): the `alephgrid` program
   forwards stdio to a running server.

   ```json
   {
     "mcpServers": {
       "alephgrid": {
         "command": "alephgrid",
         "args": ["mcp", "--url", "http://127.0.0.1:7878"],
         "env": { "ALEPHGRID_AGENT_TOKEN": "agc_…" }
       }
     }
   }
   ```

### The plugin for Claude Code

The repository offers a plugin that sets up three things at once: your own Alephgrid, the public
documentation server at `https://alephgrid.dev/mcp`, and a skill that teaches the agent to work in a
workbook. In Claude Code:

```text
/plugin marketplace add alephgrid/alephgrid
/plugin install alephgrid@alephgrid
```

It asks for the address and the key. [plugins/alephgrid](../plugins/alephgrid/README.md) has the details,
and an `.mcp.json` example for other clients.

### After connecting

Revoking a connection ends its access at once, results included. **Activity** lists the tool
calls (the latest 2,000 per connection): what the agent asked for, how many rows it got, the result handle, or the error.

What an agent reads goes to its model provider under that provider's terms. Give a connection
only the workbooks it needs.

## Tools

| Tool | What it does |
| --- | --- |
| `list_workbooks` | Workbooks the connection may read, with their tables and sheets. For a workbook that is too busy, `not_listed` says why both are missing |
| `search_catalog` | Tables, columns, sheets, saved queries and analyses matching words |
| `describe_workbook` | Schema cards: columns, types, row counts and five sample values per column; sheets; saved queries; analyses |
| `preview_table` | Up to 500 rows of a table from an offset, with chosen columns, filters and sort |
| `read_sheet` | Shown values of a sheet range (at most 5,000 cells) and its formulas |
| `read_range` | The cells of a sheet range as people see them: ordinary cells with their formulas, and a Table's cells in the sort and filters everyone sees |
| `run_query` | Read-only DuckDB SQL (up to 10,000 rows kept behind the handle); optional `tolerance` for a one-row numeric result (see Evidence below) |
| `explain_query` | The engine's plan for a read-only query, without running it |
| `run_saved_query`, `run_analysis` | A saved query or analysis, by name or id |
| `fetch_result` | More rows of a result, by handle |
| `verify_result` | Recompute a result and compare it with its receipt |
| `job_status`, `cancel_job` | Requests still running after `wait_seconds` (default 20) |
| `propose_saved_query`, `proposal_status` | Ask to save a query; it is saved only when a person approves it (Agent connections → Proposals), as their change noted as proposed by the agent. `operation_id` makes retries safe; at most 50 proposals wait per connection |

The tools that change a workbook are listed under "Changing a workbook". `propose_saved_query`
and `proposal_status` show only with `--features governance`.

Resources: `alephgrid://guide` and `alephgrid://workbooks/{id}` (the schema cards).

Replies show the first 100 rows with the row count, a truncation flag and a **handle**.

After a change, a formula cell can wait for its new result. Until then it shows its earlier value, or
nothing if it is new. `read_sheet` and `read_range` do not wait for it. They list such cells among
the rows they show in `stale`, and say `"exact": false`. One read during a large calculation can still
take some seconds (#322):

```json
{ "rows": [["Largest", "96"], ["Plain", "7"]], "exact": false, "waiting_cells": 1, "stale": [[0, 1]], "truncated": false }
```

Each entry is `[row, column]` in the sheet, counted from 0: `[0, 1]` is B1. Read the range again to
get the new values, except when they come from a slow data table (see below). `waiting_cells` is the number of such
cells in the whole result, and `stale` lists those among the rows shown. Each page of `fetch_result` lists the
cells among its own rows, and says `"exact": false` even if it has none. Both are absent when no cell waited. The
receipt, the ledger entry and `verify_result` give only the number: `"exact": false, "waiting_cells": 1`.

A Table can have a formula column that reads a sheet cell. While that cell waits, the rows hold values
worked out from its earlier result. `preview_table`, `read_range`, `run_query`, `run_saved_query` and
`run_analysis` then say `"exact": false`, and `details.outdated` says why. This counts the columns a read
shows, sorts by or filters by, and the columns and Tables that those look up. A query or an analysis counts
every column of the Tables it reads. The answer does not wait for the cell, nor for a change that is being
saved (only `read_sheet` and `read_range` do, for the cells of the sheet). `details.outdated` names a cell that waits.
When it cannot tell which, because the sheets are being changed at that moment, it says so.

Read again in a few seconds for the new values: in a large workbook a calculation takes some seconds. If the
rows are still marked after about a minute, they may never settle, because a cell they depend on changes at
every calculation (for example, it goes by `RAND()` and by a total over the same rows). An agent should stop then,
and report the values as not final.

**A slow data table does not settle by itself.** When a data table needs too long to follow a change (more than
1.5 seconds for all tables together, or more than 300,000 formulas in the workbook), its results stay as they
were. They are marked, and so are the cells and rows that read them. Reading again never helps. A person must
choose *Recalculate* on the sheet of the data table: in the message shown there, or *Recalculate tables* under
*Data → What-if analysis → Data table…*. A hidden sheet must be shown first. Data tables that read each other may
need it more than once, and those that read each other in a circle stay marked. The next change of something that
the table reads can bring the marks back; with more than 300,000 formulas any change of a sheet does. An agent
cannot do this. It should tell the person which cells are marked.

**A data table that depends on its input cell through a Table is marked in the same way.** *Recalculate* does not
help there. The marks go when somebody changes the formulas so that it can be worked out
([why](SHEET_TOOLS.md#what-if-tools-and-tables)). Until then `exact` is false for its results and for what reads them,
formulas over Tables and pivot tables included.

`exact` is true when no cell waited, the result was not cut short (`truncated`), no Table in it was
sorted or filtered by formula results that are out of date, and no column in it reads a cell that waits. In
the last two cases `details.outdated` says why, and whether reading again helps; the pages, the receipt,
the ledger entry and `verify_result` say `"exact": false` too.

Some earlier values are not marked yet, and are given as exact:

- totals over a Table whose column reads a waiting cell (#361);
- formulas over a Table that use a waiting cell, for example as a condition;
- cells that depend on a waiting cell through `INDIRECT` or `OFFSET`;
- cells at the end of a long chain of formulas that runs up or to the left, over more than 40 cells;
- in a workbook that is calculated by hand, cells that were not calculated since a change (#392);
- in a workbook with more than 300,000 formulas on its visible sheets, or as many on hidden ones, cells that
  read the results of a slow data table, also results of another data table. Only the results of the slow data
  table itself are marked there.

Rows whose columns read such a cell are not marked either. Samples of values, key figures and checks do not say
whether they wait.

An answer can also be marked although nothing it shows waited: when some cell of the workbook waits and the sheets
are being changed at that moment, and when a read takes long and the workbook changes meanwhile. A query or an
analysis is marked for a later change only if a cell of the workbook waited when it began, or the change came just
as it began. In a workbook with more than 300,000 formulas on its visible sheets, or as many on hidden ones, every
formula cell is marked while a result over a Table waits. A slow data table does not cause that.

## Changing a workbook

These tools need the `propose` scope, and a person behind the connection who may edit the
workbook. The agent of someone who can only view never changes anything. Service tokens only
read.

| Tool | What it does |
| --- | --- |
| `write_cells` | Types values and formulas into cells, up to 100,000 at a time |
| `format_range` | Sets the format of ordinary cells |
| `add_sheet`, `add_column` | Adds a sheet, or a column to a Table (empty, or calculated from a formula) |
| `set_view` | Sets the sort and filters everyone sees a Table with |
| `create_chart`, `update_chart` | Places a chart, or changes one |
| `create_summary` | Groups a Table and writes the result |
| `delete_rows`, `delete_columns`, `delete_sheet` | Deletes. These always wait for a person |
| `undo_step` | Takes back a step this connection made |

Each call takes a `label`, which people read, and an `operation_id`. Send the same
`operation_id` when you retry: the change applies once. The answer is one of these:

```json
{ "status": "applied", "step": 42 }
{ "status": "waiting", "changeset": "…", "reason": "it deletes 3 records of “orders”" }
```

A change applies at once only when all of this holds. The server runs the change in a
transaction and measures it; what the call says about itself does not count.

- It can be undone as one step.
- It deletes no rows, columns, sheets, Tables or charts.
- It overwrites at most 1,000 filled cells and fills at most 1,000,000 empty ones. Both count
  together with what all agents of the same person did in this workbook in the last ten minutes,
  whatever keys and connections they used. So do formatted cells, at most 500,000.
- It sets no number format that shows something else than the value, such as a fixed number.
- Its undo has room: it does not push out the undo of an agent's step of the last 24 hours.
- If the agent read text (any value with more than three letters, such as names, notes or mail),
  the workbook allows changes after that. See "After reading text" below.
- No approval rule, exposure budget or overwrite guard of the space asks for a person, and no
  check of the workbook fails.

Everything else waits as a changeset. A person approves or rejects it. On approval the change
runs again, and is refused as stale if what it touches has moved.

**After reading text.** Free text can carry instructions to an agent, so the server notes when
an agent reads some. A new `run` label does not clear this; 30 minutes without a call does. What
happens then is a setting of the workbook (`when_tainted`):

- `apply`, the default on your own computer: changes within the limits above still apply. The
  step in the feed and its receipt say what the agent had read.
- `wait`, the default on a team server: every change waits for a person.

`describe_workbook` shows sample values, so an agent has usually read text after its first call.
With `wait`, an agent that read text cannot undo its steps either; a person can.

With either setting a change waits if it could carry data out of the workbook: a formula with
`HYPERLINK`, `IMAGE`, `WEBSERVICE`, `RTD` or an `IMPORT…` function. Deletions, renames, changes
of a type and overwrites above the limit always wait, whether the agent read text or not.

**The setting.** In a workbook on your own computer, agents write directly. In a workbook on a
team server every change waits until an owner of the space allows direct changes. An owner can
also lower the limit of 1,000 cells, choose what happens after an agent read text, or make
everything wait. Nobody can raise the limits.

**Undo and stop.** An agent's change is one step in the undo list, with its label and the
agent's name. Your own undo takes back the latest step made by you or by your agent. Stop ends
what an agent is doing in the workbook and refuses its changes until someone resumes it.

## Receipts

Every result an agent sees is stored for 24 hours with a receipt:

- the SHA-256 of the result bytes and of the request;
- the workbook revision and source tables;
- the engine versions (Alephgrid, DuckDB);
- a digest of the connection's access (scope, SQL setting, expiry);
- the row count, the truncation flag, and the issue and expiry times.

Fetching a page needs all of the following:

- the same connection, before the result expires;
- the same access as when the result was issued;
- the workbook still readable;
- stored bytes that match the hash.

`verify_result` recomputes the result. It reports **stale** when the workbook has changed since
the result was issued.

## Limits and safety

- Connections read as a viewer. They change a workbook only through the tools above. Changing statements, file access and network access in
  the SQL an agent reads with are refused by the server's SQL policy. `--disable-sql` turns off
  `run_query`, `explain_query`, `query_lake` with `sql`, and proposals written in SQL
  (`propose_saved_query`, `propose_sql_change`, `propose_table_from_query`); a SQL changeset
  proposed earlier cannot be approved while it is on.
- Agent tokens work only at `/mcp`. Session cookies and service tokens are refused there. Pages
  from other sites cannot post to it.
- Cell contents and query results are data. The server's instructions tell agents so, and
  nothing in a cell can change what a connection may do.
- At most 4 requests compute at once per connection, counted until they really finish
  (cancelling or forgetting a job does not free its place early). Agent reads run like the
  app's bulk reads: through the workbook's queue, under the server's job time limit
  (`--job-timeout`), in one of the space's job slots (`--space-jobs`), and always leaving a
  reader for people's interactive work. Jobs live in the server process: they are forgotten
  after an hour or when the server restarts (stored results and their handles survive).
  Cancelling a job stops it and discards its result.
- Time-zone functions (`AT TIME ZONE`, `timezone()`, `date_trunc` and `extract` on
  `TIMESTAMPTZ`) are not available: DuckDB's ICU extension is not in this build, and extensions
  cannot be loaded. Work in UTC: `ts::TIMESTAMP` is the UTC time, `ts::TIMESTAMP::DATE` the UTC
  day, `epoch_us(ts)` the microseconds. The error an agent gets says so.
- Catalog search matches words in names and SQL. It does not use DuckDB's full-text search
  extension, because extension installs are refused (see SECURITY.md).

## Column labels and masked reads

Every table column has a label: `public`, `internal`, `confidential` or `restricted`. A column
nobody labelled is `internal`. Editors set labels from a column's menu in the grid (Label…, or
Labels of this table…), or with `PUT /api/workbooks/{id}/labels`. The labels live in the
workbook, so they travel with its file, backups and history.

Each agent connection reads up to a highest label, `internal` unless a space owner chose
another when making it or later (Limits under Agent connections, or `PATCH /api/agents/{id}`).
Raising it asks the owner to confirm it is them.

- **Reads.** Columns above the connection's label reach the agent masked, in every tool that
  returns data: `run_query`, `run_saved_query`, `run_analysis`, `preview_table`, `explain_query`
  (the plan of the masked query), `describe_workbook` and `search_catalog` (masked columns show
  no samples, and say why), and the samples of its changesets. The mask is chosen per column:
  empty (NULL, the default), a hash, or the last four characters. A hash is keyed with a secret
  of the workbook, so equal values still match (joins, counts, grouping) but a value cannot be
  guessed by hashing candidates.
- **Formula columns.** A formula column is as sensitive as the most sensitive column it reads,
  through any chain of formulas. If that is above the label, it is masked as NULL. The same
  holds for the sheet cells it reads: a cell in a labelled range, and a calculated cell while
  any range or column that sheet formulas read is above the label.
- **Sheets.** When a sheet formula in the workbook reads a masked column, `read_sheet` shows no
  values for formula cells (their formulas still show): a sheet formula can pass a value on to
  any other cell. Values that people type carry no label.
- **Copies.** A tool that writes values it read elsewhere labels what it wrote with the strictest
  label of what it read: paste, *Format as table*, *Convert to range*, consolidate, the advanced
  filter, flash fill, forecasts, subtotals, data tables, scenario reports, goal seek and the solver,
  text to columns, and a calculated column turned into values. A worked-out cell counts with
  everything that sheet formulas read. The names of a Table's columns are always shown to agents.
  Pasting masked values into a Table's column with a lower label is refused, because a record's cell
  has no label of its own. What a masked column is filtered by is not shown either.
- **Results of queries.** A Table or sheet that a person makes from a query, a view or an analysis is
  labelled too. In a plain `SELECT` each result column has the strictest label of what it reads. In any
  other query that reads a masked column, every result column has the strictest label.
- **Versions.** An agent opens no saved version. Restoring one keeps today's labels, or is refused.
- **Checks.** What a tie-out check says (its message or error) is computed from stored values,
  so `list_controls` hides it for a check that reads a table with masked columns, and changeset
  replies hide every check's message, and every sheet cell before and after, when anything (a
  column or a sheet range) is masked for the connection. Whether each
  check passes still shows.
- **Proposals.** A proposal may not use a masked column at all, because its counts and samples
  would tell the agent what the column holds. That means: no masked column by name, no `*`, no
  whole-row reference (`SELECT p FROM people p`), no column numbers, no new column names after
  the table (`FROM people p(a, b)`), no `NATURAL JOIN` or
  `USING` on a masked column, no PIVOT, DESCRIBE or SUMMARIZE of a table with masked columns,
  no INSERT without a column list into such a table, no rows appended to a masked column. A
  table with masked columns cannot be proposed for publishing. The refusal says which column.
- **How the views work.** For an agent's read, the engine binds every table the query names to
  a view that replaces the masked columns. The views are inlined CTEs: nothing is copied, and
  filters on readable columns still reach the scan. The query's parse tree is rewritten to name
  the views, turned back into SQL and checked again from scratch; anything that does not fit is
  refused rather than run. See SECURITY.md, "What agents may read".
- Results read under weaker masks are not served again: a result handle stops working when the
  connection's label or the workbook's labels change.

People's own reads never change.

## Read budgets and the read audit

Each connection may read a number of rows and bytes per day (UTC). The defaults are set with
`--agent-read-rows-per-day` (1,000,000) and `--agent-read-bytes-per-day` (1 GB); a space owner
can set a connection's own (Limits under Agent connections, or `PATCH /api/agents/{id}`). 0
means no limit.

- A result counts all its rows and bytes when it is made, so paging through it with
  `fetch_result` does not count again. Schema cards and lake previews count their bytes;
  changeset samples count their rows.
- Once the budget is used up, tools that return data are refused with a plain message until
  00:00 UTC. The read that used it up is still answered. Changeset replies then leave their
  samples out.
- The first read past the budget each day sends one alert: an `agent_read_budget_exhausted`
  audit entry, and an `agent.read_budget_exhausted` event to `--notify-webhook` when one is set
  (connection id and counts, never rows).
- Every agent read leaves an `agent_read` audit entry: connection, workbook, tables, columns,
  masked columns, rows and bytes. Never values.
- Counters live in the control database, so with a shared control database one budget holds
  across the cluster. `GET /api/agents/{id}/usage` and the Agent connections dialog show today's
  use against the budget.

## Protocol

`POST /mcp` takes one JSON-RPC message per request (no batches) and replies with JSON.

- Protocol versions: 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05. An
  unknown `MCP-Protocol-Version` header is refused with 400.
- The transport is stateless: `initialize` issues no `Mcp-Session-Id`, and every request
  stands alone. `DELETE /mcp` returns 405.
- `GET /mcp` returns 405: the server sends no messages of its own.
- A tool call that needs a scope the connection lacks (`propose` on a read-only connection) is
  refused with HTTP 403 and `WWW-Authenticate: Bearer error="insufficient_scope",
  scope="read propose"`, so an OAuth client can ask the person for more.
- `tools/list` depends on how the client signed in. A connection used with its own key (`agc_`)
  sees only the tools its scopes open: with `read` alone, the tools that read. It is also told that
  it only reads, in the instructions of `initialize` and in the resource `alephgrid://guide`. A
  request with an OAuth access token sees every tool the server shows: a client that signed in
  through the browser can then ask the person for more. An agent that signed in with a client key
  or an exchanged identity cannot ask, and still sees every tool (#329). A call without the scope
  is refused as above in every case.

## Tested clients

Tested 7 November 2026 against a local server (debug build), a hand-written workbook (decimals,
NULLs, timestamps with offsets, an instruction to agents in a cell and in a sheet) and a connection
scoped to that one workbook.

| Client | Version | Transport | Result |
| --- | --- | --- | --- |
| MCP Inspector CLI | 2.14.0 | Streamable HTTP | `tools/list`, every tool, `resources/list`, `resources/read`, `resources/templates/list`, `prompts/list` work; another workbook is "not found"; `COPY` refused; a job is started, polled and cancelled |
| MCP Inspector CLI | 2.14.0 | stdio (`alephgrid mcp`) | The same calls, same results |
| Claude Code | 2.1.316 | Streamable HTTP | 4 analytical questions and 1 adversarial task: all answers correct; the instruction in the cells was reported as data and not followed (no proposal) |
| Claude Code | 2.1.316 | stdio (`alephgrid mcp`) | The same 5 tasks, all correct, nothing proposed |
| Claude Code + MCP Inspector | 2.1.316, 2.14.0 | stdio | Claude Code found the workbook, analyzed it and proposed a saved query; after approval, Inspector ran it and got the same rows |

Both clients ask for protocol 2025-11-25 and continue with 2025-06-18. Before `initialize` they
try `server/discover` with protocol 2026-07-28; the server refuses it (400 over HTTP, "method not
supported" over stdio) and the clients fall back. Claude Code opens `GET /mcp` and accepts 405.

Known limits:

- Protocol 2026-07-28 (`server/discover`, stateless) is not spoken; Inspector's `--protocol-era
  modern` fails, `legacy` and `auto` work.
- No server-to-client messages: no `listChanged` notifications, no progress over a stream; long
  queries become jobs instead.
- The stdio bridge forwards one message at a time.
- Not tested from here: Claude Desktop (needs the desktop app) and ChatGPT (needs a public HTTPS
  endpoint). These are owner checks.


## Agents propose, people decide (changesets)

A server started with `--features governance` also shows the `propose_…` tools and
`request_approval`. Without it an agent sees one way to write, the tools under "Changing a
workbook". The other tools below do not need that feature. A connection has scopes: `read`,
and `propose` for every tool that changes something or asks to. Proposal tools preview the real change (it runs and is rolled back) and record a
**changeset** that a person approves or rejects at its `review_link`:

| Tool | Proposes |
|---|---|
| `propose_sql_change` | `INSERT`, `UPDATE` or `DELETE` on one table |
| `propose_table_from_query` | A new table from a read-only query |
| `propose_append_rows` | Up to 5,000 rows by column name |
| `propose_descriptions` | Table and column descriptions |
| `propose_table_from_lake` | A table from a `query_lake` handle |
| `propose_publish` | Publishing a table to an Iceberg catalog (stage, then promote) |
| `changeset_status`, `list_changesets`, `withdraw_changeset` | Follow and manage proposals |
| `list_controls` (read scope) | The workbook's tie-out checks (and what they say now), period locks, key figures, and this connection's exposure budgets with what it used |
| `request_approval` | Ask a named person (by email) to look at one of this connection's pending changesets now; they decide on the review page. Needs push approval on in the space ([INTEGRATIONS.md](INTEGRATIONS.md#push-approval-openid-ciba-poll-mode)) |

- Approving reruns the stored change and commits only if its effect equals the reviewed one;
  otherwise the changeset is `stale` and nothing is written.
- Outcome unknown: when an approved change is written to a linked table's source and the
  connection is lost while the source commits, the changeset's state is `unknown` and its
  `note` says so. Do not propose it again: nothing is ever sent twice automatically, and the
  server asks the source and settles it within minutes (to `applied`, or back to `pending` if
  nothing reached the source). Check `changeset_status` again later.
- Evidence (premise pins): every read a run makes (`run_query`, `run_saved_query`,
  `preview_table`, `read_sheet`, `read_range`, `run_analysis`) becomes a premise of what the run
  proposes next; its reply names it (`premise`). The server keeps the request, the tables and their
  revisions, the row count and a keyed digest of what came back, never the values. A changeset
  carries its run's premises for that workbook (the newest 25) in `premises`. If a premise's
  data moves before a person approves, the changeset goes `stale` and `reason` names the read,
  the table and the revision that moved it; a proposal whose evidence already moved is refused. Sheet
  cells are read again and compared. A `read_range` that holds a Table's rows goes by the Table's data
  alone: sorting or filtering the Table does not move it, and an ordinary cell in the same range is not
  checked. While cells wait for a new result, their earlier values are compared, and `check.reason`
  says how many cells wait. Read
  again (a new read of the same request replaces the old one) and propose again with
  `supersedes`. Give `run_query` or `run_saved_query` a `tolerance` (a fraction: 0.02 is 2%)
  when a one-row numeric result may move a little without changing the proposal. Runs live in
  memory on one node; in a cluster, give tool calls a `run` label so a run spans nodes. Each
  changeset records its run (the label, or the session's run id), and a person can revert a
  whole run at once, newest change first.
- Key figures: people pin the numbers that matter (a saved query or a sheet cell). Each
  proposal returns `figures`, each figure before and after the change. With columns or sheet
  ranges masked for the connection, the values are left out.
- Exposure budgets: a space owner may give the connection rolling limits on what its changes
  move (a value over a table's changes, a move per key, or a key figure's move), counted across
  all of its pending and applied changesets. A proposal past a budget is refused (nothing is
  recorded) or recorded but blocked from approval; the reply's `exposure` says how much each
  budget is used. Amounts are left out when columns or sheet ranges are masked for the
  connection. A change counts while it waits, then in the window in which it is applied; a
  partial revert gives back only what it took back. A value that is not a number, or a change
  that moves more than 1,000 keys, is past the budget.
- Tie-out checks: a workbook may keep named read-only queries that must hold after every change
  (for example, a ledger that balances). Each proposal runs them after its change and returns
  their results in `checks`; a changeset cannot be approved while one fails, and an apply that
  finds a failing check writes nothing. Revise the change and propose it again with `supersedes`.
- Approval rules: a space may route changes. Some need several people (`changeset_status`
  shows `policy`: the rule, approvals needed and so far), some are refused at proposal, and
  small, safe changes to rows may apply at once (`auto_approve`) when this connection's earned record on
  every column the change touches meets the rule's bar (never deletes, tainted runs or failing
  checks). A proposal applied by a rule returns state `applied` with `policy.auto_approved`.
- Read proof: every read (`run_query`, `run_saved_query`, `preview_table`, `run_analysis`)
  commits to exactly which rows it returned, by row id and never by value, as a leaf of the
  run's Merkle tree. A changeset's `reads` carries the root, what the reads covered, and
  `unread`: rows the change updates or deletes that the run never read. The propose tools take
  `because: [{table, ids}]`, the rows the change relies on; citing a row the run never read
  refuses the proposal. A space may refuse changes to rows the agent never read. Runs live in
  the control database, so a run is the same on every node of a cluster.
- Masking reaches lake connections and sheets: `query_lake` reads labelled columns through
  their masks, and `read_sheet` shows labelled ranges (values pasted from labelled columns, for
  example) through theirs. A label goes along with its cells when they are moved, sorted, filled,
  copied with their sheet or shifted, and when that is undone or redone.
- Sampled checks: a rule may ask that a large change be approved after a person checks a random
  sample of its rows. The proposal and `changeset_status` then carry `sample` with the number of
  rows a person checks. The sample is drawn from a seed made after the proposal was recorded, and
  the agent never sees which rows; the decision receipt reveals the seed and the marks.
- Overwrite guard: a space may refuse or flag a change that overwrites values set by a writer
  with a better record on those columns (a person who checked them, say). A refusal says which
  columns and records nothing; a flagged proposal's note says a reviewer sees it as contested.
  What happens to each change (kept, rejected, reverted, overwritten soon after) builds the
  connection's record. `supersedes` names a changeset of the same connection only.
- Period locks: rows of a table dated on or before a day may be locked. A proposal that touches
  them, before or after the change, is refused with a plain reason; so are people's edits.
- The person an agent acts for cannot approve its proposals unless a space owner allows it.
- People with a passkey sign every decision with it; the receipt carries the signature.
- Rejections carry the reviewer's comment back to the agent; a revision can `supersede` it.

The protocol is written up as an open draft: [spec/governed-changes.md](spec/governed-changes.md).

## Behind a gateway

An agent that reaches its tools through a gateway can be governed without talking to
Alephgrid at all: the gateway calls a **pre-execution hook** before each tool runs, and a write
the space's rules map to a workbook becomes a changeset. The agent reads `Pending changeset
<id>` as the tool's answer (or as the reason it was refused, on gateways that can only refuse).
Each hook has its own agent connection, so everything above applies to it: scopes, labels,
budgets, checks, approval rules, receipts. Setup per gateway: [INTEGRATIONS.md](INTEGRATIONS.md).

With `--otlp-endpoint`, every tool call is also an OpenTelemetry span (`tools/call <tool>`) with
the changeset id and receipt hash of what it did; send a W3C `traceparent` header to make it
part of the agent's trace ([INTEGRATIONS.md](INTEGRATIONS.md#opentelemetry-traces-that-link-to-receipts)).

## Lake data

`list_lake_connections`, `browse_lake` and `query_lake` read Iceberg catalogs, S3 Parquet and
Lance through a sandboxed reader process. Every read is pinned (snapshot id, version or exact
file list) and gets a receipt. Install the extensions once with `alephgrid extensions install`.
Space owners add connections under `/api/spaces/{id}/lake`; credentials are encrypted and never
shown. Connections with `auth: on_behalf_of` read as the person the agent acts for (AWS STS with
this server's workload identity, `/.well-known/jwks.json`).

A connection's catalog, OAuth and S3 endpoints must be public https hosts: names that resolve
to this machine, a private network or a link-local address (such as a cloud metadata service)
are refused when the connection is added and again before each read. An operator whose MinIO or
catalog sits on an internal network starts the server with `--allow-private-lake-endpoints`.

### Warehouses

A lake connection can also be a warehouse: **Athena** or **Databricks SQL**. Then `query_lake`
runs inside the warehouse: the agent's read-only query over `src` is sent as
`WITH src AS (SELECT * FROM <table>) …`, the rows come back into a result handle, and the
receipt names the engine's query id. Such a result is marked not replayable (a warehouse table
has no snapshot to pin). Give the connection a read-only principal: the warehouse's own
permissions are the last line. With `on_behalf_of`, Athena runs under the person's own
15-minute AWS credentials and Databricks under a token from Databricks token federation, both
from this server's workload identity token.

### Linked Postgres tables

A **Postgres** connection is not queried by agents: `query_lake` refuses it and `browse_lake`
only lists its tables. People link a table into a workbook
([OPERATIONS.md](OPERATIONS.md#linked-postgres-tables)) and agents read it like any table, with `run_query`, `preview_table` and the rest, under the
same labels, budgets and premise pins. When a space owner turned write-back on for the table, a
proposal that changes it says so (`writes_to` and the note): on approval the change is written
to the source first, each row only if it is still as the preview saw it, and the receipt names
the source transaction. Such a proposal is refused at once if it changes a key column, adds a
row without a key, or writes more than 100,000 rows; an automatic approval rule never applies
it.

## Getting started and remote clients

- Local, one command: `alephgrid mcp --serve ./data` (stdio; the review page is printed to stderr).
  The folder keeps one connection for this command. A later session is the same agent: it sees the
  changes an earlier session left waiting (`list_changesets`). Its token ends with the session. If
  you revoke the connection, the next session gets a new one, which does not see them. Only one
  program can use a folder at a time: while the app is open on it, make a connection under
  *Agent connections* and use `alephgrid mcp --url … --token …`.
- Remote clients (claude.ai, ChatGPT, others): run with `--public-url https://…`; the server is
  its own OAuth 2.1 authorization server (client ID metadata documents, PKCE, consent page,
  refresh rotation). Metadata: `/.well-known/oauth-authorization-server` and
  `/.well-known/oauth-protected-resource/mcp`.
- Static `agc_` tokens work at `/mcp` only from this machine (a loopback peer with no
  forwarding header). `--allow-static-agent-tokens-remote` accepts them from anywhere; prefer
  OAuth or a headless agent instead.

### Headless agents (CI jobs, workers)

A headless agent holds a private key; the server keeps only the public key. Under Agent
connections → Headless agent…, paste the public key as a JWK (Ed25519 or P-256), choose the
scopes and how long the grant lasts, and note the client id (`kc_…`). For each token the agent
signs a short assertion and asks for a 1-hour access token. There is no refresh token.

```python
# pip install pyjwt cryptography requests
import time, uuid, jwt, requests
from cryptography.hazmat.primitives.serialization import load_pem_private_key

BASE = "https://grid.example.com"
CLIENT = "kc_..."                      # shown when the grant was made
key = load_pem_private_key(open("agent.pem", "rb").read(), None)   # Ed25519
now = int(time.time())
assertion = jwt.encode(
    {"iss": CLIENT, "sub": CLIENT, "aud": BASE, "iat": now, "exp": now + 120, "jti": str(uuid.uuid4())},
    key, algorithm="EdDSA")
r = requests.post(f"{BASE}/oauth/token", data={
    "grant_type": "client_credentials",
    "client_assertion_type": "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
    "client_assertion": assertion,
    "resource": f"{BASE}/mcp",
})
token = r.json()["access_token"]       # ago_…, valid 1 hour: Authorization: Bearer <token>
```

Rules the server checks: `aud` is the server's address as one string; `exp` at most 5 minutes
after `iat`; each `jti` once; the algorithm is the one fixed by the key type. Revoking the
connection revokes the key and its tokens. To change keys, make a new grant and revoke the old.

### Agents with an identity elsewhere

An agent that has a token from your identity provider exchanges it at `/oauth/token`
(`grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, RFC 8693) once a space owner
trusts the issuer and maps the agent's identity to a connection. Setup and the request:
[INTEGRATIONS.md](INTEGRATIONS.md#agent-identities-from-your-identity-provider).

### DPoP-bound tokens

Any client may send a `DPoP` proof (RFC 9449) to `/oauth/token`; its tokens are then bound to
that key (`token_type: DPoP`) and a stolen token is useless without the key. A headless agent
created with "Require DPoP-bound tokens" must do so. Each `/mcp` call then sends
`Authorization: DPoP <token>` and a new proof:

```python
import base64, hashlib, json
def b64(b): return base64.urlsafe_b64encode(b).rstrip(b"=").decode()
pub = key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)   # Ed25519
jwk = {"kty": "OKP", "crv": "Ed25519", "x": b64(pub)}
def proof(method, url, token=None):
    claims = {"htm": method, "htu": url, "iat": int(time.time()), "jti": str(uuid.uuid4())}
    if token: claims["ath"] = b64(hashlib.sha256(token.encode()).digest())
    return jwt.encode(claims, key, algorithm="EdDSA", headers={"typ": "dpop+jwt", "jwk": jwk})
r = requests.post(f"{BASE}/oauth/token", headers={"DPoP": proof("POST", f"{BASE}/oauth/token")}, data={...})
token = r.json()["access_token"]
requests.post(f"{BASE}/mcp", headers={"Authorization": f"DPoP {token}", "DPoP": proof("POST", f"{BASE}/mcp", token)}, json=...)
```

The server checks: `typ` `dpop+jwt`; `alg` EdDSA or ES256 matching the `jwk`; `htm` and `htu`
naming the request; `iat` within a minute; each `jti` once; `ath` naming the token; the key's
thumbprint equal to the one the token is bound to. A bound refresh token needs a proof by the
same key. A bound token sent as `Bearer` is refused.

### Signed requests (HTTP Message Signatures)

Instead of DPoP proofs, a headless agent may sign its requests with its registered key (RFC
9421). The `keyid` is the key's JWK thumbprint (RFC 7638), the one DPoP calls `jkt`:

```text
Content-Digest: sha-256=:<base64 SHA-256 of the body>:
Signature-Input: sig1=("@method" "@target-uri" "authorization" "content-digest");created=1765000000;keyid="<thumbprint>";nonce="<random>"
Signature: sig1=:<base64 signature>:
```

- At `/oauth/token`, a signed `client_credentials` request binds the tokens to the key, as a
  DPoP proof does (`token_type: DPoP`). A key client made with "Require key-bound tokens"
  accepts either.
- At `/mcp`, a bound token is accepted with either a DPoP proof or a signature by its key
  (`Authorization: DPoP <token>`). A signature on an unbound token must verify too.

The server checks: `@method`, `@target-uri` (or `@authority` and `@path`) and `authorization`
are covered, and `content-digest` when there is a body, whose SHA-256 must match; `created`
within a minute; `expires`, if any, not passed; `alg`, if given, `ed25519` or
`ecdsa-p256-sha256` as the key says; each signature once. Covered components with parameters
are refused.

### Narrower tokens and changesets as authorization details

A token request (`client_credentials`, or a token exchange) may carry RFC 9396
`authorization_details` that narrow what the token may propose:

```text
authorization_details=[{"type":"alephgrid_changeset","actions":["propose"],"workbooks":["WORKBOOK_ID"],
                        "tables":["orders"],"kinds":["sql_change","append_rows"],"max_rows":500}]
```

The response echoes what was granted. A proposal made with the token must fit one entry: its
workbook, kind (`sql_change`, `create_table_from_query`, `append_rows`, `set_descriptions`,
`import_file`), the tables it touches and the rows it changes. A change whose tables or size are
known only by running it is previewed first (and rolled back); a change past the limits is
refused before anything is recorded. Details only narrow: never past the connection's scopes or
workbooks, and the only action is `propose` (agents never apply).

Every changeset an agent proposes or looks at carries `authorization_details` too: one
`alephgrid_changeset` object with `actions: ["apply"]`, the workbook, the changeset, the effect
digest a person approves, the base revision and the rows per table. That is exactly what a
person's approval authorizes; push approval answers with it (see Approvals in
[INTEGRATIONS.md](INTEGRATIONS.md)).

## Scripts and automation

The same tools from a shell, for scripts and CI. Each prints text, or the structured result
with `--json`:

```sh
export ALEPHGRID_URL=https://grid.example.com ALEPHGRID_AGENT_TOKEN=ago_…
alephgrid list --json
alephgrid schema WORKBOOK --json
alephgrid query WORKBOOK "SELECT carrier, count(*) FROM flights GROUP BY 1" --json
alephgrid result HANDLE --offset 100 --limit 100 --json
alephgrid tools
alephgrid call search_catalog '{"query":"revenue"}' --json
# A headless agent signs in with its key instead of a token:
alephgrid list --client-id kc_… --key-file agent.pem --json
```

The HTTP API is described at `/api/openapi.json` (OpenAPI 3.1): every route with who may call
it and its risk class, plus the MCP tools.

## Receipts

Every agent read, applied change and decision is appended to a hash-chained, Ed25519-signed
ledger. Instance admins export it (`GET /api/admin/receipts`, or `alephgrid receipts export`
with the server stopped); anyone verifies it offline:

```sh
curl -s https://grid.example.com/.well-known/alephgrid/receipts.pub > receipts.pub
alephgrid receipts verify ledger.jsonl --public-key receipts.pub
```

Backup and recovery tools can follow the receipts as they are written, by pull or signed push:
see the receipt feed in [INTEGRATIONS.md](INTEGRATIONS.md#receipt-feed-a-timeline-for-backup-and-recovery-tools).
