# Spreadsheet formulas over tables

A **table formula** is a calculated column written in spreadsheet syntax, evaluated by DuckDB
over the whole table without copying rows into sheet cells:

```text
=IF([@amount] > 100, "large", "small")
=IFERROR([@revenue] / [@units], "")
=ROUND([@price] * (1 + [@tax_rate]), 2)
```

Existing calculated columns whose formula is a DuckDB SQL expression keep working unchanged;
each formula column records its language (`sql` or `sheet`). This document is the contract the
compiler implements (`crates/alephgrid-core/src/table_formula/`). Anything not listed here is
refused with an explanation and the character position, never approximated.

## Pipeline

1. **Parse** (`parse.rs`): a hand-written tokenizer and recursive-descent parser produce a
   typed syntax tree with character spans. No regular expressions turn formula text into SQL.
2. **Bind and check** (`compile.rs`): references are bound to the table's columns by name
   (case-insensitive, as DuckDB identifiers); every node gets a static type; unsupported
   functions, argument counts and type combinations are refused with their position.
3. **Compile**: each node becomes a pair of SQL expressions — its **value** and its **error**
   (`NULL`, or an error code such as `#DIV/0!`). Identifiers are quoted with `ident`, text
   with `lit`; nothing from the formula is interpolated unchecked.
4. **Evaluate lazily**: the pair is added to the table's base relation like other calculated
   columns, so reads, sorts, filters and exports see it without materializing every row in
   the browser. Only the rows a client asks for are transferred.

## Syntax

| Element | Forms | Notes |
|---|---|---|
| Numbers | `12`, `1.5`, `.5`, `2E3`, `50%` | `%` divides by 100 |
| Text | `"say ""hi"""` | Doubled quotes escape a quote |
| Logical | `TRUE`, `FALSE` | Case-insensitive |
| Errors | `#N/A`, `#DIV/0!`, `#VALUE!`, `#NUM!`, `#REF!`, `#NAME?`, `#NULL!` | |
| This row | `[@amount]`, `[@[unit price]]`, `[amount]`, `Orders[[#This Row],[amount]]` | `'` escapes `[`, `]`, `#` and `'` inside brackets |
| Whole column | `Orders[amount]`, `Orders[[amount]]` | Only where a function expects a range: whole-column aggregates, conditional aggregates, lookups and spilled results |
| Whole table | `Customers`, `Customers[#Data]` | Only as VLOOKUP's table; a bare name is a table, as in spreadsheets |
| Operators | `-x` `x%` `^` `*` `/` `+` `-` `&` `=` `<>` `<` `<=` `>` `>=` | Spreadsheet precedence: negation, percent, power, multiply/divide, add/subtract, join, compare. `-2^2` is 4 |
| Calls | `NAME(arg, …)` | Allowlisted functions only |

`[amount]` without `@` means this row in a calculated column (spreadsheet implicit
intersection). Ranges (`A1:B4`), sheet cell references, names, array constants and the
intersection operator are refused in table formulas.

## Types and values

Every value has one static type; a column has one type for all rows.

| Type | From columns | SQL |
|---|---|---|
| Number | integers, decimals, floats | `DOUBLE` |
| Text | `VARCHAR` | `VARCHAR` |
| Logical | `BOOLEAN` | `BOOLEAN` |
| Date | `DATE` | `DATE` |

Other column types (timestamps, lists, structs, blobs, UUIDs …) are refused when referenced.

**Precision.** Numbers are IEEE doubles, as in sheets. `BIGINT`, `HUGEINT` and `DECIMAL`
values are converted to `DOUBLE` when used: integers beyond ±2^53 and decimals with more than
15–17 significant digits lose precision in a table formula (the source column is unchanged).
A result that is not finite (overflow) is `#NUM!`.

**Dates hold whole days.** A Date plus a fraction keeps the date and drops the fraction, where a
sheet would keep a time of day (`[@d] + 0.25`); a Date result before the first day (a blank
date plus a fraction below 1) is `#NUM!`.

**Blank.** A `NULL` source value is blank. Blank is `0` in arithmetic, `""` in text, `FALSE` as
a condition, and equal to both `0` and `""` in comparisons. A formula whose whole result is
blank (`=[@note]` on an empty note) stays blank: Alephgrid keeps `NULL` distinct from `0`,
where a spreadsheet would display `0`.

**Empty text in non-text results.** `""` returned where the result is a Number, Logical or
Date (`=IFERROR([@a]/[@b], "")`) becomes blank. Any other mix of result types (`=IF(x, 1,
"one")`) is refused: a column needs one type.

## Conversions

| To | From Number | From Text | From Logical | From Date | From blank |
|---|---|---|---|---|---|
| Number | — | trimmed text parsed as a decimal number (`" 2 "`, `1e3`); otherwise `#VALUE!` | 1 / 0 | day serial (1900 system, 1900-03-01 = 61) | 0 |
| Text | shortest round-trip decimal (`0.30000000000000004`, `2`) | — | `TRUE` / `FALSE` | refused (use a date function) | `""` |
| Logical | `≠ 0` | `TRUE`/`FALSE` (any case); otherwise `#VALUE!` | — | serial `≠ 0` | `FALSE` |

