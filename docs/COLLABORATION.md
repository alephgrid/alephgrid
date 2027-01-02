# Editing together

Several people (or tabs, or agents) can edit one workbook at once. Every change runs on the
workbook's single writer, one at a time, and commits as one revision. This page is the
contract for what happens when changes overlap. The rule throughout: a
change made from an out-of-date view is **refused, never misapplied**, and refusals are
reported to the person who made them. Nothing is merged behind anyone's back.

Tests: `crates/alephgrid-server/tests/collaboration.rs` (two and three sessions over the
WebSocket), `ws::tests` (dropped events), `web/e2e/collaboration.spec.ts` (two browsers,
frames dropped, repeated, delayed and cut by the test).

## Stable ids and what a change is based on

| Change | Addresses | Based on | Refused when |
|---|---|---|---|
| Table cell edit (`edit`) | record id (`record`) | each cell's value as the user saw it (`base`) | the cell holds another value now, its record was deleted, or its column renamed or removed |
| Appending rows (`edit` at or past the end) | position | the table's structure generation (`generation`) | rows were inserted, deleted or reordered since |
| `insert_rows`, `delete_rows` | position | `generation` | as above |
| Sheet cell edit (`sheet_set`) | sheet index, row, column | each cell's input as the user saw it (`base`) and the sheet's layout (`layout`) | the cell holds something else, or rows, columns or cells of the sheet moved, or its index changed |
| `sheet_insert/delete_rows/columns`, `sheet_fill`, `sheet_paste` (`layout`, `source_layout`), `sheet_move`, `sheet_rename`, `sheet_delete`, `sheet_to_table` | sheet index and positions | `layout` | the layout changed |

* **Record ids** never change and are never reused within a table, so an edit by record lands on
  the same row however rows were inserted, deleted or sorted since. Views return them with every
  row (`RowBlock.ids`).
* **`generation`** (`ViewInfo.generation`, `RowBlock.generation`) counts a table's structural
  changes: inserted, deleted or appended rows and column changes. A view's positions name the same
  rows while it stays the same. Sorted and filtered views keep the order they were built in until
  then, so editing a value in a sort column does not move rows under someone's cursor.
* **`layout`** (`SheetInfo.layout`, `SheetBlock.layout`) is the revision that last inserted,
  deleted or moved a sheet's rows, columns or cells (undo and redo count), or shifted its index
  (deleting an earlier sheet). It is kept with the sheets, so it survives restarts.
* **`base`** values are compared in the column's own type (`1.5` matches a DECIMAL `1.50`); sheet
  inputs match when equal or the same number (`1.50` and `1.5`). `null` (tables) or `""`
  (sheets) means "it was empty". A missing `base` or `generation`/`layout` means "do not check":
  the API stays usable by scripts that want last-writer-wins.

A refusal is a `conflict` error and changes nothing: a request is all or nothing. It carries
`moved: true` when what it addressed moved or is gone, so there is nothing to overwrite, only to
refresh. Without `moved`, cells hold values the user did not see. The browser then refreshes,
shows the other person's value and offers **Overwrite**, which resends the same change without
its bases. It is still for the same rows: when rows or columns of the sheet were moved since, also by
the same person, it is not saved, and a note says so. One such question is shown at a time. While it
is there, the next typed values that are refused go to a note. So does the value of a question that
nobody answers, because another message takes its place or 16 seconds have passed. **Close** gives the
value up. The note keeps the newest value of each cell until it is entered or discarded, or until one
that was entered later is saved in that cell. Then a question about the older one goes too. Who leaves
the workbook while a value waits in the note or in a question is asked first.

**Different cells never conflict**, even in the same row. **Area changes** (paste, fill, moving
cells, find and replace, SQL `UPDATE`/`DELETE`) replace what is in their area when they run.
They are refused if the area moved (`layout`, `generation`) but not because a cell inside it
changed. Overwriting the area is what they are for, and the history and undo keep what they
replaced.

