# Interface design

The rules the web UI follows: grid first, quiet chrome, color only where it carries
meaning. This page is the contract for the shell, its states and its brand assets; screens add
their own detail on top. Concept images are design proposals, never evidence that something
works.

## Principles

- **The spreadsheet is the product.** Opening a workbook lands in its grid; a new workbook opens
  into a blank sheet with the grid focused. Importing, editing, calculating, filtering,
  summarizing, charting and exporting never require SQL.
- **SQL is optional.** The SQL workspace stays closed until someone opens it, and a server can
  turn it off. No spreadsheet workflow needs a query as a workaround.
- **Direct manipulation.** Type values and formulas in the cell or the formula bar. Prefer
  anchored menus and side panels to dialogs; keep blocking dialogs for consequential decisions.
- **Density over decoration.** No large greetings, metric cards, gradients, glow or heavy
  shadows. Decorative separators never replace control boundaries or focus outlines.
- **Honest states.** Never show **Saved** before the server acknowledged the change. Every
  shipped control works or says why it cannot. Sleeping compute is normal, not a failure.
- **Compatibility is a target, not a claim.** Unsupported operations are disclosed where they
  happen, never silently changed in meaning.

## Themes and tokens

Light, dark, or the system's choice (`web/src/theme.ts`). The choice is kept in this browser
only and set as `data-theme` on `<html>`; every color is a CSS token in `web/src/styles.css`,
and the canvas grid reads the same tokens and repaints when the theme changes.

