# Sheet tools

How to use the tools around the cells: rules, locks, groups, clean-up, links, pictures, charts,
connected Tables and files. Each section says what the tool does, where it is, and its limits.
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md) is the full list of features, and
[KEYBOARD.md](KEYBOARD.md) the full list of keys.

⌘ is Ctrl on Windows and Linux. Every tool here is also in the command palette (⇧⌘K). People who can
only view a workbook can use *Trace cells*, *Show formulas* and *Print*; the rest changes the workbook.

## Fields that ask for cells

Write the cells, as in `B2:D9`, or press the button at the end of the field, *Pick on the sheet*.
The dialog steps aside. Drag over the cells, or use the arrow keys and Shift with the arrow keys. Then press
Enter or *Use these cells*. Escape goes back and changes nothing. In a field that takes several ranges, the
range you pick takes the place of the last one.

When a dialog refuses something, the reason is at the field to correct. It goes when you change the field.

## Data validation and dropdowns

Say what cells may hold: a list of values, numbers or whole numbers between two ends, dates
between two days, times between two times, text of a certain length or with certain words in it, or
whatever makes a formula true.

- **Where:** *Data → Data validation…*. Select the cells first.
- **Lists.** Write the values, or name the cells that hold them, on this sheet or another one. A
  cell with a list shows an arrow. Alt+Down opens the list. When all the cells that hold the values are
  deleted, the list offers nothing until you name others.
- **Chips.** *Show values as chips* draws each value of a list as a chip. Choose a color for each
  value, or leave the ones it gets. *Allow several values in a cell* lets you tick more than one;
  the cell holds them as `red, green`.
- **A formula.** Write it for the first cell of the rule, as `=B2>0`. In the other cells it reads the
  cells at the same distance, as a copied formula does. It follows cells that move and sheets that
  are renamed.
- **What happens to other values.** *Reject it* asks you to edit the value again, or to leave the cell as it was. *Warn, and let the person
  decide* asks whether to keep the value. *Show a message, and keep it* keeps the value. *Keep it, and mark the cell* keeps the
  value too. A kept value gets a red corner. You can write the title and the message under *Messages (optional)*.
- **When a cell is selected**, a message beside it can say what to enter.
- **The same rule in several places.** When you change a rule, *Apply to other cells with the same
  settings* changes the others on the sheet too.
- **Find what is wrong.** *Data → Circle values that are not allowed* puts a ring around every value that breaks
  its rule. *Clear circles* takes the rings off. The rings are for you only and are not saved.
- **On a Table** the rule is for a whole column. The kinds are a list, a number between two ends,
  and anything but blank. Other values are always refused.

Limits: a list has at most 500 values. A rule looks at what people and agents enter. Values that
were there before, and results of formulas, are not refused; they get the red corner. Agents and pasted
cells get no question: *Warn* and *Show a message* keep the value and mark it. A rule with a formula covers at
most 500,000 cells. The first 1,000 values that are not allowed are marked.

## AutoSum

- **Where:** the Σ button in the toolbar, or Alt+=. The button's menu has *Sum*, *Average*, *Count
  numbers*, *Max* and *Min*.
- **One cell:** the formula of the numbers above it, or else at its left, opens in the cell with its
  range selected. Enter saves it. Click other cells to total those.
- **Several cells:** each column gets a total, in the empty last row of the selection or in the row
  under it. An empty last column gets the totals of the rows.

A Table has a total row of its own.

## Text of several lines

Alt+Enter (Option+Enter on a Mac) starts a new line in a cell, and the cell wraps. The arrow at the
end of the formula bar, or Ctrl+Shift+U, opens the bar for long text and formulas.

## Times

Type `14:30`, `2:30 pm` or `14:30:15`, with a date before it if you like. The cell holds a time you can
calculate with, shown the way you typed it. To keep the text, start with an apostrophe: `'14:30`.
In a cell whose format counts hours, such as `[h]:mm`, a time may have more than 24 of them: `26:24`.

A date such as `4/1/27` is read month first, as 1 April 2027. In a cell whose date format has the day
first, such as `d/m/yy`, it is read day first, as 4 January. `2027-01-04` is the same date everywhere.
A Table's column of dates reads them the same way: day first if the language of the column (*Column
formats*) shows them so. It refuses text that is no date.

In a cell with the format Text, what you type stays text: `007`, `15%`, `4/1/27`. Only `=` begins a formula.

## Insert and delete cells

- **Where:** *Edit → Insert cells…* and *Delete cells…*, the cell menu, Ctrl+Shift+= and Ctrl+-.
- Choose which way the other cells go, or take the entire row or column. With whole rows or columns
  selected nothing is asked.
- Formulas, names, merged cells, rules, locks, notes, comments and sparklines go along. One undo
  brings all of it back.

Over the rows of a Table the same two items and keys insert and delete whole rows of the Table: as many
as are selected. Nothing is asked.

Merged cells and locked cells are not cut apart: the change is refused, and says why.

## Sort by several levels

- **Where:** the Sort button → *Sort…*, or *Data → Sort…*.
- Each level has a column, what it goes by (values, cell color or text color) and an order. The
  arrows move a level; 64 levels at most.
- *First row has column names* keeps the first row in place. *Case sensitive* puts `a` before `A`.
- The order is named by what the column holds: *A to Z*, *Smallest to largest* or *Oldest to newest*.
- **Quick sorts:** the first items of the Sort button's menu. With one cell selected they sort the rows around it by its column.
- **Lists:** *Days of the week* and *Months* sort in their own order, with full or short names. *New list…* makes one, such as Low, Medium,
  High. It is kept with the workbook.

A Table sorts by the values of its columns, and everyone sees the same order.

## Filter and sort by color

Open the filter of a column. *Cell color*, *Text color* and *Color rule* show the colors it has.
Choose one to show only its rows, or to sort them first or last. In ordinary cells these are the
colors people gave; colors of rules do not count. In a Table they are its color rules. Rules for
repeated values and rules with a formula are not offered, and a rule in the middle of the values
filters but does not sort.

