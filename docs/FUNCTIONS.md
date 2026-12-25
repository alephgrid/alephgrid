# Workbook functions

A workbook can define its own functions, written as a sheet formula, a SQL scalar expression or
[Python](PYTHON_FUNCTIONS.md). Definitions belong to that workbook. Space libraries share saved
queries and views, not functions ([TEAMS.md](TEAMS.md)).

## Where to find them

Open **Custom functions** from **Formulas**, the toolbar, command search (⇧⌘K), the explorer or
Function help (**Open function**). It is a panel beside the grid. In narrow windows (900 px and
below) it covers the grid.

The list shows each function's signature, language, description and where it is used. A workbook
with none offers two examples to insert.

The editor has three tabs:

| Tab | Holds |
|---|---|
| **Function** | Name, language, arguments, description, body, **Try it**, **Use it** |
| **Tests** | Test cases and **Run tests**; also the tests as JSON |
| **Versions** | Saved versions and which one is in use |

Name and language are fixed once saved. **Try it** takes one value per argument and shows the
result and its kind. Nothing is saved and no cell changes. A result can be kept as a test.

**Save** (⌘S or Ctrl+S) publishes a new version and puts it in use. The tests run first; a
failing test stops the save. ⌘↵ or Ctrl+Enter runs Try it, or the tests on the Tests tab.
**Cancel** stops a run on the server. Unsaved drafts are kept while you move between the list,
other panels and the grid, and when the connection drops. **Discard** drops a draft. **Make a
copy** is in the function's menu.

## Examples

These are the two starter examples. Choose **Insert**, then **Save**.

### SQL

Name `WITH_TAX`, arguments `net, rate`. "Adds tax to a net price and rounds to cents."

```sql
ROUND(
  CAST(net AS DOUBLE)
  * (1 + CAST(rate AS DOUBLE)), 2)
```

`WITH_TAX(80, 0.25)` gives `100`. Use it as a Table column of the type SQL expression, for
example `WITH_TAX([net], 0.25)`, or in a SQL query. SQL must be allowed on the server.

### Python

Name `CLEAN_CODE`, arguments `code`, returns text. "Trims a product code, removes dashes and
writes it in capitals."

```python
def clean_code(code):
    if code is None:
        return None
    return str(code).strip().replace("-", "").upper()
```

`CLEAN_CODE(" ab-12 ")` gives `AB12`. In a cell, type `=CLEAN_CODE(A2)`. In a Table, make it the
whole formula of a calculated column.

Python needs a runtime on the server: make one with `alephgrid python-runtime create` and start
with `--python-runtime`. Without one the editor says why and how to turn it on.

## Where each language works

| Language | Sheet cell | Table column | SQL query |
|---|---|---|---|
| Formula | Yes | Yes, in a spreadsheet formula | No |
| SQL | Yes | Yes, in a spreadsheet formula or a SQL expression | Yes |
| Python | Yes | Yes, as the whole formula | Reads results already computed |

A formula function is written without the `=`, for example `IF(revenue=0,0,(revenue-cost)/revenue)`
with arguments `revenue, cost`, and called as `=MARGIN(B2,C2)`. Cells and ranges are passed to the
sheet engine's named LAMBDA evaluator, with no source substitution. SQL and formula functions use
separate engines and cannot call each other in their bodies. A formula may nest them. All languages share one set of names in a workbook.

**SQL functions in cells.** `=WITH_TAX(A2, 0.25)` takes single values, not ranges; write
`WITH_TAX(SUM(A2:A9), 0.25)`. The server computes the result outside the workbook, in a separate
empty database with no access to files, the network or the workbook's Tables. The cell shows
`#CALC!` until then. Dates arrive as day numbers unless the argument has the type date. Results are
kept, so the same call is computed once.

**In Table columns.** A formula function called from a spreadsheet formula in a Table must use only
what [Table formulas](TABLE_FORMULAS.md) support; other functions are refused by name. A Python
function must be the whole formula of a SQL expression column.

The formula bar and cell editor suggest functions: type `=MAR`, press Tab to insert `MARGIN(`, and
see the arguments, description and an example made from the first test. Calling a function never
opens the panel.

