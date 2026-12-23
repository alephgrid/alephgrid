# Spreadsheet feature inventory

What a spreadsheet user can do in Alephgrid sheets and tables today, and what is not there
yet. Full Excel compatibility is a long-term goal, not a claim. Each
row points at the task that tracks it. **Shipped** means a test exercises it (named in the
task); **Partial** names what is missing; **Planned** and **Not planned** are not available.

## Selection, clipboard and editing

| Feature | State | Notes and task |
| --- | --- | --- |
| Type over a cell, F2 / double-click to edit, Enter / Tab / Escape | Shipped | F.03, [KEYBOARD.md](KEYBOARD.md) |
| Arrows, Shift+arrows, Mod+arrows, Home/End, PageUp/PageDown | Shipped | Grid keys |
| Select whole rows / columns (Shift+Space / Ctrl+Space), the corner selects all | Shipped | |
| Mod+A: the filled block first, then the whole sheet | Shipped | F.04a, `e2e/fillhandle.spec.ts`, `e2e/clipboard.spec.ts` |
| Copy a filtered range or table: only the shown rows | Shipped | F.04a. Hidden rows and columns of a sheet are left out of the copied text and of a paste in this workbook; a filtered table copies the rows its filter keeps (the filter runs on the server; at most 200,000 rows). A cut over hidden rows is refused. `e2e/clipboard.spec.ts`, core `copies_leave_out_hidden_rows_and_columns` |
| Copy / cut / paste inside a workbook, formulas translated, cut moves cells and their references | Shipped | F.04, `e2e/commands.spec.ts` |
| Copied-range outline (until Escape) | Shipped | F.04b |
| Paste from other spreadsheets (HTML table clipboard data) | Partial | F.04b. Raw values, text kept as text, number formats, bold, italic, underline, strikethrough, text colour and fill; merged cells paste as their first cell. Formulas given in R1C1 notation (`data-sheets-formula`) paste as formulas through Paste special → All or Formulas when they parse and call functions Alephgrid has; ⌘V pastes their values. Not kept: fonts and sizes, borders, alignment; HTML without formulas (the usual case for desktop spreadsheets) pastes values. Tables take the raw values. Without HTML, tab-separated text pastes as values, and in ordinary cells text starting with `=` is entered as a formula (Paste special, Values keeps it as text). `e2e/clipboard.spec.ts` |
| Copy to other apps with formats | Shipped | F.04b. Sheets copy an HTML table next to the tab-separated text: displayed values, raw values (`data-sheets-value`, `x:num`, `x:bool`), number formats, bold, italic, underline, strikethrough, text colour and fill (up to 100,000 cells; larger copies are text only). Formulas are not written out (their values are). Not checked against other spreadsheet apps by hand yet. `e2e/clipboard.spec.ts` |
| Paste special: all / formulas / values / formats, transpose | Shipped | F.04d, a menu at the active cell; for cells copied here and for text or HTML from other apps |
| Fill down / right (Mod+D / Mod+R) | Shipped | F.04 |
| Fill handle drag: series, counting text, repeated patterns, any direction | Shipped | F.04c, one undo step |
| Copy, fill or drag a formula that reads a table (`=XLOOKUP(A2, customers[id], …)`) | Shipped | References shift like any formula; `$` parts stay. Pasted onto another sheet, its cell references keep naming the original sheet. A table formula that spills into several cells cannot be copied yet (refused with a message) |
| Fill a date or weekday series by name (Mon → Tue, Jan → Feb, Q4 → Q1) | Shipped | F.04c, fill handle: names keep their case and wrap; dates by day, or by month when they share the day of the month. Core `drag_fill_continues_named_and_date_series` |
| Copy cells to another sheet; copy from a table into a sheet | Shipped | F.04d. Unqualified references become relative to the new sheet, `$` parts stay, references naming a sheet keep it; one undo step. Table text stays text. `e2e/clipboard.spec.ts` |
| Move cells to another sheet | Shipped | F.04d. Cut on one sheet, paste on another: one operation and one undo step; formulas that read the moved cells follow them, moved formulas keep pointing at cells left behind, names and comments move. Hidden, oversized and stale-layout cuts are refused with nothing changed. Core `cut_to_another_sheet_moves_cells_and_references`, `e2e/clipboard.spec.ts` |
| Undo / redo (own last step) | Shipped | [COLLABORATION.md](COLLABORATION.md) |

## Formulas