## Find in a selection

Select several cells of a sheet and open the find bar. *Search in* names the selection, and the count,
the preview, *Replace* and *Replace all* keep to it. Choose *This sheet* to search all of it. The server
still reads through the whole sheet to find matches. In a very large selection the bar says *More than* when the
count stopped early; *Replace all* changes every match.

## Find with patterns

In a sheet's find bar, `*?` is on: `*` is any text, `?` is one character, and `~*` is a star. `.*`
reads the text as a regular expression; `$1` in the replacement is its first group. Tables find plain
text.

## Refresh all

*Data → Refresh all* reads every connected Table again, then every table kept from a query, then the
pivot tables. A kept table that was changed by hand is left as it is, and named. One that fails does
not stop the others.

## Checkboxes

- **Where:** select cells, then *Insert → Checkbox*. Empty cells become FALSE. Click a checkbox or
  press Space to change it.
- Formulas read TRUE and FALSE, so `=COUNTIF(A1:A20,TRUE)` counts the ticked ones.
- A cell with a formula that gives TRUE or FALSE shows as a checkbox too, and follows the formula.
- *Insert → Remove checkboxes*, shown when a checkbox is selected, keeps the values.

Limits: 10,000 cells at a time. In a Table, a column of true and false values has checkboxes already.

## Conditional formatting, color scales and bars

Color cells by what is in them.

- **Where:** *Format → Conditional formatting…*.
- **A condition** colors cells that are greater than, less than or equal to a value, contain a text,
  or are empty or not empty.
- **A color scale** colors numbers from one color to another, with an optional middle. The ends are
  the lowest and highest number, or a number, percent or percentile that you give.
- **Bars** draw a bar in each cell, as long as its number.
- **Change a rule:** press it in the list. You can change its range, its condition and its color, or
  remove it.
- **Order:** if two rules overlap, the top one in the list applies. The arrows beside a rule move it up
  and down.

**On a Table's column** the rule belongs to the column and covers every row. It follows the column
when it is renamed. Select a cell of the column first. The list of conditions is longer there: between,
repeated or once in the column, among the highest or lowest (10, or 5%), above or below average, empty,
and a formula over the row, such as `=[@amount]>[@limit]`. A new rule goes to the top of the list.

Limits: a Table takes at most 64 formatting rules. The highest, lowest, average and repeated values are
those of the whole column, also of the rows that a filter hides. An XLSX file carries a Table's
formatting rules. A formula rule that reads more than its own row shows only when the file is imported
here again, and the export says so.

## Locked cells

Lock a whole sheet, with some cells left open, or lock ranges and write the reason.

- **To lock everything but a few cells,** use *Protect sheet* (below).
- **Where:** *Sheet → Lock cells…*, or right-click the cells and choose *Lock cells…*.
- **A lock holds for everyone,** agents and owners too, until it is taken off. Only an owner of the
  space can lock and unlock.
- Widths, hiding and folding still work on a locked sheet. So does the refresh of a connected Table.

Limits: at most 200 locked ranges and 200 open ranges on a sheet. Part of a Table cannot be locked;
lock the whole sheet. Undo does not take a lock off. A sheet with locked cells cannot be deleted. A
lock prevents changes. It does not hide anything; protecting a sheet can hide formulas (below).

## Protect a sheet

Lock a sheet and choose what people may still do there.

- **Where:** *Sheet → Protect sheet…*. Only an owner of the workbook can protect a sheet.
- **Still allowed:** selecting cells, formatting cells, columns and rows, inserting and deleting
  columns and rows, sorting, filtering, and editing charts, pictures, shapes and notes.
- **Cells people can still edit:** select the cells to leave open, then open the dialog and press the
  button that names them, such as *Add B4:B9*. Or type a range: a line under the field says that it stays
  open. Everything else on the sheet is locked. These cells are open to
  everyone who can edit, agents too.
- **Only some people:** on a server with accounts you can choose people by name instead. The list
  holds only people who can open the workbook. An agent gets none of these ranges, also when it acts
  for such a person. A range for some people cannot overlap one that is open to others: remove that
  one first.
- **Typing in a protected cell** shows why it is refused. An owner can press *Allow editing* there: the
  selected cells open and the rest stays protected. If the cells were kept for some people, it first
  says that everyone who can edit, and their agents, will be able to change them. *Unprotect sheet* opens the whole sheet.
- **Hidden formulas:** people who can only view, and their agents, see the value and not the formula.
  The server leaves the formula out of every reply and out of their exports. Editors see it.
  `FORMULATEXT` of such a cell is `#N/A` for everyone.
- **Tables on the sheet:** sorting, filtering and hiding columns need the same permissions there.
- **Unprotect:** an owner can at any time. An editor can with the password, if the sheet has one. A
  viewer never can. *Protect again* in the message puts the protection back, without its password.
  After five wrong passwords an editor waits 15 minutes.
- **The password is not a security boundary.** It is there for files: XLSX keeps it as a salted hash,
  and other spreadsheets ask for it. Whoever has the file can remove it. In Alephgrid, roles decide.
- **Protect the workbook:** *Sheet → Protect workbook…*. While it is on, nobody can add, delete,
  rename, move, hide or show a sheet. Cells can still be changed. Owners only.

Limits: deleting rows or columns, when allowed, also deletes locked cells in them. Not selecting cells
is a help in the browser, not a rule of the server. XLSX files do not carry hidden formulas or the
people of a range.

## Versions

Save the workbook as it is under a name, and go back to it later.

- **Where:** *File → Save a version…* and *File → Versions*. Saving, restoring and deleting need an
  editor. A version is deleted by an owner or by who saved it.
- *Open* shows the version in a new tab. Nobody can change it there. A bar names the version and its
  workbook, with *Restore this version…* and *Open workbook*.
