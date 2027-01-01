# Interface design

The design system of the web client as built. The values below are read from
`web/src/tokens.css` and the style sheets. When this page and the code differ, the code is right:
fix this page or list the difference under [Known gaps](#known-gaps).

## Principles

- **A spreadsheet first.** Opening a workbook lands in its grid. A sheet holds ordinary cells and
  Tables: named blocks of real rows with headers, filters and typed columns. Importing, editing,
  calculating, filtering, summarizing, charting and exporting never require SQL.
- **Dense and sharp.** 24 px rows, 28 px controls, hairlines. No gradients on chrome, no glow, no
  emoji, no uppercase tracked labels, no cards inside cards.
- **One accent.** Emerald marks actions, focus and selection. Blue means an agent and nothing else
  in the workbook's frame. Amber means "waiting for you" and nothing else. Colour otherwise carries
  meaning: added, deleted, changed, chart series.
- **Direct manipulation.** Type in the cell or the formula bar. Use anchored menus and the
  right-hand panel. Dialogs are for work that needs a decision.
- **Honest states.** Never show **Saved** before the server has acknowledged the change. Every
  control works or says why it cannot.
- **Compatibility is a target, not a claim.** What is unsupported is said where it happens.

## Tokens

`web/src/tokens.css` holds every colour, size and font, for light and dark. The canvas grid reads
the same variables and repaints when the theme changes. The theme is light, dark or the system's
(`web/src/theme.ts`), kept in this browser and set as `data-theme` on `<html>`. Before the script
runs, the system's choice applies.

### Colour

| Token | Use | Light | Dark |
|---|---|---|---|
| `--surface` | Bars, panels, pages | `#FFFFFF` | `#131415` |
| `--head` | Quiet fills | `#F7F8F9` | `#191A1C` |
| `--float` | Menus, popovers, dialogs, toasts | `#FFFFFF` | `#1A1B1D` |
| `--float-line` | Their edge | `#E3E6EA` | `rgba(255,255,255,.12)` |
| `--field` | Inputs | `#FFFFFF` | `#17181A` |
| `--canvas` | Older screens' background | `#F7F8F9` | `#0D0E0F` |
| `--control` | Older screens' hover | `#F1F2F4` | `#222426` |
| `--hover` | Hover | `rgba(17,19,21,.05)` | `rgba(255,255,255,.06)` |
| `--press` | Pressed | `rgba(17,19,21,.09)` | `rgba(255,255,255,.10)` |
| `--scrim` | Behind dialogs, no blur | `rgba(17,19,21,.24)` | `rgba(0,0,0,.5)` |
| `--thumb` | Scrollbar thumb | `#C9CED4` | `rgba(255,255,255,.2)` |
| `--thumb-hover` | Thumb, hover | `#A3AAB2` | `rgba(255,255,255,.32)` |
| `--line` | Dividers | `#E9EBEE` | `rgba(255,255,255,.09)` |
| `--line-strong` | Strong dividers | `#D5D9DE` | `rgba(255,255,255,.16)` |
| `--control-line` | Edge of a control a person fills in | `#868C93` | `rgba(255,255,255,.36)` |
| `--text` | Text | `#111315` | `#EDEEEF` |
| `--text-2` | Secondary text | `#5C6268` | `#A8AEB5` |
| `--text-3` | Hints, disabled items | `#61676E` | `#989FA8` |
| `--accent` | The accent | `#047857` | `#34C38F` |
| `--accent-hover` | Accent, hover | `#036A4D` | `#4ACF9D` |
| `--accent-strong` | Accent text on tints | `#036C4E` | `#34C38F` |
| `--accent-fill` | Primary button | `#047857` | `#2AA878` |
| `--accent-fill-hover` | Primary button, hover | `#036A4D` | `#31B583` |
| `--accent-text` | Text on the fill | `#FFFFFF` | `#04140D` |
| `--accent-tint` | Faint fill | `rgba(4,120,87,.08)` | `rgba(52,195,143,.10)` |
| `--accent-soft` | Stronger fill | `rgba(4,120,87,.14)` | `rgba(52,195,143,.18)` |
| `--accent-line` | Accent edge | `rgba(4,120,87,.35)` | `rgba(52,195,143,.4)` |
| `--agent` | An agent | `#2563EB` | `#6EA0FF` |
| `--agent-text` | Text on it | `#FFFFFF` | `#06122B` |
| `--agent-tint` | Faint fill | `rgba(37,99,235,.08)` | `rgba(110,160,255,.12)` |
| `--danger` | Errors, destructive actions | `#C2362B` | `#F08A80` |
| `--danger-text` | Text on it | `#FFFFFF` | `#1B0A08` |
| `--success` | Connected | `#047857` | `#34C38F` |
| `--warn` | Needs a look: strong ink, not a colour | `#3D4348` | `#D0D4D8` |
| `--wait` | An agent's change waits for you: edges and marks | `#B7791F` | `#E3B55C` |
| `--wait-text` | The same, as text | `#8A5710` | `#E3B55C` |
| `--wait-tint` | Faint fill | `rgba(183,121,31,.10)` | `rgba(227,181,92,.12)` |
| `--seal` | Signed and applied | `#0F5F45` | `#6FBF97` |
| `--diff-add` / `-bg` | Added | `#1F7A4D` / `#E6F2EA` | `#7CC79D` / `#1C2B22` |
| `--diff-del` / `-bg` | Deleted | `#B3261E` / `#FBEAE8` | `#F2A49D` / `#33201E` |
| `--diff-mod` / `-mark` / `-bg` | Changed | `#1D4ED8` / `#2563EB` / `#E4EDFE` | `#9DBEFF` / `#6EA0FF` / `#1B2740` |

The older names `--bg`, `--panel`, `--border`, `--border-strong`, `--muted`, `--focus` and
`--brand-ink` are aliases of `--surface`, `--head`, `--line`, `--line-strong`, `--text-2`,
`--accent` and `--accent`.

### Grid colour

| Token | Light | Dark |
|---|---|---|
| `--grid-bg` | `#FFFFFF` | `#0D0E0F` |
| `--grid-line` | `#E9EBEE` | `#232425` |
| `--grid-header-bg` | `#F7F8F9` | `#191A1C` |
| `--grid-header-line` | `#D5D9DE` | `#343536` |
| `--grid-header-active` | `#DDEBE7` | `#1C2F29` |
| `--grid-gutter` | `#626870` | `#979DA4` |
| `--grid-placeholder` | `#EEF0F2` | `#1E1F21` |
| `--grid-formula-bg` | `#FAFBFB` | `#121314` |
| `--grid-comment` | `#5C6268` | `#A8AEB5` |
| `--table-head` | `#EDF6F3` | `#14231E` |
| `--sel-fill` | `rgba(4,120,87,.08)` | `rgba(52,195,143,.12)` |
| `--reference-0` to `-3` | `#0E7490` `#475569` `#8B1A1A` `#4D7C0F` | `#4FC3D9` `#B4C2CF` `#E5564A` `#9BC75A` |

### Chart series

| Tokens | Light | Dark |
|---|---|---|
| `--chart-0` to `-3` | `#008567` `#2878C8` `#C47919` `#C2362B` | `#32C99A` `#75ADFF` `#F1BA58` `#EF6B5E` |
| `--chart-4` to `-7` | `#168B98` `#718832` `#A05C38` `#526A7A` | `#58C8D0` `#B7CF70` `#DBA080` `#A3BBCB` |
| `--chart-8` to `-11` | `#003D2F` `#134E94` `#795934` `#8E2F2A` | `#B9FBDF` `#477FD9` `#8C6600` `#D9574C` |
| `--chart-12` to `-15` | `#056D7F` `#384400` `#5C1D00` `#33475B` | `#407178` `#D3F284` `#F9CAB4` `#CEDDE6` |
| `--chart-16` to `-19` | `#619676` `#0091EF` `#5A5A5A` `#7A6A00` | `#6FA88C` `#005EE5` `#BDBDBD` `#C9B458` |

The first series are green, blue, amber and red, so that neighbours differ in hue and not only in
shade. Purple and pink are not used in the app or offered in its color lists; a file or a custom
color may still have them.

### Type

| Token | Value | Use |
|---|---|---|
| `--font-ui` | Geist, then IBM Plex Sans and system fonts | Interface |
| `--font-mono` | Geist Mono, then IBM Plex Mono and system fonts | Name box, formulas, code, shortcuts |
| `--font-grid` | "Geist Tabular" (Geist with figures of one width) | Canvas grid |
| `--font-serif` | Source Serif 4 | Review and receipts only |
| `--text-xs` | 11 px | Shortcuts, chart ticks, tags |
| `--text-sm` | 12 px | Secondary text, status, row numbers |
| `--text-md` | 13 px | Controls, menus, cells |
| `--text-lg` | 14 px | Workbook name, panel titles |
| `--text-xl` | 16 px | Home headings |

Weights are 400, 500 and 600. Numbers that stack use tabular figures. Fonts are served by
Alephgrid itself from `web/public/fonts`.

### Spacing, radius, elevation, motion

| Item | Value |
|---|---|
| Gap between controls in a row | 4 px (2 px under 1240 px) |
| Panel body padding | 16 px |
| Home grid gap; section gap | 16 px; 32 px |
| `--radius` | 6 px: controls, rows, tiles |
| `--radius-lg` | 10 px: menus, popovers, dialogs, toasts |
| Cells | Square |
| `--shadow-sm` | Light `0 1px 2px rgba(16,24,32,.06)`; dark `0 1px 2px rgba(0,0,0,.4)` |
| `--shadow` (floating surfaces) | Light `0 12px 32px -8px rgba(16,24,32,.18), 0 2px 6px -1px rgba(16,24,32,.06)`; dark `0 16px 40px -8px rgba(0,0,0,.6), 0 2px 6px rgba(0,0,0,.35)` |
| `--ease` | `cubic-bezier(0.22, 1, 0.36, 1)` |
| `--dur-fast` | 140 ms: hover and press |
| `--dur-enter` | 200 ms: a menu, dialog or toast rising a few pixels |

Entrances move and do not fade, so text has full contrast from the first frame. Reduced motion
turns transitions and animations off.

### Control sizes

| Item | Size |
|---|---|
| `--control-h`: every control in the shell | 28 px |
| `--titlebar-h`: title row | 44 px |
| `--toolbar-h`: toolbar | 40 px |
| `--bar-h`: formula bar, bottom row | 32 px |
| `--panel-w`: right-hand panel | 340 px |
| Menu row | 32 px |
| Dialog buttons and fields | 32 px |
| Grid row; column letters row | 24 px; 24 px |
| Table header row | 28 px |
| Default column width | 104 px |

## Chrome

Three rows above the grid, the same on every sheet. Code: `web/src/shell/`.

1. **Title row.** The mark (back to all workbooks), the workbook name (click to rename), the save
   state with a dot, then the menus on the same row. At the right: agents working now, **Search
   commands** (⇧⌘K), **Connect agent**, **Share** where sharing is on, the theme button and **More**.
2. **Toolbar.** One row with hairline dividers: Undo, Redo; **Get data** (the one filled button);
   cell formats; filter and sort; chart, Analyze, custom
   functions; explorer, find, names, SQL (when the server allows it) and Export. When the
   selection is in a Table, a tinted group appears at the right end: the Table's name (a menu:
   rename, column formats, copy, export), Add column and Summarize. It replaces nothing.
