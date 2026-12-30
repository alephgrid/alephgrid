# Keyboard shortcuts and commands

All workbook commands live in one registry (`web/src/commands.ts`, with the commands defined in
`web/src/workbookcommands.ts`). The grid gives every key
to the registry first; menus, the command palette (**⇧⌘K** / **Ctrl+Shift+K**) and the shortcut help
(**⌘/** / **Ctrl+/**) are generated from it. A test fails if two commands share a key in the
same context. Keys are ignored while an input method is composing (IME), so composing Japanese,
Chinese or Korean text never triggers a command.

**Mod** means ⌘ on macOS and Ctrl elsewhere (either is accepted).
Letter shortcuts follow the letter printed on the key for Latin layouts (AZERTY's A is A); on
layouts that type another script (Cyrillic, Greek, Hebrew) the physical key position is used, so
Ctrl+C still copies when the key types `с`.

## Grid (sheet unless noted)

| Command | Keys | Notes |
|---|---|---|
| Undo / Redo | Mod+Z / Mod+Shift+Z, Mod+Y | The caller's own last change in the workbook, whatever it was; refused when later work is in the way ([COLLABORATION.md](COLLABORATION.md)) |
| Copy | Mod+C | Tables and sheets. Copies displayed values as tab-separated text to the system clipboard, and from a sheet also an HTML table with raw values and basic formats for other spreadsheets (up to 100,000 cells); the copied range is outlined until Escape. Only shown rows are copied: a sheet's hidden rows and columns (a range filter's included) are left out of the text and of a paste in this workbook, and a filtered table copies the rows its filter keeps (at most 200,000 rows; use Export beyond that) |
| Cut | Mod+X | Sheets. Pasted on the same or another sheet of the workbook, the cells move (one undo step) and formulas that read them follow. Refused, with nothing changed and the reason at the cell, when the cut range has hidden rows or columns, is too large, or a sheet changed since the cut |
| Paste | Mod+V | System paste event. Cells copied in this workbook paste as cells (formulas translated, formats kept), on this or another sheet. Cells copied from a table paste into a sheet with their types: text stays text, so `007` keeps its zeros, and dates, times and numbers are ones a formula can use. Times with parts of a second or with a time zone, and days before 31 December 1899, paste as their exact text. So do decimals of more than 15 digits and whole numbers beyond 9,007,199,254,740,991. A shorter number keeps all its digits, but a cell without a number format may show it rounded or as `1.2E+10`. This paste replaces the format of a cell, so a date pasted into a cell with the format Text is a date there; Paste values keeps the format, and the date is text. Cells copied in other spreadsheets paste from their HTML table data: raw values, formats, borders and merged cells; their formulas paste as formulas when they read only the pasted cells, else as values (Paste special takes them); in a table only the raw values. Other text pastes as tab-separated values. In ordinary cells, plain text starting with `=` is entered as a formula, as if it was typed (Paste special, Values keeps it as text); text starting with `=` in HTML table data stays text. One undo step. A paste that is invalid, too large or read-only pastes nothing and says why at the cell |
| Paste values | Mod+Shift+V | Values without formulas and formats |
| Paste special… | Mod+Alt+V | A menu at the active cell: all / all with column widths / formulas / values / formats, and all or values transposed. Cells copied in this workbook, and text or HTML from other apps (All and Formulas take their R1C1 formulas when they parse; transposed, their values). The page reads the clipboard where the browser allows; otherwise it asks for Mod+V and pastes that as chosen. Not cut cells; formats only of plain text is refused |
| Fill down / right | Mod+D / Mod+R | Replace the browser's bookmark and reload keys while the grid has focus |
| Fill handle | Drag the square at the selection's bottom-right corner | Sheets. Down, up, right or left: two or more numbers continue their trend (1, 2 → 3, 4); one text cell ending in a number counts on (Week 1 → Week 2); weekday, month and quarter names continue by name in the same case (Mon → Tue, January → February, Q4 → Q1; Mon, Wed → Fri); one date counts on by day, dates on the same day of the month continue by month (Jan 15, Feb 15 → Mar 15; the 31st becomes the month's last day), other dates follow their trend; anything else repeats with formulas shifted. One undo step. Keyboard alternative: Fill down / right |
| Edit cell | F2, Enter | Handled by the grid. A cell that shows only a part of a date or time, such as `14:30` of `2027-01-04 14:30:15`, opens with all of it, to the second; `[h]:mm` opens as it is shown |
| Clear cells | Delete, Backspace | Handled by the grid |
| Select all | Mod+A | Sheets: first the block of filled cells around the active cell, then the whole sheet; from an empty cell, the whole sheet. Rows hidden by a filter inside the block are selected but left out of a copy. Tables: every row the current filter keeps |
| Select whole rows / columns | Shift+Space / Ctrl+Space | macOS uses Ctrl+Space for input sources by default; use the palette there |
| Print… | Mod+P | Opens the print view in place of the browser's own Print, wherever the focus is |
| Go to… | Mod+G | Sheets. Cell, range, other sheet or name |
| Bold / Italic / Underline | Mod+B / Mod+I / Mod+U | Sheets |
| Format cells… | Mod+1 | Number, alignment, font, border and fill in one dialog. Arrow keys move between its tabs and its number categories; Enter applies, Escape closes. In a Table it formats the selected columns |
| Link… | Mod+K | Ordinary cells. Mod+click opens a cell's link |
| AutoSum | Alt+= | One cell: `=SUM(…)` of the block above it, or else to its left, ready to change; Enter saves. Several cells: a total for each column or row. The toolbar button also has Average, Count numbers, Count all, Min and Max |
| Insert cells… / Delete cells… | Mod+Shift+= / Mod+- | Asks which way the other cells go. Whole rows or columns are inserted or deleted at once. Over a table: its rows |
| Today's date / the time now | Mod+; / Mod+Shift+; | A value that stays, not a formula |
| Format as table… | Ctrl+T, Mod+Alt+T | Ctrl on macOS too. Most browsers on Windows and Linux keep Ctrl+T: use Ctrl+Alt+T |
| Filter | Mod+Shift+L | Opens the filter of the column here; with a filter on, takes it off |
| Calculate now / this sheet | F9 / Shift+F9 | |
| Expand the formula bar | Mod+Shift+U | Also while editing |
| Open the list of allowed values | Alt+Down | On a cell that has a list. On a Table's column name it opens the column's menu |
| Flash fill | Ctrl+E | Ctrl on macOS too. Shows the result first; Enter fills, Escape dismisses |
| Show formulas | Ctrl+` | Ctrl on macOS too. Changes this window only |
| Leave full screen | Escape | Closes an open menu or dialog first |
| Move a split bar / remove it | Arrows / Delete | While the bar has the focus (Tab reaches it); Escape goes back to the cells |
| Group / ungroup rows or columns | Alt+Shift+Right / Alt+Shift+Left | Columns when whole columns are selected, else rows |
| Fold / show the group | Alt+Shift+Up / Alt+Shift+Down | |
| Format painter | Enter paints, Escape stops | Start it in the toolbar, the Format menu or the palette, then select the cells to paint |
| Total row of a Table | Left / Right, Enter | Tab reaches the row. Enter opens the choices of a column; Escape goes back to the cells |
| Slicer: move / size / remove | Arrows / Shift+Arrows / Delete | While the panel has the focus. Tab goes to its values, Up and Down move between them, Mod+click picks several |
| Find… | Mod+F | Tables search every row on the server; sheets the selected cells, this sheet or all sheets |
| Find and replace… | Mod+H, Mod+Shift+H | macOS keeps ⌘H for hiding the browser; use ⌘⇧H |
| Function help | Shift+F3 | |
| Command palette | Mod+Shift+K | |
| Next / previous part of the window | F6 / Shift+F6 | Toolbar, formula bar, the open find bar, cells, the note of an entry that was not saved, sheet tabs and the open side panel. Also while editing: what is typed is saved |
| Keyboard shortcuts | Mod+/ | |
| Move | Arrows, Tab, Home/End, PageUp/PageDown | Handled by the grid; Shift extends the selection |
| Move to the edge of the filled cells | Mod+arrows | A Table counts as ordinary cells, so a jump crosses its edge; Shift extends the selection |
| First cell, last used cell | Mod+Home, Mod+End | The last used cell is the last row and column that hold anything, a Table's records included |

## Shapes

While a shape on the sheet has the focus (Tab reaches the shapes after the cells):

| Command | Keys |
|---|---|
| Move | Arrows, 8 pixels at a time; with Mod, 1 pixel |
| Make larger or smaller | Shift+arrows |
| Turn by 15° | Alt+Left / Alt+Right |
| Write in it; leave the text | Enter or F2; Escape |
| Duplicate | Mod+D |
| Group / ungroup | Mod+G / Mod+Shift+G |
| Select all shapes | Mod+A |
| Arrange menu | Shift+F10 |
| Delete | Delete, Backspace |
| Back to the cells | Escape |

A checkbox in a cell changes with Space.

## Charts

While a chart on the sheet has the focus:

| Command | Keys |
|---|---|
| Move by a cell | Arrows |
| Make larger or smaller | Shift+arrows |
| Read the values, one category at a time | Alt+arrows |
| Edit the chart | Enter |
| Copy, download, move and template menu | Shift+F10 |
| Duplicate | Mod+D |
| Undo / redo | Mod+Z / Mod+Shift+Z |
| Delete | Delete, Backspace |
| Back to the cells | Escape |

A chart that fills its own sheet does not move, change size or leave the focus.

## Focus

Keys go to whatever has focus, in this order of precedence:

1. **An open menu or dialog.** Menus take Escape first (it closes them; from a submenu it goes back
   to the menu). Right or Enter opens a submenu, Left closes it, and typing goes to the item that
   starts with it. A panel that a menu opens takes the focus. A dialog keeps Tab
   and Escape inside it even when a click left focus elsewhere, and the dialogs beneath the
   topmost one are inert. Grid shortcuts do not run.
   A list of colors or choices open in a dialog takes Escape first. In a dialog that asks for cells,
   *Pick on the sheet* gives the arrows to the grid: Shift extends, Enter takes the cells, Escape goes
   back. In *Function help* the list is one Tab stop: the arrows, Page Up, Page Down, Home and End move in it.
2. **The cell editor or the formula bar** while editing. They keep every key, so Mod+A, Mod+C,
   Mod+V and Mod+Z act on the text, except Enter, Tab, Escape, F2 and F4, and the arrows while they pick cells (below). In the formula
   bar, Escape and a saved Enter return focus to the grid (a formula that does not parse stays
   where you typed it, in the cell or the bar, with the problem shown beside it); leaving the cell editor or the
   formula bar by clicking elsewhere saves the edit. A value that a table refuses stays the same way.
3. **The grid.** The command registry gets each key first, then movement keys; typing a
   character replaces the active cell. Escape drops the copied outline.
   On a sheet tab, the arrows, Home and End open other sheets and stay on the tabs. Enter goes to the cells.
4. **Other fields** (find bar, side panels, the SQL editor) keep their own keys; grid
   shortcuts do not run there.

## While editing (cell editor or formula bar)

| Command | Keys |
|---|---|
| Save and move down | Enter. After Tab it goes to the column where the row of entries began; Shift+Enter does the same upwards |
| Line break in the text | Alt+Enter (Option+Enter) |
| Expand the formula bar | Mod+Shift+U |
| Save and move right / left | Tab (accepts a suggestion first) / Shift+Tab. In the formula bar with nothing typed, Tab leaves the bar |
| Choose a suggestion | Down and Up, then Tab or Enter. The list has functions, tables, and the columns of a table after `[` |
| Discard | Escape |
| Cycle `$` anchors | F4 |
| Pick a cell for the formula | Arrows, after an operator, a bracket or a comma; Shift extends the range; Mod+arrow goes to the edge of the filled cells |
| Switch between picking cells and moving the caret | F2. Typing over a cell starts with picking; F2 or a click in the text starts with the caret |

## Audit of conflicts

| Key | Browser / OS default | Decision |
|---|---|---|
| Mod+D | Bookmark page | Used for fill down only while the grid has focus |
| Mod+R | Reload | Used for fill right only while the grid has focus; reload with the browser button or F5 |
| Mod+G | Find next | Used for Go to while the grid has focus |
| Mod+K | Focus search (some browsers) | Link while the grid has focus |
| Mod+Shift+K | Web console (Firefox) | Command palette |
| Mod+- , Mod+Shift+= | Zoom out, zoom in | Delete and insert cells while the grid has focus; zoom with Mod+= or the browser's menu |
| Ctrl+T | New tab | Format as table where the browser lets a page have the key (macOS). ⌘T is never bound |
| Mod+F | Find in page | Find bar while the grid has focus |
| Mod+H | Hide the browser (macOS), history (some browsers) | Find and replace; on macOS use Mod+Shift+H |
| Mod+1 | First browser tab | Format cells while the grid has focus |
| Mod+B, Mod+I, Mod+U | Bookmarks, page info, view source (some browsers) | Cell formatting in sheets while the grid has focus |
| Mod+Shift+V | Paste as plain text | Paste values while the grid has focus |
| Ctrl+Space | macOS input source switch | Bound, documented; OS may take it first |
| Cmd+Space, Mod+T, Mod+W, Mod+N, Mod+Shift+N, Mod+Tab | Spotlight, tabs, windows | Never bound (Ctrl+T: see above) |
| F5, F11, F12 | Reload, full screen, dev tools | Never bound |

## Browsers and platforms

The browser suite runs in Chrome (macOS in development, Linux in CI), and in Playwright's
Firefox and WebKit (the engine of Safari) on macOS with `E2E_BROWSER=firefox` or `webkit`.
Differences found there, and what users of those browsers should know:

| Browser | Behaviour | What to do |
|---|---|---|
| Safari | Tab moves only between text fields unless *Settings → Advanced → Press Tab to highlight each item* is on | Option+Tab reaches buttons, checkboxes and the schema tree |
| Safari | Clicking a button does not focus it | Dialogs keep Escape and Tab working wherever focus is |
| Safari, Firefox (macOS) | End and Home scroll a text field instead of moving the caret, as in native Mac apps | ⌘→ / ⌘← move to the end or start of the line; ⌘↓ to the end of the SQL editor |

Not verified: screen-reader announcements with VoiceOver, NVDA or JAWS (no automated
assistive-technology run is part of the suite), Windows browsers, physical non-US keyboards
(layouts are simulated with synthetic key events), and a real Mod+V into the grid in Firefox
(Playwright's Firefox does not turn Mod+V into a paste; the paste handling itself is tested in
Firefox with script-made paste events), and copying into other spreadsheet apps by hand. [ACCESSIBILITY_TESTING.md](ACCESSIBILITY_TESTING.md)
is the manual script for these. The palette and dialogs are checked with axe and keyboard-only
journeys in `web/e2e/commands.spec.ts`.