- *Restore…* puts back the sheets and Tables, as one step. Undo takes it back until something else
  changes. Comments, saved queries, locks, checks and the history stay as they are now.
- **What it costs:** each version is a full copy. The dialog says how large one would be now. A
  workbook keeps 20, and they count for the storage limit of the space.

A restore is also refused when it could show agents values that are masked today: a column, Table or
cells were labelled after the version was saved, and renamed or moved in between. The message names the
label. Open the version and copy what you need instead.

Limits: a restore is refused while a sheet has a lock, the workbook's sheets are protected or a period
is locked, and when a Table is connected to a source. Steps made before a restore cannot be undone
after it. What the latest restore replaced stays in the file until the next restore. Versions are
deleted with their workbook.

## Templates

- **Where:** *File → New from template…*, or *From template…* on the home screen.
- Built in: monthly budget, invoice, project tracker, sales pipeline, timesheet, inventory and loan
  schedule. Each is an ordinary workbook with formulas, allowed values, color rules and a chart.
- *File → Save as template…* keeps a full copy of the workbook, with its data. Only you see it. You can
  keep 20.

Limits: a template belongs to the space it was saved from. It counts for its storage and is deleted
with it.

## Group and collapse

Fold rows or columns away and show them again with one click.

- **Where:** *Format → Rows → Group rows* and *Format → Columns → Group columns*, or Alt+Shift+Right. Alt+Shift+Left ungroups.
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
  are in the way, you have to allow writing over them. A part with zeros at its start, such as `014`, stays
  text, and so does every part that lands in a cell with the format Text. Other numbers and dates become
  values.
- **In a Table** the column stays. Calculated columns hold the parts, so rows you add later are
  split too.

Limits: at most 50 columns. It is one undo step.

## Format cells

**Format, Format cells…** (Ctrl+1, or a right click on the cells) sets every format of the selected
cells in one dialog. Apply is one undo step. Only what you change is sent, so cells that differ
keep their differences.

- **Number**: a category with its decimals, separator, currency symbol, negative style or date
  pattern. **Custom** takes a format code. The preview shows the active cell under it, and the codes
  used last are kept in this browser. A code that cannot be read is not applied.
- **Alignment**: across and down, with fill, justify and center across selection; indent, wrap,
  shrink to fit, merge, and an angle from -90 to 90 degrees or stacked text. Rows grow
  when turned, wrapped or larger text needs it.
- **Font**: font, size, color, bold, italic, one or two underlines, strikethrough, superscript and
  subscript. A computer without a font shows the next one like it; the name is kept.
- **Border**: choose a line style and a color, then click the edges of the drawing, or the buttons
  beside it. Click again to take a line off. The toolbar's border menu has both too.
- **Fill**: a color, or none. *More colors…* takes any color; the last ones you used are shown.

On a Table the dialog formats whole columns, with what a column can hold: a number format, bold,
italic, underline, strikethrough, colors, left, center or right, and wrap.

## Cell styles

**Format, Cell styles…** gives the selected cells several formats under one name: headings, a
total, an input, good and bad. **Normal** takes every format off. **New style from selection…** saves
the formats of the active cell with the workbook. Deleting a style leaves the cells as they look.

## Gridlines and headings

**View, Gridlines** and **View, Row and column headings** hide or show them on the open sheet, for
everyone. Both are saved with the workbook and written to XLSX.

## Format painter

Copy how cells look to other cells.

- **Where:** the brush in the toolbar, or *Format → Format painter*.
- Select the cells to copy from, press the brush, then select the cells to paint. With the keyboard,
  select them with the arrows and press Enter.
- Double-click the brush to paint several times. Escape stops.
- It also paints cells of another sheet. Each paint is one undo step.

A Table's column takes the number format, bold, italic, underline, strikethrough, text and fill color
and alignment, for every row. From one Table column to another it paints the color rules too, except
rules that do not suit the column.

Limits: font size, borders and vertical alignment stay behind, because a column cannot hold them.

## Tables

A Table's look belongs to the Table, and each change of it is one undo step.

- **Where:** click the Table's name in the toolbar.
- **Format a column:** select a cell of it and use the toolbar. Bold, italic, underline, colors,
  alignment and the number format go to every row of the column. With *Wrap text* a row grows to show
  its lines, up to five.
- **Total row** adds a row under the grid that stays in view. Click under a column to choose *Sum*,
  *Average*, *Count*, *Min*, *Max* or *None*. It counts the rows that the filter keeps.
- **Banded rows,** **Stronger header** and **Bold first column** change how the whole Table is drawn.
- **Format as table…** (*Format* menu) makes a Table of the selected cells. If anything else is in the same
  columns, or the cells do not start in row 1, the Table gets a sheet of its own and the cells stay. The
  dialog says which of the two it will be. Choose a look there: *Plain*, *Banded*, *Strong header* or
  *Header + bands*.
- **Convert to range…** turns a Table into ordinary cells in the same place, in the order shown.

*Format as table…* and *Convert to range…* are one undo step each. A look other than *Banded* is one more
step; *Undo* in the message takes both back. Undo is refused, and nothing changes,
when someone changed the Table or its cells since. Undo does not bring back a connected Table: its link
to the source is not kept.

Limits: undo keeps up to 64 MB of changed cells for one step; a larger conversion is not undone.
Formulas become the values they show in both. A Table with too many rows for ordinary cells stays a
Table. The total row is not a row of cells: read it with `Table[[#Totals],[column]]`. A Table owns
whole columns, so it is not resized by its corner. Type under the last row to add one, or use *Add
column*.

## Slicers

A slicer is a small panel with the values of one column of a Table. Click a value to show only its
rows.

- **Where:** *Insert → Slicer…*, with a cell of the Table selected.
- Click another value to change to it, or the same one again to show everything. To pick several, press
  *Multi-select* in the panel, or hold ⌘ or Ctrl. *Clear filter* shows all rows again.
