# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version may change
the storage format; such versions migrate workbooks on open and keep the old file (see
docs/OPERATIONS.md, Upgrades). Only the latest release receives fixes.

## Unreleased

### Read before upgrading

- **Do not go on using a workbook in 0.7.0 after this version has opened it.** 0.7.0 refuses to undo a deletion of
  rows or columns made here when a formula over a Table lost a cell or the edge of a range with it. It says "sheets
  were added, removed or moved since", which is not the reason. Undo it in this version.
  0.7.0 still undoes deleted cells (*Shift up*, *Shift left*). A formula over a Table that read one of them then keeps
  `#REF!`, and `IFERROR` can hide that behind a number.
  A list of allowed values whose cells were deleted here keeps 0.7.0 from saving any rule of that sheet, and an
  Excel file that 0.7.0 makes of it offers two other cells.

### Changed

- **The import of a Parquet or Arrow file can use every thread.** The rows take their ids from the file's own row
  numbers, and the Table is the same as before. This also holds for the first read of a linked Table. One thread does
  the work, as before, when the file has one row group, when the row groups are large for the memory limit, or when a
  column of the file is named `file_row_number`. The step that reads an Arrow file first still uses one thread.
  An import that runs out of memory with every thread is tried once more with one. The first read of a linked Table
  and an agent's import from a data lake are not tried again: they are refused.
  Measured is the step that makes the Table, the middle of three runs. On a laptop with 8 cores and 8 GB, in a
  development build: 2 million rows of 7 columns took 0.43 s before and 0.10 s now with 8 threads, and 0.50 s and
  0.16 s with 4. On a large machine, in the database's own command line and not in Alephgrid: 100 million rows took
  129 s before, 38 s with 4 threads and 22 s with 8. A file with very many columns gains less, or nothing when the
  memory limit is small. With very small row groups as well, it can take a little longer than before: about 2 s more
  in an import of 17 to 18 s, for 1,000 columns in 200 row groups of 2,048 rows.
- **Exporting a big Table no longer sorts it when its rows lie in the right order already.** Such an export needs no
  temporary disk space for a sort. It can still use some when memory is short. The file holds the same rows in the
  same order as before. This is for downloads of a Table without a sort or filter, and for publishing a Table to a
  lake. Each export checks the order first. It still sorts if rows were inserted between others, if a delete between
  others was undone, or if the Table has a lookup or a formula that reads other rows.
  Measured on a laptop with 8 cores and 8 GB, in a development build. With 2 million rows, the middle of six runs,
  Parquet took 0.10 s both ways, and CSV 0.26 s in place of 0.41 s. The check took 0.02 s. With little memory the gain
  is larger. A Table of 800,000 rows of long text, with 256 MiB for the database and two threads, took about two
  thirds of the time, as Parquet and as CSV. With 192 MiB the export with the sort failed in 7 of 20 runs, and the one
  without it in none of 20.
  With 1 billion rows only the database alone was timed, not Alephgrid: from its own command line, in a slightly newer
  version with its own default settings, on a large machine (16 processors, 100 GB of memory for it). Parquet took
  100 s and about 53 GB of memory, in place of 342 s and more than 90 GB. CSV took 174 s, and failed each time with the
  sort. A simpler form of the check took 4 s and 2 GB there. The one in this version was not timed at that size.

### Fixed