**A command is for what was on the screen when it was given.** The browser takes that once, at the key or the
press, and for every menu when it opens (`web/src/aim.ts`): the sheet, its `layout`, the ids of the records in
its rows, and what the cells held. A menu that stays open, a question in a dialog or an earlier entry that is
still being saved changes nothing in it. So records are named by their ids, and positions go with the `layout`
of that moment. A change that names a place of a sheet and has no `layout` to send is checked in the page before
it goes. When the place cannot be told any more, nothing is sent and the person is told.

**Cells that are not read yet.** When a sheet was just opened, or the person went far away from what was on the
screen, its cells are "loading". The browser remembers what it read last in each cell, also of sheets that were
left (`web/src/known.ts`), and sends that as the `base`. It shows none of it, because it may be out of date. A
cell that was never read counts as empty.

* When the server refuses such a change, the browser reads the cells and the history once. If nobody else
  changed them since, it sends the change again with what they hold now. Otherwise the person is asked, as with
  any conflict. Of a cell that was never read, the question says that it was changed before it was on the screen.
* A paste, a fill and a move of cells have no bases. So the browser first reads the cells on the screen that were
  not read yet, and asks when one is not empty. Cells further down are replaced, as in any area. Somebody else
  can still change a cell between that look and the change.
* A selection of more than 100 rows or 32 columns is cleared or filled as a whole, whatever its cells hold. When
  it is cleared, the cells of it that were read before are compared.
* What this page put into a cell itself is known: an entry, a paste, a fill. A paste of formats alone makes no cell
  known. Nor does the person's own sort or *Remove duplicates*, which bring there what stood in other cells. Nor
  does Undo, which brings back what was there before, unless it takes back a value that they typed over a cell
  that was read. They are asked about what came there that way.
* The history cannot always tell. When somebody else changed several cells at once, the person is asked. So they are
  when there were 1,000 changes or more since the cell was read, or when cells of its sheet were moved since. But
  then a cell that is empty now is not asked about: there is nothing to lose.

**Known issues.**

