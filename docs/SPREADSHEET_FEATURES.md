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
| Paste from other spreadsheets (HTML table clipboard data) | Shipped | F.04b. Raw values, text kept as text, number formats, bold, italic, underline, strikethrough, text colour, fill, text size, alignment, wrap, borders and merged cells, in one undo step. Paste special → All, keep column widths takes the widths too. Formulas in the HTML (`data-sheets-formula`, `x:fmla`) paste as formulas when they parse and call functions Alephgrid has: with ⌘V when all of them read only the pasted cells, else with Paste special → All or Formulas. Not kept: the font family; HTML without formulas (the usual case for desktop spreadsheets) pastes values. Tables take the raw values. Without HTML, tab-separated text pastes as values, and in ordinary cells text starting with `=` is entered as a formula (Paste special, Values keeps it as text). `e2e/clipboard.spec.ts` |
| Copy to other apps with formats | Shipped | F.04b. Sheets copy an HTML table next to the tab-separated text: displayed values, raw values (`data-sheets-value`, `x:num`, `x:bool`), number formats, bold, italic, underline, strikethrough, text colour and fill (up to 100,000 cells; larger copies are text only). Formulas are not written out (their values are). Not checked against other spreadsheet apps by hand yet. `e2e/clipboard.spec.ts` |
| Paste special: all / formulas / values / formats, transpose | Shipped | F.04d, a menu at the active cell; for cells copied here and for text or HTML from other apps |
| Fill down / right (Mod+D / Mod+R) | Shipped | F.04 |
| Fill handle drag: series, counting text, repeated patterns, any direction | Shipped | F.04c, one undo step |
| Copy, fill or drag a formula that reads a table (`=XLOOKUP(A2, customers[id], …)`) | Shipped | References shift like any formula; `$` parts stay. Pasted onto another sheet, its cell references keep naming the original sheet. A table formula that spills into several cells cannot be copied yet (refused with a message) |
| Fill a date or weekday series by name (Mon → Tue, Jan → Feb, Q4 → Q1) | Shipped | F.04c, fill handle: names keep their case and wrap; dates by day, or by month when they share the day of the month. Core `drag_fill_continues_named_and_date_series` |
| Copy cells to another sheet; copy from a table into a sheet | Shipped | F.04d. Unqualified references become relative to the new sheet, `$` parts stay, references naming a sheet keep it; one undo step. Table text stays text; its dates, times and numbers are dates, times and numbers. `e2e/clipboard.spec.ts` |
| Move cells to another sheet | Shipped | F.04d. Cut on one sheet, paste on another: one operation and one undo step; formulas that read the moved cells follow them, moved formulas keep pointing at cells left behind, names and comments move. Hidden, oversized and stale-layout cuts are refused with nothing changed. Core `cut_to_another_sheet_moves_cells_and_references`, `e2e/clipboard.spec.ts` |
| Undo / redo (own last step) | Shipped | [COLLABORATION.md](COLLABORATION.md) |

## Formulas