3. **Formula bar.** Name box (112 px; click to type a cell, range or name), `fx`, the value or
   formula in mono. A chip at its right names the source of a Table (file or connection), with a
   popover: age, Refresh, Make an editable copy, Disconnect.

A row that runs out of room moves controls into **More tools**: the least used first, then the
words beside icons, then formats from the end. The Table group leaves last.

**Bottom row.** New sheet, all sheets (a searchable list), then the sheet tabs: one kind of tab,
a 2 px accent rule under the open one, a dot for a sheet's colour. At the right: "Calculating N
formulas…", the selection's statistics, the row count (a pill; tinted with a Clear action when
filtered) and zoom (50% to 200%).

**Narrow windows.** At 1240 px command search becomes an icon; at 1040 px so does Connect agent.
At 900 px the menus take their own row and a panel lies over the grid. At 760 px the footer
stays on one line: it shows the statistics that fit, and the name of the open sheet is never cut. It
takes a second line only for a hint or a status that needs one. With no room beside a menu, a submenu
opens under its item. At 520 px Connect agent, Share and theme move into More. The page does not
scroll sideways; the grid does.

The **explorer** (closed at first) lists sheets with their Tables, saved queries and custom
functions. The **SQL workspace** docks under the grid and is closed until opened.

The **Agent panel** has its own section [below](#agent-panel).

## Grid

`web/src/grid.ts`, drawn on a canvas.

| Part | How it looks |
|---|---|
| Column letters and row numbers | 12 px on the header colour. Those of the selection are tinted and bold |
| Grid lines | 1 px hairlines. A chosen fill covers them |
| Table header row | Faint accent fill, a kind glyph, the name in 600, a label tag when there is room, the filter caret. A 2 px accent rule under it |
| Table edge | 1 px strong line down the right side to the last record. No box |
| Table name | A tag in the top-left corner when the active cell is in the Table, with a lock when it is read-only |
| True/false | A centred checkbox; accent with a tick when true |
| Selection | 2 px accent rectangle, faint fill on a range, a small square fill handle. 1 px when the grid has no focus, and grey when another control has it |
| Sort and filter | An arrow and a filter mark on the header. A 2 px accent tick at the left edge of the row numbers of a sorted or filtered Table |
| Calculated column | Filled by one formula over the whole column; computed cells have a faint fill |
| Waiting cells | "…" before a first result. An old result is drawn quieter until the new one arrives |
| Loading | Grey bars where text will be |
| Comment | A corner triangle |
| Formula references | Dashed outlines in the reference colours, named when there are several |
| Copied range, fill drag | Dashed accent outlines |

Text on a coloured cell keeps at least 4.5:1: a chosen colour that would not read is darkened or
lightened as little as needed (`web/src/contrast.ts`). A number too wide for its column is never
cut into a different number.

A sorted or filtered Table shows its matching records packed from row 2; cells beside it stay.
Typing beside a Table starts a new column. A Table from a connected source is read-only: typing
in it opens a popover that offers an editable copy or, where the source allows it, editing here and
sending the changes back.

With write-back on, what waits to be sent is marked: an amber bar and a faint amber fill for a
changed cell or a new row, whose number also gets a "+"; a red bar, a red fill and struck text for a
row that will be deleted; a red "!" for a value that also changed at the source. The status bar says
what the marks mean. The chip counts the changes in amber, and only a conflict or a failed refresh is
red there.

### Editing and clipboard

- Typing replaces the cell. F2 or double-click edits it. Enter and Tab commit and move, with
  Shift the other way. Escape cancels the edit first.
- A formula starts with `=`: suggestions and argument help, reference picking with coloured
  outlines, F4 to cycle `$`.
- A paste that is invalid, too large or read-only changes nothing and says why in a note at the
  cell. One gesture is one undo step.

## Panels and dialogs

**One right-hand slot.** It holds one panel: Chart, Summarize, Custom functions, Analyze,
Conditional formatting (with Data validation and Lock cells), Trace cells or Agent.
Opening one closes the other. Empty, it takes no room. Each panel has a title, a close button and
closes on Escape. Opening a panel never changes the workbook.

- **Chart.** Type tiles (Column, Stacked, Bar, Line, Area, Scatter, Pie, Histogram,
  Combo), title,
  subtitle, data range, categories, series (show and rename), stacking, legend, axis (minimum,
  maximum, unit, start at zero, data labels, logarithmic). Only what applies to the type shows.
  Changes draw at once. At 900 px and below the panel sits under the grid.
- **Summarize.** Table, group columns, values (sum, average, count, minimum, maximum, count
  different), all or filtered rows, and where to put the result.
- **Rules.** Called Data validation, Conditional formatting or Lock cells, by the tab that is open:
  Validation, Formatting, Locks. The form for the selected cells, then a list
  of what this sheet has.
- **Trace cells.** Two lists: what the active cell reads, and what reads it. Each entry goes there.
- **Custom functions.** A list, then an editor with Function, Tests and Versions tabs. 480 px at
  first, resizable from 360 px while 560 px of grid remain. See [FUNCTIONS.md](FUNCTIONS.md).

**Get data** is one dialog: sources down the left, the chosen one at the right, one button at the
foot. File, Paste, SQL query and the databases this server can read end in a Table on a sheet of
its own, after a look at the first rows. Sources that are not turned on are listed under **Needs
setup**, each with the server flag to copy and the document to read, and no form.

## Agent panel

`web/src/shell/agentpanel.ts`, `agent.css` and `agentwords.ts`. It shows what connected agents do in this
workbook and asks for the decisions that are a person's. `chat.ts` and `assistantsettings.ts` hold the
built-in assistant.

**The way in.** A pill in the title row with a blue dot and the agent's name. When changes wait, it
has an amber edge and their number.

**The panel** takes the right-hand slot. It is 280 to 560 px wide, and a person can drag its edge. In
a window over 900 px it opens again by itself if it was open. At 900 px and below it lies over the
grid. At 520 px and below it sits under the grid, with 44 px buttons. From top to bottom:

| Part | What it holds |
|---|---|
| Header | The agent's initial on a blue mark, its name and when it was last active. A menu: connect another agent, clear the marks in the grid, make read only, remove its key |
| Not applied | Changes that could not be applied any more, with the reason and a request to copy for the agent |
| Decision cards | One for each change that waits, under "Needs your decision" |
| Permission line | What applies at once and what waits, in a sentence, with **Change** |
| Now | What the agent is doing, its step and its last step, with **Stop**. After a stop the card says so and offers **Resume** |
| Changes | The last 100 steps: time, label, Show and Undo, or why a step cannot be undone. A step you approved says so |

**Chat.** The **Ask** button opens the same panel on its Chat tab; the parts above are the Changes tab. A
person's messages stand at the right. What the assistant did is one plain line for each step, with a mark, the
cells as a link, and the query it ran folded away. Changes that wait stand after the conversation as
the same decision cards. The box at the bottom sends with Enter, and its button is **Stop** while the
assistant works. An answer is drawn as text, lists, tables and links to cells. It never makes a web
link or loads a picture. The chat follows the end until the person scrolls up. Without a key the tab
says what is sent and to whom, and asks for a key. An empty chat offers three questions made from the
open workbook.

**A decision card** has an amber edge. Its title is a sentence made from what the server counted, such
as "Deletes 3 rows of orders", never from the agent's words. The agent's own words are quoted under
it. Then come the reason it waits, how much changes, up to five rows before and after, and whether it
can be undone. The buttons name the act: "Keep rows" and "Delete 3 rows". The button that destroys
something is red; otherwise it is emerald. **Show in sheet** goes to the cells.

**In the grid.** Cells an agent changed have a corner mark, and a changed column has a blue tint with
"Changed by" and the name. What a decision card is about has an outline and a name tag: blue, or red
for a deletion. The tab of a sheet with changes has a dot.

**Three colours, one meaning each.**

| Colour | Means |
|---|---|
| Emerald | The accent: what a person can do, focus, selection |
| Blue | An agent: its name, its marks, its tint |
| Amber | Waiting for you. Never a general warning |

## Home

The first page of a server without accounts (`web/src/localhome.ts`), at most 1168 px wide.

1. **Four start tiles**, one size: Blank workbook, Open a file, Get data, sample flights.
2. **Workbooks** with search (`/`), sort (last opened, name, size) and cards or list. A card
   shows the first cells of the first sheet, contents, size and age. Its menu: Open, Open in new
   tab, Rename, Duplicate, Download as Excel, Delete (with Undo).
3. **Two panels**: Work with an agent (what to paste into the agent, keys in use) and Data
   sources.
4. A foot line: total size, "Drop a file anywhere", deleted workbooks, version.

A file dropped anywhere opens in a new workbook. A workbook made only to reach Get data goes
again if nothing is added. A window that can only read says so and how to get a writing one.

### Hub

With accounts or teams, the first page is the hub (`web/src/main.ts`): a sidebar (all workbooks,
recent, starred, spaces, trash; Administration for administrators), search, recent cards and a
sortable list with menus that follow the person's role.

## Menus, command search, keyboard

Menus: File, Edit, View, Insert, Format, Sheet, Formulas, Data, Tools, Help. Commands of one
kind stand in a submenu, so no menu is longer than the window. They, the toolbar, command
search and the shortcut list use one set of commands. A command that cannot run stays reachable
and says why in place of its shortcut ("SQL is off on this server").

### Command inventory

| Menu | Holds |
|---|---|
| File | New sheet, templates, Get data, versions, Export, print, rename workbook, all workbooks |
| Edit | Undo and redo (named after the step), paste special, go to, find, find and replace |
| View | Zoom, Freeze, Split, show formulas, gridlines, headings, page-break preview, windows, saved views, comments, explorer, Theme |
| Insert | Chart, pivot table, sparklines, slicer, link, comment, note, checkbox, Picture, Shape, symbol, Rows and columns, table, Table from SQL query, Page break, sheet, sample flights |
| Format | Format cells, cell styles, conditional formatting, text style, Number, Merge, Rows, Columns, column formats, format as table, format painter, clear formatting |
| Sheet | New sheet and what can be done to the open one, locks and protection included |
| Formulas | Function help, AutoSum, named ranges, custom functions, trace, evaluate, watch, possible mistakes, calculation options, links to other workbooks |
| Data | Get data, connected tables, sort, filter, data validation, remove duplicates, split text, flash fill, summarize, analyze, subtotals, consolidate, What-if analysis, Table |
| Tools | SQL workspace, dashboards, change history, evidence pack, compute and size, command palette |
| Help | Function help, keyboard shortcuts, tips, tour |

**Command search** (⇧⌘K) is a search field over one list, with shortcuts at the right. ⌘/ lists
every shortcut. The toolbar is one Tab stop; arrows move along it. Shift+F10 and the menu key
open the menu of the cell, column, row or tab. See [KEYBOARD.md](KEYBOARD.md).

## Navigation and object identity

A workbook has sheets. A sheet holds cells, charts and Tables. A workbook is addressed by its id
(`/w/<id>`), so renaming keeps its link. Sheets keep a stable internal id; comments, rules and
charts attach to it and follow renames and moves.

## Component states

| Family | States |
|---|---|
| Buttons | Primary, secondary, ghost, icon, destructive; hover, focus, pressed, disabled with a reason, busy (cannot be pressed twice) |
| Fields and choices | Empty, filled, focus, invalid with linked error text, disabled, read-only. Menus and lists are drawn by the app, not by the browser |
| Menus and popovers | Anchored, kept in the window, closed by Escape or a press outside, focus returned |
| Toasts | Bottom centre, one at a time, the fact and its action. Never the only place a form's error shows |
| Dialogs | Titled, focus kept inside, Escape closes, focus returned |

## Screen states

| State | What shows |
|---|---|
| Empty workbook | "This workbook is empty", with Get data, New blank sheet, the sample, and Start with SQL when allowed |
| Empty sheet | A quiet hint: paste data, drop a file, or connect a database |
| Empty Home | "No workbooks yet", under the start tiles |
| Loading | Bars in cells; a drawn empty grid on a card; placeholder rows in the hub |
| Calculating | "Calculating N formulas…" in the bottom row, after a short delay |
| Chart redrawing | Marks fade and a small badge sits in the chart |
| Error | A toast, and the same text beside the field or in the panel. The view keeps its last good state |
| Load failed | The reason and Try again |
| Paused | "This workbook is paused", whether everything is saved, and Open again |
| Offline | The save state below; a panel keeps what was typed and turns Run and Save off |
| Read-only | **View only** by the save state; change commands disabled with the reason. A reading window on Home says how to get a writing one |
| Not visible | **Not found**, never forbidden |

The save state by the workbook name, first match wins:

| Text | Meaning |
|---|---|
| **Not saved** | A change was lost while the connection was down, and none waits for the connection now. The tooltip names what was lost. It stays until a change is saved that was made after the loss |
| **Not saved: open Alephgrid again** | The server restarted; changes are kept in this window |
| **Not saved yet: reconnecting** | Changes are kept and sent again |
| **Paused** | The workbook's compute sleeps, and no change waits to be sent |
| **Connecting…** | First connection |
| **Reconnecting…** | Retrying |
| **Saving…** | Changes are on their way |
| **Saved** | The server has acknowledged every change |

## Charts

`web/src/charts.ts`, plain SVG in theme colours. Charts are placed on a sheet and are also drawn
by Analyze.

- Types: column, bar, line, area, scatter, bubble, pie, histogram, mixed, and stacked columns in
  `charts.ts`; waterfall, funnel, pareto, box, stock, radar, treemap, sunburst and gauge in
  `chartkinds.ts`.
- **Not by colour alone.** Series that fill an area also have a light texture, which gets stronger in print
  and when the system asks for more contrast. Trendlines are dotted, a fall in a waterfall has a signed label,
  a rise in a stock chart is hollow, and radar series differ by dash and mark. Parts of a treemap and
  a sunburst are named in place.
- **Right axis.** In mixed and line charts, and in column and area charts that are not stacked, a
  series can use the right axis, which has its own ends and unit. One series always keeps the left.
  By itself, a line goes right in a mixed chart when it is over four times smaller or larger than the
  bars, and in the other types a series goes right when it is under 2% of the largest.
- **Colour follows the series' place** among the series drawn: first emerald, second blue. Lines
  also differ by dash, so colour is not the only sign.
- **Zero baseline.** Column, bar, area and mixed charts start at zero. Line and scatter fit the data.
  A person can change it. A bar axis that does not start at zero shows a break mark.
- Title from the data, or a sentence such as "Count by carrier".
- Hairline guides, 11 px tabular ticks, legend placed automatically or by choice.
- The tooltip is dark in both themes. Other categories dim to 70%.
- A selected chart has an accent edge, eight handles and a small bar: type, Edit, Duplicate,
  Delete, More. Delete offers Undo. Arrow keys read values.
- Every chart also carries its values as a table for screen readers.
- Limits: 100 categories, 1,000 points, 20 series, 8 pie slices, 50 charts on a sheet.

## Accessibility

| Target | Value |
|---|---|
| Text contrast | At least 4.5:1, both themes, coloured cells included |
| Edges of controls and focus | At least 3:1 (`--control-line`) |
| Focus | A 2 px accent outline; never removed without a replacement |
| Keyboard | Every command; selection and editing without a pointer |
| Names | Icon buttons have a name and a tooltip; icons are `aria-hidden` |
| Canvas | A hidden row and announcer give the active cell, its column and its state to screen readers |
| Status | Save state, toasts and results are announced politely |
| Colour | Never the only signal |
| Motion | Off with reduced motion |
| Zoom | Usable at 200% |

Manual checks: [ACCESSIBILITY_TESTING.md](ACCESSIBILITY_TESTING.md).

## Wording

- Plain words and short sentences. No server, type or protocol names in messages.
- Sentence case. No uppercase labels, no exclamation marks, no hype.
- Say what happened, then what to do next. Confirmation buttons name the act.
- A disabled control gives its reason.
- Counts use thousands separators. "1 row", "2 rows".
- Dates read one way (`shortStamp`, `shortDay` in `web/src/format.ts`).
- No claim the program cannot back: no "Saved" or "Applied" before it is true.

## Review and receipts

Shown only when the server runs with the `review` feature. The inbox lists changes agents
propose. A change's page reads top down: who and when, one sentence made from the counted effect
(never by a model), what needs a look, then the rows as a redline. An applied change has a
receipt. Titles and sentences here use the serif face. The **seal**, a small ring in seal green,
appears only where something was signed and applied.

## Guided tour

`web/src/tour.ts` and `web/src/toursteps.ts`. It walks through the product on the real screens,
one element and one action at a time, and waits for the real result. The steps are fewer without
Review. Nothing is blocked; Escape ends it; a reload resumes it. It starts by itself only on a
first visit to an empty hub, never under automation or with `?notour`. Help > Take the tour
starts it again.

## Icons and brand

`web/src/icons.ts` and `web/src/shell/icons16.ts` hold line icons drawn for Alephgrid: a 16 px
size, a 1.5 px line, `currentColor`. The mark is `brandMark` in `icons.ts`, with copies in
`web/public/favicon.svg` and `assets/brand/`. Font licences are beside the fonts in
`web/public/fonts`.

## Known gaps

| Gap | Now |
|---|---|
| Get data sources | Fewer are ready than planned; the rest are under Needs setup |
| Older screens (dialogs, hub, SQL, Review) | 32 px buttons, some 4 px and 8 px radii, 13.5 px body text and sizes outside the type scale |
| Row number hover in a sorted or filtered Table | "Row N in the original order" can be wrong after inserts and deletes |
| Gutter tick for sorted or filtered Tables | Built. The engineering plan says it was removed on purpose; the owner has not settled it |
| Chart colours | Twenty series colours, not the eight of the design papers |
| Warning colour | A general warning is strong ink. Amber is only for changes that wait for you |
| Small widths | At 360 px a wide chart scrolls sideways and the statistics line can be cut |
| Verification | Contrast is set from token values; screen readers and browsers other than Chromium were not checked for the new screens |