## Argument types

An argument can have a type: any, number, text, logical or date. Write it after the name in the
arguments field, for example `net: number, rate: number`. Help and suggestions show it.

For SQL and Python functions the type is applied: text such as `4` becomes a number, and a value
that cannot be converted gives `#VALUE!` in a cell and a blank in a Table. For formula functions
the type is a note to the reader; the sheet engine converts values as it does in any formula.

## Rename and delete

Both are in the function's menu and need the space's publish role. A function in use is not renamed
or deleted: the message counts the cells, Table columns, functions, saved queries, checks and names
that use it. Change those first. Renaming does not rewrite formulas. Renaming keeps every version;
deleting removes them all.

## The body editor

It colours the source and lists problems by line: brackets or text never closed, Python
indentation that mixes tabs and spaces, and, after a run, the line of a Python error. Enter keeps
the indentation, Tab and Shift+Tab indent and outdent, and Escape then Tab leaves the editor. Its
undo and redo are its own and never undo the grid. The panel's width can be changed by dragging
its edge or with the arrow keys.

### Test values

Each test input and expected result has a type, chosen under it on the **Tests** tab:

| Type | JSON | Formula test | SQL test | Python test |
|---|---|---|---|---|
| **As typed** | `"100"` | Entered like a cell input: `100` is a number, `TRUE` a logical, empty is a blank cell, `=1+2` stays text | A quoted string; the exact text `NULL` binds SQL NULL | `100` → `float`, `TRUE` → `bool`, empty → `None`, other text → `str` |
| **Text** | `{"type":"text","value":"100"}` | Exactly this text; empty is empty text, not a blank cell (`ISBLANK` is FALSE) | This string, even `NULL` | `str` |
| **Blank** | `{"type":"blank"}` | A blank cell | NULL | `None` |
| **Error** | `{"type":"error","value":"#N/A"}` | That error value (`#NULL!`, `#DIV/0!`, `#VALUE!`, `#REF!`, `#NAME?`, `#NUM!`, `#N/A`, `#SPILL!`, `#CALC!`), so `IFERROR`/`IFNA` can be tested | Refused: SQL arguments are values or NULL | Not called: the result is that error, as in cells |

An **As typed** expected result compares the displayed text, as before. A typed expected result also
compares the kind of value: **Text** `#N/A` fails against the error `#N/A`, **Blank** passes only
for SQL NULL, **Error** only for that error. Results say when the kind matters (`#N/A (error)`,
`0.4 (text)`, `empty text`). The **Tests as JSON** view reads and writes the same forms;
older workbooks, whose tests are all text, load unchanged.

Cast SQL arguments explicitly when numeric or date semantics matter. A formula test previews the
anchor cell for array results; verify the full spill range in a sheet. Empty test lists validate
syntax and registration but do not prove behavior across argument types; publish meaningful examples.

## Versions and dependencies

The uppercase function name is its identity within a workbook. Each save makes an immutable,
numbered version and puts it in use. On the **Versions** tab, **Open** shows an older version and
**Use this** puts it back in use. Before anything changes, the panel lists what would recalculate:
sheet cells and Table columns. It also warns when another function calls a different version, or
when a Python version needs a runtime this server does not have. **Use version N** confirms;
**Cancel** leaves the workbook as it was. Other workbooks never change.

Calls to workbook functions capture the exact versions they call. Recursion and incompatible
dependency graphs are refused. A dependency cannot be changed underneath a function in use. If the
server refuses to put a new version in use for this reason, the version is saved and the panel
says which version the workbook still uses.

To change functions that call each other together:

1. Save `BASE` as version 2.
2. In `DERIVED`, on **Versions** under **Functions that call each other**, set the versions of the
   functions it calls to `{"BASE":2}`, and save.
3. Under the same heading, set the versions in use to `{"BASE":2,"DERIVED":2}` and choose **Use
   these versions**.
4. To go back, use `{"BASE":1,"DERIVED":1}`.