* A sort of ordinary cells and *Remove duplicates* do not change the `layout`. So when somebody else does one of
  them while a menu is open, the page does not notice it, and *Delete row* deletes the row that stands in that
  place now. Changes that send a `base`, such as *Clear contents*, are refused, and the person is asked. (#481)
* A paste, a fill and a move replace what somebody else enters in their cells at the same moment, without a question.
  Undo brings it back. (#482)
* *Remove duplicates*, *Split text to columns* and *Group rows* name a place without the `layout` it was chosen in.
  When somebody else puts in, deletes or moves rows or columns before they are done, they are for the cells or
  rows that stand there then. (#473)
* When a value is refused, the status says "Saved" until the browser has read the cells again and can say why. That
  takes one more round trip. (#483)
* After the person's own sort or Undo, rows far down show their old values until they are read again. What is typed
  there is refused, and the question says that somebody else changed the cell. A paste there replaces the value
  without a question. Undo brings it back. (#485)

## Events, gaps and reconnects

* Every committed revision is announced to every open connection by at least one event that
  carries its number. Events are sent from the writer right after the commit, so they go out in
  revision order. A change with nothing to refresh is announced as `committed`. Tables and sheet
  cells changed through formulas get events of their own, with the same revision (`origin: 0`).
* A client keeps the highest revision it has seen (`web/src/revisions.ts`). An event more than
  one past it means something was missed: the client refreshes everything shown, as for `resync`.
  An event at or below it is a repeat or a late copy and is applied as usual (refreshing twice is
  harmless).
* A client that reads too slowly has its events dropped from that point until it catches up, then
  gets one `resync` naming the latest revision announced meanwhile. Replies are never dropped.
* The browser sends one table's or sheet's edits one after another, in the user's order. Fills,
  pastes, Undo and Redo, and rows and columns that are put in or deleted wait in the same line.
  Other changes, such as a sort, a merge or a format, are sent at once.
* It remembers the values it wrote until a fetch started after they committed replaces them. A
  quick second edit of the same cell is therefore based on the user's own value, not taken for
  someone else's change. Rows it just appended are edited by record (`first_appended`).
* Reads see committed changes only. The writer changes the sheet model in memory before it
  commits; a sheet read arriving meanwhile waits for the commit (or the rollback), so no
  connection sees a sheet change that is then taken back, for instance because its author
  left while it was being written (running work of a session that ends is interrupted).
* Work a session had queued or running when its workbook closed (idle, restart, shutdown) and
  that did not commit answers `unavailable`, never `cancelled`, so the client sends it again.
  `cancelled` is only ever the answer to the client's own `cancel`.
* `hello.revision` tells a reconnecting client how far the workbook got. The client reopens its
  views, refetches what it shows, and resends changes that were not acknowledged, each with its
  original `mutation_id`. A change that had committed is not applied again: the reply repeats the
  recorded result with `replayed: true`. One that had not is checked against its bases like any
  other, so if someone changed the cell meanwhile it is refused and reported, not silently
  applied over their value. A refused change is not recorded, so its id can be sent again once
  rebased.
* A change without an answer is kept in the page for 30 seconds, or for 60 minutes on the person's own
  computer. The page connects again by itself to send it, also when the workbook was closed for being
  idle. After that time the page gives the change up and says "Not saved". It does not wait longer,
  because a fill, a paste or a format has no bases to check: a late one could replace newer work.
* The time begins when the page notices that the connection is gone. From then on it goes on while the
  computer sleeps, and also when the clock of the computer is changed. A change that is on its way when the
  computer goes to sleep is not kept yet. The page sends it again when the computer is awake, however long
  that was, with its original `mutation_id`. If it had not arrived the first time, it arrives late.
* After an idle closing on a team server it is 90 seconds. A full server makes room only once another
  workbook was not used for 30 seconds, and a start waits in line for up to 60. While this page can reach
  the server, waiting longer does no harm: when somebody opens the workbook, this page is back within
  seconds. When the page itself has no network, others can change the workbook in all of that time.
* **A change that is given up takes others with it.** The page knows when the person made each change. What
  they made after the lost one, and before it was given up, they made on top of something that is not there.
  Of these the page gives up all that the server would not check: a fill, a paste of copied cells or over the
  edge of a table, an **Overwrite**, a format, rows and columns put in or deleted, a change of the sheets,
  Undo and Redo. A late fill would copy the cell without its value over what somebody else entered. Typed
  values, pasted text and edits of records go on in their order, because each has its bases. A typed value
  whose base is not known comes back to the person in a note. So does one that was typed over the lost one: its
  base is then what the cell held before both.
* The page names every change that was lost. It says "Not saved" until a change is saved that was made after
  the loss. One that was made before the loss and is saved later does not end that.
* An edit that waits in the page for the one before it has no time of its own yet. Its time begins when
  that one is saved or given up.
* The check of a formula is kept like the change that depends on it, and asked again first. So no
  formula is saved unchecked because the connection was lost.
* An entry can come back to the person: the server refused it, or could not check it in time. It keeps the
  base and the place it had when it was typed. So when it is entered again, a value of somebody else is a
  conflict as always. An entry that was refused as a conflict goes on from the value that the person was told
  about, and from what this page enters there after that, as with **Overwrite**. When rows or columns were
  moved since, also by the same person, it is not saved, and a note asks where it belongs. An edit of a table's
  record goes to that record, in whichever row it is now.

## Undo

A workbook has one undo log. Each change is one step in it, whatever it touched: ordinary cells,
a table's records, both at once (a paste across a table's edge), a sort or filter, an added,
renamed or deleted column, a move of a table on its sheet. The log is stored in the workbook file
(`_rf_steps`), in the same transaction as the change, so it survives a restart.

* **What a step holds:** for records, copies of the rows as they were before and after; for
  ordinary cells, the sheet engine's own differences; for views, columns, table places and
  comments, the value before and after. When it takes cells away that a formula over a table reads,
  it holds the text of that formula as well. When it gives a sheet a name, it holds which formulas said
  that name before. It also holds who made it, and the agent and run if an agent made it for them.
* **Undo** (`step_undo`) takes back the caller's own latest step, in both engines, in one
  transaction. It is a new change in the history. **Redo** (`step_redo`) puts back the caller's
  own step that was undone last, until they make another change. Someone else's step is never
  taken back this way. In `--auth local` every connection is the same person.
* **One step from History:** the list shows everyone's recent changes. An editor can undo or redo
  any one of them there, under the same rules.
* **When it is refused:** when something it would take back changed since, it is refused
  (`conflict`) and nothing changes. Examples: a cell holds another value now; a row it added was
  edited or deleted; the sort is another one now; rows, columns or cells of the sheet moved since,
  so its addresses are out of date; a column it set was deleted. Undo the later change first.
* **A formula that comes back reads the same cells as before,** or the undo is refused. It is refused
  when rows, columns or cells moved since on a sheet that the formula reads, and when that sheet was
  renamed, deleted or replaced by another one of its name. This is so for formulas on a deleted sheet,
  for calculated columns and for named ranges. The message names the sheet and the later change.
* **What deleted rows or columns took from formulas and names** comes back with them: a lost cell, and the edge of
  a range. The step keeps these formulas, and keeps them anew each time that the rows go. Undo is refused when
  one of them was changed since, or when rows, columns or cells moved on its sheet. The message names the
  cell or the later change. Formulas and names that were made since follow the rows.
* **A deleted sheet whose name is taken** does not come back. The message names the step that gave the other
  sheet this name: undo that one first. If you rename the other sheet by hand instead, formulas that say the
  name go on reading that sheet. When the other sheet was deleted as well, the first one still does not come back
  if formulas may have read the other one in between, or were entered for it. Undo the later changes first. If the
  tab on its left is gone, the sheet comes back after the nearest one on its left that is still there.
* **A name that a sheet got goes back alone.** A formula that names a deleted sheet reads the next sheet that
  gets this name. Undo of that does not take the formula along: it waits for the deleted sheet again. It is
  refused when somebody changed or moved such a formula since.
* **Steps that an earlier version made or undid last** keep less. Undo looks in the other steps for what they do
  not say. It is refused when nothing tells which cell or sheet a formula read. So it is when such a version
  deleted a row or column at the edge of a range that a formula over a table reads. Clear the cell that the message
  names, undo the deletion from Change history, and enter the formula again.
  In such a version names stood still when rows came or went. Undo of that is refused when somebody wrote a
  name since, or a formula if the sheet holds a table: undo that first.
* **Locks count as for any other change,** also on a hidden sheet: undo and redo change nothing that a
  lock protects, and do not take a sheet with locked cells away.
* **What does not block it:** a column added or renamed since, a table's sheet added or removed,
  and changes elsewhere in the workbook. Hiding or showing a sheet blocks only the undo of an earlier
  hide or show of the same sheet. A sheet that redo brings back is hidden if it was hidden when undo took
  it away. A new column that holds values in a row that undo would
  delete does block it: those values are someone's work.
* **What cannot be undone:** making or deleting a table, refreshing a table from its source, a
  change of more than 1,000,000 rows, a sheet change of more than 64 MB, and deleting a column of
  more than 20,000,000 rows. These are in the log with the reason. When such a change is
  the caller's latest, Undo says why and changes nothing. It never takes back an older change
  instead. The older ones can still be undone from Change history. A refresh that a schedule
  started and *Calculate now* are no changes of the caller: Undo passes over those two. A change that
  was written to a source is reverted in Review.
* **How long steps are kept:** the 200 used last, and at most 5,000,000 copied rows and 500,000
  sheet cells in all. The oldest go first; the newest always stays. A step that is gone does not
  block the others.

`undo` (table changes only) and `sheet_undo` / `sheet_redo` (steps that changed sheet cells) use
the same log and the same rules.
