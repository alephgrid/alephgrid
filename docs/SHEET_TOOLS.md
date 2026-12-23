# Sheet tools

How to use the tools around the cells: rules, locks, groups, clean-up, links, pictures, charts,
connected Tables and files. Each section says what the tool does, where it is, and its limits.
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md) is the full list of features, and
[KEYBOARD.md](KEYBOARD.md) the full list of keys.

⌘ is Ctrl on Windows and Linux. Every tool here is also in the command palette (⌘K). People who can
only view a workbook can use *Trace cells* and *Show formulas*; the rest changes the workbook.

## Allowed values and dropdowns

Say what cells may hold: a list of values, numbers or whole numbers between two ends, dates
between two days, or text of a certain length or with certain words in it.

- **Where:** *Data → Allowed values…*. Select the cells first.
- **Lists.** Write the values, or name the cells that hold them, on this sheet or another one. A
  cell with a list shows an arrow. Alt+Down opens the list.
- **What happens to other values.** *Refuse it* leaves the cell as it was and says why. *Accept it
  and mark the cell* keeps the value and puts a red corner on it. You can write the message.
- **On a Table** the rule is for a whole column. The kinds are a list, a number between two ends,
  and anything but blank. Other values are always refused.

Limits: a list has at most 500 values. A rule looks at what people and agents enter. Values that
were there before, and results of formulas, are not refused; they get the red corner.

## Color rules, color scales and bars

Color cells by what is in them.

- **Where:** *Format → Color rules…*.
- **A condition** colors cells that are greater than, less than or equal to a value, contain a text,
  or are empty or not empty.
- **A color scale** colors numbers from one color to another, with an optional middle. The ends are
  the lowest and highest number, or a number, percent or percentile that you give.
- **Bars** draw a bar in each cell, as long as its number.

Limits: color rules are for ordinary cells, not for a Table's columns.

## Locked cells

Lock a whole sheet, with some cells left open, or lock ranges and write the reason.

- **Where:** *Sheet → Locked cells…*, or right-click the cells and choose *Lock cells…*.
- **A lock holds for everyone,** agents and owners too, until it is taken off. Only an owner of the
  space can lock and unlock.
- Widths, hiding and folding still work on a locked sheet. So does the refresh of a connected Table.

Limits: at most 200 locked ranges and 200 open ranges on a sheet. Part of a Table cannot be locked;
lock the whole sheet. Undo does not take a lock off. A sheet with locked cells cannot be deleted. A
lock prevents changes. It does not hide anything.

## Group and collapse

Fold rows or columns away and show them again with one click.

- **Where:** *View → Group rows* and *Group columns*, or Alt+Shift+Right. Alt+Shift+Left ungroups.
- Alt+Shift+Up folds the group at the active cell, and Alt+Shift+Down shows it. The buttons beside
  the headers do the same. The numbered buttons show all groups to that level.

Limits: groups go 7 deep. A sheet has at most 500 groups of rows and 500 of columns. Two groups may
be inside one another, but may not overlap in part.

## Remove duplicates

Keep the first of each repeated row and delete the later ones.

- **Where:** *Data → Remove duplicates…*. In a Table it works on all of its rows. In ordinary cells it
  works on the selection, or on the filled cells around the active one.
- Choose the columns that make two rows the same. The dialog says how many rows will go.
- In ordinary cells the rows below move up. Cells outside the selection stay where they are.

Limits: values must match exactly, so `Oslo` and `oslo` differ. A formula counts by the value it
shows. At most 1,000,000 ordinary cells at a time. It is one undo step.

## Split text to columns

Split one column of text at a comma, semicolon, space, bar, hyphen or your own text, or after a
number of characters.

- **Where:** *Data → Split text to columns…*. The dialog shows the first rows as they will be.
- **In ordinary cells** the first part stays in place, and the others go to the right. If filled cells
  are in the way, you have to allow writing over them.
- **In a Table** the column stays. Calculated columns hold the parts, so rows you add later are
  split too.

Limits: at most 50 columns. It is one undo step.

## Format painter

Copy how cells look to other cells.

- **Where:** the brush in the toolbar, or *Format → Format painter*.
- Select the cells to copy from, press the brush, then select the cells to paint. With the keyboard,
  select them with the arrows and press Enter.
- Double-click the brush to paint several times. Escape stops.
- It also paints cells of another sheet. Each paint is one undo step.

Limits: a Table's columns take only the number format, for every row.

## Links

- **Where:** *Insert → Link…*, or ⌘⇧K. Go to a cell with a link to see a small card with *Open
  link* and *Edit link*. ⌘-click opens it at once.
- A link goes to a web page (`https`, `http`), an email address (`mailto:`), or a place in the
  workbook, written as `#Sheet2!A1`.

Limits: 2,000 characters. Links are for ordinary cells. Links from `HYPERLINK` open too; to change
one, change its formula.

## Notes

A note is a short text on a cell. It travels with Excel files. To talk with others, use a comment.

- **Where:** *Insert → Note on the cell…*. A cell with a note has a mark. Go to the cell to read
  the note.

Limits: 2,000 characters in a note, and 5,000 notes on a sheet.

## Pictures

Put a picture over the cells, where you can move and size it, or in one cell, where it takes the
size of the cell.

- **Where:** *Insert → Picture over the cells…* and *Picture in the cell…*. You can also drop a file on
  the sheet or paste a picture. *Edit* sets its description, place and width.