| Token | Light | Dark |
|---|---|---|
| `--canvas` (hub background) | `#F6F5F1` paper | `#121211` graphite |
| `--bg` (surfaces, dialogs) | `#FFFFFF` | `#1A1A18` |
| `--panel` (bars, sidebar) | `#F3F2EE` | `#1A1A18` |
| `--control` (hover, pressed) | `#ECEAE4` | `#262522` |
| `--border` / `--border-strong` | `#E4E2DC` / `#CFCCC4` | `#2B2A27` / `#3A3935` |
| `--text` / `--muted` | `#15171A` / `#5B5F66` | `#ECEAE4` / `#A3A098` |
| `--accent` (primary actions: ink) | `#15171A` | `#ECEAE4` |
| `--focus` (selection, focus rings) | `#2B59D9` cobalt | `#7C9BFF` |
| `--diff-add` / `--diff-add-bg` | `#1F7A4D` / `#E6F2EA` | `#7CC79D` / `#1C2B22` |
| `--diff-del` / `--diff-del-bg` | `#B3261E` / `#FBEAE8` | `#F2A49D` / `#33201E` |
| `--diff-mod` (changed: gutter mark and text) | `#7A5C00` | `#E8C26A` |
| `--diff-mod-mark` (changed: the redline's gutter) | `#B08300` | `#E8C26A` |
| `--diff-mod-bg` (changed cells) | `#FFF0B3` | `#3A3216` |
| `--seal` (signed and applied) | `#0F5F45` | `#6FBF97` |
| `--danger` | `#B3261E` | `#F2A49D` |
| `--scrim` (behind dialogs; no blur) | ink at 32% | black at 55% |

Shape and motion are tokens too: `--radius` 4 px for controls and rows, `--radius-lg` 8 px for
floating surfaces (menus, popovers, dialogs, toasts, cards), which is a 4 px row inside 4 px of
padding; `--ease` `cubic-bezier(0.22, 1, 0.36, 1)` with `--dur-fast` 140 ms for hover and press and
`--dur-enter` 200 ms for a menu, dialog or toast that rises a few pixels (no fade, so text keeps
its contrast from the first frame). Nothing loops, lifts or scales on hover; a pressed button
scales to 0.98. Reduced motion turns all of it off.

The direction is "Redline and Ledger": the product is about inspection and evidence, so it
borrows from proofreading marks, legal redlines, accounting ledgers and code review, not from
AI products. Primary buttons are ink on paper (paper on graphite). One cobalt marks selection
and focus. Green, red and amber mean added, deleted and changed rows or cells and are never
decorative; seal green means signed and applied. No gradients, glass or sparkles; agents get
monogram tiles, never robot icons or emoji. Formula reference colors stay distinct and carry
labels, so hue is never the only signal. Every focus ring, focused field border and selection
is cobalt; ink is never a focus color. Starred items are ink, not yellow (amber means changed).

The signature is the **seal**: a small ring in seal green. It appears only where something was
signed and applied (the receipt, the Applied state, an evidence pack result) and nowhere else.
The two places that get rich detail are the redline of a change and its receipt; the chrome
around them stays ink, paper and one cobalt.

The type is IBM Plex Sans for the interface and IBM Plex Mono for data, ids, hashes and SQL,
both with tabular numerals, plus Source Serif 4 only for documents of record: changeset titles
in review, the sign-off sentence and receipts (all SIL OFL 1.1, `web/public/fonts`). Body text
is 13–14 px and never below 12 px (11 px only for keycaps, tags and the old value struck above
a changed cell); controls are compact with 4 px radii (8 px on floating surfaces), hairline rules
instead of shadows, and a 4/8/12/16/24/32 px spacing scale. Weights are 400 and 500, with 600
for page and dialog titles and the wordmark; nothing is 700 or heavier. Labels are sentence
case: no uppercase or tracked labels (section labels are 12 px, 500, muted), and ids and hashes
are never transformed. No italic for emphasis. Dates read one way on every screen ("6 Dec 2026,
15:40" in the browser's locale; `shortStamp` and `shortDay` in `web/src/format.ts`). Charts use
ink first, then cobalt, rust, teal, plum and ochre (the formula reference hues).

## Workbook layout

1. **Top bar**: the mark (back to all workbooks), the workbook name (click to rename), the
   connection and save state, the menu bar, and on the right command search (⌘K), Share,
   History, Compute and theme. From 1100 px the name and the menus share one row, so the grid
   starts a row higher. A snapshot's state is one thin line under the toolbar (it says so only
   when it is stale or was changed by hand). The first-run tips are one thin line under the
   toolbar until dismissed.
2. **Menu bar**: File, Edit, View, Insert, Format, Data, Tools, Help, built from the same command
   registry as the toolbar, the palette and the shortcut help. Commands that do not apply to
   the current tab are disabled with the reason in place of their shortcut ("Sheets only",
   "SQL is off on this server"). The Format menu shows sheet or table formatting to match the
   tab. Clipboard and selection commands live on the keyboard, the cell menu and the palette.
3. **Toolbar**: the explorer toggle, then the commands used most as icon buttons with tooltips.
   Sheets show undo, redo, named ranges and go to, with a cell-format row below; tables show
   views, filter, add column, format and find / replace. Import, Analyze, Functions and Export
   follow; SQL appears only when the server allows it.
4. **Formula bar**: name box, `fx`, the cell's value or formula.
5. **Grid**, then the **tab bar**: new table or sheet, the searchable list of every table and
   sheet (type to narrow, Enter to open), the tabs, the selection's statistics (Sum and Avg of
   the cells' values, not their display) and the row count.

A viewer's workbook says **View only** beside the save state; commands that would change it are
disabled with that reason, and the server refuses them anyway.

### Command inventory

Each command and the task that delivers it; `e2e/commandinventory.spec.ts` runs every visible
one in a table and a sheet (it opens its tool or is disabled with a reason, and opening and
closing tools saves nothing).

| Menu | Commands | Tasks |
| --- | --- | --- |
| File | New sheet · Import file… · Export CSV / CSV for Excel or Sheets / Parquet / JSON lines · Export .xlsx (compatibility notes first) · Rename workbook… · All workbooks | 2.02 · 2.05, U.07 · 1.05, SEC.13 · 2.03, F.13 · U.02 · U.02 |
| Edit | Undo, Redo (sheets; tables via Change history) · Paste special… · Go to… · Find… · Find and replace… | 2.04 · F.04d · F.03 · U.17 (tables), S.04 (sheets) |
| View | Zoom in / out / 100% · Freeze and unfreeze rows and columns · Explorer · Saved views… · Light / Dark / System theme | S.08 · S.05 · U.04 · 2.07 · U.01 |
| Insert | Sheet · Column… · Named range… · Table from SQL query… · Demo data | 2.02 · F.08 · F.03 · 4.05 · SEC.11 |
| Format | Sheets: bold, italic, underline · number formats with examples · merge and unmerge · conditional colour, allowed values, rules · clear formatting. Tables: Format table… | S.01 · S.02 · S.05 · S.10 · S.01 · 6.06 |
| Data | Filter… · Analyze… · Dashboards… · Data tools… | U.16 · U.15 (6.01, 6.03) · 6.02, U.19 · F.12 |
| Tools | SQL workspace · Functions… · Change history… · Compute and size… · Command palette | U.05 (phase 4) · U.06 · 7.09 · 7.13–7.16, U.09 · F.04, U.12 |
| Help | Formula help · Keyboard shortcuts · Take the tour | F.03 · F.04, U.12 · guided tour |

The **explorer** (collapsed by default) lists tables with row counts, sheets, saved queries and
functions; each opens from there. The **SQL workspace** docks under the grid: drag its top edge
or use the arrow keys on it to resize, collapse it to its title bar (draft, result and a running
query are kept), maximize it over the grid, close it with its button or Escape; a separator
under the editor sets the editor's height. Every result names the tables and revision it read
and turns stale when one of them changes; runs are kept in a History tab in this browser. SQL
reads whole tables: when the grid shows a filtered, sorted or narrowed view, the workspace says
so and offers that view's rows as SQL only on request. **Analyze** and **Functions** open as side panels beside the grid, one at a time; the
table import review is a side pane too. Dialogs are for XLSX imports, formatting and data
tools, history, compute and confirmations.

## Hub

A quiet sidebar (all workbooks, recent, starred, spaces, trash, theme; Administration for
administrators) and a main column: search, the current scope's title with **Open file** and
**New workbook**, up to three cards for recently opened workbooks (icons only; no workbook data
is loaded to draw them), and a sortable list with a per-workbook menu that respects roles. A
file dropped anywhere on the page is imported. Search, sort and scope are kept when you come
back from a workbook.

**Get started** (first run) is three ledger lines above the list: bring in data (choose a file
or sample data), connect an agent (Agent connections of a space the person owns), review its
first change (Review). A finished step shows a filled tick. It shows while the library is
empty, and afterwards until an agent is connected to a space the person owns; Hide puts it away
in this browser. Its **Take the tour** button starts the guided tour (below). Below 900 px the sidebar becomes a compact header (mark, theme and
Administration, then the library, spaces and trash as rows that scroll sideways); below 520 px
the recent cards give way to the list.

## Review and receipts

The inbox sits in the same shell as the workbook list (the sidebar, with Review first and the
count of what waits). It lists what waits for this person, newest first: the agent's tile, the
title, and one sentence made from the counted effect ("AP assistant · Changes 3 rows of
invoices"), with a flag when the agent read text that could carry instructions ("Look closely")
and a note when approving it makes other waiting changes stale. The batch button appears once
something is ticked.

A change's page reads top down. The header says who proposed it and when, the title in serif,
one sentence of what it does ("Changes due_date on 3 rows of invoices."), how it is approved,
and either what needs a look or one line saying the controls are in order. The sentence is made
from the counted effect, never by a model: it is evidence, not advice. The redline is in the
middle; numeric columns read right-aligned, and on a narrow screen the columns a change sets
come right after the first. The side column holds the receipt once applied, the agent's reason
in serif, then each control as a one-line row that opens to its detail (approval, checks,
budgets, evidence, rows read, track record, proof): a control that fails starts open, and one
in order stays closed. Fingerprints and the operation sit under Proof. With one table the
table's name and counts in words sit above the redline instead of in a column. The bar at the bottom says
what applying means while it waits, and what happened once decided, in the past tense; keyboard
hints show only the keys that do something. The **receipt** is a paper card with a dashed tear
line, the seal, "Signed and applied", one sentence (revision, who signed, when) and the receipt
number, effect and revisions in mono; when the receipt number is not in the page (after a
reload), it says that evidence packs for the period include it. The sign-off sheet repeats the
sentence and lists the tables with their counts, the checks and the effect digest before
**Sign and apply**. Below 900 px the columns stack and the bar's buttons take the full width.

## Guided tour

The tour (`web/src/tour.ts`, its steps and words in `web/src/toursteps.ts`) walks a first-time
person through the product on the real screens, one element at a time: bring in data (sample
flights), see the big table and run a query, connect an agent (the MCP setup), let the built-in
Sample agent propose a change, open it in Review and read the redline, sign it off, read the
receipt, revert it. Fourteen steps.

- **One element, one sentence or two, one action.** A step leaves its element undimmed with the
  cobalt ring of focus (elements read alongside it get a hairline), says what it is, and asks
  for one thing in its own line ("Click Run."). The card names the step ("Step 3 of 14"), a
  title in sentence case, and offers Back and Skip tour; only informational steps have Next.
- **It waits for the real action.** A step is done when the screen shows the result (a route,
  a dialog, a state the server reports such as Applied), never on a timer. Steps move past
  what is already done, skip what does not apply (SQL turned off, no space the person owns),
  and fall back to the control that reopens a closed dialog. Back returns to a step even if its
  action already happened; it waits until the person uses its element again.
- **Nothing is blocked.** The scrim takes no clicks, so the target and the rest of the page work
  as usual, and a dialog the step does not point into (a password prompt) is not dimmed. Away
  from a step's screen, the card says where the tour continues and offers to go there.
- **Quiet.** Paper card, hairline, 8 px corners, no arrow, no progress bar, no celebration;
  words follow the rules above (no exclamation marks, no hype, sentence case). The scrim is the
  dialog scrim token, so it works in both themes. Below 600 px the card is a sheet along the
  bottom, or the top when the element is low. Reduced motion turns the card's rise off.
- **Keyboard and screen readers.** The card is a non-modal dialog: focus moves into it at each
  step, Tab goes through its buttons and then to the step's element, Escape ends the tour. A
  polite live region reads each step.
- **Remembered in this browser** (`localStorage` key `alephgrid-tour`, read and written in
  `try`/`catch`): a reload resumes the same step; Done or Skip tour ends it for good. Help >
  Take the tour (also in the command palette) and the hub's Get started panel start it again.
- **Starts by itself once:** on the hub, on a first visit (no tour state in this browser) with
  an empty library, for a person who can add workbooks. Never under automation
  (`navigator.webdriver`, so the e2e specs and the screenshot script are not disturbed) or with
  `?notour` in the address; `?tour` starts it on any page (`e2e/tour.spec.ts`).
- **The sample change** (`POST /api/tour/sample`, people only, authorized like making a
  workbook; `crates/alephgrid-server/src/tour.rs`): a workbook "Sample: invoices" (an `invoices`
  and a `payments` table) and one pending changeset from a connection named "Sample agent",
  proposed through the normal changeset path, so it is previewed and waits for a person; the
  server never applies it. The connection reads only that workbook, its token is never shown or
  kept, and it is revoked right after proposing (so it never counts as a connected agent). With
  accounts, the agent acts for the person who asked, so the sample goes into a space of their
  own, "Sample space of …", made once with self-approval allowed; the tour's text says so.
  Their other spaces keep their settings.

## Editing, selection and clipboard

- Typing replaces the selected cell; F2 or double-click edits it. Enter, Shift+Enter, Tab and
  Shift+Tab commit and move; Escape cancels the edit before it closes anything else.
- Formula mode starts with `=`: an anchored suggestion list, argument hints, click-and-drag
  reference picking with colored ranges, and F4 to cycle `$` anchors. The draft and caret
  survive picking.
- Mod+A selects text in an editor; in the grid it selects the filled block, then everything.
- Copy outlines the copied range until Escape. A paste that is invalid, too large or read-only
  pastes nothing and says why; nothing is silently truncated. One gesture is one undo step.
- Shortcuts are platform-aware and come from one registry; see [KEYBOARD.md](KEYBOARD.md).

## Panels, tools and drafts

Opening a tool never changes the workbook. Insert chart shows an unsaved preview until
**Create chart**; rules and allowed values are saved by their explicit Add button; Analyze
stores nothing until Save. Cancel, Escape or switching sheets leaves the workbook as it was.
Changes to an already placed object save at once and say so, and deleting one offers Undo.

Side panels keep their draft, tab and scroll while closed, return focus to their trigger, and
can be resized by pointer or arrow keys while leaving the grid usable (the Functions panel stops
where 560 px of grid would remain). Opening a panel keeps the selection, scroll position and any
draft in the grid. Function authoring (Code, Tests, Docs, Versions) is described in
[FUNCTIONS.md](FUNCTIONS.md); calling a function never opens the panel.

## Component states

| Family | States every instance handles |
|---|---|
| Buttons | Primary, secondary, ghost, icon, destructive; hover, focus-visible, pressed, disabled with a reason (its tooltip and accessible description, `disabledFor` in `web/src/ui.ts`), busy (`aria-busy`, cannot be pressed twice, `busy`); icon-only buttons have a label |
| Inputs and choices | Empty, filled, focus, invalid with linked error text (`aria-invalid`, `aria-describedby`, focus moved to the field), disabled or read-only; keyboard-operable lists and groups |
| Menus and popovers | Anchored, kept inside the viewport, dismissed by Escape or outside click, focus returned to the trigger; real shortcuts shown; a disabled item stays reachable by keyboard (`aria-disabled`) and shows its reason in place of the shortcut |
| Grid | Active cell, range, copied range, frozen, hidden and read-only cells, editor, errors |
| Feedback | Saving and saved, progress with cancel, retry, toasts (never the only place an error of a form, dialog, panel or pane is shown: it also goes into that surface's alert line, `toastError(e, near)`; confirmations wait for the server and keep a refusal), empty, loading and denied |
| Dialogs | Labelled title, focus kept inside, Escape closes, focus returned; used for consequential or necessary decisions only |

Progress reflects measured work, or is indeterminate when the total is unknown. A cancel is
pending until the server acknowledges it.

## Connection and save state

Shown next to the workbook name (`renderStatus` in `web/src/workbook.ts`). The first matching
line wins:

| State | Text | Meaning |
| --- | --- | --- |
| Save failed | **Not saved** | A change was lost while the connection was down; the tooltip asks to check and redo the last edits |
| Unsent changes | **Unsaved changes** | Kept in the page and sent again when the connection returns |
| Paused | **Paused** | The workbook's compute sleeps; continuing resumes it |
| Connecting | **Connecting…** | First connection, or after a server restart |
| Disconnected | **Reconnecting…** | Retrying; edits are queued |
| Sending | **Saving…** | Changes are on their way |
| Acknowledged | **Saved** | Shown only after the server has acknowledged every change |

Unacknowledged edits are resent after a reconnect and applied at most once
(`e2e/savestate.spec.ts`, `e2e/resilience.spec.ts`). Leaving the workbook before they are
acknowledged asks first, whether through the mark, a menu link or the browser's Back button;
closing the tab gets the browser's own warning.

## Screen states

| Screen | Empty | Loading | Working | Failed / refused |
| --- | --- | --- | --- | --- |
| Hub | Get started (three steps) and "No workbooks here yet. Open a file or start a new workbook."; no spaces: "Ask an admin to add you to one."; search: "No workbooks match …" with Clear search | The sidebar and placeholder rows ("Loading workbooks"), only when loading takes a moment | — | "Workbooks couldn't be loaded" with the reason and Try again (search, sort and scope kept); a workbook that is gone or in another space → "Workbook not found" with Back to workbooks; unauthenticated → sign-in page, then back to the same path |
| Grid (tables) | Empty table with the append row | Placeholder bars in cells being fetched | Busy overlay for long view changes | Error toast; the view keeps its last good state |
| Grid (sheets) | "Empty sheet" in the status bar | Placeholder bars in cells being fetched | — | Refused edits explain why (allowed values, covered merged cells, a stale layout, someone else's change) and keep the cell's value |
| Formula bar | — | — | — | "Formula not saved: … Fix it, press Escape to discard…" with the draft kept |
| Import | — | Upload progress | Import progress bar with **Stop import**; the pane stays open to retry | The problem and, when known, a one-click fix ("Import “col” as … and try again"); cancelling leaves no staged file |
| SQL workspace, Analyze | Hints for a first query or analysis; Analyze without tables says how to get one | Running indicator with Cancel, then "Cancelling…" until the server answers | Queued and running jobs | The error with its position; results stay until replaced |
| Compute | Sleeping is described as normal | Starting / waiting in line | Running, resizing (restart) | Failed with the reason, Cancel and Restart |
| Agent requests | — | — | A request that outlives its wait is a job (`job_status`) | Tool errors carry a recovery hint; cancelled jobs are discarded |
| Dialogs and panes | "No … yet." lines (rules, comments, connections, proposals, backups) | "Loading…" | Buttons disabled while a change is in flight | Errors in the dialog's alert line; input kept |

Objects a person cannot see are reported as **not found**, never as forbidden, so an id from
another space reveals nothing. Actions the role does not allow are disabled in menus and refused
by the server (`tests/teams.rs`, `e2e/teams.spec.ts`).

## Navigation and object identity

```
Hub (/)                 All workbooks · Recent · Starred · Spaces (sidebar) · Trash
 └─ Space               sidebar entry; menu: Rename…, New workbook here, Library…,
                        Members… (or Who has access…), Service tokens…, Agent connections…,
                        Settings…, Delete space
     └─ Workbook        /w/<id>; title, connection/save state, Share
         ├─ Tables      tabs; header menus, filters, views (saved per table)
         ├─ Sheets      tabs; colour, hide, duplicate, reorder
         ├─ Queries     SQL workspace (saved and live queries, versions)
         └─ Functions   Functions panel (versions, pins, publication)
```

- A workbook is addressed by its id; renaming or moving it keeps its link. Deep links survive
  sign-in: the login page returns to the path that sent it.
- Tables and sheets are addressed by name inside a workbook. The active tab is marked
  (`aria-selected`), and the explorer highlights the same object.
- Sheets keep a stable internal id. Comments, rules and charts attach to it, so they follow
  renames and tab moves.

## Accessibility and narrow windows

Keyboard-only use of selection, editing and every command; visible focus; screen-reader names
for cells, errors and controls; 200% zoom; reduced motion (transitions off); at least 4.5:1
contrast for text and suitable contrast for controls, focus, charts and selection in both
themes. At narrow widths the explorer collapses, the menu bar scrolls and the page never scrolls
sideways; the grid scrolls on purpose. Automated checks run axe in both themes; the manual
script is [ACCESSIBILITY_TESTING.md](ACCESSIBILITY_TESTING.md).

## Release journey

The end-to-end check of the spreadsheet-first contract (`e2e/spreadsheetfirst.spec.ts`, plus
`e2e/analyst.spec.ts` for refresh and export): from the hub, create a workbook and import orders
and customers; select, copy and paste with the keyboard; type a lookup into the grid and fill
it; compute conditional totals; filter; build a chart from a preview; undo and redo; refresh
data; reopen; export. SQL stays closed throughout, routine formulas need no dialog, and values,
persisted state and failure behaviour are asserted, not just screenshots.

## Icons and brand assets

`web/src/icons.ts` holds line icons drawn for Alephgrid on a 24-unit grid, 1.75 stroke,
`currentColor`; they are not copied from an icon set. Icons are decorative (`aria-hidden`); the
control holding one carries the accessible name.

| Asset | In the repository | Origin |
|---|---|---|
| Mark | `web/src/icons.ts` `brandMark`, `web/public/favicon.svg`, `assets/brand/` | Supplied by the project owner and refined in the Alephgrid brand kit (October 2026). The app draws it without its tile, colored by `--brand-ink` and `--accent` so it reads on both themes |
| Wordmark ("alephgrid") | `assets/brand/*.svg`, text in the app | Brand kit; logo lettering outlined from Manrope. In the app the wordmark is live text |
| Typefaces | `web/public/fonts`: IBM Plex Sans and Mono (`IBM-Plex-OFL.txt`), Source Serif 4 (`Source-Serif-4-OFL.txt`); Manrope (`OFL-Manrope.txt`) for the brand kit | Manrope, SIL Open Font License 1.1, from google/fonts (retrieved 30 October 2026). Keep the OFL notice with the font |
| Colors | `web/src/styles.css`, this page | Brand kit tokens (forest, emerald, mint, paper, ink) and a neutral dark palette |
| Screenshots | `assets/screenshots/` | Taken from the running product by `web/scripts/readme-screenshots.mjs` |

The brand kit's concept boards are AI-generated design proposals: they guide the design, are not
shipped assets, and are not evidence of shipped behaviour. Reuse terms for the original brand
artwork (outside the font's OFL) are the project owner's decision and have not been chosen yet.