- A new slicer goes beside the ones that are there.
- Drag it by its title, and size it by its edges. With the keyboard: arrows move it, Shift and an arrow
  sizes it, Delete removes it. Moving, sizing and deleting are each one undo step.

Limits: a slicer sets the Table's own filter, so everyone sees the same rows. Deleting a slicer leaves
the filter on. It lists 200 values; the column's own filter finds the others. A sheet takes 50 slicers.

## Pivot tables

A pivot table adds up a Table, or a range of cells whose first row names the columns.

1. Select a cell of the Table, or the range. Choose *Insert → Pivot table…*.
2. Choose where it goes: a new sheet, or a cell of a sheet that is there.
3. The panel at the right lists the fields. Tick a field to use it: numbers go to *Values*, others to
   *Rows*. Or drag it to *Rows*, *Columns*, *Values* or *Filters*, or press it for a menu.

To open the panel again, right-click a cell of the pivot table and choose *Pivot table fields…*. Refresh,
move and delete are in the same menu.

Press a field in one of the four places for its settings:

- **Rows and Columns:** sort by label or by a value, and choose which items to keep.
- **Values:** sum, count, average, min, max or distinct count; plain, or as a percent of the grand
  total, the row or the column; a name and a number format. A plain value has the number format of its
  column until you choose another.
- **Filters:** choose the items whose rows count.

*Totals* switches the subtotals, the grand total row and the grand total column on and off.

A slicer of the Table filters its pivot tables too, on every sheet. To count every row in one of them,
clear *Follow the slicers of its table* in the panel. A pick in a slicer is followed at once, whatever
the size of the Table.

A pivot table follows its source. A source of more than 1,000,000 rows is read again only when you
choose *Refresh*, or *Refresh pivot tables* in the command palette; until then the panel and the
formula bar say that it is out of date, with *Refresh* beside it. Every change of the fields or the place is one step to undo. A refresh is not a step: it
changes nothing you decided. A pivot table that reads its own numbers never comes to rest: it keeps
them, marked, and says why beside the formula bar, until its source or the formulas change.
One case is not found yet: when `INDIRECT` or `OFFSET` is on the way and a random number such as `RAND` too,
there is no mark, and the numbers change with every edit. The same goes for data tables.

- **Its cells are read-only.** Typing into them says why. Rows and columns cannot be inserted inside it.
- **It never writes over filled cells.** If there is no room, nothing is written and the message names
  the cell. If a later refresh needs more room, the last result stays and the panel says so.
- **Double-click a value** to see the rows behind it. For a Table this sets the Table's filters;
  *Back to pivot table* in the message puts them back.
- **`=GETPIVOTDATA("amount", A1, "region", "East")`** reads a value that the pivot table shows. `A1` is any
  cell of it. It gives `#REF!` when the value is not shown.

Limits: 100,000 cells and 1,000 columns for a pivot table, 20 on a sheet, and 1,000,000 cells for a range
it reads. A pivot table takes 6 row fields, 4 column fields, 8 values and 8 filters. A Table's own filter
does not change it, unless a slicer lists that column. An Excel file gets its values, not its fields. An agent sees pivot tables but cannot
make or change one, and a pivot table over masked columns is masked for it.

## Links

- **Where:** *Insert → Link…*, or ⌘K. Go to a cell with a link to see a small card with *Open
  link* and *Edit link*. ⌘-click opens it at once.
- Choose what it links to: a web address (`https` or `http`), a place in this workbook (a sheet and
  a cell, or a named range), or an email address. Alephgrid never opens a web address by itself.

Limits: 2,000 characters. Links are for ordinary cells. Links from `HYPERLINK` open too; to change
one, change its formula.

## Notes

A note is a short text on a cell. It travels with Excel files. To talk with others, use a comment.

- **Where:** *Insert → Note…*. A cell with a note has a mark. Go to the cell to read
  the note.

Limits: 2,000 characters in a note, and 5,000 notes on a sheet.

## Pictures

Put a picture over the cells, where you can move and size it, or in one cell, where it takes the
size of the cell.

- **Where:** *Insert → Picture*. You can also drop a file on
  the sheet or paste a picture. *Edit* sets its description, place and width.

Limits: PNG, JPEG, GIF and WebP. A picture has at most 5 MB, a sheet 200 pictures, and a workbook
100 MB. A picture you delete still counts toward the 100 MB, because undo can bring it back.
Pictures come from files; Alephgrid does not fetch one from an address.

## Shapes, text boxes and icons

- **Where:** *Insert → Shape*. The shapes are a rectangle, a rounded
  rectangle, an ellipse, a line, an arrow and a callout.
- Drag a shape to move it, a square to size it, and the round handle to turn it. Shift keeps the
  proportions, or turns in steps of 15°. A line is moved by its ends.
- Double-click a shape to write in it. The bar over it has the fill, the outline and its width, the color of the
  text, *Text* (bold, italic, size, alignment) and *Arrange*.
- *Arrange* brings shapes forward or back, groups them, lines them up, spreads them evenly and makes
  copies. Shift-click selects more than one. A group moves as one; ungroup it to size one of its
  shapes.