The change applies all versions in one transaction or none. Registry, SQL macros, sheet
definitions, recalculated cells, revision and history commit together. Changing sheet definitions
resets the cell undo history; use versions to roll a function back.

Each version records the function adapter (`alephgrid-functions-v1/ironcalc-0.9.1`), the DuckDB
version and the dependency versions. Incompatible runtimes and missing versions fail before any
calculation; there is no fallback to the latest version. Older workbooks migrate on open, keeping
a copy of the old file.

## Not there yet

- Ranges as arguments of SQL functions.
- Python functions inside a larger Table formula. Their results come from a separate process, so a
  larger formula would have to be computed in two passes.

## Supported semantics

| Concern | Sheet formulas | SQL expressions |
|---|---|---|
| Inputs | Literal values, cell references, ranges at the call site | Scalar DuckDB values; use casts to declare intended types |
| Blank / NULL | IronCalc blank semantics; `ISBLANK` distinguishes blanks | DuckDB NULL propagation; handle with `COALESCE` or CASE |
| Numbers | Spreadsheet floating-point precision; use ROUND for display conventions | Explicit DECIMAL preserves decimal arithmetic; DOUBLE is floating point |
| Dates | IronCalc date serials and DATE/YEAR/MONTH/DAY | Explicit DATE/TIMESTAMP casts; DATE arithmetic |
| Errors | Spreadsheet errors such as `#DIV/0!`; IFERROR/IFNA can handle them | Binding/cast/query errors returned to the caller; failed test execution prevents publication |
| Arrays | IronCalc array constants and range-returning formulas can spill; occupied cells produce `#SPILL!` without overwriting data | Scalar macros only; aggregate/window/table functions refused; scalar list values use DuckDB semantics |
| Names | Case-insensitive, canonical uppercase, ASCII letter followed by letters/digits/underscore, max 64 bytes | Same namespace and rules |
| Conflicts | Built-ins, cell-like function names, duplicate arguments, reserved `rf_` names and existing imported defined names refused | Built-in SQL functions also reserved |
| External data | Function bodies cannot capture cells or unrelated named variables; pass data as arguments | No subqueries, table references, file/network functions, settings, external parameters or dynamic SQL |

Formula bodies support operators, constants, declared arguments, named workbook functions and this initial built-in set:
`IF`, `IFERROR`, `IFNA`, `SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT`, `COUNTA`, `ABS`, `ROUND`, `ROUNDUP`, `ROUNDDOWN`, `AND`, `OR`, `NOT`, `ISBLANK`, `ISNUMBER`, `ISTEXT`, `LEN`, `LOWER`, `UPPER`, `TRIM`, `LEFT`, `RIGHT`, `MID`, `DATE`, `YEAR`, `MONTH`, `DAY`, `SQRT`.
Nested named-function calls are supported; dynamically invoked or returned LAMBDAs are not. SQL functions permit catalog scalar functions without side effects, subject to the existing SQL policy; current-time functions are refused. Pass the observation date/time as an argument for reproducible calculations.

Limits: 4 MiB total serialized registry, 128 functions per workbook, 100 versions per function, 1–16 arguments, 4 KiB source (64 KiB for Python), 8 KiB documentation, 32 test cases, 4 KiB per test input/expected value, and a conservative 64 KiB expanded expression budget. Test SQL runs with external access disabled, 64 MiB scratch memory, one thread, no disk spill and a two-second interrupt deadline. Formula validation excludes unbounded looping/dynamic evaluation; the current Local provider still shares a process with the server and is intended for trusted users/teams. These limits are not a hostile-code isolation boundary.

## Export and recovery

The workbook database is the complete durable artifact: it contains definitions, tests, versions, exact pins, macros and sheet state. Back up the database using the documented workbook backup procedure.

XLSX exports include active named LAMBDA formulas and their sheet cells. The tested IronCalc round trip preserves their results, but Alephgrid's registry, tests, history, inactive versions and SQL macros are **not** stored in XLSX. Excel requires a version with LAMBDA support; compatibility with every Excel build is not certified. An imported XLSX named function cannot silently replace a registry function. Exported CSV/Parquet contains data/results, not reusable function definitions.