| Feature | State | Notes and task |
| --- | --- | --- |
| Built-in functions (pinned engine) | Shipped | [FORMULA_CATALOG.md](FORMULA_CATALOG.md), gaps in [FORMULA_GAPS.md](FORMULA_GAPS.md) |
| Autocomplete, argument help, F4 anchors, coloured references | Shipped | F.03, [the formula editor](FORMULA_CATALOG.md#the-formula-editor) |
| Reference picking by click / drag | Shipped | In the cell and in the formula bar, on the same or another sheet. Arrow keys pick cells too, Shift extends, F2 switches between picking and moving the caret. The grid scrolls while a drag is held at its edge. On another sheet, a formula typed in its cell goes on in the formula bar. `e2e/editor.spec.ts` |
| Named ranges | Shipped | F.03 |
| Show formulas; trace what a cell reads and what reads it | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#show-formulas-and-trace-cells). One step each way; `INDIRECT` and `OFFSET` are not followed |
| Evaluate a formula step by step | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#evaluate-a-formula). In workbooks with at most 500,000 filled cells outside Tables. `e2e/editor.spec.ts` |
| Marks on possible mistakes, with a fix and Ignore | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#possible-mistakes). Errors, numbers stored as text, formulas that differ from their neighbours or leave out numbers beside their range. Ignored ones are kept in the browser |
| Watch cells | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#watch-cells). At most 50 ordinary cells, kept in the browser by address |
| Go to special: blanks, formulas, typed values, errors, rules, notes, visible cells, block, array | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#go-to-special). The found blocks are outlined and visited in turn; the grid selects one block at a time |
| Goal seek | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#goal-seek) |
| Data tables, one or two inputs | Shipped | Live results. Exported to XLSX as values. See [SHEET_TOOLS.md](SHEET_TOOLS.md#data-tables) |
| Scenarios and a scenario report | Shipped | Kept in the workbook and in XLSX. See [SHEET_TOOLS.md](SHEET_TOOLS.md#scenarios) |
| Solver | Shipped | Linear and whole-number models, and a search for curved ones. See the limits in [SHEET_TOOLS.md](SHEET_TOOLS.md#solver) |
| Forecast sheet | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#forecast-sheet) |
| Subtotals command | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#subtotals) |
| Consolidate | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#consolidate) |
| Advanced filter | Shipped | In place or as a copy. See [SHEET_TOOLS.md](SHEET_TOOLS.md#advanced-filter) |
| Flash fill | Shipped | By fixed rules, without a model. See [SHEET_TOOLS.md](SHEET_TOOLS.md#flash-fill) |
| Dynamic arrays, LET / LAMBDA | Shipped | F.10 |
| Table formulas in spreadsheet syntax (XLOOKUP, SUMIFS, …) at table scale | Shipped | F.05–F.09, [TABLE_FORMULAS.md](TABLE_FORMULAS.md) |
| References across sheets, `=SUM(Jan:Dec!B2)` | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#references-across-sheets) |
| Manual calculation, circular references in rounds | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#calculation-options). Kept in the workbook and in XLSX |
| Links to other workbooks | Partly | [SHEET_TOOLS.md](SHEET_TOOLS.md#links-to-other-workbooks). The last values are kept and listed; other files are never read |
| Custom functions (formula, SQL, Python) | Shipped | [FUNCTIONS.md](FUNCTIONS.md), [PYTHON_FUNCTIONS.md](PYTHON_FUNCTIONS.md) |

## Formatting and layout

| Feature | State | Notes and task |
| --- | --- | --- |
| Bold / italic / underline / strikethrough, font size and colour, fill, borders, alignment, wrap | Shipped | S.01 |
| Number formats (number, currency, percent, date, time, scientific, text, custom), decimals | Shipped | S.02. A preview of the active cell, negative styles and recent codes are in the [Format cells dialog](SHEET_TOOLS.md#format-cells). Elapsed time formats such as `[h]:mm` show a time below zero with a minus sign in front: `-0:10`. Not there: fractions |
| Format cells dialog: font, indent, rotation, shrink to fit, border weight and color | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#format-cells). Core `cellformat`, `e2e/formatcells.spec.ts` |
| Cell styles, and new ones saved with the workbook | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#cell-styles). Not there: themes, and a default style that can be edited |
| Hide gridlines, or row and column headings | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#gridlines-and-headings). Per sheet, in XLSX too |
| Freeze rows and columns, hide / unhide, sizes, auto-fit | Shipped | S.05 |
| Merged cells | Shipped | S.05 |
| Conditional formatting: conditions, colour scales, data bars | Shipped | S.10, [SHEET_TOOLS.md](SHEET_TOOLS.md#conditional-formatting-color-scales-and-bars). Ordinary cells and a Table's columns, for every row |
| Validation: lists with a dropdown, numbers, dates, times, text, a formula; refuse, warn, inform or mark; a message when the cell is selected; circle invalid data | Shipped | S.10, [SHEET_TOOLS.md](SHEET_TOOLS.md#data-validation-and-dropdowns). A Table's columns have the list, number, date and text kinds |
| Dropdown chips with a color per value, several values in a cell | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#data-validation-and-dropdowns). Ordinary cells |
| Checkboxes in cells | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#checkboxes) |
| Shapes, text boxes, icons; order, group, align, distribute | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#shapes-text-boxes-and-icons). A group is moved as one, not sized as one |
| Symbols | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#symbols) |
| Locked sheets and ranges | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#locked-cells). |
| Protect a sheet: what stays allowed, ranges some people can edit, hidden formulas, protect the workbook's sheets | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#protect-a-sheet). |
| Share by link with a role and an end | Shipped | Needs a server with accounts. [TEAMS.md](TEAMS.md#share-by-link). |
| Named versions: save, open, restore | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#versions). |
| Templates, built in and one's own | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#templates). |
| Group and collapse rows and columns | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#group-and-collapse) |
| Format painter | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#format-painter). On a Table's columns it paints the number format, text format, colors and color rules |
| Table styles, total row, ordinary cells to a Table and back | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#tables). The total row is not a row of cells; `Table[[#Totals],[column]]` reads it |
| Slicers | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#slicers). For a Table's column |
| Links, notes, sparklines (from the menu or `=SPARKLINE`), pictures over or in cells | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#links) |
| Zoom 50–200 %, zoom to selection | Shipped | S.08 |
| Split panes, full screen, new window, R1C1 references | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#split-panes-windows-and-r1c1). For one person, in one browser |

## Data

| Feature | State | Notes and task |
| --- | --- | --- |
| Sort and filter a range (one undo step) | Shipped | S.06 |
| Sort by several levels, colours and own lists | Shipped | Case sensitive on choice; lists are kept with the workbook. A Table sorts by values only |
| Filter and sort by colour | Shipped | Ordinary cells by their fill or text colour; a Table by its colour rules (not repeated values or formula rules) |
| AutoSum | Shipped | Toolbar and Alt+=, also Average, Count, Max, Min |
| Insert and delete cells | Shipped | The others move right, down, left or up; formulas, names, merges, rules and locks follow |
| Text of several lines | Shipped | Alt+Enter; the formula bar opens to several lines |
| Refresh all | Shipped | Connected Tables, kept results and pivot tables |
| Find and replace, this sheet or all sheets | Shipped | S.04. Wildcards and regular expressions in sheets; Tables find plain text |
| Table header filters with value counts | Shipped | U.16 |
| Deduplicate, split, trim, type conversion with previews | Shipped | F.12 |
| Remove duplicates and split text to columns, in place | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#remove-duplicates) |
| Connected Tables: refresh on a schedule, write-back with review | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#connected-tables) |
| Pivots with several measures, totals, drill-down | Shipped | F.11 (Analyze pane, U.15) |
| Pivot tables on a sheet, over a Table or a range | Shipped | Field panel, subtotals, percentages, `GETPIVOTDATA`; slicers of the Table filter them. See [SHEET_TOOLS.md](SHEET_TOOLS.md#pivot-tables). An Excel file holds their values only |
| Charts: column, stacked, bar, line, area, scatter, pie and doughnut, histogram, combo with a right axis, bubble, waterfall, funnel, pareto, box and whisker, stock, radar, treemap, sunburst, gauge; trendlines, error bars, labels, templates, a chart on its own sheet, PNG and SVG | Shipped | S.09 / U.18, [SHEET_TOOLS.md](SHEET_TOOLS.md#charts). The value axis of bars, columns and areas starts at zero; "Start at zero" in the chart's options changes it. There is no map chart |
| Chart and rule tools open as drafts and save only on Create / Apply | Shipped | U.04b |
| Comments with replies, resolve, @mentions and assignment | Shipped | S.11, [SHEET_TOOLS.md](SHEET_TOOLS.md#comments-and-people). People are told in Review and by email |

## Sheets, files and collaboration

| Feature | State | Notes and task |
| --- | --- | --- |
| Tabs: add, rename, duplicate, reorder, colour, hide | Shipped | S.07 |
| XLSX import / export with a compatibility report | Shipped | F.13; with charts and comments, see [Excel round trip](#excel-round-trip) |
| ODS import / export | Shipped | [SHEET_TOOLS.md](SHEET_TOOLS.md#files-excel-and-opendocument); with borders, frozen panes, groups and colour rules; allowed values, locks, charts, comments, sparklines, pictures and page setup are left out |
| Excel round trip with live formulas | Shipped | Sheets keep formulas and formats; tables can go as sheets and come back as tables. See [Excel round trip](#excel-round-trip) |
| CSV, Parquet, Arrow import | Shipped | [ADBC_AND_ARROW.md](ADBC_AND_ARROW.md) |
| Live collaboration and a change history; table changes can be taken back | Shipped | [COLLABORATION.md](COLLABORATION.md) |
| Printing and page setup | Shipped | Page preview, print area, page breaks, repeated rows and columns, headers and footers. See [SHEET_TOOLS.md](SHEET_TOOLS.md#print-and-page-setup) |
| Macros / VBA | Not planned | Custom functions cover the calculation use |

### Excel round trip

*File → Export → Excel workbook (.xlsx), all sheets* writes the sheets with their formulas and
formats, as far as the sheet engine can write them. Data validation, conditional formatting, locks, groups,
links, notes, comments, charts, sparklines, pictures, shapes and page setup go into the file too, and come back when it is imported. Choose *Sheets and tables* to add every table as a sheet of its own
(`GET /api/workbooks/{id}/export.xlsx?tables=1`):

- a header row with the column names, then the rows in the grid's order, up to 500,000 cells per
  table and 1,500,000 in all; a larger table keeps its first rows. The export says how many rows it wrote and how many it
  left out, and importing the `.xlsx` file says so again (an `.ods` file does not record it). CSV and Parquet exports have no such limit;
- the table's own sheet holds it. When there are other cells on that sheet, the table goes to a sheet
  called `orders (table)`, and the export says so;
- dates, and dates with times, are dates in the file. Days before March 1900, days after 9999 and times
  of day alone are text; times with a time zone are written in UTC. The export says so;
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
- Charts are real charts in the file: column, stacked column, bar, line, area, scatter, pie,
  doughnut, radar, bubble, stock and combo, with their trendlines, error bars, labels, axes and
  colours. A histogram becomes columns that touch, with formulas that count.
  Other kinds of chart are left out, on export and on import, and a note names each. A chart of
  another program keeps its cells, title, axis limits, legend and plain colours; the names of its
  axes go under the title, and fonts and line styles are lost.
- Charts and rules of hidden sheets are kept. Those of a table's colours are written as conditional
  formatting, its column formats as cell formats and its total row as a row of `SUBTOTAL` formulas;
  they are the table's again when the file is imported here. A note names each rule left out.
- A bubble chart of a table is left out, and a note says so.
- A chart that draws a table reads the table's sheet when the file has one and a formula can give
  its values. Otherwise it shows the values of the export, and a note says so.
- Comments are threads in the file, with their replies and whether they are resolved. Programs
  that do not know threads show them as notes. A cell has one thread there: more threads, and a
  note on the same cell, are joined to it. Imported comments are added by the person who imports,
  with the first author's name in front of the text.
- Column labels, period locks, checks, history and receipts stay in the workbook; they are not in
  the file.
- A hidden sheet `_alephgrid_data` holds lists of allowed values that are too long for a rule, and
  the values of histograms and charts of tables. It is not imported as a sheet. Of a rule for the
  words a text contains, only the length is written; a note names each such rule.
- Locks are written as sheet protection, with what stays allowed and the password if the sheet has one. Which formulas are hidden is not written. The file an editor exports holds every formula.
- Row ids are not exported: a table imported back is a new table with new row ids, so pending
  changesets and history refer to the original table.
- A dynamic array formula spills in Excel 365 and 2021; older versions show one value.