- A text box grows with its text.
- *Insert → Shape → Icon…* has icons for status, arrows, people, money and objects.
- A shape stands on a cell and goes along when rows or columns are inserted, deleted or moved.
- With the keyboard: Tab reaches the shapes. See [KEYBOARD.md](KEYBOARD.md#shapes).

Limits: 500 shapes on a sheet, 2,000 characters in one. In an Excel file shapes are drawing shapes,
with their text; icons are left out, and a group becomes single shapes. The export says so.

## Symbols

*Insert → Symbol…* has currency signs, arrows, math, Greek letters, letters with accents and other
marks. Find one by its name. They go into the text of the cell at the caret; *Insert* saves it.

## Comments and people

- **Where:** right-click a cell, *Add comment…*. *Show comments* opens all threads of the sheet.
- On a team server, type `@` and pick a person. You see only people who can open the workbook and
  whom you may see. *Assign* says who a thread is for.
- They find it under *Mentions* on the home page (in *Review*, where the server shows it), and get an
  email when the space sends its notices by
  email. The email does not hold the words of the comment.
- On your own computer there is nobody to tell, so `@name` is plain text.
- People who can only view the workbook read the threads. They cannot reply, resolve or delete.

## Sparklines

A sparkline is a small chart in one cell: a line, bars, or wins and losses.

- **Where:** *Insert → Sparklines…*. Give the numbers and the cells to draw in. Each row of numbers gets
  its own cell. Start from the empty cell beside the numbers, and they are already filled in.
- **By formula:** `=SPARKLINE(B2:F2)` draws a line in its own cell. For the other kinds write
  `=SPARKLINE(B2:F2,{"charttype","column"})` or `"winloss"`. The numbers are one row or one column, on
  any sheet. Fill the formula down to draw one for each row.

A formula draws only when `SPARKLINE` is the whole formula of the cell. Its value is empty text. The
colours are those of the sheet and the scale fits the numbers, so options that set the scale give an
error. When a cell has both, the one from the *Insert* menu is drawn.

Limits: at most 500 numbers for each sparkline, and at most 1,000 of each kind on a sheet. Numbers for
a sparkline from the menu are on the same sheet. A sparkline of a formula is not drawn by other
spreadsheets that open the XLSX file, and it reads a Table by address (`B2:B9`), not by name.

## Charts

Select cells and choose *Insert → Chart*. The types are column, stacked, bar, line, area, scatter,
pie, histogram, combo, bubble, waterfall, funnel, pareto, box and whisker, stock, radar, treemap, sunburst and
gauge. *Edit* opens the Chart panel, which has every setting.

- **Histogram** counts one column of numbers in buckets. Choose the number of buckets or their size,
  or leave both to Alephgrid. On a Table's column the server counts every row.
- **Combo** draws some series as bars and others as lines. Choose for each series in the panel.
- **Right axis.** In combo and line charts, and in column and area charts that are not stacked, a
  series can use the right axis. It has its own ends and unit. If you do not choose, a series of a
  very different size goes there.
- **Bubble** reads a column for across, one for up and one for the size. A first column of words names
  the bubbles, and up to 12 names stand beside them. A line under the title says what the size means.
- **Waterfall** shows each value as a step from the sum so far. In the panel, tick the categories that
  are totals. A last category named "Total" that holds the sum is one by itself.
- **Funnel** shows each value as a share of the first. **Pareto** sorts from the largest down and draws
  the running share.
- **Box** shows the quarters of a column. The whiskers reach the furthest values within one and a half
  times the box, a cross marks the mean, and values further out are dots. Categories that come more
  than once each get a box; otherwise each column does.
- **Stock** reads high, low and close, or open, high, low and close, by the names of the columns, else
  in that order. A rise is hollow and a fall is filled.
- **Treemap and sunburst** read levels from the first columns and values from the next one. An empty
  level is the one above it.
- **Gauge** shows the first number, with a target if you give one.
- **Trendlines** (not on horizontal bars): linear, exponential, logarithmic, polynomial (order 2 to 6), power and moving average.
  They can go on forward and backward, and show their equation and R² in the legend. On categories, the first one
  counts as 1.
- **Error bars:** a fixed value, a percent, standard deviations, the standard error, or sizes read from
  cells.
- **Labels** show the value, category, series or percent, with a position and a number format such as
  `#,##0.0`. A label without room is left out.
- **Also in the panel:** stacking to 100%, smooth lines, markers, a doughnut, gridlines, the place of the
  legend, logarithmic axes, and a colour for each series, or for each slice of a pie.

**Charts of a Table's records.** Select one column of numbers for a histogram or a box chart, two for a
scatter chart, or three for a bubble chart. The server reads every row. Scatter and bubble charts draw
a sample of about 1,000 rows from a larger Table, always the same one and with the ends of each axis,
and the chart says so. Boxes are worked out from every row.

**The menu of a chart** (the dots in its bar, a right-click, or ⇧F10) has:

- *Copy as image*, *Download as PNG* and *Download as SVG*. Viewers have these too.
- *Move to a new sheet*, where the chart fills the sheet, and *Move to another sheet…*. The chart goes
  on reading the same cells.
- *Save as template…* and *Apply template…*. A template keeps the type and the look. It is saved with
  the workbook, so everyone who edits the workbook can use it.

Limits: 60 boxes, 6 levels, 50 templates in a workbook, 40 trendlines in a chart. Trendlines and error
bars are for charts that are not stacked. A logarithmic axis needs values above zero. A histogram has at most 100 buckets. Other charts of cells read at most 1,000 rows and 20
series. One series always stays on the left axis, and a combo chart keeps one series
as bars.

## Goal seek

Find the number that makes a formula give the result you want.

- **Where:** *Data → What-if analysis → Goal seek…*. Name the cell with the formula, the result, and the cell to change.
- Nothing changes until you press *Use this value*. If no number gives the result, the dialog shows
  the nearest one.
- If time is up before the search ends, the dialog says so. There may still be an answer: write a number
  nearer to it in the cell, and try again.

Limits: one cell changes, and it holds a number or is empty. After ten seconds the search tries no
further number. It works in workbooks with at most 500,000 filled cells outside Tables. It refuses a result that
depends on the cell [through a Table](#what-if-tools-and-tables).

### What-if tools and Tables

Goal seek, data tables, scenario reports and the solver try values on a copy of the sheets. What a formula takes
from a Table keeps its present value there. So these tools refuse, or say so in place of a number, when the
result depends on a tried cell through a Table. The tried cell is then a condition or a lookup value of a formula
over the Table, or a calculated column reads it. The results of another data table and the cells of a pivot table
count in the same way: they are numbers that the copy does not work out again.

- `=A1*2+SUM(big[amount])` works: what it takes from the Table does not depend on `A1`.
- `=SUMIFS(big[amount],big[k],">"&A1)` is refused for other values of `A1`. This also goes for a condition that
  stands in a cell of its own, as the message for a formula over too many cells advises.
- Some formulas over small Tables, such as `=SUMPRODUCT((big[k]>A1)*big[amount])`, are worked out with the values of
  the Table, at most 100,000 cells for one formula. Those work. When the Table grows past that, they do not.
- A formula on the way with `INDIRECT` or `OFFSET` is refused when a formula over a Table, a data table or a pivot
  table could be behind it.
- A calculated column counts only when the formula takes that column. Where a formula reads a Table by address, such
  as `big!B2:B100`, and the Table is sorted or filtered, every column counts, because each can decide which rows
  are there.
- In a very large workbook, with more than 300,000 formulas, a result can be refused although it does not depend on
  the cell through a Table, because not every formula is followed. Below that number a plan can have any length.

## Data tables

See what a formula gives for many values of one or two inputs.

- **Lay it out:** for two inputs, write values along the top and down the left side, and the formula in
  the corner between them. For one input, write its values down the left side and one or more formulas
  along the top, one column to the right (or the other way round).
- **Where:** *Data → What-if analysis → Data table…*. Name the range of the table, and the input cell that takes the
  values of the top row, the left column, or both.
- The results follow every change of the values, the formula and what the formula reads. This happens in
  the same step, so one undo takes back both.
- Results cannot be changed one by one. Clear all of them, or use *Remove table*, to end the table.

Limits: the input cells are on the sheet of the table and hold values. A table tries at most 2,500 values
and holds at most 10,000 results; a sheet holds 50 tables. When the tables need more than 1.5 seconds, they
keep their older results and a message offers *Recalculate*. A data table is not made when its formulas depend on
an input cell [through a Table](#what-if-tools-and-tables). When that begins later, the results stay as they were
and are marked, with every cell that is made from them, also through a formula over a Table or a pivot table.
The list under *Data table…* gives the reason. *Recalculate* does not help then. The table
follows again when the formulas allow it. `NOW` and `RAND` alone do not start a new calculation of a table.
A formula with `INDIRECT` or `OFFSET` can read any cell, so its table is worked out again with every change. A
table whose formula reads the table's own results, also through a pivot table, never comes to rest: it keeps its
results, marked, until the formulas change. This is not found when the formula reaches them through `INDIRECT` or
`OFFSET` and a random number such as `RAND` is on the way: then there is no mark, and the results change with
every edit. The other way round, a table can be held back although it could follow, because `INDIRECT` and `OFFSET`
do not say which cell they read: a data table beside a pivot table whose source also uses one of them keeps its
results, marked, and so does a pivot table over a random number that is read through `INDIRECT`. An XLSX file gets
the results as values.

## Scenarios

Keep named sets of values for some cells, and compare what they lead to.

- **Where:** *Data → What-if analysis → Scenarios…*. *Add scenario…* takes a name, the changing cells and a value for
  each. *Show* writes the values into the cells, as one step.
- *Report…* makes a new sheet with the changing cells and the result cells you name, under every scenario
  and as they are now, in the number formats of the cells. The report is a record; it does not change later.
- Scenarios are saved with the workbook and move with their cells.

Limits: a changing cell holds a value, not a formula, and is on the sheet of the scenario. XLSX files carry
scenarios of up to 32 cells each. Where a result depends on a changed cell
[through a Table](#what-if-tools-and-tables), the report says `not worked out` and why.

## Solver

Find values for several cells that make a formula as large or as small as possible, or equal to a number,
within limits.

- **Where:** *Data → What-if analysis → Solver…*. Name the target cell, the changing cells and the limits. A limit
  compares cells with a number or with other cells, or asks for whole numbers, or for 0 or 1.
- *Solve* folds the form into one line and shows its progress. *Stop* ends it with the best answer so far.
  *Edit* opens the form again.
- When no values meet the limits, the form stays open: change a limit and press *Solve again*.
- Nothing changes until you press *Keep solution*. *Keep original values* closes the dialog.

What it can solve:

- **Linear models**, where every formula is a sum of the changing cells times fixed numbers: the answer is
  the best one, or the solver says that there is none. Up to 200 changing cells. Whole numbers are found by
  trying branches; with many of them the time can run out first, and the solver then says so.
- **Other models:** a search from the present values. It finds a good answer near them, not always the best
  one, and it cannot prove that no better one exists. Other starting values can lead to another answer. Up
  to 50 changing cells. Formulas that jump, such as `IF` and `ROUND`, are hard for it.

The solver refuses a target, or a cell of a limit, that depends on a changing cell
[through a Table](#what-if-tools-and-tables).

Limits: 500 single limits, 60 seconds, one run at a time in a workbook. All cells of the model are on one
sheet. Models are not saved with
the workbook.

## Forecast sheet

Continue a series of dates and values.

- **Where:** *Data → What-if analysis → Forecast sheet…*. Name the dates, the values, how many steps to go on and the
  confidence. The season is found by itself, or you set its length.
- A new sheet gets the known values, the forecast, a lower and an upper bound, and a line chart
  with the space between the bounds as a band. Plain numbers get one decimal more than the known values. The
  forecast cells are formulas with `FORECAST.ETS`, so you can change them.

Limits: at least three values, in equal steps such as days, weeks or months, sorted by date. Known and
expected rows together are at most 999. The bounds are an estimate, not a promise.

## Subtotals

Add a total under each group of rows, and a grand total.

- **Where:** *Data → Subtotals…*. Choose the column whose changes make the groups, the function, and the
  columns to total. *Sort by this column first* brings equal values together.
- The rows of each group fold with the buttons at the left. The totals use `SUBTOTAL`, so the grand total
  does not count them twice.
- *Remove subtotals* in the same dialog takes the totals and groups away.

Limits: ordinary cells, not Tables (they have a total row and *Summarize*). At most 499 groups.

## Consolidate

Combine several ranges, on one or more sheets, into one.

- **Where:** *Data → Consolidate…*. Name the ranges, the function and the place of the result.
- With labels in the top row or the left column, cells are matched by those names. Without, by position.
- *Keep the result linked* writes formulas that follow the ranges. Otherwise the result is values.
- Cells in the way are kept unless you choose *Replace what is in the way*.

## Advanced filter

Filter rows by conditions that stand in cells.

- **Conditions:** write column names in a row and conditions under them, such as `Oslo`, `>100` or `<>0`. All
  conditions in one row must hold. Another row is another way to pass. A formula that gives true or
  false, written for the first row, works too, under a name that is no column.
- **Where:** *Data → Advanced filter…*. Hide the other rows, or copy the rows that pass to another place.
  Column names written at that place choose the columns to copy.
- *Unique rows only* leaves repeated rows out. *Clear filter* ends the filter.

Limits: a filter in place hides whole rows, so it does not run on a sheet with a Table. The filter does not
run again by itself when cells change. A formula among the conditions cannot read a Table: put it in a column
of the range and name that column in the criteria.

## Flash fill

Fill a column by example.

- Type one or two results next to your data, go to the cell below, and press Ctrl+E (or *Data → Flash
  fill*). The other results show in italics with a dashed edge. *Fill* writes them; *Dismiss* does not.
- It can take parts of texts by position or separator, join columns with text between, change capitals, and
  write numbers and dates in another way.
- It works by fixed rules inside the app. No text is sent anywhere.

Limits: the results are values and do not follow later changes. Cells that the pattern does not fit stay
empty, and the message counts them. Check the preview: one example can fit more than one pattern, and a
second one settles it.

## Show formulas and trace cells

- **Show formulas:** *View → Show formulas*, or Ctrl+`. Cells show their formulas instead of values. Only
  your window changes.
- **Trace cells:** *Formulas → Trace cells*. A panel lists what the active cell reads and which formulas read
  it, on all sheets. Choose an entry to go there.

Limits: the trace goes one step each way. It does not follow `INDIRECT` and `OFFSET`. It lists at most
1,000 formulas that read a cell.

## Split panes, windows and R1C1

These change what you see, not the workbook. Other people do not see them.

- **Split.** *View → Split → Split into four panes* splits the sheet above and left of the active cell. *Split
  left and right* and *Split top and bottom* make two panes. Each pane scrolls apart. Drag a bar to move
  it. Double-click it, or press Delete on it, to remove it. Arrow keys move a bar that has the focus.
  A sheet has a split or frozen rows and columns, not both: while it is split, the frozen ones scroll,
  and freezing removes the split.
- **Zoom to selection** makes the selected cells as large as fits, from 50% to 200%.
- **Full screen** hides the menus and tools. The formula bar and the tabs stay. Escape returns.
- **New window** opens the same workbook and sheet again. A change in one window shows in the other.
  **View side by side** opens it on the right half of the screen. You move the first window yourself,
  because a page cannot.
- **R1C1 references** shows columns by number and formulas as `RC[-1]*2`, where `RC[-1]` is the cell to
  the left. You also type formulas this way, and addresses in the name box.

Limits: charts, pictures, shapes and slicers show in the pane you work in. A split stays in this
browser and is not written to an Excel file. In R1C1, F4 does not change a reference, and panels such
as *Evaluate formula* write addresses with letters.

## References across sheets

`=SUM(Jan:Dec!B2)` adds cell B2 of every sheet from the tab *Jan* to the tab *Dec*. Write the names in
quotes when they have spaces: `=SUM('Q 1:Q 4'!B2)`.

- **Which functions.** SUM, AVERAGE, COUNT, COUNTA, MAX, MIN, PRODUCT, MEDIAN, the STDEV and VAR
  families, LARGE, SMALL, AND, OR, TEXTJOIN and others that take a list of values. Functions that look
  something up in one range give `#VALUE!`.
- **The tabs decide.** A sheet moved between the two ends counts, and one moved out does not. When an end
  is renamed, the formula follows. When an end is deleted, the next sheet inside becomes the end.

Limits: the cells of a Table's columns cannot be read this way. A defined name cannot hold such a
reference.

## Calculation options

Formulas follow every change. For a heavy workbook you can calculate by hand.

- **Where:** *Formulas → Calculation options…*. The options are the workbook's: everyone has them. They are
  written to an Excel file, and read from one that is imported into an empty workbook.
- **Manual.** Formulas keep their results. A formula you write gets a result at once, from what the other
  cells hold. The status bar says *Results may be out of date* until someone calculates. *Calculate now*
  (F9) does all sheets, *Calculate sheet* (Shift+F9) the open one.
- **Formulas over Tables.** Both commands also work these out again from the rows, whatever result was
  kept before. Over a large Table a cell shows its earlier result, marked as waiting, until the new one is
  there. When you calculate by hand, the formulas that read it follow then, also through other Tables,
  and are marked as waiting until that. This goes on after the workbook was closed. *Calculate sheet*
  does so for the formulas of that sheet only. Edits made while a cell still waits are worked out with it.
  Some calculations never come to rest, for example when a Table reads a cell with `RAND()` and a total of
  that Table is on a sheet. By hand, such a calculation stops after a few rounds. The cells keep the results
  they have, and the status bar goes on saying *Results may be out of date*.
- **Circular references.** A formula that reads its own result is an error. *Calculate them in rounds*
  allows it: the rounds stop when no result changes by the number you set, or after the most rounds.

Limits: formulas of Tables and calculated columns always follow their data. A circular reference
through an array stays an error. Undo does not take back these options or a calculation. When you
calculate by hand, a change of a Table updates the formulas over it, but a formula that only reads their
results stays out of date until the next *Calculate now*.

## Links to other workbooks

Some files have formulas that read other files. Alephgrid never opens those. The cells keep the last
values the file had, as ordinary values.

- **Where:** *Formulas → Links to other workbooks…* lists each workbook, the cells that read it, their
  formulas and their values. Press a cell to go to it.
- **Break links** forgets where the values came from. The values stay. It is one undo step.
- A cell you write over leaves the list.

Limits: only the name of the other file is kept, not its folder. At most 20,000 cells of a sheet are
kept in the list. An exported file has the values, not the links.

## Evaluate a formula

See how a formula comes to its result, one part at a time.

- **Where:** *Formulas → Evaluate formula*, or the menu of a cell. It starts with the active cell.
- *Next* and *Back* go through the parts in the order they are worked out. The current part is
  underlined, and the parts before it stand there as their values.
- Every step is in the list below. Choose one to go to it.

Limits: nothing in the workbook changes. It works in workbooks with at most 500,000 filled cells
outside Tables. A formula that reads a Table shows only its result.

## Possible mistakes

A hollow corner at the top left marks a cell that may be wrong:

- its formula gives an error;
- it holds a number stored as text;
- its formula differs from the same formula on both sides;
- its formula leaves out numbers right next to the range it reads.

A subtotal or total is not compared with formulas of another kind beside it, and other totals do not count as left out.

Select the cell and press the button beside it. The card says what is wrong and offers the fix, if
there is one. **Ignore** takes the mark off, until the cell holds something else.

- *Formulas → Possible mistakes* lists all of them in the sheet.
- *Formulas → Mark possible mistakes* turns the marks on or off.

Limits: what you ignore is kept in your browser, not in the workbook. Table records are not checked.

## Watch cells

Keep the value of some cells in view while you work elsewhere.

- **Where:** *Formulas → Watch cells*, or *Watch this cell* in the menu of a cell.
- The panel says when a value changed. Choose a cell to go there.

Limits: at most 50 ordinary cells. The list is kept in your browser. A watched place stays where it
is when rows or columns move.

## Go to special

Find cells by what they are: blank cells, formulas, typed values, errors, cells with rules or notes,
visible cells only, the block around the active cell, or the cells one formula fills.

- **Where:** *Edit → Go to special…*. With several cells selected it looks only in them.
- The found cells are outlined. *Next* and *Previous* select one block after the other.
- For blanks, formulas, typed values and errors you can write one value in all of them, or clear them.

Limits: the grid selects one block at a time, so a format applies to the current block only.

## Connected Tables

A Table from a database or another service is connected to its source. It is read-only: you can
sort, filter, add calculated columns and use it in formulas, but not type in it. The source's
name is at the right of the formula bar. Click it for all that follows.

### Refresh

- **Refresh now** reads the source at once. You can cancel it.
- **A schedule** reads it every 15 minutes, every hour, every 6 hours, or daily at a time you choose.

A refresh is not an undo step: it takes the rows as the source has them now.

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

## Print and page setup

See the pages of a sheet before you print them, and set how they look.

- **Where:** *File → Print…* or ⌘P. The pages are on the left, the settings on the right. *Print*
  opens the print dialog of your browser. To make a PDF, choose *Save as PDF* there.
- **What to print:** the current sheet, the selection, the print area, or all sheets.
- **Settings:** paper (A4, A3, Letter, Legal), orientation, margins, scale (100%, fit to page width,
  fit to one page, or a percent), gridlines, row numbers and column letters, first rows and columns
  on every page, centering, page order, and a header and a footer with three parts each. A part can
  hold text, the page number, the page count, the date, and the names of the sheet and the workbook.
  Choose a ready header or footer from the list, or *Custom* to fill in the three parts. Rows and columns
  to repeat are written as `1`, `1:2`, `A` or `A:B`.
- **Print area:** *File → Set print area* keeps the selected cells as what is printed. *File → Clear
  print area* prints the whole sheet again.
- **Page breaks:** *Insert → Page break* has breaks above the row and left of the column: they start a new page
  at the active cell. The same item takes the break out again.
- **Page-break preview:** *View → Page-break preview* draws where pages end over the sheet. Dashed
  lines are where a page is full. Solid lines are breaks you set.
- **What is on the pages:** the cells as the sheet shows them, with charts and pictures. Hidden rows
  and columns are left out. Wrapped text gets as many lines as it needs, unless you set the height
  of its row. A Table prints the rows its filter shows, and its total row
  after the last of them. Pages with nothing on them are left out, except in a print area or a selection. Pages are
  light in the dark theme too.
- **The settings stay with the sheet.** *Print* and *Save settings* keep them as one undo step. They
  are written to an Excel file and read from one. People who can only view the workbook can print,
  and their settings are not kept.

Limits: at most 50,000 rows, 500,000 cells and 5,000 pages at once. Above that, select the cells you
need and print the selection. In the print dialog, leave the margins at *Default* and the scale at 100%.

## Files: Excel and OpenDocument

- **Where:** *File → Export → Excel workbook (.xlsx), all sheets* and *OpenDocument (.ods), all
  sheets*. Both files can also be imported.
- **An Excel file** keeps formulas, formats, allowed values, color rules, locks, groups, links, notes,
  comments, charts, sparklines, pictures and page setup. Some kinds of chart have no equal in the
  file; a note names them. A picture in a cell comes back as a picture over the cells.
  [Excel round trip](SPREADSHEET_FEATURES.md#excel-round-trip) has the details.
- **An OpenDocument file** keeps values, formulas, formats, widths, borders, merged cells, links, notes,
  frozen panes, groups and color rules. It leaves out allowed values, locks, charts, comments,
  sparklines, pictures and page setup.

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