- **A CSV file for spreadsheet applications holds the rows in the right order** (#490). In an export of more than
  122,880 rows with a text column (`csv_excel`), blocks of rows could change places, with or without a sort. The
  rows themselves were right. Other formats were not affected.
- **A file or query with a column named `_rf_id` keeps its row order.** The Table was ordered by the values of that
  column, or the import was refused when they were text. A Table that was made this way before keeps its order;
  import the file again to get the right one.
- **Stopping one read could stop another person's read.** When somebody cancelled a query, closed the page or
  ran out of time, another read of the same workbook could stop with it. Key figures then came back without a
  value, evidence for a change was shown as not checked, or an agent's tool call failed for no reason. Now
  only the read that was meant stops. The same could happen to a change that the server made itself, such as
  storing results of functions, and is fixed too. All reads now wait in one line. So opening, sorting or
  filtering a Table, a query, an export, totals and find no longer start while the workbook is being copied,
  its key figures or the evidence of a change are worked out, or missing function results are searched for.
  They wait until that has ended. Opening the workbook does not wait for it. An agent that lists its workbooks
  still gets the others when one is too busy to answer. When 192 requests of people, or 192 reads of agents,
  wait in the whole server, the next one is told to try again shortly.
- **What-if tools no longer show numbers that did not follow the value they stand for** (#443). Goal seek, data
  tables, scenario reports and the solver try values on a copy of the sheets. There, what a formula takes from a
  Table kept its present value. So a result that depends on the tried cell through a Table was wrong, with no mark.
  Now goal seek, the solver and a new data table refuse such a result and name the cell. A scenario report says
  `not worked out` and why. A data table that you already have keeps its numbers, marked as out of date, and the list of
  data tables gives the reason. This version also marks such data tables of earlier versions when you open the workbook.
  The same goes for results of another data table and for the cells of a pivot table. A formula over a Table and a
  pivot table that go by a marked result of a data table are marked now too, and so is what reads them. The
  advanced filter refuses a criteria formula that reads a Table: it compared with an error or with empty cells.
- **Goal seek says when its time was up.** After ten seconds it stops. It then said *No answer was found*, as if
  there were none, which a slow computer or a large workbook could bring about. Now it says that there may be one.
- **Data tables and pivot tables that read each other follow in one change, however many there are** (#446). A pivot
  table over the results of a data table showed the numbers from before the last change, with no mark, until
  something else changed. So did the later ones in a row of more than four pivot tables.
- **A data table follows every cell that its formula goes by.** It kept old numbers, with no mark, when the cell stood
  beside a total over a Table, as `D2` in `=SUM(big[amount])*D2`, or was reached with `INDIRECT` or `OFFSET`. A data
  table with one of these two functions on the way is now worked out again with every change.
- **A pivot table over a Table follows when the Table changes twice in one step.** A calculated column can read a cell
  that goes by another pivot table or a data table. Then the pivot table kept an old total, with no mark. This was
  wrong in 0.7.0 and before as well.
- **A data table or pivot table that reads its own numbers is marked as out of date.** Its numbers grew
  with every change, with no mark. It follows again when the formulas allow it.
- **A SQL function or query that needs something Alephgrid does not have says so.** It told you to install an
  extension of the database, which nobody can do here.
- **A deleted sheet that you bring back with Undo has its formulas again** (#450). Formulas over Tables
  that read a cell of their own sheet came back as `#REF!`, even when you pressed Undo at once, and the
  address was lost. The same happened when you deleted rows, columns or cells that such a formula reads, or
  pasted a cell over one, also in calculated columns. Now each formula comes back as it was, with its result.
  This is so after Redo and another Undo, and when the workbook was closed in between. Web addresses on the
  cells of a deleted sheet come back too.
  - What an earlier version deleted comes back with the `#REF!` that the formulas have by then: those of a deleted
    sheet, and those that read deleted rows, columns or cells.
  - When an earlier version deleted the first or last row or column of a range that a formula over a Table reads,
    the formula kept its address and showed an error, and Undo put it on other cells. Now Undo is refused, also
    when the formula was moved since. The message names the cell and says how to get both back.
  - When you delete the first or last row or column of a range that a formula over a Table reads, the range gets
    shorter, and Undo makes it whole again. Before, the formula kept the old address and could show a wrong
    number later, with no mark. (#454)
  - Undo of the step that added a sheet is refused when formulas over Tables on other sheets read that sheet,
    as deleting it is. The message names them.
- **Undo no longer brings back a formula that reads other cells than before** (#433). This happened when rows,
  columns or cells moved between a change and its Undo, or when a sheet was renamed or replaced: the formula
  came back with its old address and showed a wrong number with no mark. It could happen with the formulas of
  a deleted sheet, with a calculated column that was deleted, changed or made values, and with named ranges.
  Now Undo is refused then and changes nothing. The message names the sheet and the later change, for example:
  "rows, columns or cells of “Report” were moved since (“insert rows”), and formulas on “Calc” read them".
  Undo that change first. This holds for steps that were made in earlier versions as well, with one exception
  that is named below.
  - The same wrong number appeared when you deleted a sheet, gave another one its name, and undid both. The
    formulas that had read the deleted sheet read the other one from then on. Now they wait for the deleted
    sheet again, and read it when it is back. If one of them was changed since, Undo of the new name is refused.
  - When a deleted sheet cannot come back because another one has its name, the message names the step to undo
    first. If you rename the other sheet by hand instead, formulas that say this name go on reading that sheet.
    The sheet does not come back either when another one had its name since, was deleted too, and formulas may
    have read that one or were entered for it.
  - **Steps of earlier versions say less.** They do not say which formulas named a sheet before it got its name,
    or which formulas over a Table read a cell before another one was pasted over it. This version looks for
    that in the other undo steps, and refuses when they do not tell. The exception: a formula named a sheet that
    was never there, or that was deleted more than 200 steps ago, and then an earlier version gave another sheet
    that name. If you undo that here, the formula goes on reading the other sheet.
  - A deleted sheet comes back also when the tab on its left was deleted since.
- **Undo and Redo work on hidden sheets** (#435). A change of a Table on a hidden sheet could not be undone:
  the answer was "unknown sheet 0". Now Undo and Redo do the same there as on a sheet that is shown, and refuse
  the same with the same words. Hiding or showing a sheet stands in the way only of an earlier hide or show of
  that sheet. A sheet that Redo brings back is hidden or shown as it was before.
  - An editor could change what is kept beside the cells of a locked sheet, such as its notes, rules and
    charts, while that sheet was hidden. Now the lock holds for hidden sheets as well.
  - In a workbook with a lock on any sheet, typing into a cell that a Table on a hidden sheet reads was refused
    with "unknown sheet". So were other changes of that Table. Now they go through.
- **A sheet that you moved goes back with Undo.** Undo was refused when you had typed the first formula over a
  Table in the workbook since, and then no earlier change could be undone either.
- **A change made while the server closes an unused workbook is saved** (#439). The server closes a workbook
  that was not used for a while, or when it needs room for another one. A change made at that moment could be
  lost, after 30 seconds on a team server and after 60 minutes on your own computer, and the panel still said
  "Everything is saved". Now the page opens the workbook again by itself and saves the change. If somebody
  else changed the cell of a value you typed meanwhile, the page says so and offers *Overwrite*. If the page
  cannot connect for 90 seconds (60 minutes on your own computer), also because the computer slept, it says
  "Not saved" and what was lost, and the panel no longer says that everything is saved. With nothing to save,
  the workbook stays closed until you use it, as before.
  - What you typed in a cell and did not finish stays there. The panel says that it is not saved yet, and after
    *Open again* you go on in the same cell. Before, it could be lost, and the panel said "Everything is
    saved".
  - A formula that was still being checked when the connection was lost, for any reason, is now checked again
    when the page is connected, and then saved. One that cannot be read is not saved: it is back in its cell,
    with the reason. Before, a message appeared and the formula was gone.
  - An entry that comes back to you to be corrected remembers what its cell showed when you typed it, and
    where the cell was. If somebody else changed the cell since, the page asks before it replaces that. If rows
    or columns were moved since, a note says so. Before, the corrected entry could replace their value or land
    in another row, also when the connection was never lost.
- **What waited behind a lost change no longer replaces what somebody else entered** (#449).
  A change that cannot be sent in time is lost, as before. But what you did after it was still done: a fill
  copied the cell without your value over what somebody else had entered meanwhile, a row was deleted together
  with their new value, and Undo took back an older step. Then the page said "Saved". Now a fill, a paste of
  copied cells, a format, rows and columns that you put in or delete, a change of the sheets, Undo and Redo are
  lost together with the change before them. Values that you typed are still saved, unless somebody else
  changed their cells. A value that you typed into the cell of the lost one, or after an Undo that was lost, is
  not saved at once: a note gives it back to you, and you can enter it again.
  - The message, the status and the panel name everything that was lost. The page says "Not saved" until
    something is saved that you changed after the loss.
  - Rows and columns that you put in or delete wait until the values that you typed before are saved. Before,
    such a value could land in another row.
- **A command is for what you saw when you gave it** (#456). While a menu was open, or while an entry made
  before was still being saved, somebody else could put in, delete or move rows or columns. *Delete row*,
  *Clear contents*, *Insert row above*, *Delete column* and other commands then changed what had come to that
  place. A record that somebody else had just added could be deleted in place of the one you chose. Now the page
  remembers what was there when you pressed the key or opened the menu. Records of a Table are found wherever they
  are by then. When ordinary cells were moved meanwhile, nothing is changed, and the page says so.
  - A paste of cells that you cut could move other cells, when rows or columns of the sheet had been moved since.
    Now the page asks you to cut them again. *Cut* after a copy that did not succeed no longer moves the cells of
    the copy before it.
- **What the page has not read yet is not replaced without a question** (#458). After you open a sheet or go to
  a far cell, its cells are "loading" for a moment. What you typed, pasted or filled there at once replaced
  whatever the cells held, also what somebody else had just entered, and *Delete* cleared it. Now the page knows
  what it read last in each cell. If somebody else changed the cell since, or if it is not empty and was never
  on your screen, nothing is changed. The page says so and offers *Overwrite*. It does not ask about a value that
  you entered there yourself. It does ask when your own sort, *Remove duplicates* or the Undo of a paste brought
  something into the cell that you have not seen there.
  - When several values that you typed in a row cannot be saved, the page asks about the first one. The others
    are kept in a note, and you can enter them again. So is the value of a question that you do not answer, when
    another message takes its place or after 16 seconds. Before, all these values were lost. *Close* gives the
    value up. If you leave the workbook while the question is there, the page asks first.
  - The question goes when you enter something else in its cell. Before, it stayed, and *Overwrite* then put the
    older value over the newer one.
  - *Undo* and *Redo* that you press while a typed value, *Delete*, a paste or a fill is still being saved are for
    that change. When it is refused, they do nothing and say so. They do not take back something older.
  - After *Overwrite* the keyboard is in the cells again. Before, what you typed next went nowhere.
- **Names follow their cells** (#453). When you insert or delete rows or columns, a named cell or range now
  moves with its cells, as formulas do. It stayed where it was, so a formula with the name read other cells,
  with no mark.
- **A range gets shorter when you delete the row or column at its edge** (#454). `=SUM(B2:B4)` becomes
  `=SUM(B2:B3)`. It became `=SUM(#REF!:B3)`. This is so in formulas, in names, in rules by formula and in
  formulas over Tables. A range becomes `#REF!` only when all its cells are gone.
- **Undo of a deleted row or column brings back the formulas that read it** (#455). They kept `#REF!`, or a range
  that was too short. Names, and formulas that fill several cells, come back too. This is so after Redo and
  another Undo, and when the workbook was closed in between. Redo of inserted rows does the same for formulas
  that were written in them since.
  - Undo is refused when somebody changed one of these formulas or names since, and the message names it. It is
    also refused when a sheet that they read got another name, or when rows, columns or cells were moved on such
    a sheet or on the one with the formula. Then the message names that change: undo it first. What was typed is
    never replaced.
  - What an earlier version deleted comes back with the `#REF!` that the formulas have by then. Such an Undo is
    refused when somebody wrote a name since, or a formula if the sheet holds a Table.
- **A formula that reads records of a Table by address keeps reading them** when you insert or delete ordinary
  rows beside the Table. `=SUM(goods!A2:A3)` became `=SUM(goods!A3:A4)`, though the records had not moved.
  The same holds for a name, and for a list of allowed values that is read from a Table.
- **A list of allowed values offers nothing when its cells are deleted.** It offered what stood in their place
  afterwards.
- **Comments go along when a Table gets a column.** The cells beside the Table moved to the right, and their
  comments stayed behind.

### Faster

- **The first page of a large Table with deleted or inserted rows comes sooner.** To find a row by its place,
  Alephgrid needs to know how many rows stand before each part of the Table. It sorted the whole Table for that. Now
  it counts. Windows that ask for the same Table at once share one count. Adding rows at the end, and
  editing a cell or deleting rows that are named by their record, no longer need it. An edit that names rows by
  their place, as an agent's does, still does.
  Measured on a laptop with 8 cores and 8 GB, in a development build, with one row deleted from the middle of the
  Table and no place known yet. The middle of five runs, before and now:

  | Rows | First page | Edit of a cell | One row added at the end |
  |---|---|---|---|
  | 2 million | 21 ms, 8 ms | 36 ms, 20 ms | 38 ms, 23 ms |
  | 20 million | 132 ms, 32 ms | 147 ms, 22 ms | 150 ms, 32 ms |
  | 50 million | 322 ms, 65 ms | 400 ms, 25 ms | 373 ms, 41 ms |

  The memory it takes was not measured there. An early form of the database statement behind it was also timed on a
  large machine with 16 processors, with the database alone and not in Alephgrid. 100 million rows took 980 ms
  before and 230 ms now. 1 billion rows took 8.93 s and 26.7 GB before, and 2.20 s and 2.3 GB now.
  Later pages are not faster than before.
- **Find, and the places of many records, are faster in large Tables.** To mark what an agent changed, to show the row
  numbers of records in a sorted Table, and to show the rows that *Remove duplicates* would take away, Alephgrid asks
  where up to 200 records stand. In a Table with deleted or inserted rows it asked the database once for each record.
  Now it asks once for all of them. *Find* numbered all rows of a Table that is not sorted or filtered, and no longer
  does. Measured on a laptop with 8 cores and 8 GB, in a development build, with one row deleted from the middle:

  | What | Rows | Before | Now |
  |---|---|---|---|
  | Places of 200 records beside each other | 2 million | 131 ms | 7 ms |
  | Places of 200 records all over the Table | 2 million | 138 ms | 21 ms |
  | Places of 200 records beside each other | 50 million | 139 ms | 4 ms |
  | Places of 200 records all over the Table | 50 million | 282 ms | 257 ms |
  | Find, with the hit near the start | 20 million | 1,008 ms | 34 ms |
  | Find, with the hit near the end | 20 million | 1,214 ms | 674 ms |
  | Find, with the number of matches | 20 million | 1,919 ms | 740 ms |

  So there is hardly a gain for records all over a very large Table. There is none for a single record, and none for
  *Ctrl* and an arrow key, which also counts fewer rows now.

### Known issues

- A chart, a key figure and a link to a place keep their old addresses when rows or columns come or go. A key figure
  and a link also keep the old name of a sheet that gets another one. Names and formulas follow now, these do not
  yet. (#463, #464, #465)
- A data table or pivot table that reads its own results through `INDIRECT` or `OFFSET`, with a random number such
  as `RAND` on the way, is not marked, and its numbers change with every edit. (#476)
- A data table or pivot table with `INDIRECT` or `OFFSET` on the way can keep older numbers, marked as out of date,
  although it could follow: a data table beside a pivot table whose source also uses one of them, and a pivot table
  over a random number that is read through `INDIRECT`. (#478)
- When somebody else sorts ordinary cells while you have a menu open, the page does not notice it. *Delete row*
  then deletes the row that stands in that place now. (#481)
- A paste, a fill or a move of cells replaces what somebody else enters in its cells at the same moment, without a
  question. Undo brings it back. (#482)
- *Remove duplicates*, *Split text to columns* and *Group rows* go by the place that you had selected. When somebody
  else puts in, deletes or moves rows or columns before they are done, they change the cells, or group the rows,
  that stand there now. (#473)
- After a value is refused, the status can say "Saved" for a moment, until the message about it is there. (#483)
- After you sort ordinary cells or press Undo, rows far down show their old values for a moment. What you type there
  is not saved at once. The page asks, and says that somebody else changed the cell, although you did. What you
  paste there replaces the value without a question. Undo brings it back. (#485)
- *Undo* takes back an older change when you press it right after you entered a column name that is refused, or a
  formula beside a Table, also one without a mistake. (#495)
- When you enter a formula with a mistake, press Undo and type at once, what you type goes into the formula, which is
  open again in its cell. (#496)
- In 0.7.0 or 0.6.0 you deleted a sheet with a formula that reads a range of another sheet and a Table, and then gave
  that other sheet the name of the deleted one. Undo of both here brings back the name, and refuses to bring back the
  deleted sheet, as nothing in the file tells which of the two sheets the formula read. (#504)
- In 0.7.0 or 0.6.0 you deleted the first or last row or column of a range that a formula over a Table reads, and the
  formula shows an error. It can show a number again without Undo, from the cells that stand at the old address now,
  with no mark: for example when the Table changes, when the sheet gets another name, or when the formula or its sheet
  is deleted and comes back with Undo. Enter the formula again. (#454)
- In 0.7.0 or 0.6.0 you deleted a sheet with a formula over a Table that reads a cell of another sheet, and then deleted
  rows of that other sheet or put some in. When another formula over a Table reads a cell of that sheet too, Undo here
  does not bring the deleted sheet back: "cells that formulas over Tables read were moved since (“delete rows”); nothing
  was changed". There is no way around that after the upgrade. Undo it in the earlier version before you upgrade, and
  check the formulas there. (#507)

## 0.7.1-rc.1 - 2027-01-02

### Read before upgrading

- **Back up first.** The storage format of workbooks stays at 14, so no copy is made at the first open. To go
  back to 0.7.0 or earlier, restore that backup.
- **Do not work on a workbook in 0.7.0 or earlier after this version has opened it.** Earlier versions do not
  follow Tables on a hidden sheet. A total there can keep an old number with no mark, and 0.6.0 can damage the
  formulas. Where this version shows `#REF!` because the cell cannot be told, an earlier version can show a
  wrong number again. A change made there can also cost a formula over a Table on a hidden sheet the address of
  a cell it reads. Back in this version it shows `#REF!`, and you have to enter that address again.
- **If a package manager installed Alephgrid, look where your workbooks are.** If there is an `alephgrid-data` in
  the folder that holds the program, stop Alephgrid and move it to your home folder before you upgrade. The
  package manager can delete it with the program. If your home folder has an `alephgrid-data` already, leave that
  one there. Move the one beside the program to another place, and start Alephgrid with `--data-dir`. Do not mix
  the two.

- **Some formulas on sheets may have lost brackets, and this version cannot bring them back.** See the first
  entry under Fixed. A workbook from 0.7.0 or earlier opens with the numbers it showed. But if the brackets are
  gone from the file, the next change works out the formula without them, and the number can change.
  **Look for these formulas** on your sheets, also in workbooks that were made from an imported file:
  - a percent sign after a reference or a function that follows an operator, such as `=A1+B1%`, if you
    meant `=(A1+B1)%`. The same with `-`, `*`, `/`, `^`, `&` and comparisons.
  - `&` and a comparison together, such as `=A1&B1=C1`, if you meant `=A1&(B1=C1)`.
  - two comparisons, such as `=A1<B1=C1`, if you meant `=A1<(B1=C1)`.
  - `&` together with `+`, `-`, `*` or `/`, such as `=A1+B1&C1`, if you meant `=A1+(B1&C1)`.
  - **in a workbook where cells were cut and pasted before**, on any sheet: also brackets after a minus, beside
    `^`, and around a sum that is joined with `+` or `-`. Examples are `=10-A1-B1`, if you meant `=10-(A1-B1)`,
    and `=A1+B1^2`, if you meant `=(A1+B1)^2`. These already show the wrong number.

  If brackets are missing, type the formula again. It then keeps them. If the cut is still among the steps, Undo
  brings them back too. Then cut again. Do not use Redo: it brings back the formulas without brackets.
- **After you undo a step that was made before the upgrade, check the formulas it brings back.** An earlier
  version may have recorded them without their brackets, and Undo then brings them back that way. For example,
  `=(A1+B1)%` can come back as `=A1+B1%` and show 2.03 in place of 0.05. Type such a formula again. Steps that
  you make in this version are not concerned.
- **Some formulas may read the wrong cell, if you cut a block and pasted it over a part of its old place**, for
  example one row or one column further. See the third entry under Fixed. This version cannot tell which
  formulas these are. Look at the formulas in such a block, and correct the addresses that went too far.

### What behaves differently

- **New workbooks are no longer kept in a folder that a package manager deletes.** On Windows, a double-click on
  the program starts it in the program's own folder, and its workbooks were kept there. A package manager can
  delete that folder with the program, and every workbook in it. Now Alephgrid notices when it is started in a
  folder of Scoop, winget, Homebrew, npm or a Python package manager such as uv or pipx. New workbooks then go to
  `alephgrid-data` in your home folder, and Alephgrid says so. An `alephgrid-data` beside the program stays in
  use, with a warning. Everywhere else nothing changes, also for a zip that you unpacked yourself
  ([more](docs/OPERATIONS.md#where-workbooks-are-kept)).
- **`alephgrid receipts export` reads `ALEPHGRID_DATA_DIR`**, as the server does. `--data-dir` still wins.
- **The terminal is quieter on your own computer.** It no longer prints lines such as `allocation ready` for
  every workbook. Warnings stay. To see all lines again, set `RUST_LOG=alephgrid=info`. Nothing changes on a
  server with accounts.
- **`docker-compose.yml` in the repository now opens port 7878 to the same computer only.** Before, every
  computer on the network could reach it, without HTTPS. If yours is used from other computers, put HTTPS in
  front of it, as [deploy/team](deploy/team/compose.yaml) does. If you move to deploy/team, you start with new,
  empty volumes, and must [restore a backup](docs/OPERATIONS.md#restore) there.

### Security

- **Release files and the Docker image are signed.** With one `cosign` command you can check that this
  project's builds on CircleCI made an archive, the Windows zip, the list of checksums or the image
  ([how](docs/OPERATIONS.md#check-who-built-a-download)). This does not remove the warnings that macOS and
  Windows show for a file from a browser.

### Fixed

- **A formula on a sheet keeps its brackets** (#457). In 0.7.0 and earlier, some brackets were left out when a
  sheet was saved, and the formula then meant something else. With 2 in A1 and 3 in B1, `=(A1+B1)%` showed 0.05.
  After a sheet was added it showed 2.03. The same happened after a restart and a change, after a row or a
  column was put in, and in an exported or imported file. Nothing marked the wrong number. Two formulas that
  differed only by such brackets could also show the same result at once. Concerned were a percent sign after
  brackets, a comparison in brackets beside `&` or another comparison, and `&` in brackets beside `+`, `-`, `*`
  or `/`. Now what is saved is read as the same formula. Brackets that change no number, as in `=A1+(B1+C1)`,
  stay too.
- **Cutting and pasting a cell no longer changes formulas that do not read it** (#459). In 0.7.0 and earlier it
  took brackets out of formulas on every sheet of the workbook. `=10-(A1-B1)` became `=10-A1-B1` and went from
  11 to 5, and `=(A1+B1)^2` became `=A1+B1^2`. Nothing marked it. Now a cut changes only the addresses of the
  cells that moved. Undo of such a cut, if it is still among the steps, brings the formulas back.
- **A block that is cut and pasted over a part of its old place keeps its formulas right** (#460). In 0.7.0 and
  earlier, an address in the block could move twice. With `=F1*100` in H1, F1:H1 cut and pasted one column to the
  right gave `=H1*100` and not `=G1*100`. That showed a wrong number with no mark, or `#CIRC!`. Now each address
  moves once.
- **A formula over a Table that fills several cells stays as it is when a cell is cut and pasted** (#451). It
  showed `#ERROR!`. So did formulas with a list in braces, such as `=SUM({1,2,3})`.
- **Hiding works again for every sheet: formulas on a hidden sheet are calculated like all others** (#393).
  The refusals of 0.7.0 are gone, also those of Undo and Redo. In 0.7.0 and earlier, a formula over
  a Table was not worked out again while its sheet was hidden. A cell on another sheet that showed the
  result kept the earlier number, with no mark, and an agent was told that the number was exact. Now
  hiding a sheet changes only what you see. The same is corrected for formulas that read a Table by address
  when that Table's sheet is hidden, for pivot tables and data tables on a hidden sheet, and for exported
  files, where such a result was `#REF!`. A change of a Table that a pivot table on a hidden sheet reads
  was refused. Now it goes through.
  - **If you hid a sheet in 0.6.0 or earlier, read this.** Hiding a sheet could damage the formulas on it,
    and formulas elsewhere that read it. So could a change of cells made in 0.7.0 while such a sheet was still
    hidden. This version checks such a workbook when you open it, and checks what comes back when you undo a
    restore. You do not have to show the sheet. Results that were left behind are
    marked as waiting and then worked out, also in data tables and in formulas that you typed while the sheet
    of the Table was hidden. Where the earlier version replaced a reference by `#REF!`, the reference comes
    back if the file still says which cell it was. If it does not, the formula keeps `#REF!`, and its cell and
    every cell that reads it show that error. The same happens when a formula reads a cell by an address that
    may be out of date, because cells moved while the sheet was hidden. **Show your hidden sheets and look for
    `#REF!`**, in calculated columns too, and enter those references again.
  - **A sheet that 0.7.0 refused to show** is checked in the same way, the first time this version opens the
    workbook. 0.7.0 did not show it, but changes made in 0.7.0 could still damage its formulas, as in 0.6.0.
    Afterwards you can show it. Its formulas have their right numbers, or `#REF!` where a cell cannot be told.
  - A hidden sheet that comes with an imported `.xlsx` or `.ods` file follows its Tables too. So the import
    no longer says that it does not.
  - **Some workbooks can hold a wrong number that no program can find.** This is so if you hid a sheet in
    0.6.0 or earlier, then inserted, deleted or moved rows, columns or cells on any sheet, in that version
    or in 0.7.0, and then showed the hidden sheet again before this version. The formulas on it can read the
    wrong cell since then, and they look like any other formula. This version corrects to `#REF!` what the
    undo steps still show. It cannot do so when the hiding or the move is no longer among the last 200 steps,
    when a version was restored since, or when the steps leave open whether the formula was entered again
    after the move. It also cannot do so when the sheet came hidden in a file you imported, because no step
    says that it was hidden. A copy of such a formula has the
    same fault, also on a sheet that was never hidden: a cell you copied, or a sheet you duplicated.
    **Check by hand:** on every sheet that was once hidden or came hidden in a file, and in cells and sheets
    copied from one, open each formula over a Table that also reads single cells, such as
    `=COUNTIFS(sales[region],Report!B1)`, and see that each address is the cell you mean. If one is not,
    enter it again.
  - **Undo and Redo of a change made in 0.7.0 or earlier** give a data table its right results. Such a change
    could leave the data table out, when its sheet was hidden, and undoing it brought old results back with no
    mark. A data table that takes too long to follow a change now has the waiting mark on its results, and on
    every cell that reads them, until you choose *Recalculate* on the sheet of the data table. If that sheet is
    hidden, show it first. Rows of Tables that read such a cell are marked for agents too. In a workbook with
    more than 300,000 formulas only the results themselves are marked, not what reads them.
  - **Data tables that read each other** are worked out until nothing changes. Before, a chain of four or more
    could keep an old result with no mark. Data tables that read each other in a circle have no right result.
    Those that do not fit what they read have the waiting mark.
  - A data table that reads a total has the waiting mark while the total waits for its new result.
  - A circle of formulas that went through a hidden sheet was accepted before. Now its cell shows `#CIRC!`
    and says why. The workbook takes all other changes, and the circle ends when you change one of its cells.
    New circles are refused, as before.
  - A formula over a Table that holds `#REF!` could stop a change with an internal error, or count 0. Now it
    shows `#REF!`, also when the error is inside `IFERROR`, and it stops no change.
  - A list of allowed values that is kept on a hidden sheet offers its values again.
  - While a cell waits for its new result, cells and rows of Tables that read it through a hidden sheet are
    marked too, and an agent is told so. (#395)
  - A column that a formula on a hidden sheet reads can no longer be deleted, as with a visible sheet.

### Known issues

The known issues of 0.7.0 below are still open, except those under "Hidden sheets" that are not repeated here.

- If you hid a sheet in 0.6.0 or earlier, moved cells and then showed it again, check its formulas over Tables,
  and formulas copied from them to other sheets, by hand. See "Some workbooks can hold a wrong number" above.
  (#393)
- A change to a Table whose own sheet is hidden cannot be undone while it is hidden. Undo answers "unknown
  sheet 0". Showing the sheet is itself a step, so Undo would first hide it again. (#435)

## 0.7.0 - 2026-12-31

### Read before upgrading

- **Back up first.** The storage format of workbooks stays at 14, so no copy is made at the first open. To
  go back to 0.6.0, restore that backup. Do not go on using a workbook in 0.6.0 after this version has
  opened it: totals that 0.6.0 then saves wrong can stay wrong with no mark.

### Security

- **The install script closes the settings file on Linux** (#249). `/etc/alephgrid/alephgrid.env` can hold
  secrets, and every user of the server could read it. Now only root can. Run the script again to close
  an existing file. If other people use that server, change the secrets that were in it.
- **The install script no longer trusts a settings file that somebody else could have written** (#314).
  When you ran it again on Linux, it made the folders named in `/etc/alephgrid/alephgrid.env` and changed
  their owner and mode as root, before it checked the file. Now it stops, and changes nothing, when the
  file does not belong to root or other users can write to it, or when it is a link into a folder that
  others than root can change. This is so only if somebody changed it by hand. Then read the file, correct
  what is not yours, and do what the message says. Look also at the owner and mode of the folders that
  were named in it. When it keeps your settings, the script also leaves the owner and mode of data and
  backup folders that exist, and warns when one belongs to another user than the service. It writes the
  settings through a temporary file whose name cannot be prepared by others.

### Fixed

- **A sheet that formulas over Tables need can no longer be hidden, for now** (#393). While a sheet is
  hidden, a formula over a Table on it does not follow the Table: a cell elsewhere that shows the total keeps
  an old number, with no mark. Hiding could also damage such formulas. So Alephgrid now refuses to hide a
  sheet that has a formula over a Table, a pivot table over a Table, or a data table that depends on one, and
  a sheet whose cells such a formula or a column of a Table reads. All other sheets are hidden as before.
  Undo of showing such a sheet is refused too, and the steps before it cannot be undone then. The next
  version calculates hidden sheets, and hiding will work for all of them.
  - **If a workbook already has such a hidden sheet, show it.** Its totals then follow their Tables again.
    Until you do, they are old, and so is every cell that reads them. Nothing marks them. Once shown, the
    sheet stays visible to everyone who can open the workbook until the next version, and Undo stops there.
  - **Some of these sheets cannot be shown in this version.** The message says that an earlier
    version may have damaged the formulas. This is so when a formula over a Table on the sheet also reads a
    single cell, or has `#REF!` in it, even if you caused the `#REF!` yourself. Two rare reasons are a range in
    such a formula that was not followed, and a formula that cannot be read. Leave the sheet as it is: the
    next version checks it and repairs what it can. Do not use numbers that come from it. If you need them
    now, enter the formulas again on a visible sheet. Before, showing some of these sheets ended in an
    internal error.
  - **Do not type a formula that reads a hidden sheet, or a Table on one.** It can show a wrong number.
  - **If you hid a sheet in 0.6.0 or earlier, moved cells and then showed it again,** check its formulas over
    Tables by hand: the addresses in them can be those of other cells.
  - An imported `.xlsx` or `.ods` file can have a hidden sheet with formulas over a Table. The import now
    says so and names the sheet.
- **A copy made while a change was running could be incomplete or empty** (#166). This could happen to a
  duplicated workbook, a named version and a backup, scheduled backups too, in 0.6.0 and earlier.
  The change could also report "commit failed" although it was saved. A copy is now complete before
  anything uses it, and a change that runs meanwhile does not touch it. Open the duplicates and versions
  that matter to you, and make a new backup. `alephgrid backup verify DIR --deep` finds such a copy in
  an old backup. The check without `--deep` does not.
- Two copies of one workbook that start in the same millisecond no longer fail.
- **Running the install script again keeps your settings on Linux** (#248). It wrote the settings file new
  from the options of that run, and lines added by hand were lost. Now it changes only the settings you
  name with an option, and says which.
- **Upgrading with the install script restarts the service on Linux** (#251). A service that was already
  running kept the old version until someone restarted it by hand.
- **The log says why a sign-in behind an HTTPS proxy is refused** (#250). Without `--public-url`, or with
  `http://` in it, people saw only "Requests from other sites are refused". The log now has a warning
  with the address that came, the addresses the server accepts, and the option. A refused host name
  gets one too. The message in the browser points to the log and names no address.
- **A total over a filtered Table is right after an edit made under another filter** (#281). A sheet
  formula over a Table could show a wrong total, with no warning: after a cell was changed while another
  filter or sort was on, or none, going back to the first filter showed its earlier total moved by that
  change, or not moved when it should have been (201 where the rows add up to 200). Now each total goes
  by its own rows, and is read again when that cannot be told.
- **After one cell edit, the totals your formulas show are updated without reading the Table again**
  (#278). With 100 `SUMIFS` that depend on an input cell, totals of earlier inputs could take their
  places, and with more than 150 formulas the rest was always read again. On a Table of 20 million rows
  that took about two seconds after every edit. This is for sums, counts and averages of whole columns.
  `MIN`, `MAX`, lookups, ranges of some rows and totals of calculated columns are still read again.
- The same holds for Tables with capital letters in their names. Their totals were read again after every
  edit.
- **Totals follow a row that left the filter but is still shown.** Such a row stays in the grid until the
  filter is set again or the workbook is opened again. A change of its amount did not reach the totals, and
  after the filter was set again a total could still count the row.
- **A total is right after a very large number is corrected** (#285). Next to a number such as
  5,000,000,000,000,000 the last digits of a total are lost. After that number was changed to 50, a total
  could show 1285 for 1284.56. Now a total that may have lost digits is added up from the rows again.
- **A total of a column that looks up another Table follows a change in that Table and back** (#286). When
  a Table's column looks up a Table whose own columns read the first one, directly or through more Tables,
  an edit could leave the total at its earlier value.
- **Totals go by the rows the grid shows, also when the grid is built again** (#287). A row that left the
  filter stays in the grid until the filter is set again. It also went when the Table was not looked at for
  a while, when the workbook was opened again, or when a calculated column of a large Table was worked out
  again, and the totals still counted it. Now an idle grid keeps such rows while a formula reads them by
  address. In the other two cases they go, and those formulas are marked as waiting until they are worked
  out again. One case is left: a row that leaves the filter while the grid is being built (#324).
- **Looking at a Table during a change no longer makes the next open calculate again** (#308). When a
  sorted or filtered Table was read while a change was saved, the workbook noted that its totals could be
  out of date, although no row had moved. The next open then worked the formulas over that Table out once
  more, with the same results, and changed the file. This could happen at the second open after an upgrade
  from 0.6.0. Now a read at that moment makes no difference to the note.
- **Totals that 0.6.0 or earlier saved wrong are put right once.** The first open of a file last changed by
  an earlier version works out every formula over a Table again, from the rows, except those on hidden
  sheets (#393). They are marked as waiting until then. Later opens calculate nothing new. A formula that
  reads the wrong cell is not put right, because it is worked out from that cell again: see the hidden
  sheets (#393) and the deleted sheets (#433) under Known issues. This is not done again when a file that
  this version has opened is changed by an earlier version and then opened here. A total left wrong that way
  has no mark and stays wrong until a value in the column it adds up is changed, or until someone chooses
  *Calculate now*. A total by address is also put right when the filter is cleared, or changed to another
  one and back. Opening the file again, waiting, changing another column or a plain cell and setting the
  same filter again do not put it right.
- **Calculate now works formulas over Tables out again from the rows** (#290). So it puts a wrong total
  right, except on a hidden sheet (#393) and in a formula that reads the wrong cell. Each *Calculate now* is
  one revision and one line in the history, "Calculated the sheets". A result an agent read before it is
  reported as out of date when it is checked afterwards, as after any change.
- **An edit made right after *Calculate now* can be undone** (#290). In 0.6.0 Undo refused it. A file that
  already holds such an edit is put right the first time someone uses Undo in it or changes it.
- **A total read while its new result is stored has the waiting mark or the new value** (#309). For a
  moment a person or an agent could get the earlier total, and the cells that read it, with no mark, and an
  agent's read called itself exact. The next read was right. 0.6.0 has this fault. Such a read now waits
  until the result is stored.
- One edit adjusts at most about 1,000 totals while others wait to write. The cells of the rest are marked
  as waiting, and are worked out in the background. A change reads each formula's text once, so an edit
  beside thousands of formulas takes less time.
- **A time with an offset from UTC keeps its moment.** `2027-01-04T14:30:00+05:30` is stored as
  09:00:00, its UTC time, when it is typed into a Table's column of dates with times, or written
  there by an agent as a cell or in an added row. Before, the offset was dropped and 14:30:00 was
  stored. An offset that cannot be read is refused. `GMT`, `UT` and `Etc/UTC` mean UTC, as `UTC` and
  `Z` do; midnight with one of these names, `2027-01-04 00:00 UTC`, can now be typed into a column of
  days and is that day. **SQL changes** (`UPDATE ... SET moment = '2027-01-04T14:30:00+05:30'`) **still drop the
  offset for now.** Values that are already stored are not repaired (#162).
- **A filter reads a date as a cell does.** `4/1/27` in a filter on a Table's date column is 1 April
  2027, or 4 January where the column is shown day first. Before, it was a day in the year 4. **A
  saved filter on such text now selects the rows of the intended day.** So do the charts, reports,
  pivot tables and formulas that go by it, and they follow when the column's language changes.
  Formulas and pivot tables that 0.6.0 saved are worked out again when the workbook is opened. Until
  then they are marked as out of date, and so stays a pivot table over more than a million rows
  until someone refreshes it. This is done again each time 0.6.0 changed the file in between, so a
  total by address over a Table with such a filter does not stay wrong as described above. Text that
  begins with a year of four digits is read as before (#163).
- **An offset in a filter counts.** `moment equals 2027-01-04T14:30:00+05:30` now means 09:00:00
  UTC. It no longer matches cells where an earlier version stored 14:30:00 without the offset
  (#163).
- **A new filter of a Table or a view on text that is no date is refused**, with the words that refuse
  it in a cell: `13/1/27` in a column shown month first, or a time with a named zone such as
  `Asia/Kolkata`. Filters in reports and charts, and an agent's read of a Table with masked columns,
  are not refused yet: with such text they can come back empty without a message. A filter that a Table
  or a saved view already has still opens, and a download with such a filter has the same rows. With
  `not equals` it keeps every row, the blank ones too.
  With `equals` and the four that ask for less or more it keeps none, so the download is empty, where
  an earlier version could read `13/1/27` as a day in the year 13 (#163).
- **A cell with the format Text keeps what is typed or pasted** (#145). `007` became 7, `15%` became 0.15,
  `4/1/27` became a date, and long numbers lost digits. They now stay as they are, and so do `TRUE` and
  phone numbers that begin with `+`. Text that begins with `=` is still a formula, and a checkbox is still
  TRUE or FALSE. A number that was in the cell before it got the format stays a number until someone
  types in the cell. Typing a number again in such a cell makes it text. A rule for numbers or dates now
  refuses what is typed there, because it would be text.
  - Replace leaves text in such a cell text: `ID-007` without `ID-` is `007`, as the preview shows. A result
    that begins with `=` is text there too. In other cells it becomes a formula, as before.
  - Replace works on the text itself, not on the apostrophe that marks a text such as `'007`, in cells of any
    format. The apostrophe no longer ends up inside the text, `^00` in a regular expression matches, and a
    cell whose whole text is taken away is empty.
  - Dragging one such cell repeats a text that reads as a number, a date, a time or a truth value: `007`,
    `-5`, `3.14`, `15%`, `$5`, `1e3`, `4/1/27`, `31/12/27`, `14:30`, `26:24`, `TRUE`, `+4712345678`. Dates
    such as `4/1/27` counted on by days before, and times by minutes. Other text that ends in digits still
    counts on: `ID-007`, `ID-008`, and also `1.2.3` and `+1+1`. A text such as `1.2.10` reads as a date,
    so it repeats.
  - Dragging two or more such cells continues plain numbers with one constant step, as text: `1, 2` gives
    `3, 4`, and `007, 008` gives `009, 010`. Pairs of dates or times, percentages, money, and
    numbers without a constant step repeat.
  - A rule now checks a pasted value as the paste writes it: a cell pasted as text is checked as text,
    `14:30` as a time, and a date in the format it is pasted with. The apostrophe of a pasted `'007` is a
    character of the text in a cell with the format Text, so that text has four characters. An empty cell
    pasted as text leaves its cell empty; before, it stored an empty text. Numbers that were
    stored as text in the source are now refused by a paste where a rule wants a number. A rule by formula
    reads a typed `14:30` as a time too. A summary placed over cells with such a rule is checked the same
    way: a group label `14:30` is refused where the rule wants text.
  - Pasting a table with its formats into cells with the format Text replaces that format. So `007`
    becomes 7 there, and `14:30` a time, unless the cell in the table has the format Text itself: that
    text stays text. *Paste special*, *Values* keeps the format and the text.
  - A number that an agent writes into such a cell is text too. One that it sends as a number, not as a text,
    is kept as it is usually written: `0.10` becomes `0.1`.
  - A number that was in the cell before it got the format Text becomes the text in its editor when it is
    entered again.
  - A change by an agent that has waited since before this version, and puts such values into cells with the
    format Text, is not applied. It has to be proposed again.
  - A waiting change by an agent is no longer applied with another value when the format of its cell has
    changed since. This holds for every format: `26:24` proposed for a cell with `[h]:mm` that is General by
    now, or `4/1/27` where the day comes first by now. It has to be proposed again. A time such as `14:30`
    that both formats read alike is still applied; a date is proposed again whenever its cell's date format
    changed. Changes that have waited since before this version with a date or
    time that its cell does not show in full, or a date in a day-first format, have to be proposed again too.
    A change that turns the text `26:24` into the time counts that cell, though both look the same.
- **A time over 24 hours stays a time when you edit it** (#152). In a cell with a format such as `[h]:mm`,
  `26:24` turned into text at Enter, and sums left it out. It is now read as the same number. You can also
  type or paste such times there: `25:00`, `100:00`, or `36:30:15` with seconds. A time that you enter
  without a change keeps the seconds that the cell does not show: `14:30` over a time that shows 14:30 but
  holds more seconds changes nothing, and `14:30:00` clears them.
  - A paste that brings a number format is read by that format, not by the one the cell had: `26:24` pasted
    with `[h]:mm` into a General cell is the time, and pasted with `mm:ss` over a cell of `[h]:mm` it is
    text. The order of day and month in `4/1/27` follows the same rule.
  - Dragging one cell with `26:24` in the format `[h]:mm` goes on by days: `50:24`, `74:24`. Before, the cell
    held text, and dragging gave the texts `26:25`, `26:26`.
- **Editing a time no longer removes the date or the seconds that the cell does not show** (#300). A cell
  that holds 4 January 2027 14:30:15 and shows `14:30` opened with `14:30`, and a change of the time removed
  the date and the seconds. The editor and the formula bar now open with `2027-01-04 14:30:15`. A cell that
  holds only `14:30` opens with that, as before. The same is true of a time with words, such as
  `26h 24` (#297). `[h]:mm` is unchanged.
- **Dates and times copied from a Table stay dates and times in a sheet** (#226). They became text, so
  `MAX`, `COUNTIFS` and other formulas passed over them. They now arrive as dates and times, also in another
  workbook. Text that looks like a date stays text. So do a time with parts of a second or with a time zone,
  and a day before 31 December 1899. Decimal numbers were text too, and are numbers now, up to 15 digits. A
  cell without a number format may show fewer digits than the number has. Longer decimals stay text, and so
  do whole numbers beyond 9,007,199,254,740,991, as before. For other spreadsheet programs, days before
  March 1900 are copied as text, because those programs number them in another way.
- **Split text to columns writes what its preview shows** (#190). The preview showed `014`, and the cell got
  14. A part with zeros at its start now stays text, in cells of any format. A part that lands in a cell with
  the format Text stays text too: `2026`, `15%`, `4/1/27`. In other cells the other parts become numbers and
  dates as before. The preview shows them all as the cells will. A part such as `+A1` is no longer a formula.
- An agent that reads a narrow range far to the right of a sheet, such as `CV1:CV5000`, gets every
  cell. Before, the rows past a point came back empty and the answer still called itself exact. This
  applies to `read_sheet` and `read_range`. (#294)
- Sheet cells an agent read with `read_range` count as evidence of what it proposes, as with `read_sheet`.
  If they change, the proposal is refused or goes stale, and nothing is written. Before, the reviewer was
  told that the evidence held. The reviewer now sees which range was read. An ordinary cell read together
  with a Table's rows in one range is not checked yet (#304); read it on its own if a proposal rests on it.
  (#295)
- After the upgrade, evidence from an earlier wide read that came back with empty rows (#294) counts as
  changed. A proposal that rests on it goes stale; the agent can read again and propose again.
- An agent that reads a formula cell while its new result is worked out is told so. `read_sheet` and
  `read_range` say `"exact": false` and how many cells waited (`waiting_cells`), and list those among the
  rows they show in `stale`, as `[row, column]` counted from 0. Each page of `fetch_result` lists its own.
  The receipt, the ledger entry and `verify_result` give the number. Before, the answer gave the earlier
  value and called itself exact. A read with no waiting cell is answered as before. (#292) Not covered yet:
  old totals on hidden sheets (#393), a total whose condition cell waits (#394), a cell that waits behind a
  hidden sheet (#395), a chain of Tables (#361), and manual calculation (#392). docs/MCP.md lists more
  cases.
- A proposal made while cells it rests on still wait holds until their new results arrive. The review
  says how many cells waited when it was checked. (#292)
- `read_range` and `preview_table` say `"exact": false` when a Table is sorted or filtered by formula
  results that are out of date. `details.outdated` says why, and whether reading again helps. (#292)
- An agent that reads rows of a Table is told when a formula column in them reads a sheet cell that still
  waits for a new result. `preview_table`, `read_range`, `run_query`, `run_saved_query` and `run_analysis` say
  `"exact": false`, and `details.outdated` says why; so do the pages, the receipt, the ledger entry and
  `verify_result`, without the reason. Before, the answer gave the earlier values and called itself exact. A
  read of columns that go by no waiting cell is answered as before. The reason names the cell, and says to
  read again in a few seconds, and to stop when the rows are still marked after about a minute: a cell that
  changes at every calculation may never settle. Rows of Tables do not wait for a change that is being saved;
  the sheet cells of a `read_range` still do. A read can be marked although nothing it
  shows waited, when the workbook changes during it. The reviewer of a change is told when rows in its evidence
  go by results that still wait. Some earlier values are not marked yet, such as totals over such a Table
  (#361): docs/MCP.md lists them. (#321)
- `preview_table` no longer looks at every Table of the workbook to find those that the one it reads
  looks up. This matters in workbooks with very many Tables. (#321)
- An area read lists the cells that still wait for a new result, as the grid does (`cells.stale` in
  `area_read`). The picture of a workbook on the home screen leaves such a cell empty. A
  workbook that was closed while cells waited shows no picture until it is opened again. Before, both
  gave the earlier value and said nothing. Copying in the browser is unchanged: it still takes the
  earlier value and says nothing. (#291)
- An agent connection that only reads, used with its own key, sees only the tools it can call. Its tool
  list is about 60% smaller. (#326)
- **A file name that Windows reads as a device is kept safely.** On Windows `con.csv` is the console and
  not a file. On every system the server now keeps a file with such a name, or with a character that
  Windows does not allow, under another name while it reads it. You still see the name you sent. On macOS
  and Linux too, a new realm cannot be named like a device, such as `con`, and a backup with such a
  workbook id is not restored; the server never makes such ids. On Linux a long name in a script such as
  Chinese or Hindi is no longer refused: a name can have 255 characters. (#335)
- **A download is never offered under the name of a Windows device.** A workbook or Table called `CON` is
  offered as `_CON.xlsx`, and a picture of a chart with such a title gets `_` too. Other names stay as
  they are. (#354)
- An Arrow file with a very long name, from about 243 bytes, can be imported. (#355)
- **An error about a broken file names the file as you sent it.** For a Parquet or gzip file it told the
  server's own path of the upload, and `alephgrid FILE` printed that path in full. (#357)
- **A Table gets a free name when only the capitals differ.** With a Table `Orders`, importing
  `orders.csv` failed with a catalog error; now it makes `orders_2`. The same holds for a Table that you
  make from a query or rename. You can still change only the capitals of a Table's own name. (#358)
- **A restore that is refused no longer removes a folder that was there before.** This was so on macOS and
  Linux when a folder already had the name that the restore wanted to work in. An empty data folder that
  was closed to other users now stays closed when you restore into it. On Windows the restored folder is
  private to the user who restores, like one that the server makes. (#336)
- THIRD-PARTY-NOTICES.md now lists the libraries that only the macOS and Windows programs hold. Before,
  only those of the Linux x86_64 program were listed.
- **A time below zero shows the right hours and minutes where hours, minutes or seconds are counted**, as
  in `[h]:mm` (#299). Minus 2 hours 30 minutes showed as `-3:30`. It now shows as `-2:30`, and minus 10
  minutes as `-0:10`. Less than the format shows is `0:00`, without a sign. The number in the cell was
  always right. Only formats with one of these in brackets are corrected: `[h]`, `[m]` or `[s]`. Plain
  `h:mm` still shows a time below zero wrongly, as `-3:30`.
- **Undo takes a number format away again** (#149). After Undo of a typed `15%`, of a date, of *Split text
  to columns* or of a filled formula, the empty cell kept the format, and a `7` typed there showed as
  `700%`. The cell is now as it was before, with the format of its row or column if that has one. Cells that
  kept such a format from an earlier Undo keep it until you clear it. One kind of change made before the
  upgrade still does not go back fully: `15%`, or another input that brings another number format, typed
  over a cell that a formula fills and that has a format of its own. Undo leaves the new format there, and
  Undo of the change that gave the cell its own format is refused, as before the upgrade.
- The local Docker quick start in the README and in docs/RELEASING.md now listens on this computer only (`-p
  127.0.0.1:7878:7878`). With `-p 7878:7878` the whole network can reach the server without HTTPS.
- docs/RELEASING.md says how to open the unsigned program on macOS 15 or later: System Settings, Privacy &
  Security, Open Anyway. Right-click, Open works on macOS 14 or earlier.

### New: a plugin for agents

- **A plugin for Claude Code** connects your own Alephgrid and the public documentation server, and adds
  a skill that teaches the agent to work in a workbook: describe it first, read little, and say when a
  change waits for you. You set the address and the key in Claude Code, not in a file. See
  plugins/alephgrid/README.md, which also has an `.mcp.json` example for other clients.

### New: Windows

- Alephgrid runs on 64-bit Windows (Intel and AMD) without Docker or WSL: `npx alephgrid`,
  `uvx alephgrid`, or a zip from the release page. `tools/install.ps1` installs the zip for your user
  account, checks its SHA-256 and can remove it again. It was tested on Windows Server 2022.
- Python functions, ADBC drivers, and the master key in the system's credential store, are not available
  on Windows. The data folder must be on a drive that keeps access lists, such as NTFS.
  docs/OPERATIONS.md, "Windows", lists what else is different.
- The Windows program is not code-signed yet. Windows may show "Windows protected your PC", and Smart
  App Control may block it. docs/OPERATIONS.md, "Windows", says how to check a download.

### Known issues

These faults are known in this release. Each has an issue, and a fix is planned.

#### Hidden sheets

- A sheet that 0.6.0 or earlier hid, or that came hidden in an imported file, keeps old totals: its formulas
  over Tables do not follow them. Cells that read them show old numbers with no mark, and an agent is told
  that they are exact. Show the sheet and the totals follow again. It then stays visible until the next
  version. (#393)
- Some of these sheets cannot be shown: a formula over a Table on them also reads a single cell, or has
  `#REF!` in it, even as text, and may be damaged. Such a sheet stays hidden and is not updated until the
  next version, which checks it and repairs what it can. Do not use numbers that come from it. (#393)
- A sheet cannot be hidden yet if it has formulas over Tables, pivot tables over Tables or data tables that
  depend on them, or cells that such formulas or Table columns read. (#393)
- Do not type a formula that reads a hidden sheet, or a Table on one. It can show a wrong number. (#393)
- If you hid a sheet in 0.6.0 or earlier, moved cells and then showed it again, check its formulas over
  Tables, and formulas copied from them to other sheets, by hand. (#393)
- An agent can read an earlier value as exact when a cell it reads waits behind a cell on a hidden sheet.
  (#395)
- A change to a Table whose own sheet is hidden cannot be undone while it is hidden. Undo answers "unknown
  sheet 0". Showing the sheet is itself a step, so Undo would first hide it again. (#435)

#### Totals and calculation

- A total can disagree with the rows on screen if a row leaves a filter while the Table is still loading.
  Close and open the workbook. (#324)
- After a custom function changes, old values can stay on screen while the status says "Saved". Wait for the
  new values before you copy them. (#198)
- Copying a cell that is still waiting for its result takes the earlier value and says nothing. Wait for the
  cell, then copy. (#291)
- After you undo the deletion of a sheet, its formulas over Tables can read the wrong cell and show a wrong
  number with no mark, if cells moved in between. Check the addresses in those formulas after the Undo.
  (#433)
- A calculated column that is changed to read a column added after it shows `#REF!`. Type the earlier
  formula again. (#195)
- A formula that lists more than about 1,800 values from a Table shows `#ERROR!`. (#184)
- On very large Tables with decimals, the same total can differ in its last digits between calculations.
  Round before you compare totals. (#352)
- On very large Tables, a calculation that runs out of time can show `#CALC!` also in cells that were
  already worked out. (#267)
- A column that reads a Python column added after it can be refused as a "circular reference" that does not
  exist. (#196)
- A Python function marked "Result can change by itself" cannot be calculated again from the app. (#177)
- A formula typed beside a live PostgreSQL table fills only one cell and says nothing. (#199)
- While many formulas over a large Table are worked out, its rows can appear late, mostly at the first open
  after an upgrade. Wait for it to finish. (#296)
- Many `SUMIFS` that depend on one cell can be slow: 14 of them took 5 seconds on a small Table. (#200)
- A Table can be worked out in the background even when it is small, if formulas name it many times. (#347)
- A custom function column that is given a calculation makes every edit slow. Put the value in a column and
  convert it to values. (#197)

#### What agents are told

- A total whose condition is a cell that still waits is read as exact. (#394)
- With manual calculation, a cell that is older than its inputs is read as exact. Use *Calculate now* before
  the agent reads. (#392)
- The waiting mark does not spread through a chain of Tables, so an earlier value can be read as exact. A
  Table that reads a cell that changes at every calculation never settles. (#361)
- Some other cells that wait are read as exact: those that depend on a waiting cell through `INDIRECT` or
  `OFFSET` or through a long chain of formulas, and those in a workbook with more than 300,000 formulas.
  docs/MCP.md has the list.
- The reason shown for a waiting row deletion can say "0 filled cells" when the rows are full. Check the
  rows before you approve. (#211)
- With review of changes on, a change is not stopped when an ordinary cell beside a Table changed after it
  was read together with the Table. Read such cells on their own. (#304)
- The column samples an agent gets can leave out values and do not mention empty cells. (#259)
- A proposal for a new Table whose name is taken is refused with "this change would change nothing". Use
  another name. (#367)
- A read during a large calculation can take 7 to 11 seconds. (#322)
- The plugin for agents sends documentation searches to alephgrid.dev and does not warn about an `http://`
  address. Use `https://` for a server on another computer. (#316)

#### Dates, times and numbers

- The cell editor shows only 15 digits of a number, so an edit of a longer number changes its last digits.
  (#301)
- A date and time with a time zone, copied from a Table, is text in a sheet. Formulas such as `MAX` leave it
  out. (#372)
- Dates in a sheet made from a query or from a Table view are text. Formulas such as `MAX` and `COUNTIFS`
  leave them out. (#381)
- *Convert to range* turns times, and dates with parts of a second, into text. (#380)
- A date and time shown in another time zone pastes the stored clock time, not the shown one. (#373)
- A very large paste from another workbook can fall back to plain text with no message, so `007` becomes 7.
  Paste in smaller parts. (#382)
- A change made with SQL drops a time-zone offset. Send the time in UTC. (#162)
- SQL changes, webhook update rules and period locks can read `4/1/27` as a day in the year 4. Write
  `2027-04-01`. (#147, #283)
- Converting a text column to dates can read `4/1/27` as the year 4. Check the preview. (#146)
- Changing a time removes its parts of a second without saying so. (#378)
- Editing a time in an `[h]:mm` cell removes the seconds that the cell does not show. (#377)
- Paste values of a date from another workbook gives a number such as 46357. Give the cell a date format.
  (#374)
- A date copied from a sheet of another workbook arrives in or beside a Table as a number such as 46357, or
  a date column refuses it. (#375)
- A date copied from a Table into a number column of a workbook on 0.6.0 is stored as a number such as
  46357. (#383)
- A date before 1 March 1900, copied from a sheet into other spreadsheet programs, can arrive one day late.
  (#376)
- The format `mm:ss` shows the month where the minutes should be. The value is not changed. (#379)
- The format `hh:mm d/m/yy` shows the month as 0. The value is not changed. (#148)
- A date filter "is one of" with `4/1/27`, or with a time on a day column, finds no rows. Write dates as
  `2027-04-01`, without a time. (#293)
- A negative time cannot be typed: `-2:30` becomes text and `-26:24` shows `#SPILL!`. Use a formula such as
  `=-2.5/24`. (#298)
- A formula that gives a date, percent or money can show as a plain number in a file added to a workbook.
  Set the format again. (#151)
- `EDATE` shows a plain number. Give the cell a date format. (#205)
- `Dec 2026` or `2026-12` typed in a date cell stays text. Type the full date. (#204)
- Analyze can show sums with extra digits, such as 710549.4500000018. (#178)

#### Windows

- ADBC drivers do not work on Windows yet. (#338)
- Restoring or checking a backup whose files are read-only fails with "access is denied". Clear the
  read-only attribute first. (#339)
- A backup with keys cannot be written to a FAT or exFAT drive, and the message names the data folder. Use
  an NTFS drive. (#341)
- Signing out of Windows ends the server without a clean stop. Confirmed changes are safe. Stop it with
  Ctrl-C first. (#340)
- Deleting a workbook can fail while another program, such as a virus scanner, holds one of its files. Try
  again when it is done. (#345)
- The install script can delete `README.md`, `LICENSE` or `alephgrid.exe.old` files that you put in its
  install folder. Use a folder only for Alephgrid. Uninstall can also leave the `PATH` entry. (#364)
- On a Windows that is not in English, a full disk can show a general error, and the reserved space is not
  freed. (#342)
- Stopping `alephgrid wrap` can leave the wrapped server running. End it in Task Manager. (#343)

#### Import and export

- With the default settings, files over 32 GiB are refused. Raise `--temp-budget` to at least twice the file
  size. (#252)
- `alephgrid extensions install` fails with "HTTP 404", so S3, Iceberg and Lance sources may not be usable
  on a new install. (#172)
- `alephgrid extensions --help` starts the install instead of printing help. (#171)
- Excel export from the home screen saves a workbook with a non-English name as underscores. Rename the
  file. (#369)
- A damaged Parquet file of a few bytes shows a raw error. (#176)
- Get data can report fewer values that do not fit than the file has. (#210)

#### Connected databases

- A MySQL `TIME` value over 24 hours added later makes every refresh fail. Add the table again. (#227)
- A MySQL `FLOAT` such as 1.1 arrives as 1.100000023841858. (#233)
- The list of database tables stops at 1,000 without saying so. Use a query for the others. (#234)
- A MySQL row over about 32 MB is refused with a raw error. (#228)
- A MySQL value over 64 MB gives "Input/output error" instead of the size limit. (#229)
- A misspelt MySQL user name can give a message about an unsupported sign-in method. Check the user name.
  (#230)
- "I created it" gives no message when the marker table for write-back is still missing. (#207)
- A failed refresh does not say why. Click the source name to see the reason. (#208)
- The source name does not show that a refresh schedule is set. See Data > Connected tables. (#218)

#### Editing and formats

- Text typed right after Cmd+G while a change is saving can go into the selected cell and replace it, also a
  formula. Use Undo. (#216, #217)
- A word typed with a pause can be cut in two after a refused insert or during a slow sort, replacing the
  cell's value. Undo brings the value back; check the cells you typed. (#134)
- Text typed at once after cut or copy, paste and moving back can land in the pasted cell, mostly on a slow
  connection. Use Undo. (#119)
- With manual calculation, a Table on a locked sheet can be changed through a cell that it reads. (#350)
- Pressing a format button while editing saves the entry, and further typing replaces it. Use Undo. (#122)
- Very fast entry on a busy machine can give "too many requests in flight" and lose entries. Check the cells
  you typed. (#157)
- Changing a column formula under a filter says "updated in all 8 rows" (the shown rows) but changes every
  row. (#202)
- Split text to columns or Replace can run for minutes and then fail when a result starts with `-` or `=`
  and reads as a huge formula. The cells are unchanged. (#302)
- Replace can match a formatted number such as `$1,234.50` and change nothing. (#150)
- Text typed can be dropped or not entered: after a tool in "More tools" (#120), after F2 before the cell
  has loaded (#123), right after "New sheet" (#124), after closing a message (#138), after closing the File
  menu or Sort (#139), or on a row brought back by Undo (#144). Click a cell and check what you typed.
- A table row typed at once after undoing a new row is refused. The not-saved note keeps the text. (#125)
- "Correct" in the not-saved note keeps only the first dropped entry. (#142)
- After clicking a row that is moving, typing, the formula bar or toolbar commands can stop working until
  you click a cell or press Escape. (#135, #136, #137)
- When two people cause two conflicts in a row, only the last message is shown. (#126)
- The fill handle and column resizing do nothing while a sort or insert is still running. (#140)
- Sorting with only a filled formula column selected does nothing. Select one cell instead. (#154)
- Merging from the command palette and typing at once on a slow connection can refuse the second word.
  (#158)
- An emoji from a picker is lost when it is the first character typed on a selected cell. Press F2 first.
  (#159)
- AutoSum leaves the corner empty when it adds up both rows and columns. (#186)
- Flash fill can also fill the empty heading above the examples. Type a heading first. (#187)
- In a Table, "Keep it, and mark the cell" keeps a wrong value but does not mark it. (#191)
- A Table validation rule with one limit shows "null" or "NaN". (#192)
- A chart made from a pivot table also draws the totals. Select the cells without totals first. (#203)
- After closing a window by clicking outside it, the keyboard does not work in the grid. Click a cell.
  (#225)

#### Sharing and sign-in

- With `--session-idle-minutes 5`, people are signed out while they work. Use a larger value. (#240)
- A link to a workbook shows an error instead of the sign-in page when you are signed out. Sign in first,
  then open the link. (#236)
- A commenter cannot correct, delete or resolve their own comment. (#239)
- Change history and Activity show internal ids instead of names. (#238)

#### Server and backups

- A change made at the moment the server closes an unused workbook can be lost after 30 seconds on a team
  server, and the panel then still says "Everything is saved". In local mode the change is kept for 60
  minutes. If you see that panel right after a change, open the workbook again at once, and keep the page
  open until you see the change. (#439)
- A backup can fail while the open workbooks use the whole memory budget. Raise `--memory-budget` or back up
  at a quiet time. (#235)
- A restore without the passphrase says the backup holds no master key when it does. Set the passphrase and
  restore again. (#241)
- Administration says "made" for a backup that is still running. (#244)
- When the disk is full, the message is a raw error. The change is not applied. (#245)
- `--host localhost` and `--host ::1` stop with "invalid host/port". Use `127.0.0.1`. (#253)

#### Screen and messages

- After a change of more than 200 cells, the change marks also cover cells that did not change. (#221)
- The Delete column window says the values are permanently removed. Undo brings them back. (#219)
- Some messages are worded wrongly, such as "Pasted 1 cells." (#127)
- On the toolbar, the Right arrow key stops at Undo while Redo is off. (#129)
- A right click followed by Escape during a sort still opens the menu. (#141)
- Leaving while a save is slow can ask twice. (#143)
- A pivot heading can lose its first letter in a narrow column. (#155)
- The find bar's match count may not follow a change made in another window. (#156)
- When the server stops, an open browser is sometimes not told why its workbook closed. (#161)
- In a short window the filter panel's Apply button can be out of reach. Type in its search box. (#164)
- In narrow windows, parts can be cut off or covered: Print (#183), the Analyze pane (#206), workbook names
  on the home page (#242). Widen the window.
- A date and time column from PostgreSQL can open too narrow and show `####`. Widen it. (#214)

## 0.6.0 - 2026-12-27

This release fills in the everyday spreadsheet tools: pivot tables on a sheet, printing, what-if
tools, more charts, protection, links to share and named versions. It also fixes the leads of a new
security review. docs/SHEET_TOOLS.md describes each tool with its limits.

### Read before upgrading

- **Back up first.** The storage format of workbooks stays at 14, so no copy is made at the first
  open. A workbook that uses new features, such as the new border styles, may not open in 0.5.1.
- **Budgets that limit a person's agents are rewritten in the control database** at the first start. An
  older server does not see the rewritten budgets. Do not run 0.5.1 or earlier on that database
  afterwards. The rewrite was tested on the built-in control database, not on a shared Postgres one.
- **Service tokens made by a disabled person stop working.** They work again if the person is enabled.
  Before you upgrade, have an active owner make the tokens that must go on.
- **Changing roles needs a recent sign-in,** as deciding does (`--step-up-minutes`, 60 by default). So
  does disabling a person, choosing who decides, and inviting someone who may decide.
- **Single sign-on without `auth_time`.** If your identity provider does not send it, people are asked
  to sign in again at their first guarded action. If it is missing then too, the action is refused.
  Those people cannot decide or change roles. Check your provider first. `--step-up-minutes 0` turns
  the check off for everyone.
- **Evidence packs made by 0.5.1 or earlier** fail `alephgrid evidence verify --public-key` with the
  receipt key. Check them with `--keys`, or give the evidence key.
- **SCIM:** a form of `active` that the server does not understand now gets an error (400) and changes
  nothing. Leaving `active` out enables nobody.
- **Only an owner of a space can move a workbook out of it.** Editors could before.
- **There is a new role, `commenter`.** It reads like a viewer and adds comments. A shared link can give
  it, and so can the role lists in Administration.
- **Open workbooks are limited by memory, not by processor cores.** A full server closes a workbook
  that has rested for 30 seconds (`--make-room-after`) and opens it again when it is used. Before,
  a server opened only as many workbooks as it had cores.

### What behaves differently

- **The command palette moved to Ctrl+Shift+K** (⇧⌘K). Ctrl+K (⌘K) now inserts a link.
- **Some browser shortcuts now act on the workbook.** Ctrl+P opens the print view. In the grid, Ctrl+1
  opens Format cells, Ctrl+- deletes cells and Ctrl+Shift+= inserts them. docs/KEYBOARD.md has all.
- **Typed and pasted times are values,** such as `14:30`. Start with an apostrophe to keep text.
- **A space between two ranges** gives the cells they share, as in `=SUM(A1:B3 B2:C4)`.
- **`SHEET`, `SHEETS` and `INFO("numfile")`** no longer count sheets that Alephgrid keeps for itself.
- **More agent changes may wait.** Workbooks read as MCP resources, and messages of checks, now count as
  text the agent read.
- **Chart series** also differ by pattern, dash and mark. Five of the twenty series colors changed:
  the fourth is red where it was rose, and none is purple or pink.
- **Menus have a second level, and there is a Formulas menu.** Some commands moved. The command
  palette finds them by the words people know, such as "freeze", "dropdown" or "hyperlink".
- **One name for each thing:** Conditional formatting, Data validation, Trace cells and Possible
  mistakes, in menus, dialogs and the palette.
- **The color picker has new swatches.** Purple and pink are no longer offered. Files that use them
  keep them. A tab color is chosen from the swatches.
- **A formula that cannot be saved stays in its cell,** with the reason beside it.

### New: pivot tables on a sheet

- Make one from a Table or a range, on a new sheet or beside your cells. Drag fields to rows, columns,
  values and filters.
- Subtotals, grand totals, sorting, item filters, percentages and distinct counts.
- It follows its source. Over 1,000,000 rows it waits for *Refresh*.
- Double-click a value to see the rows behind it.
- `GETPIVOTDATA` reads a value from a pivot table.
- Slicers of the Table filter its pivot tables too.
- Values get a number format. A pivot table says when it is out of date, with *Refresh* beside it.

### New: printing

- Print a sheet, a selection, a print area or all sheets, with a preview of the pages.
- Page setup for each sheet: paper, margins, scale, repeated rows and columns, header and footer. It is
  saved, can be undone and is kept in XLSX files.
- Page breaks you set, and a page-break preview.
- Ready-made headers and footers, and a button to fit all columns on one page.

### New: writing and checking formulas

- Pick references with the arrow keys or the mouse while you type in a cell, on other sheets too. F2
  switches between picking and moving in the text.
- *Evaluate formula* shows the result one part at a time.
- Marks on possible mistakes, with a fix where there is one.
- *Watch cells* keeps values in view. *Go to special* finds blanks, formulas, errors and more.
- Formulas suggest Tables and their columns, and color their references.
- *Pick on the sheet* in the fields of dialogs that ask for cells.

### New: Tables

- Color rules, color scales and data bars on whole columns, also by a formula over the row.
- Text formats, colors, alignment and wrapped text on columns. The format painter carries them.
- A total row that follows the filter, banded rows, and slicers.
- *Format as table*, with four looks, and *Convert to range*, one undo step each.
- Insert and delete cells over a Table insert or delete its rows.
- `[@column]` and `Table[[#Totals],[column]]` work in cells.

### New: charts

- Ten types: waterfall, funnel, treemap, sunburst, radar, bubble, stock, box, pareto and gauge.
- Trendlines with their equation and R² in the legend, and error bars.
- Labels with a number format, logarithmic axes, gridline and legend choices, doughnuts, smooth lines,
  and a color for each series or slice.
- A chart can fill a sheet of its own. Copy it as an image, or download it as PNG or SVG.
- Save the look of a chart as a template in the workbook.
- A forecast chart shows the space between its bounds as a band. A chart that cannot use its data
  offers to change the type or the data.
- Box charts read every record of a Table. Scatter and bubble charts draw a sample of a large one, and
  say so.

### New: what-if and data tools

- Data tables for one or two inputs, and scenarios with a report.
- A solver with limits and whole numbers. Nothing is written until you keep the solution. It says
  what it found, and can be run again after you change a limit.
- Forecast sheets with a chart and bounds.
- Subtotals, *Consolidate* and *Advanced filter*.
- Flash fill (Ctrl+E) fills a column from your examples. It uses fixed rules and sends nothing.

### New: everyday editing

- AutoSum (Alt+=), line breaks in cells (Alt+Enter) and a formula bar that opens to several lines.
- Insert and delete cells, and choose which way the others move.
- Sort by several levels, by color or by your own lists, starting with the active column. Filter by
  color.
- Find in cells with wildcards and regular expressions. With several cells selected, find and replace
  keep to the selection; *Search in* switches to the whole sheet.
- *Refresh all* for connected Tables, Tables kept from a query and pivot tables.
- Tables pasted from other programs keep merged cells, borders, alignment and wrapping. Their formulas
  stay when they read only pasted cells. Column widths are kept if you ask.

### New: formats, views and calculation

- **Format cells** (Ctrl+1): number, alignment, font, border and fill in one dialog. Click the edges
  of the preview to draw borders.
- Color rules can be changed, reordered and removed in their panel.
- Cell styles, with your own saved in the workbook. Border styles and colors.
- Hide gridlines or headings for a sheet.
- Split panes, zoom to selection, full screen, a second window, and R1C1 references.
- Manual calculation (F9 calculates), and circular references worked out in rounds.
- References across sheets, such as `=SUM(Jan:Dec!B2)`.
- A list of links to other workbooks in imported files, and *Break links*. Those files are never opened.

### New: things to insert

- Shapes, text boxes that grow with their text, icons and symbols in groups you can search.
  Checkboxes in cells.
- Dropdown values as colored chips, and several values in one cell.
- Allowed values by time or formula, a message when a cell is selected, three kinds of alert, and
  *Circle invalid data*.
- Links to web addresses, places in the workbook and email addresses.
- On a server with accounts: `@mentions` in comments, threads assigned to a person, and a list of
  your mentions.

### New: protection, sharing and versions

- **Protect a sheet.** Add the cells people can still edit, and choose what else stays allowed, who
  edits which ranges, and which formulas viewers and agents do not see. The dialog names the cells
  that stay open. A password is optional. An owner can open one more cell from the cell itself.
- Cells left open for everyone who can edit are open to their agents too. Cells for *Only some people*
  are not.
- A range kept for some people cannot overlap one that is open to others.
- **Protect the workbook,** so that nobody adds, deletes, renames, moves or hides sheets.
- **Share by link.** An owner makes a link to one workbook, to view, comment or edit, for 1 to 90 days.
  It needs accounts. Stopping the link ends open sessions.
- **Named versions.** Open an old one read-only, or restore it as one step that can be undone. A
  version says what it is on its own page.
- Viewers and commenters see the tools they can use, and why a change is refused.
- **Seven templates,** and your own, saved from a workbook.

### New: files and functions

- XLSX files keep charts and comment threads in both directions. They also keep long lists of allowed
  values, scenarios of up to 32 cells, cell styles, shapes, calculation options, and the colors and
  totals of Tables.
- OpenDocument files keep borders, frozen panes, groups and color rules.
- The formula engine knows 587 function names, up from 574, and calculates 561, up from 546. The other
  26 refuse with a reason. All 2,479 verified cases pass; 31 more are in dispute.
- `=SPARKLINE` draws a line, columns or wins and losses in its cell.
- Also new: `IMTANH`, `IMCOTH`, `IMLOG`, `PERCENTIF`, `DAYSINMONTH`, `DAYSINYEAR`, `WEEKSINYEAR`,
  `ISLEAPYEAR`, `EASTERSUNDAY`, `WEEKS`, `MONTHS`, `YEARS` and `ROT13`.

### Faster

- Sheets with many formulas over ranges are much faster to fill and edit. One edit on a sheet with
  10,000 row sums took 19 seconds in 0.5.1 and now takes well under a second. Filling 50,000 cells
  no longer slows as the sheet fills.
- Small edits use less processor time.

### Security

A review of the code, by reading, left 45 leads to check. All 45 have a fix in this release. The
review did not cover the whole code.

- **Locks:** undo and redo could change locked cells, locked Tables or rows in a closed period. Now they
  are refused. Locks also stay on their cells.
- **Moved workbooks:** an editor could take a workbook away from the owners who set its limits. Only an
  owner can now. A lake proposal can be decided only in the space that owns the connection.
- **Agent sign-in:** a token could do more than it was issued for, and a refresh token could be used
  twice at the same moment. Both are closed. The consent page names the real host, and waiting
  requests and unused codes are limited.
- **Sign-in:** wrong passwords in *Change password* now count towards the lockout. A silent single
  sign-on no longer counts as a fresh one. Failed sign-ins leave a limited number of records.
- **People who leave:** some forms of SCIM deactivation were ignored, and tokens outlived the person who
  made them. Both now end access.
- **Local mode:** a program without the local session can no longer create spaces.
- **Masked data:** agents could learn masked values through replies, renamed columns, formulas or copies.
  Labels now follow cells through edits, and copied or calculated values keep the strictest label.
- **Shared links:** a link could read who changed the workbook and which agents work on it. Now it sees
  only its own changes, and no names. A person whose account is disabled also loses the links they had
  open.
- **Hidden formulas:** the Excel check, sparklines, links to other workbooks and `FORMULATEXT` could show
  them. Now none does.
- **Protected sheets:** a Table on one could be sorted and filtered when that was not allowed.
- **Versions:** a restore could bring masked values back unmasked. Now it keeps the labels or is refused.
  Agents open no version, and a version shows people no more than the workbook does today.
- **Templates:** one could carry data to another organization. Now it cannot. It also needs the role to
  copy the workbook, and is on record in the space it came from.
- **Labels:** a Table or sheet made from a query over masked columns was not masked, nor were cells pasted
  after their sheet was deleted. Now they are. A deleted Table no longer leaves its labels behind.
- **What an agent read:** some text shown to agents was not counted as read. Now it is.
- **Budgets:** some changes were counted too low. Both keys of a moved row count. Over 1,000 keys, or a
  value that is not a number, is past the budget. A partial revert gives back only its part. A
  person's budgets belong to the space that set them.
- **Evidence:** `--public-key` trusted other keys found in the pack. Now it trusts only yours and what it
  signed. Key changes are checked against the root key.
- **Uploads and imports:** dropped and expired uploads give their room back. Compressed files count at
  their full size. Spreadsheet files that unpack too large are refused.
- **Availability:** a silent source, a write-back that cannot be settled, or a malformed time stamp no
  longer holds up other work.
- **Outgoing connections:** the S3, Iceberg and Lance readers use a proxy in the server that connects
  only to addresses it checked. This closes a point left open in 0.5.0. The proxy has unit tests, but
  has not been tried in a full read.
- **Python functions** no longer inherit open files of the server.
- **Integrations:** the role is checked before the address. Webhook addresses stay out of errors, and
  traces hold only the kind of error.
- **Write-back to online workbooks** (experimental) refuses text that could be read as a formula.
- **Releases** use no shared build cache, pin the upload tools by hash, and must come from `main`.

### Fixed

- Tables come back when an export is imported into an empty workbook.
- Rules and charts on hidden sheets are exported, and no longer move to other sheets.
- Renaming a sheet no longer points broken references at it.
- Undo and redo keys work while a chart has the focus.
- Viewers no longer see Reply, Resolve and Delete on comments. The server refused them already.
- People who are signed out are asked to sign in before they connect an agent.
- `LET`, `LAMBDA`, `MAP` and the other functions with names of their own work in a workbook that has a
  Table. They were refused there.
- XLSX files without some style lists open. A file that cannot be read is refused in words.
- XLSX files with very many cell formats no longer take long to open.
- Times that a formula works out, such as `=TIME(0,13,0)`, no longer show one minute early.
- **A date typed into a cell with a day-first date format is read day first** (#117). In a cell with the
  format `d/m/yy`, `4/1/27` is now 4 January 2027. It was read as 1 April. `1/13/27` is no date there
  and stays text. When a cell with a date is opened, its text is what it shows, or `yyyy-mm-dd` if that
  would not be read back as the same date. A list rule reads its dates as the cell does. Cells with
  another format, or none, still read month first, and there is no region setting yet. One thing is new
  there: a date with a time after it, such as `4/1/2027 14:30`, is now a date and time. It stayed text
  before. Dates in formulas, such as `=DATEVALUE("4/1/27")`, are read as before.
- **A date typed or pasted into a Table is the date that was meant** (#117). `4/1/27` in a column of dates
  was saved as a day in the year 4, and nothing said so. It is now read as in a cell: 1 April 2027, or
  4 January if the language of the column shows the day first. `2027-01-04` is the same date everywhere.
  Text that is no date there, such as `13/1/27`, is refused, as `abc` is in a column of numbers. So is a
  time in a column that holds only days: it was left out before. Dates that agents write or add with new
  rows are read the same way. Dates that earlier versions saved wrong are not changed: look for years
  below 100. A date typed as `4/1/27` in a filter condition is still not understood: use `yyyy-mm-dd`. SQL
  changes and webhook "update" rules still hand their text to the database as it is. A proposal with a
  date like `4/1/27` that was waiting from an earlier version asks to be previewed again.
- **A value that goes to another cell stays what it is.** Dates and times could become another day, lose
  their seconds or become text when they were copied, cut, filled, sorted or moved to a cell with
  another format. Text such as `13/1/27` or `00123` could become a date or a number. This is also fixed
  for *Remove repeats* and for the redo of a merge.
- **An XLSX or ODS file that is added to a workbook with sheets keeps its dates.** `4/1/27` could come in as
  1 April, and other dates as text. The date formats now come along too; other formats still do not.
- *Remove repeats* took 4 January and 1 April for the same date when both showed `4/1/27`.
- *Replace* in a date works on the text that the cell shows. The cell stays a date, and what it does not
  show, such as the time or the year, stays too. If the cell could not show the new text as a date, it is
  left as it is, and the preview does not count it. With *Whole cell* the new text is entered as if a
  person typed it.
- A date pasted from another app is read by the format that came with it.
- A very long number format in a file could stop the app. A format of more than 1,000 characters is now
  left out, and the import says so.
- *Split text to columns* of a date such as `4 Jan 2027`: the `4` is a plain number, and not a date of 1900.
- Date formats that begin with a language, such as `[$-809]dd/mm/yyyy`, show the date and no error.
- *Replace all* could use an earlier preview. It now uses what the fields say.
- *Replace* for one cell follows the same rules as *Replace all*, and says so when it leaves a cell as it is. The
  preview and the message at the end also tell how many matches stay.
- A date that is copied together with a Table keeps its day. Day and month could change places.
- **Undo never skips a change that cannot be undone.** After a delete of more than 1,000,000 rows, an
  import or a deleted table, Undo took back an older change instead, without a word. Now it says why
  the latest change cannot be undone, and changes nothing. Older changes can still be undone from
  Change history.
- An export that failed or was cancelled could, on Linux, wait forever: no answer came, its place in
  the queue stayed taken, and the server could not stop cleanly. The cause is a fault of the database
  engine when it writes files on threads of its own; Alephgrid no longer uses them.
- An export, sort or query that needs more temporary disk space than `--temp-budget` allows says so,
  and what to do. It showed an error of the database.
- *Undo* in a message takes back that change only. It could take back a later one.
- *Filter* and the quick sorts work from one ordinary cell, as the key did.
- An error in a dialog stands at the field to correct and goes when you change the field. Keyboard
  focus is kept after an action finishes or is refused.
- Plain phone numbers that start with `+` can be written back to online workbooks.
- A new sheet no longer takes over the pivot table of a deleted sheet, which refused edits under it.
- A number without a format shows at most ten digits everywhere: in the cell, to screen readers, to
  agents, in OpenDocument files and in find. `62666510.429999687` is shown as `62666510.43`. The value
  does not change.
- An XLSX or OpenDocument export says how many rows of a large table it wrote and how many it left
  out. The preview of such an XLSX file says so too.
- Importing a file that holds only tables counts their sheets. It said that none were imported.
- *Replace all* in a Table is no longer limited to 10,000 matches. It takes up to 1,000,000 records at
  once.
- `alephgrid mcp --serve` says what to do when the app is open on the same folder. A later session sees
  the changes that an earlier one left waiting. For this, a folder keeps one agent connection for the
  command: give each change a new `operation_id`, in later sessions too.
- Messages say "1 sheet" and "3 sheets", and write large numbers with separators.
- Find and Replace keep to the selected cells, on tables and on sheets, also when rows are selected by
  their numbers or columns by their letters. The bar names the selection and the grid outlines it.
- Find and Replace count the same cells: with the replace row open, the number of matches is the number
  of cells that *Replace all* changes. The bar says which matches it leaves as they are, and why.
- Capital letters follow one rule in Find, Replace and *Replace all*. They do not count unless *Match
  case* is on. *Replace all* on a table followed another rule.
- *Preview* lists the first changes, before and after. *Undo replace* goes away once the replacement is
  undone, and Undo (Ctrl+Z) works from the find bar. Rows that a filter hides are not replaced.
- Replace all in ordinary cells takes up to 1,000,000 cells. The window stopped at 10,000.
- The fields of a pivot table open again when you select it after the workbook was closed.
- In a narrow window a submenu opens under its item and no longer covers the menu.
- Get data keeps the chosen file while you look at another source. Its list of sources is not cut at
  720 px, a list of types stays inside the window, and numbers look as they will in the table.
- New sheets are named Sheet1, Sheet2 and so on. A second untitled workbook is "Untitled workbook 2".
- A cell keeps its earlier value until the result of a new formula is there. The formula showed first.
- Inside the brackets of a table formula, columns are suggested and functions are not.
- The footer stays on one line in a narrow window, and the name of the open sheet is not cut.
- An export says first how many rows will not fit, and names only what your workbook has. It listed
  things that are in the file. The message after the export stays until you close it.
- From Enter until its result, a formula stays in the formula bar, its cell shows "…" or a paler
  earlier value, and the workbook says "Saving…". It could say "Saved" too early.
- A sheet name that is refused says the rule. A table whose name is refused keeps its old name.
- Get data marks the values that do not fit a type you chose, says when decimals are rounded away, and
  shows the reason beside the button.
- Replace changes the match it was pressed on, also when the selection moves before the server answers.
- A value or an AutoSum entered right after an Undo is saved. It could be refused as "someone else
  changed" the cell. AutoSum does not write over a formula that is still being worked out.
- A sheet tab opens when it is pressed while the row of tabs changes. In Firefox the open tab keeps its
  whole name when the totals arrive. The Solve button works at the first press in Safari.
- Screen readers hear the formula suggestions, and why a button in the find bar is not available.
- A tall menu no longer lets the page show through its last items.
- Space ticks new checkboxes as soon as the message says that they were added.
- More counts in messages have thousands separators and the right plural.
- Dates of a table are dates in XLSX and OpenDocument exports, exact to a millionth of a second. They
  were text. The notes say what a cell cannot hold: days before March 1900, times of day alone, and
  time zones (such times are written in UTC).
- A table whose sheet also holds other cells is exported to a sheet named after it, `orders (table)`,
  and the export says so. It was `orders (2)`, and nothing said which sheet held the rows.
- Choosing a type that would change the values of a file says so before the import: how many, and
  an example.
- The question before a table is deleted lists the pivot tables, charts, slicers and saved queries
  that read it. If a formula reads it, the dialog names the cell and offers no delete button.
- A pivot table whose source was deleted says so, and offers to choose another source or to delete it.
  It showed an error of the database.
- A formula without its last closing brackets is saved with them. When a formula is refused, the cursor
  goes to the place of the fault, not to the start.
- Clicking the note "Editing Sheet1!A10" no longer discards the formula. The note does not push the grid
  down, and goes when the edit ends.
- A double click on a sheet tab renames it. What was typed next went into a cell.
- After cells entered with Tab, Enter goes to the next row at the column where they began.
- After you press a sheet tab, rename a sheet or choose one from the list of sheets, what you type goes to
  the cells. The arrow keys still move along the tabs. F6 and Shift+F6 go from part to part of the window.
- What you type in the formula bar is saved by Tab, Shift+Tab or a click on another cell. It was
  thrown away without a word. A refused entry comes back to the bar with its reason.
- A value or formula that a table refuses stays in its cell with the reason, and Escape brings the old value
  back. It was thrown away.
- Get data counts and marks every value that does not fit the chosen type. It counted only those equal to the
  first one. An empty file offers nothing to add.
- A formula that reads too many cells gives the number that is over the limit.
- *Refresh all* names each pivot table that could not be refreshed, and why. It said that all were.
- Screen readers hear when a change is not saved yet and when it is saved again, what a question says before
  you answer it, and that a file is being added. The focus stays on the button meanwhile.
- Pressed buttons have an outline, so they do not differ by a pale tint only.
- A double click on a sheet tab renames the sheet in every browser. In some, the second press could be lost.
  So could a press on *New function* while the list of functions was being read.
- *Rename table* refuses an empty name, a cell address and signs that a table name cannot have, and says why.
- XLSX files keep to the format in two more places: `#CIRC!` and `#ERROR!` are written as `#VALUE!` or as
  text, and number formats of your own no longer use reserved numbers. The export notes say so, and
  name the hidden sheets `_alephgrid` and `_alephgrid_data`.
- What is typed in a cell or in the formula bar is saved in that cell when you click a sheet tab, or go to
  another sheet through the list of sheets or a menu. The text was lost, and a message said that someone
  else had changed the cell. The other sheet opens at once, with the press on its tab, and all that you
  type next is for it, however slow the server is.
- An entry that is refused after you went on is not lost: a note names its sheet and cell, and leads back
  to it. One that is refused without asking the server keeps you where you are, with the text and the reason.
- Enter in the formula bar goes to the cell below, as in a cell, and Shift+Enter goes up. After Enter, Tab,
  Shift+Tab or a click the bar shows the next cell at once. Until the entry was saved it held the last
  text, and what was typed quickly in the bar was added to it.
- A slow save of your own no longer says that someone else changed the cell.
- What you type before a new sheet or a copy of a sheet is there is the start of an entry in it. The first
  letters were lost. Enter or Tab ends that entry. When you press an arrow or a shortcut in that time, or
  type while a new table is being made, it is entered nowhere, and a message says what it was.
- An entry that is still being saved is shown when you come back to its sheet, and the next edit of the cell
  starts from it. The cell looked empty, and the next edit replaced the entry.
- F2, a double click and a click in the formula bar right after a sheet is opened wait for what the cell
  holds. The edit started empty, and replaced it.
- F2 puts the caret at the end of the text. It selected the text, so the next letter replaced it.
- When somebody deletes or hides the sheet you are on, a message names it and says which sheet you are on now.
- When somebody moves your sheet, or copies one, while entries are being saved, they are saved in your sheet.
  When rows, columns or cells were added, deleted or moved meanwhile, or a version was restored, each entry
  is kept in a note with its place.
- An entry sent just before another window copied a sheet further left, or restored a version, could land
  in the wrong sheet without a word. Now it is refused, as after a sheet is deleted or moved.
- After an import was stopped, the workbook could refuse every later change with "Current transaction is
  aborted" until it was closed on the server and opened again. Now a stopped change is always taken back.
- The note of an entry that was refused can be reached from the cells with F6, and says so.
- A second entry in a cell, made while the first is still being saved, no longer replaces what somebody else
  entered there in between. When the first is refused, the second is kept in the note as well.
- F2, a double click and a click in the formula bar right after a paste, a fill, a clear, an Undo or a Redo
  wait for what that leaves in the cell. The edit started from the old text and replaced the new one.
- F6 goes on from the note of a refused entry, and Shift+F6 back. A message no longer covers the note.
- What you type is not saved in another row or column when somebody adds or deletes rows or columns before you
  press Enter. In a table it goes to its own record. Elsewhere it is kept in the note.
- After a command of the menu bar, or a toolbar button pressed with the pointer, what you type goes into the
  cell. The button kept the keyboard: the text was lost, and Enter pressed the button again. With the
  keys you stay on the toolbar, and Escape still leads from a menu back to its button.
- A word typed right after a sort or a filter chosen at a column's name no longer renames the column.
- What you do right after you insert, delete, hide, sort, filter or group rows or columns, or undo, waits
  until the rows are there: keys, a paste, and buttons of the toolbar and the menu bar. It is then done in
  its order, in the cell that is selected. A line shows the text meanwhile, and screen readers say once that
  it waits. Before, what you typed could replace a value in the old row, get lost under the next word, or be
  refused as changed by somebody else.
- When such a command is refused, or somebody else moves rows or columns at the same moment, what you typed
  after it is entered nowhere, and a message names the text. So is a text with a key that cannot be kept,
  such as an undo inside the word.
- A press on a cell, a drag, a double click, a right click and a click in the formula bar wait too while rows are
  being moved. When the rows are there, the cell at that place is selected. If it still shows what you pressed,
  what you did next follows, also in a row or column that you have just put in. If not, nothing you did in the
  meantime is carried out, nor what you do in the first second after. The first key that is given up is told at
  once, and a word you typed is kept in the note. From then on all is given up, until you click a cell, press
  Escape or use a button of the message. Before, *Delete*, a paste or *Delete row* could act on another row that
  had moved there.
- When a word that waits is given up, all of it is, with the letters you still type. The end of the word could be
  entered alone. When a value is refused, what you typed behind it while rows were being moved is not entered.
- A word typed right after a paste goes over the pasted value, also while rows are being moved. It was lost.
- *Insert cells…*, *Delete cells…*, *Sort…* and *Subtotals…* close as soon as you confirm them. Keys that you
  typed next went into the closing dialog. If the change is refused, a message says why.
- Enter and Tab go past hidden rows and columns at once. After a filter, the second word could go into a row
  that was hidden.
- A filter or a sort from the filter of ordinary cells leaves the cell selected that was selected before, or
  the nearest one that is shown. It selected the whole range, and the next word replaced the heading.
- An amount or a percentage that you type over right after you entered it is no longer refused as changed by
  somebody else.
- A sort of ordinary cells leaves your selection as it was. The whole block was selected, and the next word
  replaced its first cell.
- A sort in the filter of ordinary cells sorts whole rows. By any column but the first of the range, the cells
  to its left stayed where they were, and the rows were mixed up.
- When you leave a workbook while something you typed waits for rows, you are asked first.
- What you type over a cell of a table right after you open its sheet no longer replaces a change that somebody
  else just made, and does not go into the next record.
- A field that you tick in the panel of a pivot table keeps its tick while the change is being made.
- *Correct* in the note of an entry whose rows or columns moved shows the cell first and changes nothing. You
  select the right cell, and put the text there.
- Rows typed quickly under the last row of a table are all added, in order. The second and third were lost.
  When a row is refused, the ones typed under it are kept in the note.
- A paste right after a copy waits for the copy. It pasted what the clipboard held before.
- Quick undos after quick entries in cells with a rule take back all of them. An undo could get ahead of an
  entry.
- Typing over cells you just pasted no longer says that someone else changed them.
- Hiding the open sheet opens the one beside it. Its cells stayed on the screen, and nothing could be typed.
- The tab of a formula's own sheet leads back to it, and the formula goes on. It was saved as it was, and
  what you typed next replaced it.
- A formula left at an open bracket is not saved as an error, with Enter, with Tab or when you click elsewhere.
- One Escape gives up a formula while another sheet is shown for it.
- *All workbooks* waits until what you typed is saved, and stays when it is refused. A reload of the page
  asks first when something is typed or was refused.
- After *Duplicate sheet*, *Move sheet* and *Hide sheet* the cells have the keyboard.
- An export to CSV, Parquet, Arrow or JSON that fails says why. It said nothing. One that works says so too.
- Each sheet keeps its selection and scroll position while the workbook is open.
- `TODAY()` and `NOW()` use the time zone of the computer when Alephgrid runs there for you alone. They used
  UTC, so the date was wrong for some hours each day. A team server stays at UTC, or uses the zone that the
  operator gives with `--time-zone`. A workbook that is opened again works out its date anew.
- *Rename table* renames the table and its sheet as one step, and refuses `TRUE`, `2024` and `R1C1`.
- A file that is not a table is refused in plain words. The message showed a path on the server.
- The note of an error names no internal sheet, and *Go to source* is there only when it leads somewhere.
- The chart button says what it needs, also to the keyboard, and offers Summarize.
- After a rename that is given up the cells have the keyboard.
- F6 stops at the find bar while it is open. The arrow keys stay in the sheet tabs when they leave a pivot
  table. The active row in the list of sheets and in the command search has a mark that is easy to see.

### Known limits

- **An XLSX file exported by an editor contains the hidden formulas.** XLSX does not keep them hidden,
  and it does not carry the people of a range.
- A sheet password is for files and does not replace a role. Where deleting rows or columns is allowed,
  locked cells in them are deleted too.
- A version cannot be restored while a sheet is locked, a period is closed or a Table is connected.
- Agents can read pivot tables but not make or change them. XLSX files get their values only.
- XLSX files leave out waterfall, funnel, treemap, sunburst, box, pareto and gauge charts, icons, and
  the drawing of `=SPARKLINE`. A note names the charts left out. The files have not been checked in
  other spreadsheet programs.
- OpenDocument files leave out allowed values, locks, charts, comments, sparklines, pictures and page
  setup.
- One print is at most 50,000 rows, 500,000 cells and 5,000 pages. Slicers and comment marks are not
  printed.
- For models that are not linear, the solver cannot prove that its answer is the best.
- Undo does not bring back the connection of a connected Table that was converted to a range, or a
  conversion that changed more than 64 MB of cells.
- Labels do not follow rows that a person copies into an unlabelled Table with `INSERT ... SELECT`.
  A kept Table gets no new labels when it is refreshed. Cells pasted from a Table that was deleted
  while its sheet still exists keep no label.
- Restoring a version is refused when a label is newer than the version and a column or Table was
  renamed, or cells moved, since. A sort on that sheet can cause the refusal too.
- On a full server where no workbook rests, a viewer may be unable to open a version.
- On a full server, a member who keeps workbooks open in many spaces can push out the resting
  workbooks of others. They open again when used. Limit who may create spaces.
- Every edit still recalculates and saves all sheets of a workbook. Edits slow as its sheets grow past
  some hundred thousand cells.
- A mention notice does not quote the comment. It names the writer only to people who may see them.
- The speed figures above were measured on one laptop.
- `alephgrid extensions install` got "not found" for its download when last tried. A new S3, Iceberg or
  Lance connection may not get the extension it needs.
- Flight SQL still looks a host name up again after the check. Limit the server's outgoing network, as
  docs/OPERATIONS.md describes.
- Shared links, the commenter role, hidden formulas, versions and templates are new. They had a separate
  security review, by reading, and every finding is fixed. Nobody outside the project has reviewed them.

### Known issues

These faults are known in this release. Each has an issue, and a fix is planned.

#### Typing right after a command

- A word typed with a pause can be cut in two after a refused insert, or after Cmd+Z during a slow sort.
  The second half replaces the cell's value; Undo brings it back. (#134)
- An arrow key pressed just after a click on a moving row makes the next word be dropped. (#135)
- After keys were dropped, a click in the formula bar does not let you type again. Click a cell or press
  Escape. (#136)
- After keys were dropped, toolbar commands do nothing until you click a cell or press Escape, and only
  the first one is named. (#137)
- After closing a message with its x, the next typed word goes nowhere. Click a cell first. (#138)
- After closing the File menu with Escape, or cancelling Data > Sort…, typing goes nowhere. Click a cell
  first. (#139)
- The fill handle and column resizing do nothing while a sort or insert is still running. (#140)
- A right click followed by Escape during a sort still opens the menu. (#141)
- *Correct* in the not-saved note keeps only the first dropped entry. The message lists them all. (#142)
- Leaving while a save is slow can ask twice, and does not name the typed text. (#143)
- Typing quickly on a row brought back by Undo of a delete can be dropped, with a message. (#144)

#### Dates and typed values

- A cell with the Text format does not keep typed text: `007` becomes 7 and long numbers lose digits.
  (#145)
- A filter condition on a Table's date column does not understand `4/1/27`. Use `2027-01-04`. (#163)
- Converting a text column to dates can read `4/1/27` as the year 4. Check the preview. (#146)
- SQL changes and webhook `update` rules store date text as it is, so `4/1/27` can become the year 4.
  Send `2027-01-04`. (#147)
- The format `hh:mm d/m/yy` shows the month as 0. (#148)
- Undo of *Split text to columns* may leave a date format on an empty cell. (#149)
- A formula that gives a date shows as a plain number in a file added to a workbook that has sheets.
  (#151)
- A time over 24 hours (`[h]:mm`) becomes text if you open the cell and press Enter. (#152)
- Cells with no date format read typed dates month first. There is no region setting yet. (#153)
- A time zone other than UTC is dropped from a date and time written to a Table:
  `2027-01-04T14:30:00+05:30` is stored as 14:30. Send the time in UTC. (#162)

#### Other

- *Replace* can match a formatted number such as `$1,234.50` and change nothing. (#150)
- In a short window the filter panel's *Apply* button can be out of reach. Typing in its search box
  brings it back. (#164)
- Sorting with only a filled formula column selected does nothing. Select one cell instead. (#154)
- A pivot heading can lose its first letter in a narrow column. (#155)
- The find bar's match count may not follow a change made in another window. (#156)
- Very fast entry on a busy machine once gave "too many requests in flight" and lost three formulas.
  (#157)
- Some messages say "Pasted 1 cells." or "Moved 1 cells.". (#127)
- On the toolbar, the Right arrow key stops at Undo while Redo is off. (#129)
- Merging from the command palette and typing at once on a slow connection can refuse the second word.
  (#158)
- An emoji from an emoji picker is lost when it is the first character typed on a selected cell. (#159)
- When the server stops, an open browser is sometimes not told why its workbook closed. No data is lost.
  (#161)
- A change made at the very moment a copy of the workbook is taken (a backup, a version, a duplicate)
  can fail with an error, rarely. The copy is complete. Make the change again. (#166)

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