Limits: PNG, JPEG, GIF and WebP. A picture has at most 5 MB, a sheet 200 pictures, and a workbook
100 MB. A picture you delete still counts toward the 100 MB, because undo can bring it back.
Pictures come from files; Alephgrid does not fetch one from an address.

## Sparklines

A sparkline is a small chart in one cell: a line, bars, or wins and losses.

- **Where:** *Insert → Sparklines…*. Give the numbers and the cells to draw in. Each row of numbers gets
  its own cell.

Limits: the numbers are on the same sheet, at most 500 for each sparkline. A sheet has at most 1,000.

## Charts

Select cells and choose *Insert → Chart*. The types are column, stacked, bar, line, area, scatter,
pie, histogram and mixed.

- **Histogram** counts one column of numbers in buckets. Choose the number of buckets or their size,
  or leave both to Alephgrid. On a Table's column the server counts every row.
- **Mixed** draws some series as bars and others as lines. Choose for each series in the panel.
- **Right axis.** In mixed and line charts, and in column and area charts that are not stacked, a
  series can use the right axis. It has its own ends and unit. If you do not choose, a series of a
  very different size goes there.

Limits: a histogram has at most 100 buckets. Other charts of cells read at most 1,000 rows and 20
series. One series always stays on the left axis, and a mixed chart keeps one series
as bars.

## Goal seek

Find the number that makes a formula give the result you want.

- **Where:** *Data → Goal seek…*. Name the cell with the formula, the result, and the cell to change.
- Nothing changes until you press *Use this value*. If no number gives the result, the dialog shows
  the nearest one.

Limits: one cell changes, and it holds a number or is empty. The search takes at most ten seconds,
and works in workbooks with at most 500,000 filled cells outside Tables. It does not work through a
Table's calculated column that lies between the two cells.

## Show formulas and trace cells

- **Show formulas:** *View → Show formulas*, or Ctrl+`. Cells show their formulas instead of values. Only
  your window changes.
- **Trace cells:** *View → Trace cells*. A panel lists what the active cell reads and which formulas read
  it, on all sheets. Choose an entry to go there.

Limits: the trace goes one step each way. It does not follow `INDIRECT` and `OFFSET`. It lists at most
1,000 formulas that read a cell.

## Connected Tables

A Table from a database or another service is connected to its source. It is read-only: you can
sort, filter, add calculated columns and use it in formulas, but not type in it. The source's
name is at the right of the formula bar. Click it for all that follows.

### Refresh

- **Refresh now** reads the source at once. You can cancel it.
- **A schedule** reads it every 15 minutes, every hour, every 6 hours, or daily at a time you choose.

Limits: schedules run only while the server runs, and at most two at a time. A schedule runs as the
person who set it, and pauses when that person loses access. A refresh that fails is tried again
later, with longer waits. [OPERATIONS.md](OPERATIONS.md#linked-postgres-tables) has the details.

### Change values

There are two ways.

- **Make an editable copy.** The copy is an ordinary Table. It is no longer connected.
- **Turn on write-back…** An owner can do this once for the Table. The source then takes changes,
  but only when a person sends them.

With write-back on, type as usual. What you change is marked and waits in the workbook. Formulas,
sorts, filters and agents still see the source's values.

**Review and send** lists the changed cells, the new rows and the deleted rows. *Send* writes all of
them in one transaction, or none. Where the space has an approval rule, another person may have to
approve first. *Discard* drops what waits.

**Conflicts.** If a row changed at the source since you typed, nothing is sent. The list shows your
value and theirs. Choose *Keep mine* or *Use theirs* for each, then send.

Limits:

- At most 50,000 cells can wait in one Table.
- The source needs a primary key. Views, queries, S3 files, and MySQL,
  MariaDB, Redshift and ADBC sources cannot be written.
- You cannot edit the key of a row. Delete the row and add a new one.
- New rows go at the end of the Table.
- Only typing, adding rows and deleting rows can wait. Other changes to the Table are refused.
- Agents cannot change a connected Table's waiting edits and cannot send them.

## Files: Excel and OpenDocument

- **Where:** *File → Export Excel workbook (.xlsx), all sheets* and *Export OpenDocument (.ods), all
  sheets*. Both files can also be imported.
- **An Excel file** keeps formulas, formats, allowed values, color rules, locks, groups, links, notes,
  sparklines and pictures. Charts and comments stay in the workbook. A picture in a cell comes back
  as a picture over the cells.
  [Excel round trip](SPREADSHEET_FEATURES.md#excel-round-trip) has the details.
- **An OpenDocument file** keeps values, formulas, formats, widths, merged cells, links and notes. It
  leaves out rules, locks, groups, charts, sparklines, pictures, borders and frozen panes.

Limits: files with a password are refused. A lock becomes sheet protection without a password in an
Excel file, so anyone can take it off there.

## Agents

An agent you connect works in the same workbook. The Agent panel shows what it does, and asks you
where it needs you.

- **Small changes apply at once** when they only add things and can be undone as one step. On a
  server for a team, an owner of the space has to allow this first.
- **Everything else waits for a person.** Deletions always wait. The panel shows what would change
  before you decide.
- **Undo** takes back an agent's step like your own. **Stop** ends what the agent is doing and refuses
  its changes until someone presses *Resume*.
- An agent cannot set rules, locks or groups. A lock holds for it too.

[MCP.md](MCP.md) lists the agent's tools and the exact limits.