Text-to-number conversion does not accept thousands separators, currency symbols, percent
signs or locale formats; sheets may. Number-to-text matches Alephgrid sheets for ordinary
magnitudes; numbers below 1e-5 or of 1e15 and above may be written differently.

## Comparison

Numbers compare numerically, text case-insensitively (by lowercase code points), logical
values `FALSE < TRUE`, dates chronologically. Across types, spreadsheet order applies:
Number < Text < Logical, so `"1" = 1` is `FALSE` and `"a" > 5` is `TRUE`. Dates compare with
numbers by serial. Blank takes the other side's zero.

## Errors

Each value carries an error code or none. Operators return the first error of their
operands, left to right, before their own (`#DIV/0!` for division by zero, `#VALUE!` for text
that is not a number, `#NUM!` for non-finite results and invalid powers). `IF` and `IFS`
evaluate only the chosen branch; `IFERROR` replaces any error, `IFNA` only `#N/A`;
`ISERROR`, `ISERR` and `ISNA` inspect errors without propagating them. `AND` and `OR` return an
error argument even after a deciding `FALSE` (`AND`) or `TRUE` (`OR`); IronCalc sheets stop at
the deciding value (see [gaps](FORMULA_GAPS.md#and-and-or-with-an-error-after-the-deciding-value)). SQL `NULL` never
stands for an error. Error cells read back with their code and show it in the grid.

## Functions

| Group | Functions |
|---|---|
| Logic | `IF` (else branch required unless the result is logical), `IFS`, `IFERROR`, `IFNA`, `AND`, `OR`, `NOT` |
| Information | `ISBLANK`, `ISNUMBER`, `ISTEXT`, `ISLOGICAL`, `ISERROR`, `ISERR`, `ISNA` |
| Math | `ABS`, `ROUND`, `ROUNDUP`, `ROUNDDOWN`, `INT`, `MOD`, `SUM`, `MIN`, `MAX`, `AVERAGE` (row values, or whole columns), `COUNT`, `COUNTA` (whole columns) |
| Conditional aggregates | `SUMIF`, `SUMIFS`, `COUNTIF`, `COUNTIFS`, `AVERAGEIF`, `AVERAGEIFS`, `MINIFS`, `MAXIFS` ([below](#conditional-aggregates)) |
| Lookups | `XLOOKUP`, `VLOOKUP`, `INDEX`, `MATCH`, `XMATCH` ([below](#lookups)) |
| Spilled results (sheet cells only) | `FILTER`, `SORT`, `UNIQUE`, `TAKE` ([below](#table-results-in-sheets)) |
| Text | `LEFT`, `RIGHT`, `MID`, `LEN`, `TRIM`, `UPPER`, `LOWER`, `SUBSTITUTE`, `CONCAT` |
| Date | `DATE`, `YEAR`, `MONTH`, `DAY`, `EDATE`, `EOMONTH` |

In `SUM`, `MIN`, `MAX`, `AVERAGE`, `AND` and `OR`, a column value is a reference: text and
blank values are skipped as a sheet skips them in referenced cells, while typed literals are
converted. Volatile functions (`TODAY`, `NOW`, `RAND`, `RANDBETWEEN`, `RANDARRAY`) are refused;
see [the decision below](#table-results-in-sheets). These 54 functions are the ones the
catalog marks as supported in table formulas, and a test keeps the two lists equal.

Conditional aggregates are described below; formulas reading sheet cells under
[Sheet cells](#sheet-cells).

### Custom functions

A spreadsheet formula can call the workbook's own formula and SQL functions, alone or inside a
larger formula: `=BUMP([@n])+1`. The body of a formula function follows the rules of this page.
Python functions are refused here; make one the whole formula of a SQL expression column
([FUNCTIONS.md](FUNCTIONS.md)).

## Conditional aggregates

```text
=SUMIFS(Orders[amount], Orders[customer_id], [@id])
=COUNTIFS(Orders[customer_id], [@id], Orders[amount], ">100")
=AVERAGEIFS(Orders[amount], Orders[channel], "w*", Orders[day], ">="&[@start])
=SUMIF(Orders[customer_id], [@id], Orders[amount])      COUNTIF, AVERAGEIF likewise
=MINIFS(Orders[amount], Orders[customer_id], [@id])     MAXIFS likewise
=SUM(Orders[amount])      AVERAGE, MIN, MAX, COUNT, COUNTA of whole columns likewise
```

All ranges are whole columns of one table (another table, or the formula's own stored
columns). The result is a Number: `SUMIFS`, `COUNTIFS`, `MINIFS` and `MAXIFS` give 0 when
nothing matches, `AVERAGEIFS` gives `#DIV/0!`. Only number and date cells are summed or averaged (text and
logical cells are skipped); an error cell in the aggregated column of a matching row makes the
result that error (the first in row order).

**Criteria** follow the sheet engine's rules exactly (differential-tested):

| Criterion | Matches |
|---|---|
| a number (or a date) | equal numbers, and text that reads as that number (`"2"`) |
| `">5"`, `"<=5"`, `"<>5"`… | numbers only for `<`/`<=`/`>`/`>=`; `<>5` matches everything except 5 |
| text, `"=text"` | text equal to it, case-insensitively; `""` also matches blank cells |
| `"<>"` | every non-blank cell (`""` included) |
| `"w*"`, `"?"`, `"a~*b"` | wildcards for `=` and `<>`: `*` any run, `?` one character, `~` escapes |
| `"<b"`, `">=b"` | text ordering (lowercase code points); numbers never match |
| `TRUE`, `"TRUE"` | logical values only |
| an error value, `"#N/A"` | that error |
| a blank criterion cell | numbers equal to 0 |
| text that is a date (`"<7/31/2023"`, `">=2024-01-01"`, `"Feb/29/2024"`) | compared as that date: `yyyy-mm-dd`, otherwise month first, English month names |

A criterion may come from the row (`[@id]`, `">"&[@limit]`; a date concatenated to an operator
uses its serial number, as in sheets). Criteria written as literals filter the source once.

**How it runs.** When every row criterion is a number, date or logical value, the criteria can
only test equality: the source is grouped once by its cells' match keys (a cell contributes its
own key and its blank equivalents) and left-joined on the row's keys, cached like a lookup.
Text criteria may carry operators or wildcards from the data, so each *distinct* criterion
value is matched once: equality ones through the grouped keys, the others by comparison
against the source, then joined back to every row. No query runs per row or per cell.
Measured at 1M orders / 100K customers (release build, `lookup_read_timings`): a page of
customers with equality `SUMIFS` and `COUNTIFS` columns takes 45–57 ms; with a text criterion
taken from each row, 347 ms (not cached).

**Whole columns.** `SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT` and `COUNTA` take whole columns of
one table (`SUM(Orders[amount])`, `MAX(Orders[a], Orders[b])`) and give the same value on every
row, computed in one scan (one aggregate relation joined to the rows). As with ranges in sheets,
text and logical cells are skipped; `COUNTA` counts every non-blank cell, `""` and errors
included; the first error in argument, then row, order is the result, except for `COUNT` and
`COUNTA`. An empty table gives 0 (`AVERAGE`: `#DIV/0!`). Whole columns and row values cannot be
mixed in one call (`SUM(Orders[a], [@b])` is refused; write `SUM(Orders[a]) + [@b]`).
Differential-tested against sheet ranges (20 formulas), with hand-checked values.

Not available yet, refused with a message: ranges from different tables, and array criteria.

## Lookups

A formula can look up rows of another table (or of its own table's stored columns):

```text
=XLOOKUP([@customer_id], Customers[id], Customers[name], "unknown")
=XLOOKUP([@customer_id], Customers[id], Customers[name], , 0, -1)        last match
=VLOOKUP([@customer_id], Customers, 3, FALSE)
=XLOOKUP(1, (Prices[sku]=[@sku])*(Prices[region]=[@region]), Prices[price])
=XLOOKUP(TRUE, Prices[sku]=[@sku], Prices[price])
```

| Form | Meaning |
|---|---|
| `XLOOKUP(value, T[key], T[result], [if_not_found], [0], [1 or -1])` | Exact match on one column. `if_not_found` defaults to `#N/A`; search mode 1 takes the first match, -1 the last. |
| `VLOOKUP(value, T, n, FALSE)` | Exact match on `T`'s first column, returning its `n`th column in the table's column order (stored columns, then formula columns). `n` must be written in the formula; `n` < 1 is `#VALUE!` and `n` past the last column `#REF!`, as in sheets; a fractional `n` is truncated. |
| `XLOOKUP(1, (T[a]=x)*(T[b]=y)…, T[result], …)` | Several keys, written as in spreadsheets: a row matches when every comparison is true. Each comparison keeps its own type rules, so `"1"` never equals `1` and keys are never glued into text. |
| `XLOOKUP(TRUE, T[a]=x, T[result], …)` | One comparison, the same as `XLOOKUP(x, T[a], …)`. |

`T` alone, or `T[#Data]`, is the whole table. Matching follows spreadsheet exact matching:
numbers at 15 significant digits, text case-insensitively, a Date equal to its serial, values
of different types never equal, and a blank matching `0`, `""`, `FALSE` and blank cells. Rows
whose key holds an error never match. "First" and "last" mean the table's persisted row order
(`_rf_ord`), never a view's sort, so a view cannot change a lookup's result.

Approximate, wildcard and positional modes are described under
[nearest, wildcard and sorted lookups](#nearest-wildcard-and-sorted-lookups). Refused with
a message: binary search, `HLOOKUP`, `LOOKUP`, column ranges such as `T[[a]:[c]]`, computed
column numbers, and several keys with anything but exact match.

**How it runs.** Each lookup compiles to one grouped relation of the other table, built in a
single scan: every row contributes the keys it matches (its own value, plus the blank
equivalents), `row_number()` over the persisted order keeps one row per key, and the result is
left-joined to the formula's table on the row's key. Every row therefore gets at most one
result, and no query runs per row or per cell.

**Dependencies across tables.** Renaming a column or table rewrites `T[column]` and `T`
references in every table's formulas. A table whose formulas are referenced can only be
renamed to a name formulas can spell (letters, digits, `_`, `.`, not starting with a digit).
Deleting a column that another table's formula reads is refused, and so is deleting a table
that formulas read. Because `VLOOKUP` reads by position, deleting a column at or before the
column it returns is refused too. Tables may look each other up (orders read customers, and
customers read orders) as long as no column depends on itself; a formula that would close
such a loop is refused with the path, e.g. `circular reference: customers.label →
orders.label → customers.label`. While a lookup relation is built, a column that depends on
the column being computed shows `#REF!` there instead of looping.

A lookup into the formula's own table sees its stored columns only, not its formula columns.

### Nearest, wildcard and sorted lookups

```text
=XLOOKUP([@amount], Tiers[min], Tiers[rate], , -1)          largest min at most the amount
=XLOOKUP([@weight], Bands[upto], Bands[price], "too heavy", 1)   smallest upto at least it
=XLOOKUP([@code] & "*", Products[code], Products[name], , 2)      wildcards
=VLOOKUP([@amount], Tiers, 2)                                  sorted first column
=INDEX(Customers[name], MATCH([@id], Customers[id], 0))
=XMATCH([@sku], Prices[sku])                                   position from 1
```

Each mode follows the sheet engine (IronCalc) and is differential-tested against it over the
same rows as sheet ranges:

| Form | Meaning |
|---|---|
| `XLOOKUP`/`XMATCH` with `match_mode` -1 or 1 | An exact match if there is one, otherwise the largest smaller (-1) or smallest larger (1) key, searching from the first row (`search_mode` 1) or the last (-1); among equal keys the first in search order wins. The order is the sheet engine's: numbers at 15 digits, then text by its upper case, then logical values, then errors; keys need not be sorted. A blank key compares with the value as 0, "" or FALSE of the value's type, and with other keys as their type's zero, exactly as the engine's pairwise comparison does. |
| `match_mode` 2 | Text values are wildcard patterns (`*`, `?`, `~` escapes), matched case-insensitively against text keys only; other values match exactly. |
| `VLOOKUP(value, T, n)`, `VLOOKUP(…, TRUE)` | The last row whose first-column key is at most the value. The first column must be sorted ascending (in the engine's order) with no blanks or errors; otherwise every row gives `#N/A`, where a sheet would give an arbitrary row. A blank value reads as 0. `VLOOKUP(…, FALSE)` reads text values as wildcard patterns, as sheets do. |
| `MATCH(value, T[k], 0)` | The position (from 1, in table row order) of the first exact match; text values are patterns, nothing converts between types (`1` never matches `"1"`, a blank never matches 0). |
| `MATCH(value, T[k], [1])`, `MATCH(…, -1)` | The position of the last key at most (1, the default) or at least (-1) the value, in a column sorted ascending (descending) without blanks or errors, else `#N/A`. A blank value gives `#N/A`. |
| `XMATCH(value, T[k], [mode], [1 or -1])` | XLOOKUP's search, giving the position. |
| `INDEX(T[c], n)`, `INDEX(T, n, column)` | The value in row `n` (from 1, in table row order; fractions truncate). Row 0 or below gives `#VALUE!` (a sheet spills the whole column for 0; a table cell holds one value), past the end `#REF!`. The column number must be written in the formula; deleting that column is refused. |

**Rejected modes.** Binary search (`search_mode` 2 and -2): on a table it would give the same
results as a search from the first or last row, which the plans below already do in one pass,
and on unsorted data it gives arbitrary ones. `HLOOKUP` searches across a row, and table rows
are records. `LOOKUP`'s vector form depends on sorted data without saying so; XLOOKUP with
`match_mode` -1 does the same without needing it.

**How they run.** A nearest match is an ASOF join: the looked-up table is grouped once by key
(first or last row per key, in the engine's order) and joined to each row's value on the
nearest key, so a page reads only its own rows. Values of another type than the keys need no
search: every key is on the same side, so the answer is one of a few extremes computed once.
Both relations are cached like exact lookups. A sorted lookup checks the order of its keys in
the same pass. Wildcard patterns are matched once per distinct pattern against the text keys
(equality for patterns without `*`, `?` or `~`), so cost grows with the number of distinct
patterns times keys. Measured at 1M orders / 100K customers (release build, cached): a page of
100 rows with a nearest-match XLOOKUP column 56 ms.

Sorted lookups over duplicate keys return the last row of the run; the sheet engine's binary
search returns whichever duplicate it meets, so duplicates are not differential-tested (see
[gaps](FORMULA_GAPS.md#sorted-lookups-over-duplicate-keys)).

**Cached lookup results.** Building a grouped relation scans the whole looked-up table, which
dominated every page read of a large table. Each grouped relation is therefore kept in the
workbook's in-memory scratch database, keyed by its SQL and by the data revisions of every
table it reads (the looked-up table, and tables its own formulas look up). Edits to the
formula's own table reuse it; an edit to a looked-up table makes the next read rebuild it.
Reads check or build it inside their own snapshot, so a page never mixes new rows with an old
lookup; the writer's transaction never uses or builds one. At most
`LOOKUP_CACHE_ROWS` (5,000,000) grouped rows are kept across a workbook's lookups, least
recently used first out; a larger lookup is evaluated uncached. The cache is not persisted.

Measured on an Apple M-series laptop (release build, `lookup_read_timings`; one XLOOKUP and
one VLOOKUP column on orders, looking up customers, about 5% of orders without a customer):

| Read | 1M orders / 100K customers, uncached | 10M orders / 1M customers, uncached | 10M / 1M, cached |
|---|---|---|---|
| Page of 100 rows (first, middle or last) | 43–47 ms | 182–189 ms | 45–58 ms |
| First page after editing one customer | 43 ms | 195 ms | 52 ms (after a one-time rebuild) |
| Rebuild both cached lookups | — | — | 120–420 ms, once per source change |
| Open a view sorted by a lookup column | 258 ms | 3.1 s | 3.5 s |

Large tables keep [stored formula results](#stored-formula-results) so that sorting or filtering
by a lookup column does not evaluate it for every row.

## Storage, reads and editing

Each formula column records its language (`sql` or `sheet`) in `_rf_columns` (added in storage
format 6); columns from older workbooks stay `sql`.

A `sheet` column adds two columns to the table's base relation: its typed value and a hidden
`_rf_e_<name>` error column (names starting with `_rf_e_` are reserved). Formulas are layered
in column order, so a formula may read earlier formula columns; it then receives their
errors too. Fetched row blocks list error cells separately (`errors: [{row, column, code}]`)
while the value stays `null`, so sorting, filters and statistics treat errors like blanks and
the grid shows the code. Renaming a column rewrites `[@old]`/`[old]` references in spreadsheet
formulas (other text is kept); deleting a column that a formula reads is refused; a formula
cannot read its own column. **Add column** offers *Spreadsheet formula* (the default) and *SQL
formula*; the formula bar edits either kind in its own language.

**Typing a formula beside a table** makes a calculated column. In the first column right of the
table, on the row of any record, `=H2/G2` becomes `=[@fare]/[@distance]` for every record. The
column is named after the formula (or "Column N") and can be renamed. It is computed when it is
read, and stored only when the table is sorted or filtered by it. Typing a formula into any cell
of such a column changes the whole column; each is one undo step. Rules:

- An address on the record's own row becomes a column of that record; a whole column, or all its
  records, becomes `table[column]`; a cell outside the table needs a fixed row (`$H$1`).
- An address on another record's row is refused: records have no fixed neighbours.
- A function that cannot run over a table is refused by name. Nothing falls back to computing
  record by record in the sheet engine.
- A value typed into a calculated column is refused. **Convert to values** replaces the formula
  with its results; errors become empty cells.
- Ordinary cells in the way are moved right when that is safe, and otherwise the message says
  what blocks the column.


## Sheet cells

A table formula can read single sheet cells, typically parameters kept in a sheet:

```text
=[@amount] * (1 + Settings!$B$1)
=[@amount] * 'FX rates'!C4
=IF(Settings!B3 = "", "none", Settings!B3)
```

The sheet name is required (`A1` alone is refused) and is quoted like in sheets when it is not
a plain name. `$` markers are kept but change nothing: a table formula is not copied between
cells. Ranges (`Settings!A1:B4`), whole columns and named ranges are refused. A cell is read
like a referenced cell: its computed value with its type (a number, text, logical or error;
dates are numbers, as in sheets), and an empty cell is blank, as an empty column value is.
Because the value has one type at a time, a cell changing from a number to text changes the
column's type.

**Snapshot reads.** Table reads never consult the live sheet model. Every committed change
that touches sheets, or the formulas that read them, also saves the value of every cell table
formulas read (`_rf_links`, storage format 7) in the same transaction. A read takes those values
from its own snapshot, so a page of rows and the cell values it was computed with always
belong to the same revision, on every connection.

**References follow their cells.** Each cell read has an anchor: a formula pointing at it in
a very hidden sheet, written outside the undo history. The sheet engine moves anchors as it
moves any formula: inserted and deleted rows and columns, cut-and-paste moves, sheet renames,
and undo or redo of those. After each change the table formulas are rewritten to match
(`Settings!$B$1` becomes `Settings!$B$2` after a row is inserted above it, `'Plan 2026'!$B$1`
after a rename), and a deleted cell becomes `#REF!`, as in sheets. A range that loses rows or columns gets
shorter, also at its edge, and becomes `#REF!` only when nothing of it is left. Undoing the deletion
brings the formula back as it was: when moving the cells back does not give its text again, the undo
step keeps it. That is so for a deleted cell, for a range that lost some, and for a cell that another
one was pasted over. A formula on a deleted sheet waits as it was and does not follow the cells it
reads. If they moved in between, or their sheet was renamed or replaced, undo is refused and says so
([Undo](COLLABORATION.md#undo)). Up to 0.7.0 such a formula followed the cells in part. When a step of
that time brings it back, its ranges are taken from the hidden sheet, which followed them, and undo is
refused when nothing tells which single cell it read. Deleting a sheet whose cells table formulas read is
refused with the columns that read it, and so is undoing the step that added such a sheet. The hidden
sheet is not listed, cannot be addressed, and is left out of XLSX exports.

**What a change reaches.** A sheet change that gives a read cell a new value changes the data
revision of the tables whose formulas read it; a new value type also changes their structure,
so their views are rebuilt. Unrelated sheet edits change no table. The server then tells every
session (the editing one included, `origin: 0`) which tables changed this way, and which tables
read them through lookups or conditional aggregates, so those refresh too. Saved query results
and live queries count the tables formulas read as sources, so a snapshot made from orders goes
stale when a customer it looked up changes.

## Sheet cells that read tables

A sheet cell can compute over tables with the same formulas:

```text
=SUMIFS(orders[amount], orders[region], A1)
=XLOOKUP(Settings!B2, customers[id], customers[name], "unknown")
=SUM(orders[amount]) * 1.2
```

The sheet engine holds no cells for a Table, so it cannot read one. A formula that names a table,
or points into one by address or through a defined name, becomes a *table cell*: Alephgrid
works it out (`formula_route.rs`). A formula
that cannot work is refused with the place it goes wrong, before it is saved and in the formula
bar's check. Other formulas stay sheet formulas.

**By address or by name.** Both read the same Table, but not the same rows:

| Written | Reads |
|---|---|
| `G3`, `G2:G500`, `flights!G3` | The cells as shown: it follows the Table's sort and filter. Row 1 is the header. |
| `G:G` | The whole column as shown, with the header (`SUM` skips it, `COUNTA` counts it) |
| `F:K`, `A1:K10` | Across the Table's edge: its cells and the ordinary cells beside it, as one range |
| `flights[fare]`, `flights[[fare]:[distance]]` | Every record, whatever the sort and filter |
| `flights[@fare]`, or `[@fare]` beside the Table | The record on the formula's own row, as shown. It needs a cell on the Table's sheet, below row 1. `[@fare]` is saved with the Table's name. |
| `flights[[#Totals],[fare]]` | What the total row says under the column: the records that the filter keeps. Refused while the column has no total. |

While a formula is being written, a click on a Table's cell inserts its address; a click on a
column's name or letter inserts `flights[fare]`.

**How it is computed.**

1. `SUM`, `COUNT`, `COUNTA`, `COUNTBLANK`, `MIN`, `MAX`, `AVERAGE`, `SUBTOTAL`, statistics of one
   column (`MEDIAN`, `PRODUCT`, `STDEV`, `VAR` and their variants), `SUMIFS`, `COUNTIFS`,
   `AVERAGEIFS`, `MINIFS`, `MAXIFS` and their one-criterion forms, `XLOOKUP`, `VLOOKUP`, `MATCH`,
   `XMATCH` and `INDEX` become SQL over the rows. No row is fetched, so there is no size limit.
   Everything one recalculation needs from the same rows of a Table is read in one scan.
2. Any other function gets the values of its range. One formula may read at most 100,000 cells
   this way. A larger one is refused when it is typed: "SUMPRODUCT would read 1,000,000 cells of
   flights at once, more than the 100,000 it can. Use a shorter range, or a function that reads
   whole columns, such as SUMIFS, COUNTIFS, AVERAGEIFS or XLOOKUP." A formula that outgrows the
   limit later (a filter was cleared, or the formula was filled down) shows `#CALC!`, and its cell
   gives the same reason.
3. The rest of the formula, with the ordinary cells it names, is left to the sheet engine.

Values read from a Table are kept until its data or its view changes. A formula that crosses the
edge is looked at after every change.

**Limits.** References move with inserted and deleted sheet columns, not with records added inside a
Table. An address inside a Table, such as `G2:G500`, keeps its rows when rows beside the Table are
inserted or deleted, because the Table keeps them too. One that crosses the edge (`A1:K10`) moves
with the rows. `OFFSET` from a Table and `INDIRECT("G3")` into one
are refused. An address put together from other cells that ends up inside a Table shows `#REF!`,
and the cell says why: write the address itself, or use `INDEX` with a Table range.
Dates arrive as serial numbers; give the cell a date format to see a date.

Such a *table cell* keeps its formula in `_rf_table_cells` with a result slot; the sheet engine
holds `=_rf_links!$B$<slot>`, a reference to the slot's value in the hidden link sheet, so
other sheet formulas read it like any cell (`=B1*2`). The formula bar and the grid show the
table formula instead (same-sheet cells without the sheet name). Moving, copying or undoing the
cell moves, copies or undoes that reference; slots are never reused, so redo finds the formula
again. A copy, a fill and a paste shift relative references, as in any cell. Values reach the
sheet with sheet types: numbers, text, logical values, errors, dates as serial numbers, and an
empty result as an empty cell (which reads as 0, as an empty lookup result does in sheets).

**Recalculation.** A change saves its data first. Then the cells that read what it changed are
worked out: a cell over a table it changed, over a sheet cell it changed, or with a new formula.
Results that need no long read are part of the same change:

- results known from before (a filter that is taken off again);
- formulas that read other columns than the ones an edit set: they stay as they are;
- `SUM`, `COUNT`, `AVERAGE` and their `IFS` forms after an edit of records: they are moved by the
  difference the edit made;
- everything, when the read is short: up to 1,000,000 records times formulas, and up to
  25,000,000 for cells that have no result yet.

The others are **waiting**. They show their last result with a small dot, a new cell shows
nothing, and the status bar says "Calculating…". The server works them out in the background, in
one read per table and view, however many formulas there are, and sends `calculating` to every
session as results arrive. A later change of the same cell replaces the earlier request, and a
read nobody waits for is stopped. When a result cannot be worked out, the cell shows an error
with the reason. Waiting cells are noted in the file, so a workbook that was closed goes on when
it is opened. Exports, agents and saved results that read a waiting cell get its last result;
`sheet_fetch` lists such cells as `stale`,
and so do `area_read` (in `cells`) and an agent's `read_sheet` and `read_range`.

A new value can change sheet cells that table formulas read, so recalculation runs in rounds
until nothing changes (bounded by the number of table cells). If a step inside the change fails,
the whole change is rolled back.

**Circular references across sheets and tables** are refused, with the cells involved:
`Report!B1` reading `orders`, whose formula reads `Settings!B1`, which is `=Report!B1/1000`,
gives "circular reference: Report!B1 depends on its own value through the tables and sheet
cells its formula reads"; two table cells give their path (`Report!B2 → Report!B3 →
Report!B2`). The check follows table formulas, lookups between tables, and the sheet engine's
references, ranges, defined names and spilled arrays (at most 200,000 cells). References built
while evaluating (`INDIRECT`, `OFFSET`) cannot be followed statically; a loop through them
stops at the round limit with an error and the change is rolled back.

**Dependencies.** Renaming a table or column rewrites table cells too; deleting a table, a
column or a sheet they read is refused, naming the cells (`sheet cell Report!B1`).

**Export.** XLSX files cannot hold table formulas. A table cell is exported as its current
value, and the download first lists one note per such cell ("Report!B1: the table formula … is
exported as its value "80" …"); see [XLSX compatibility](#xlsx-compatibility).

## Table results in sheets

A sheet cell can spill rows of a table:

```text
=SORT(UNIQUE(orders[region]))
=FILTER(orders[amount], orders[region]="West", "none")
=TAKE(SORT(orders, 3, -1), 10)            the ten rows with the largest third column
```

`FILTER(T[c] or T, condition, [if_empty])`, `SORT(array, [column], [1 or -1])`,
`UNIQUE(array)` and `TAKE(array, n)` over whole columns of one table (or the whole table)
compile to one ordered query; inside FILTER's condition `T[x]` is the row's `x`, so any
row formula can filter. Rows keep table order unless sorted; SORT orders numbers, text (by its
upper case) and logical values, blanks last, ties in table order; UNIQUE compares text
case-insensitively and keeps the first row of each value; FILTER without a match gives
`if_empty` (written in the formula) or `#CALC!`. A blank cell of the result spills as an empty
text. Other array functions, `by_col`/`exactly_once`, and TAKE by columns are refused.

**Spilling.** The result is written, as an array constant, to a very hidden sheet of its own
(`_rf_spill_<slot>`); the user's cell holds a spill reference to it, so the sheet engine spills
it as any dynamic array: other formulas read it (`=SUM(C1:C2)`, `C1#`), and a cell in the way
gives `#SPILL!` until it is cleared. It is recomputed with the tables it reads, in the same
transaction (see [sheet cells that read tables](#sheet-cells-that-read-tables)).

**Bounded.** At most `MAX_SPILL_CELLS` (10,000) cells. A larger result is refused when entered,
pointing at the route for big results: sort and filter the table's view, and create a table from
that view to keep a copy. A result that grows past the bound later shows `#SPILL!`.
Exports write the spilled values, with a note per range.

**Volatile functions (decision).** Table formulas and table cells refuse `TODAY`, `NOW`, `RAND`,
`RANDBETWEEN` and `RANDARRAY`: their results are cached, stored and recomputed only when what
they read changes, so a value that changes on its own would be silently stale, and a seed per
row would make results depend on when they were computed. Sheets keep the sheet engine's
behaviour (recalculated whenever the sheets are evaluated). Workbook functions stay
deterministic: formula functions may call only an allowlist of pure functions and SQL
functions are refused if they call `NOW`, `CURRENT_DATE` or functions with side effects, so no
volatile value can enter a table through them either.

## Stored formula results

Pages are cheap to compute live, but sorting, filtering or summarizing a view by a formula
column that reads other tables evaluates that column for every row. Tables of at least
`RESULTS_MIN_ROWS` (200,000) rows with such formulas therefore keep their formula results in the
workbook's scratch database:

* **Built from one snapshot**, stamped with the generation and data revision, in that snapshot,
  of every table they read: the table itself and every table its formulas look up or
  aggregate, transitively. Results are fresh exactly while the stamp matches the reader's
  snapshot; nothing is invalidated in place.
* **Installed atomically**, once complete, and only over older results. A view sorted or
  filtered by formula columns reads the result set its order was built from for all its pages,
  so order and values agree; when newer results are installed, it is rebuilt on its next read.
* **Recalculated in the background.** After a change commits, the server queues a bulk read job
  for each table whose results it made stale and sends `table_changed` (`origin: 0`) when the
  job ends. A newer change cancels the job still running for that table. A change that lands
  while results are built for the first time finds none to recalculate; the build looks again
  when it is done and queues the job itself. `cancel_recalculation`
  cancels it on request and `recalculate` queues it again.
* **Visibly stale.** Meanwhile, and after a failed or cancelled build, sorted and filtered views
  keep the last committed results and say why (`stale` on view info and row blocks:
  `recalculating`, `recalculation failed: …`); the grid shows a notice with Cancel or
  Recalculate. Unsorted views read pages live, exactly. Exports and copies never write stale
  values: they read fresh results or compute live.

Sorting or filtering only by stored columns reads the table alone. Sorting by formula columns
with fresh results reads the stored results alone. Smaller tables compute everything live.
Measured at 1M orders / 100K customers (release build, `lookup_read_timings`): the first sort by
a lookup column 303 ms (it stores the results), later sorts 151 ms, a filter by a lookup column
26 ms, recalculation after a customer edit 165 ms; a sort while results are stale reads the last
results in 247 ms. 10M-row figures are under [benchmarks](#benchmarks-and-budgets).

## Row identity and order

Rows keep their record id (`_rf_id`) and persisted order key (`_rf_ord`) across edits. A
row-context formula depends only on its own row, so view sorting and filtering cannot change
its value. Order-dependent operations (first/last match in lookups) use the persisted order,
never a view's sort or DuckDB's physical order.

## Verification

`table_formula` unit tests cover parsing (precedence, escapes, spans, refusals), typing and
golden values. A differential test evaluates every formula of a corpus on random typed rows in
DuckDB and in IronCalc (the sheet engine, an independent implementation) and requires equal
values and error codes after the documented normalizations (blank results, shortest decimal
text). Differences found that are not documented above fail the test. The same comparison
covers XLOOKUP, VLOOKUP and multi-key lookups against sheet ranges with duplicate keys, a blank
key, `0`, `""` and case variants. Workbook tests cover source edits, one result per row with
duplicate keys, renames, refused deletes, tables that look each other up and refused circular
references, before and after reopening.

## XLSX compatibility

An XLSX file holds sheets, not Alephgrid tables, so before downloading one the workbook lists
everything the file leaves out or changes (`export_notes`), and the download asks for
confirmation when there is anything to say. Nothing is replaced silently:

* a **table cell** (a sheet cell reading tables) is written as its current value, or a spilled
  table result as its values, each with a note naming the cell or range and the formula;
* a **dynamic array formula** is kept, with a note that Excel 365/2021 spills it and older
  versions show one value;
* a formula calling a function **Excel does not have** (by the catalog's sources) is kept, with
  a note that Excel will show `#NAME?`;
* every **table** is listed as not in the file (download it as CSV or Parquet), with its
  presentation, validation and formula columns.

Importing XLSX already reports what it cannot keep (unsupported features as warnings). Sheet
styles and number formats round-trip through the sheet engine's reader and writer (tested in
`tests::xlsx`). A reproducible sample workbook lives in [docs/samples](samples/README.md).

## Benchmarks and budgets

`analyst_benchmark` (release build, Apple M-series laptop, 31 October 2026): orders with a
lookup column (XLOOKUP of the customer's region) and customers with a SUMIFS total of their
orders; half the orders go to 1% of the customers (skew) and 5% have no customer (blanks).
Pages are 100 rows. "Cold" is the first read after the formula was added (it builds the cached
grouped relations); "warm" a later page.

| Measure | 100K orders / 10K customers | 1M / 100K | 10M / 1M |
|---|---|---|---|
| lookup page, cold / warm | 12.7 / 12.5 ms | 17.8 / 17.5 ms | 101.6 / 69.8 ms |
| SUMIFS page, cold / warm | 12.9 / 12.6 ms | 16.2 / 16.2 ms | 36.3 / 31.1 ms |
| first sort by the lookup column (stores the results) | 59 ms | 169 ms | 3.44 s |
| report: revenue by region with totals | 115 ms | 293 ms | 2.95 s |
| edit a customer / next lookup page / recalculate stored results | 7 / 20 / 41 ms | 14 / 124 / 199 ms | 94 / 434 / 2432 ms |
| peak DuckDB memory | 17 MB | 112 MB | 1,048 MB |
| temporary disk | 0 | 0 | 0 |
| statements per page | 21 | 21 | 21 |

**Budgets**, asserted by the benchmark (×4 above 2M rows): a warm page of either formula
column under 250 ms, a first sort by a lookup column and a report under 2 s. The statement count
per page is the same at every size: no plan issues a query per row or per cell. No read sends
full tables to the browser: pages are bounded by `fetch_rows` and `MAX_REPLY_BYTES` (tested in
`tests::basic` and the browser suite), analyses by 500 rows and charts by 100 groups.
Not measured: bytes scanned per query (DuckDB reports none without profiling; the workbook file
is small because the generated columns compress well) and process RSS; a 10M sort after the
results are stored (1M: 151 ms) was not repeated at 10M.
