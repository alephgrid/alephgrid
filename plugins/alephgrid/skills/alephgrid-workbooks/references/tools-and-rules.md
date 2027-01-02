# Tools, rules and errors

For Alephgrid 0.7.0. The documentation server has the current state: `read_page` on the page "Agents over MCP".

## Tools that read

| Tool | What it does |
|---|---|
| `list_workbooks` | Workbooks the connection may read, with their tables and sheets. A workbook that is too busy has `not_listed` instead, which says why |
| `search_catalog` | Tables, columns, sheets, saved queries and analyses matching words |
| `describe_workbook` | Columns, types, row counts and five sample values per column; sheets; saved queries; analyses |
| `preview_table` | Up to 500 rows of a table from an offset, with chosen columns, filters and sort |
| `read_range` | The cells of a sheet range as people see them, a Table's cells included |
| `read_sheet` | Shown values of a sheet range (at most 5,000 cells) and its formulas |
| `run_query` | Read-only DuckDB SQL. Up to 10,000 rows are kept behind the handle |
| `explain_query` | The plan of a read-only query, without running it |
| `run_saved_query`, `run_analysis` | A saved query or analysis, by name or id |
| `fetch_result` | More rows of a result, by handle |
| `verify_result` | Calculates a result again and compares it with its receipt |
| `job_status`, `cancel_job` | Requests still running after `wait_seconds` |
| `list_controls` | Checks every change must pass, and locked periods |
| `list_lake_connections`, `browse_lake`, `query_lake` | Data lakes that the space can read |

## Tools that change a workbook

| Tool | What it does |
|---|---|
| `write_cells` | Types values and formulas into cells, up to 100,000 at a time |
| `format_range` | Sets the format of ordinary cells |
| `add_sheet`, `add_column` | Adds a sheet, or a column to a Table |
| `set_view` | Sets the sort and filters everyone sees a Table with |
| `create_chart`, `update_chart` | Places a chart, or changes one |
| `create_summary` | Groups a Table and writes the result |
| `delete_rows`, `delete_columns`, `delete_sheet` | Deletes. Always waits for a person |
| `undo_step` | Takes back a step this connection made |
| `changeset_status`, `list_changesets`, `withdraw_changeset` | Follows a change that waits, or takes it back |

## Tools on some servers only

A server started with `--features governance` also shows `propose_sql_change`, `propose_append_rows`,
`propose_table_from_query`, `propose_table_from_lake`, `propose_saved_query`, `propose_descriptions`,
`propose_publish`, `proposal_status` and `request_approval`. With the `propose_…` tools an agent asks, and a
person decides. `request_approval` asks a named person, by email, to look at a waiting change now.

## When a change applies at once

All of this must hold. The server runs the change and measures it. What the agent says about it does not count.

- It can be undone as one step.
- It deletes nothing.
- It overwrites at most 1,000 filled cells, fills at most 1,000,000 empty ones and formats at most 500,000.
  All agents of one person count together, for each workbook, over ten minutes.
- It sets no number format that shows something else than the value.
- No approval rule and no check of the workbook stands in the way.

Everything else waits as a changeset. On approval the server runs it again. It is refused as stale if what it
touches has moved.

**After reading text**, such as names or notes: on a person's own computer, small changes still apply, and the
step says what was read. On a team server they wait. `describe_workbook` shows sample values, so this is
usually so after the first call.

**Always waits, on every server:** a formula that could carry data out, such as `HYPERLINK`, `IMAGE` or
`WEBSERVICE`.

**On a team server** every change waits until an owner of the space allows direct changes in that workbook.
An owner can lower the limit of 1,000 cells or make everything wait. Nobody can raise it.

## Limits

- 1,000,000 rows and 1 GB read in a day for each connection, unless the owner set another limit. After that,
  reading is refused until 00:00 UTC.
- 4 requests at once for each connection.
- Results and handles live for 24 hours. Jobs are forgotten after an hour, or when the server restarts.
- `--disable-sql` on the server turns off `run_query` and `explain_query`. Use `preview_table` and formulas.

## Errors

| Answer | What to do |
|---|---|
| Connection refused | Alephgrid is not running, or has another address |
| `401`, "an agent connection token is required" | The key is wrong, was removed or is too old. The person makes a new one |
| `403`, "this connection lacks the "propose" scope" | The key only reads. The person makes one with **Read and edit** |
| "a person stopped this agent in this workbook" | Stop changing things. The person presses **Resume** in the **Agent** panel |
| Not found | The id is wrong, or the key does not cover that workbook. Check with `list_workbooks` |