| Feature | State | Notes and task |
| --- | --- | --- |
| Built-in functions (pinned engine) | Shipped | [FORMULA_CATALOG.md](FORMULA_CATALOG.md), gaps in [FORMULA_GAPS.md](FORMULA_GAPS.md) |
| Autocomplete, argument help, F4 anchors, coloured references | Shipped | F.03, [the formula editor](FORMULA_CATALOG.md#the-formula-editor) |
| Reference picking by click / drag | Partial | In the formula bar, on the same or another sheet; not in the inline cell editor, and no auto-scroll while dragging |
| Named ranges | Shipped | F.03 |
| Show formulas; trace what a cell reads and what reads it | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#show-formulas-and-trace-cells). One step each way; `INDIRECT` and `OFFSET` are not followed |
| Goal seek | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#goal-seek) |
| Dynamic arrays, LET / LAMBDA | Shipped | F.10 |
| Table formulas in spreadsheet syntax (XLOOKUP, SUMIFS, …) at table scale | Shipped | F.05–F.09, [TABLE_FORMULAS.md](TABLE_FORMULAS.md) |
| Custom functions (formula, SQL, Python) | Shipped | [FUNCTIONS.md](FUNCTIONS.md), [PYTHON_FUNCTIONS.md](PYTHON_FUNCTIONS.md) |

## Formatting and layout

| Feature | State | Notes and task |
| --- | --- | --- |
| Bold / italic / underline / strikethrough, font size and colour, fill, borders, alignment, wrap | Shipped | S.01 |
| Number formats (number, currency, percent, date, time, scientific, text, custom), decimals | Shipped | S.02 |
| Freeze rows and columns, hide / unhide, sizes, auto-fit | Shipped | S.05 |
| Merged cells | Shipped | S.05 |
| Conditional formatting: conditions, colour scales, data bars | Shipped | S.10, [SHEET_TOOLS.md](SHEET_TOOLS.md#color-rules-color-scales-and-bars). Ordinary cells, not a Table's columns |
| Validation: lists with a dropdown, numbers, dates, text; refuse or mark | Shipped | S.10, [SHEET_TOOLS.md](SHEET_TOOLS.md#allowed-values-and-dropdowns) |
| Locked sheets and ranges | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#locked-cells). |
| Group and collapse rows and columns | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#group-and-collapse) |
| Format painter | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#format-painter). On a Table's columns it paints the number format only |
| Links, notes, sparklines, pictures over or in cells | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#links) |
| Zoom 50–200 % | Shipped | S.08 |

## Data

| Feature | State | Notes and task |
| --- | --- | --- |
| Sort and filter a range (one undo step) | Shipped | S.06 |
| Find and replace, this sheet or all sheets | Shipped | S.04 |
| Table header filters with value counts | Shipped | U.16 |
| Deduplicate, split, trim, type conversion with previews | Shipped | F.12 |
| Remove duplicates and split text to columns, in place | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#remove-duplicates) |
| Connected Tables: refresh on a schedule, write-back with review | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#connected-tables) |
| Pivots with several measures, totals, drill-down | Shipped | F.11 (Analyze pane, U.15) |
| Charts: column, stacked, bar, line, area, scatter, pie, histogram, mixed with a right axis | Shipped | S.09 / U.18, [SHEET_TOOLS.md](SHEET_TOOLS.md#charts). The value axis of bars, columns and areas starts at zero; "Start at zero" in the chart's options changes it |
| Chart and rule tools open as drafts and save only on Create / Apply | Shipped | U.04b |
| Comments with replies, resolve | Shipped | S.11 |

## Sheets, files and collaboration

| Feature | State | Notes and task |
| --- | --- | --- |
| Tabs: add, rename, duplicate, reorder, colour, hide | Shipped | S.07 |
| XLSX import / export with a compatibility report | Shipped | F.13; charts and comments are reported, not exported |
| ODS import / export | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#files-excel-and-opendocument); rules, locks, groups, charts, sparklines, pictures, borders and frozen panes are left out |
| Excel round trip with live formulas | Shipped | Sheets keep formulas and formats; tables can go as sheets and come back as tables. See [Excel round trip](#excel-round-trip) |
| CSV, Parquet, Arrow import | Shipped | [ADBC_AND_ARROW.md](ADBC_AND_ARROW.md) |
| Live collaboration and a change history; table changes can be taken back | Shipped | [COLLABORATION.md](COLLABORATION.md) |
| Printing and page setup | Not planned | Export to XLSX and print from there |
| Macros / VBA | Not planned | Custom functions cover the calculation use |
| Pivot tables inside the grid (Excel layout) | Not planned for v1 | Pivots live in the Analyze pane |

### Excel round trip

*File → Export Excel workbook (.xlsx), all sheets* writes the sheets with their formulas and
formats, as far as the sheet engine can write them. Allowed values, colour rules, locks, groups,
links, notes, sparklines and pictures go into the file too, and come back when it is imported. Choose *Sheets and tables* to add every table as a sheet of its own
(`GET /api/workbooks/{id}/export.xlsx?tables=1`):

- a header row with the column names, then the rows in the grid's order, up to 500,000 cells per
  table and 1,500,000 in all; a larger table keeps its first rows, and the notes say how many;
- a calculated column written as a spreadsheet formula that reads only its own row
  (`=[@price] * [@qty]`) is a live Excel formula on every row (`=B2*C2`);
- a hidden sheet `_alephgrid` records which sheets were tables and each calculated column's
  formula.

Importing such a file here makes those sheets tables again, with their calculated columns'
formulas, and removes the record sheet. Sheets come back with their formulas either way.

What does not round-trip, said plainly:

- Tables larger than the export limit are cut to their first rows.
- Calculated columns written in SQL, and spreadsheet formulas that look up other tables or whole
  columns, are values in Excel; they come back as formulas only when the file is imported here.
- Table cells (sheet cells holding a table formula) and Python functions are values in Excel.
- Charts, comments, column labels, period locks, checks, history and receipts stay in the
  workbook; they are not in the file.
- A list of allowed values that is longer than 255 characters, or has a comma inside a value, does
  not fit in the file. Of a rule for the words a text contains, only the length is written. The
  notes name each such rule.
- Locks are written as sheet protection without a password.
- Row ids are not exported: a table imported back is a new table with new row ids, so pending
  changesets and history refer to the original table.
- A dynamic array formula spills in Excel 365 and 2021; older versions show one value.
