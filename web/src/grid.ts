// Canvas-rendered, virtualized grid. Only visible rows are ever requested or drawn,
// so the same code scrolls 100 rows or 1,000,000,000 rows.

import type { Chip } from "./chips";
import { HEADER_ROOM } from "./sheetmodel";
import { MAX_SHEET_ROWS, type Write } from "./cache";
import type { Since } from "./known";
import { isLight, readable } from "./contrast";
import { EdgeScroll, edgeStep } from "./edgescroll";
import { placeInk } from "./formulaink";
import { applyReferenceLock } from "./references";
import { placeToast } from "./ui";
import { BAR, LEAST, SplitBars, type PaneAt, type Split } from "./panes";
import { THEME_EVENT } from "./theme";
import type { CellBar } from "./sheetrules";
import type { Align, CellValue, Column } from "./types";
import type { CellStyle, SheetRange, SparkKind } from "./protocol";
import { drawSparkline } from "./sparklines";
import { cellInk, drawShaped, fontStack, isShaped, neededHeight, rules, scriptShift, scriptSize, textPad } from "./celltext";
import { drawLine } from "./cellborders";
import { editText, noText, putText, type TypedText } from "./textkeys";
import { editorLines, insertLineBreak, isLineBreak } from "./textlines";

export interface Cell { r: number; c: number }
/** The selection of a sheet and how far it is scrolled, in pixels. */
export interface GridPlace { active: Cell; anchor: Cell; x: number; y: number }
export interface Range { r0: number; c0: number; r1: number; c1: number }

/** What to draw in a cell. */
/** A change that waits to be sent to a connected Table's source. */
export type Pending = "changed" | "new" | "deleted" | "conflict";

export interface GridCell {
  text: string;
  align: Align;
  /** A Table's column header, a true/false value drawn as a checkbox, or the cell that adds
   *  a column to the Table at its left. */
  kind?: "header" | "check" | "add";
  /** In a Table's column: its text never runs into the next cell. */
  owned?: boolean;
  /** It shows a change that waits to be sent to the source, and what that is. */
  pending?: Pending;
  about?: string;
  /** The Table column's name, for the screen reader. */
  field?: string;
  /** Its value has not arrived yet: a bar holds its place. */
  loading?: boolean;
  /** In a column a formula computes. */
  computed?: boolean;
  /** An earlier result, shown while a new one is calculated. */
  stale?: boolean;
  /** Its first result is still being calculated: "…" holds its place. */
  waiting?: boolean;
  /** Its text follows a chosen number format, so it is not rounded to fit. */
  exact?: boolean;
  fill?: string;
  /** In a Table: on a band of a banded one, or in a header that stands out more. */
  band?: boolean;
  /** A formula shown in place of its result: in the code font. */
  code?: boolean;
  /** A checkbox's state. */
  on?: boolean;
  /** Its values, drawn as chips. */
  chips?: Chip[];
  /** Header: the kind of values, the sort, whether a filter reads it, its label tag (C1). */
  glyph?: "text" | "number" | "date" | "bool" | "formula";
  sort?: "asc" | "desc";
  filtered?: boolean;
  tag?: string;
}

/** A Table as the grid marks it: its columns, its last record's row, and whether a filter hides
 *  records or its values come from elsewhere. */
export interface GridTable { name: string; c0: number; c1: number; lastRow: number; filtered: boolean; sorted: boolean; readOnly: boolean }

export interface GridModel {
  rowCount(): number;
  /** Columns and rows kept in view while scrolling (S.05). */
  frozen(): number;
  frozenRows(): number;
  /** The columns, named by letter. */
  columns(): Column[];
  tables(): GridTable[];
  /** Whether a rule gives the cell a list to choose from: an arrow at its right edge. A Table's
   *  column shows it in the active cell only. */
  picks(r: number, c: number): "always" | "active" | null;
  /** Whether the cell is locked: the active one shows a padlock. */
  locked(r: number, c: number): boolean;
  /** Why the cell's value breaks its rule, if it does. */
  problem(r: number, c: number): string | undefined;
  /** Whether the cells whose values are not allowed are circled. */
  circled?(): boolean;
  /** What may be a mistake in the cell's formula or value. */
  check?(r: number, c: number): string | undefined;
  /** What is drawn in a cell from other cells. */
  spark(r: number, c: number): { kind: SparkKind; values: (number | null)[] } | undefined;
  /** The note on a cell. */
  note(r: number, c: number): string | undefined;
  /** The bar a rule draws behind the cell's text. */
  bar(r: number, c: number): CellBar | undefined;
  /** Load the cells of one frame: the scrolled part first, then the frozen parts. */
  ensure(regions: Range[]): void;
  /** Rendered cell, null when empty, undefined while loading. */
  cell(r: number, c: number): GridCell | null | undefined;
  /** The cell's format (S.01), if any. */
  style(r: number, c: number): CellStyle | undefined;
  /** What a row's number says when pointed at, "" for nothing. */
  rowTitle(r: number): string;
  /** Whether the row is a new record that waits to be sent: its number gets a "+". */
  rowIsNew(r: number): "filled" | "blank" | null;
  /** Whether the cell has a comment (S.11). */
  comment(r: number, c: number): boolean;
  /** Text shown in the editor (a formula's source). */
  editText(r: number, c: number): string;
  /** What an edit of the cell is checked against on the server (the value shown when
   *  editing starts), or undefined while it is loading. */
  base(r: number, c: number): CellValue | undefined;
  /** Where Ctrl/Cmd and an arrow key goes from a cell, as far as this page knows; used when
   *  `GridHandlers.jump` has no answer. */
  edge(from: Cell, dr: number, dc: number): Cell;
  /** The last row and column that hold something (Ctrl/Cmd+End). */
  lastUsed(): Cell;
}

/** Cells an agent changed: a corner mark on each, or for a whole column one on its header and a
 *  tint. `except`: cells a person changed since. */
export interface AgentCells { span: Range; title: string; column: boolean; except: Range[] }

/** Cells a waiting change of an agent touches, outlined with the agent's name. */
export interface AgentOutline { ranges: Range[]; name: string; danger: boolean }

const within = (s: Range, r: number, c: number): boolean => r >= s.r0 && r <= s.r1 && c >= s.c0 && c <= s.c1;

/** One cell edit; `base` is the cell's value when the user started editing it. */
/** `from`: the cells of this workbook that the value was copied from. */
export type GridEdit = { r: number; c: number; value: string | null; base?: CellValue; from?: SheetRange[];
  /** Typed into this one cell: when it is refused, the text is kept to be corrected. */
  typed?: boolean;
  /** When the person entered it: its place among all changes of this page. It stays that when it is sent again. */
  entered?: number;
  /** The value it is checked against is not `base`: it was made over a change of ours that was still
   *  on its way, or before an Undo was on screen. */
  over?: Write | "undo";
  /** This edit itself, for the ones made over it. */
  write?: Write;
  /** Where it stood when it began. */
  began?: Began;
  /** Its cell was not read when it was made: `base` is what the person saw there last, and this is when. */
  since?: Since;
  /** Its record, which can have another row by the time it is saved, or the new row it is in. */
  record?: number; added?: NewRow };
/** A row that entries of ours add to a Table: its record, once it was added, and the row it follows. */
export interface NewRow { record?: number; refused?: boolean; after?: NewRow }
/** Where an edit stood when it began: rows and columns can move while the person types. `lay`: the
 *  stamp of the sheet's rows and columns, and the revision known to be in it; `own`: what this person moved
 *  since counts too. In a Table its column, and its record or new row;
 *  `order` until its first rows are read: what is known of their order (`TableArea.order`). */
export interface Began {
  lay?: { layout: number; at: number; own?: boolean };
  table?: string; column?: string; record?: number; generation?: number; order?: string; added?: NewRow;
  /** See `GridEdit`. */
  since?: Since;
  /** The entry of ours in an ordinary cell that was saved and not read since, when its text does not tell
   *  what the server has now. */
  over?: Write;
}

/** What an edit is checked against: what its cell had when it began, and where that stood. */
export interface EditStart { base?: CellValue; began?: Began }
/** The same for one that was refused and goes on: it is saved after rows that this person moved since. Every
 *  other edit is saved before them. */
export const goesOn = ({ lay, ...began }: Began): Began => ({ ...began, lay: lay && { ...lay, own: true } });

/** What a press is for: cells, whole columns, or all of the sheet. */
export type PressedOn = "cells" | "columns" | "all";

/** Why what was done after a press is given up. */
const MOVED_BEFORE = "The rows or columns moved before the click", STILL_MOVED = "The rows or columns were still being moved";

/** A press with the pointer that waits for the rows, with how far the grid was scrolled then. `same`:
 *  whether the place shows what it showed; `drag`: where the pointer went on to, until it was let go (`up`). */
interface Press { press: "down" | "double" | "menu"; e: MouseEvent; at: Cell; x: number; y: number; same: () => boolean; gone?: boolean; drag?: { e: MouseEvent; at: Cell }; up: boolean }
/** What waits for the rows, in the order in which the person did it. */
type Kept = KeyboardEvent | { text: string; html?: string } | { command: () => void } | Press;

/** A key that writes a character. With AltGr some are written while Ctrl counts as down. */
const prints = (e: KeyboardEvent) => e.key.length === 1 && ((!e.metaKey && !e.ctrlKey) || e.getModifierState("AltGraph"));

export interface GridHandlers {
  /** Keys wait for rows that are being moved, with this text in them; null when they do not any more
   *  (see `holdKeys`). */
  keeping?(text: string | null): void;
  /** What was done meanwhile is given up: `entries` are entered nowhere, `commands` are not carried out.
   *  `pressed`: the cell for which it was typed, when it was pressed on a place that has something else now.
   *  `held`: what comes next is given up too, and added to this, until the person says to go on (see
   *  `goOn`). A call without it after such ones is the last. */
  notEntered?(entries: string[], commands: boolean, why?: string, pressed?: Cell, held?: boolean): void;
  /** What the person did before is carried out now: it is for what the cells show now. */
  again?(): void;
  /** Cells are pressed while rows are being moved: tells later whether they show the same. */
  seen?(range: Range, on: PressedOn): () => boolean;
  /** Whether somebody else changed one of these cells since the rows began to move, and so why nothing is
   *  entered there; null when nobody did. */
  others?(range: Range): Promise<string | null> | null;
  /** A cell was pressed with ⌘ or Ctrl: open its link. False when it has none. */
  follow?(cell: Cell): boolean;
  referencePick?(range: Range, phase: "start" | "move" | "end"): boolean;
  /** A key in the editor over a cell, before the editor takes it; true when it is dealt with. */
  editorKey?(e: KeyboardEvent, input: HTMLTextAreaElement): boolean;
  /** The caret was put somewhere in the editor with the pointer. */
  editorPressed?(): void;
  /** A cell was double-clicked; true when that is dealt with and it is not opened. */
  /** Whether a double click on this cell opens something else than the cell. */
  opensElse?(cell: Cell): boolean;
  doubleClick?(cell: Cell): boolean;
  /** Whether a cell may be selected; left out, every cell may. */
  selectable?(at: Cell): boolean;
  selectionChanged(range: Range, active: Cell): void;
  commitEdits(edits: GridEdit[]): Promise<boolean>;
  headerMenu(col: number, clientX: number, clientY: number): void;
  /** The filter popup of a Table column (its header's caret, or Alt+↓), under this point. */
  headerFilter(col: number, clientX: number, clientY: number): void;
  /** Editing is about to start (`typed`: with this character): false when the cell is not
   *  edited in place, and the handler did or said something else. */
  beforeEdit(cell: Cell, typed?: string): boolean;
  /** Where an edit that begins in `cell` stands. */
  began?(cell: Cell): Began;
  /** Whether a copy of ours has not reached the clipboard yet. */
  copying?(): boolean;
  /** The text being typed in a cell, after each change; null when that ends without a change. */
  editing?(text: string | null): void;
  /** The arrow of a cell with a list was clicked (or Alt+↓ pressed): offer its values under it. */
  pick(cell: Cell, box: DOMRect): void;
  /** A checkbox was clicked, or Space pressed on it. */
  toggleCheck(cell: Cell): void;
  /** "Add column" beside a Table was clicked. */
  addColumn(col: number): void;
  /** A selection too large to clear was asked to be cleared. */
  tooManyToClear(cells: number, limit: number): void;
  rowMenu(row: number, clientX: number, clientY: number): void;
  copy(range: Range): void;
  /** Where Ctrl/Cmd and an arrow key goes from a cell: the edge of the filled cells, or null
   *  when that cannot be told now. */
  jump?(from: Cell, dr: number, dc: number): Promise<Cell | null>;
  /** Whether a selection in a Table can be continued with the fill handle. */
  fillsTable?(source: Range): boolean;
  /** Sheets: the fill handle was dragged from `source` to `target` (which contains it). */
  dragFill?(source: Range, target: Range): void;
  /** Escape dropped the copied (or cut) range. */
  copyCancelled?(): void;
  /** Sheets: the block of filled cells around a cell, for Ctrl/Cmd+A. */
  region?(at: Cell): Promise<Range | null>;
  /** A paste: the clipboard's text and, when another app put it there, its HTML. */
  paste(at: Cell, text: string, html?: string): void | Promise<void>;
  columnResized(col: number, width: number): void;
  /** A row's height was dragged or auto-fitted (sheets, S.05). */
  rowResized?(row: number, height: number): void;
  /** Auto-fit a column from all of its cells (double-click on its edge); true when handled. */
  autoFit?(col: number): boolean;
  /** A split bar was moved or taken away. */
  splitChanged?(): void;
  /** Escape on the cells with no copied range to drop. */
  escaped?(): void;
  /** After each frame: overlays (sheet charts) follow scrolling and zoom. */
  afterDraw?(): void;
  undo?(): void;
  redo?(): void;
  /** The command registry gets each grid key first; true when it used the key. */
  command?(e: KeyboardEvent): boolean;
}

export const ROW_H = 24;
/** The most a row of a Table grows for wrapped text: five lines. */
const WRAPPED_MOST = 86;
/** Grown rows remembered before those far from view are measured again when they return. */
const GROWN_KEPT = 5_000;
/** The narrowest a column can be dragged: a few letters, or the plus of "Add column". */
const MIN_COLUMN = 24;
/** The height of the column letters; 0 on a sheet that hides its headings (`setShows`). */
let HEADER_H = 24;
/** A brush, light with a dark edge so that it shows on both themes; its tip is the point. */
const BRUSH = "M20.5 3.5 11.5 12.8M12 12.6c1.6 1.3 1.8 3.4.5 5.1-1.8 2.5-5.8 3.6-9.8 3 1.4-1 1.8-2 1.9-3.7.3-3.2 4.6-6.7 7.4-4.4Z";
const PAINT_CURSOR = `url("data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="#fff" stroke-linecap="round" stroke-linejoin="round"><path d="${BRUSH}" stroke="#fff" stroke-width="4.5"/><path d="${BRUSH}" stroke="#111315" stroke-width="1.75"/></svg>`)}") 3 21, copy`;
const MAX_SCROLL_PX = 8_000_000;
/** Cells cleared at once at most. */
const CLEAR_LIMIT = 100_000;
/** Width of the part of a Table's header cell that opens its filter. */
/** How strong the tint of a data bar is. */
export const BAR_ALPHA = 0.28;
/** Room for the arrow of a cell with a list. */
const PICK_W = 22;
const CARET_W = 22;
/** Room for the padlock of the active cell, beside its value. */
const LOCK_W = 20;

interface Palette {
  references: string[];
  bg: string; grid: string; headerBg: string; headerText: string; text: string; muted: string;
  selFill: string; selBorder: string; activeHeader: string; placeholder: string; formulaBg: string;
  ui: string; mono: string; danger: string;
  gutter: string; headerLine: string; accentText: string; comment: string;
  agent: string; agentTint: string; agentText: string; dangerText: string; tableHead: string; tableHeadStrong: string; band: string; accentSoft: string; faint: string; checkFill: string; checkMark: string; accent: string; axis: string; wait: string; waitTint: string; waitText: string;
}

function palette(): Palette {
  const s = getComputedStyle(document.documentElement);
  const v = (name: string) => s.getPropertyValue(name).trim();
  return {
    references: [0, 1, 2, 3].map(i => v(`--reference-${i}`)),
    bg: v("--grid-bg"), grid: v("--grid-line"), headerBg: v("--grid-header-bg"), headerText: v("--text"),
    text: v("--text"), muted: v("--muted"), selFill: v("--sel-fill"), selBorder: v("--focus"),
    activeHeader: v("--grid-header-active"), placeholder: v("--grid-placeholder"), formulaBg: v("--grid-formula-bg"),
    ui: v("--font-grid") || "system-ui, sans-serif", danger: v("--danger"), mono: v("--font-mono") || "ui-monospace, monospace",
    gutter: v("--grid-gutter"), headerLine: v("--grid-header-line"), accentText: v("--accent-strong"), comment: v("--grid-comment"),
    agent: v("--agent"), agentTint: v("--agent-tint"), agentText: v("--agent-text"), dangerText: v("--danger-text"),
    tableHead: v("--table-head"), tableHeadStrong: v("--table-head-strong"), band: v("--table-band"), accentSoft: v("--accent-soft"), faint: v("--text-3"),
    checkFill: v("--accent-fill"), checkMark: v("--accent-text"),
    accent: v("--accent"), axis: v("--control-line"),
    wait: v("--wait"), waitTint: v("--wait-tint"), waitText: v("--wait-text"),
  };
}

/** The baseline that puts capitals and figures of `size` exactly between `top` and `bottom`:
 *  half their height (0.71 of the size in Geist) below the middle, on a whole pixel. */
const baseline = (top: number, bottom: number, size: number): number => Math.round((top + bottom) / 2 + size * 0.355);
/** The same in a row: its first pixel is the line of the row above. */
const rowBaseline = (y: number, h: number, size = 13): number => baseline(Math.round(y) + 1, Math.round(y) + h, size);

export class Grid {
  readonly host: HTMLDivElement;
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private scroller: HTMLDivElement;
  private spacer: HTMLDivElement;
  private editor: HTMLTextAreaElement;
  private colors = palette();

  private widths: number[] = [];
  private colX: number[] = [0];
  /** How far the pane worked in is scrolled, and where it starts and ends; all of the grid
   *  unless the sheet is split (see `panes.ts`). */
  private scrollX = 0;
  private scrollY = 0;
  private split: Split | null = null;
  private pane: PaneAt = { x: 0, y: 0 };
  private originX = 0;
  private originY = 0;
  private bars: SplitBars;
  private expectTop = -1;
  private width = 0;
  private height = 0;
  private dirty = false;

  active: Cell = { r: 0, c: 0 };
  private anchor: Cell = { r: 0, c: 0 };
  private dragging: "cells" | "cols" | "rows" | null = null;
  private resizing: { col: number; startX: number; startW: number } | null = null;
  private resizingRow: { row: number; startY: number; startH: number } | null = null;
  /** S.05: rows whose height differs from ROW_H (0 = hidden), sorted, with the running
   *  height difference before each, so positions stay O(log n) for a million rows. */
  /** The heights somebody set, and those worked out for wrapped text in Tables. */
  private ownRows: { index: number; size: number }[] = [];
  private grownRows = new Map<number, number>();
  private rowIdx: number[] = [];
  private rowSize: number[] = [];
  private rowCum: number[] = [0];
  /** S.05: merged ranges of the sheet; the top-left cell holds the value. */
  private merges: Range[] = [];
  private editing: Cell | null = null;
  /** The edited cell's value when editing started (see `GridModel.base`). */
  private editingBase: CellValue | undefined;
  private editingBegan: Began | undefined;
  private referenceAnchor: Cell | null = null;
  /** A fill-handle drag in progress. */
  private fillDrag: { source: Range; target: Range } | null = null;
  /** The copied range, outlined until Escape, an edit or a cut's paste. */
  private copied: Range | null = null;
  /** A refused paste's reason (or paste special's next step), see `showNote`. */
  private note: { el: HTMLDivElement; onClose?: () => void } | null = null;
  private referencePicked = false;
  private references: Range[] = [];
  private referenceHues: number[] = [];
  private referenceNames: string[] = [];
  /** Widths of the Tables' name tags in the corner, by name. */
  private tagWidths = new Map<string, number>();
  /** Removes every listener this grid added (including window and media-query ones). */
  private abort = new AbortController();
  private observer: ResizeObserver;
  private themeObserver: MutationObserver;
  private frame = 0;
  private disposed = false;
  /** Screen-reader view of the canvas: the active cell and a polite announcer. */
  private a11yRow: HTMLDivElement;
  private editorRow: HTMLDivElement;
  private a11yCell: HTMLDivElement;
  private announcer: HTMLDivElement;
  private announced = "";
  private announceTimer = 0;
  private static nextId = 1;

  constructor(private model: GridModel, private handlers: GridHandlers) {
    this.host = document.createElement("div");
    this.host.className = "grid-host";
    this.host.tabIndex = 0;
    this.canvas = document.createElement("canvas");
    this.canvas.className = "grid-canvas";
    this.ctx = this.canvas.getContext("2d")!;
    this.scroller = document.createElement("div");
    this.scroller.className = "grid-scroller";
    // It only holds the scroll bars: the keyboard scrolls by moving in the cells.
    this.scroller.tabIndex = -1;
    this.scroller.setAttribute("role", "rowgroup");
    this.scroller.setAttribute("aria-label", "Cells");
    this.spacer = document.createElement("div");
    this.spacer.className = "grid-spacer";
    this.scroller.appendChild(this.spacer);
    this.editor = document.createElement("textarea");
    this.editor.rows = 1;
    this.editor.className = "grid-editor";
    this.editor.spellcheck = false;
    this.editor.setAttribute("aria-label", "Edit cell");
    this.host.setAttribute("role", "grid");
    this.host.setAttribute("aria-multiselectable", "true");
    this.host.setAttribute("aria-roledescription", "spreadsheet");
    const cellId = `grid-active-${Grid.nextId++}`;
    this.a11yRow = document.createElement("div");
    this.a11yRow.className = "sr-only";
    this.a11yRow.id = `${cellId}-row`;
    this.a11yRow.setAttribute("role", "row");
    this.a11yCell = document.createElement("div");
    this.a11yCell.id = cellId;
    this.a11yCell.setAttribute("role", "gridcell");
    this.a11yCell.setAttribute("aria-selected", "true");
    this.a11yRow.append(this.a11yCell);
    this.host.setAttribute("aria-activedescendant", cellId);
    this.announcer = document.createElement("div");
    this.announcer.className = "sr-only";
    this.announcer.setAttribute("aria-live", "polite");
    this.announcer.setAttribute("aria-atomic", "true");
    this.scroller.setAttribute("aria-owns", this.a11yRow.id);
    // A grid holds only rows and their cells: the editor stands in one of its own, there while it is open.
    this.editorRow = document.createElement("div");
    this.editorRow.setAttribute("role", "row");
    this.editorRow.hidden = true;
    const editorCell = document.createElement("div");
    editorCell.setAttribute("role", "gridcell");
    editorCell.append(this.editor);
    this.editorRow.append(editorCell);
    this.host.append(this.canvas, this.scroller, this.editorRow, this.a11yRow);
    this.bars = new SplitBars(this.host, {
      move: (axis, to) => this.moveSplit(axis, to / this.zoom - (axis === "x" ? this.rowHeaderWidth() : HEADER_H)),
      step: (axis, by) => { if (this.split) this.moveSplit(axis, this.split[axis] + by); },
      remove: (axis) => this.moveSplit(axis, 0),
    });
    // A grid may only own rows, so the announcer lives outside it.
    document.body.append(this.announcer);

    this.observer = new ResizeObserver(() => { this.resize(); placeToast(); });
    this.observer.observe(this.host);
    const signal = this.abort.signal;
    // The theme can change by the system or by the user's choice (theme.ts).
    const repaint = () => { this.colors = palette(); this.tagWidths.clear(); this.invalidate(); };
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", repaint, { signal });
    window.addEventListener(THEME_EVENT, repaint, { signal });
    // Whoever sets the theme, the canvas changes with the page around it.
    this.themeObserver = new MutationObserver(repaint);
    this.themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    // The canvas does not repaint by itself when a font it asked for arrives.
    document.fonts?.addEventListener("loadingdone", repaint, { signal });
    for (const type of ["focusin", "focusout"]) this.host.addEventListener(type, () => this.invalidate(), { signal });
    this.scroller.addEventListener("scroll", () => this.onScroll(), { signal });
    this.scroller.addEventListener("wheel", (e) => this.onWheel(e), { passive: false, signal });
    this.scroller.addEventListener("mousedown", (e) => { if (this.pressWaits(e, "down")) return; this.goInto(this.paneUnder(e.clientX, e.clientY)); this.onMouseDown(e); }, { signal });
    this.scroller.addEventListener("mousemove", (e) => this.inPaneAt(this.paneUnder(e.clientX, e.clientY), () => this.onHover(e)), { signal });
    this.scroller.addEventListener("mouseleave", () => this.pointAt(null), { signal });
    this.scroller.addEventListener("dblclick", (e) => { if (!this.pressWaits(e, "double")) this.onDoubleClick(e); }, { signal });
    this.scroller.addEventListener("contextmenu", (e) => { e.preventDefault(); if (this.pressWaits(e, "menu")) return; this.goInto(this.paneUnder(e.clientX, e.clientY)); this.onContextMenu(e); }, { signal });
    // The browser's own menu after the context-menu key, which `onKey` has answered.
    this.host.addEventListener("contextmenu", (e) => { if (e.target === this.host) e.preventDefault(); }, { signal });
    window.addEventListener("mousemove", (e) => { if (!this.dragWaits(e)) this.onDrag(e); }, { signal });
    window.addEventListener("mouseup", () => { const p = this.pressKept; this.pressKept = null; if (p) p.up = true; else this.onMouseUp(); }, { signal });
    this.host.addEventListener("keydown", (e) => this.onKey(e), { signal });
    this.host.addEventListener("paste", (e) => {
      if (this.editing) return;
      const text = e.clipboardData?.getData("text/plain") ?? "";
      const html = e.clipboardData?.getData("text/html") ?? "";
      if (text || html || this.handlers.copying?.()) {
        e.preventDefault();
        // A jump or a select-all under way moves the active cell first.
        const paste = () => this.handlers.paste(this.active, text, html || undefined);
        if (this.holds.size) this.hold({ text, html });
        else if (this.waiting()) void this.jumping!.then((landed) => { if (landed) paste(); }); else paste();
      }
    }, { signal });
    this.editor.addEventListener("keydown", (e) => {
      // Opened by a press on a row that moved: what is typed in this moment was for another cell.
      if (this.ends && e.key !== "Escape") {
        if (["Shift", "Control", "Meta", "Alt", "AltGraph", "CapsLock"].includes(e.key)) return;
        e.preventDefault();
        e.stopPropagation();
        this.hold(e);
        return;
      }
      this.ends?.();
      this.onEditorKey(e);
    }, { signal });
    this.editor.addEventListener("beforeinput", (e) => { if (this.ends) e.preventDefault(); }, { signal });
    this.editor.addEventListener("paste", (e) => {
      if (!this.ends) return;
      e.preventDefault();
      this.hold({ text: e.clipboardData?.getData("text/plain") ?? "" });
    }, { signal });
    this.editor.addEventListener("mousedown", () => { this.ends?.(); this.handlers.editorPressed?.(); }, { signal });
    this.editor.addEventListener("input", () => { this.placeEditor(); this.handlers.editing?.(this.editor.value); }, { signal });
    this.editor.addEventListener("blur", (e) => {
      // The pointer went down on something else, and is not up yet: see `pointing`.
      if (this.editing && this.pointing && e.relatedTarget !== this.host) this.pointing.left = true;
      void this.leaveEditor();
    }, { signal });
    window.addEventListener("pointerdown", (e) => { this.pointing = e.button ? null : { since: Date.now(), left: false }; }, { signal, capture: true });
    // Not every browser sends all of them for every press.
    for (const type of ["pointerup", "pointercancel", "mouseup", "click"]) window.addEventListener(type, () => { this.pointing = null; }, { signal, capture: true });
  }

  /** Detach everything: listeners, the resize observer and any pending frame. */
  dispose(): void {
    this.clearNote();
    this.edge.stop();
    this.disposed = true;
    this.abort.abort();
    this.observer.disconnect();
    this.themeObserver.disconnect();
    cancelAnimationFrame(this.frame);
    clearTimeout(this.announceTimer);
    clearTimeout(this.keptTimer);
    this.announcer.remove();
    this.editing = null;
    this.host.remove();
  }

  // ------------------------------------------------------------ public API

  /** Call after the column set changed. Keeps widths of columns that still exist. */
  setColumns(widths: number[]): void {
    this.widths = widths;
    this.layoutColumns();
    this.active = { r: Math.min(this.active.r, Math.max(0, this.displayRows() - 1)), c: Math.min(this.active.c, Math.max(0, widths.length - 1)) };
    this.anchor = { r: Math.min(this.anchor.r, Math.max(0, this.displayRows() - 1)), c: Math.min(this.anchor.c, Math.max(0, widths.length - 1)) };
    // Nor does the active cell rest on a column that is now hidden (see `setRowSizes`).
    if (widths[this.active.c] === 0) {
      const c = this.shownLine(this.active.c, 1, widths.length - 1, (i) => widths[i] === 0);
      if (c !== this.active.c) this.select({ r: this.active.r, c });
    }
    this.invalidate();
  }

  columnWidths(): number[] {
    return this.widths.slice();
  }

  private trace: { at: Cell; reads: Range[]; readBy: Range[] } | null = null;

  /** Outline the cells a traced cell reads and is read by, with arrows between them. */
  setTrace(trace: { at: Cell; reads: Range[]; readBy: Range[] } | null): void {
    this.trace = trace && { at: trace.at, reads: trace.reads.slice(0, 100), readBy: trace.readBy.slice(0, 100) };
    this.invalidate();
  }

  private ghosts: { row: number; column: number; text: string }[] = [];

  /** Results shown over empty cells before they are written (flash fill). */
  setGhosts(cells: { row: number; column: number; text: string }[] | null): void {
    this.ghosts = cells ?? [];
    this.invalidate();
  }

  /** In italics and with a dashed edge, so that nobody takes them for values of the sheet. */
  private drawGhosts(first: number, last: number, frozenRows: number, W: number, H: number, rhw: number): void {
    const { ctx, colors } = this, shown = this.ghosts.filter((g) => (g.row >= first && g.row <= last) || g.row < frozenRows);
    ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
    ctx.font = cellFont({ i: true } as CellStyle, colors.ui, ROW_H); ctx.textAlign = "left"; ctx.textBaseline = "middle"; ctx.lineWidth = 1; ctx.setLineDash([3, 3]);
    for (const g of shown) {
      const b = this.cellRect({ r: g.row, c: g.column });
      if (!b.w || !b.h) continue;
      ctx.fillStyle = colors.bg; ctx.fillRect(b.x, b.y, b.w - 1, b.h - 1);
      ctx.strokeStyle = colors.accent; ctx.strokeRect(b.x + 0.5, b.y + 0.5, b.w - 2, b.h - 2);
      ctx.save(); ctx.beginPath(); ctx.rect(b.x, b.y, b.w - 2, b.h); ctx.clip();
      ctx.fillStyle = colors.muted; ctx.fillText(g.text, b.x + 8, b.y + b.h / 2 + 0.5);
      ctx.restore();
    }
    ctx.restore();
  }

  setReferences(ranges: Range[], names: string[] = [], hues: number[] = []): void {
    this.referenceHues = hues;
    this.references = ranges.slice(0, 128);
    this.referenceNames = names;
    this.invalidate();
  }

  private agentCells: AgentCells[] = [];
  private agentOutline: AgentOutline | null = null;

  /** Mark what an agent changed in the open sheet (newest first), and outline what it wants to. */
  setAgent(cells: AgentCells[], outline: AgentOutline | null): void {
    if (!cells.length && !outline && !this.agentCells.length && !this.agentOutline) return;
    this.agentCells = cells;
    this.agentOutline = outline;
    this.invalidate();
  }

  /** The agent's change a cell shows. The feed says where the changed cells are now. */
  private agentAt(r: number, c: number): AgentCells | undefined {
    if (!this.agentCells.length) return undefined;
    return this.agentCells.find((m) => within(m.span, r, c) && !m.except.some((e) => within(e, r, c)));
  }

  /** Accessible name of the grid, e.g. the sheet name. */
  setLabel(label: string): void {
    this.host.setAttribute("aria-label", label);
  }

  /** Text of a cell, as drawn on the canvas. */
  displayText(cell: Cell): string {
    return this.model.cell(cell.r, cell.c)?.text ?? "";
  }

  /** Keep the accessible active cell and the announcement in step with the canvas. */
  private updateA11y(): void {
    const cols = this.model.columns();
    this.host.setAttribute("aria-rowcount", String(this.model.rowCount() + 1));
    this.host.setAttribute("aria-colcount", String(cols.length));
    if (!cols.length) {
      this.a11yCell.textContent = "";
      this.a11yCell.removeAttribute("aria-label");
      return;
    }
    const { r, c } = this.active;
    const cell = this.model.cell(r, c);
    const loaded = cell !== undefined && !cell?.loading;
    const text = cell?.waiting ? "calculating" : cell?.text ?? "";
    const where = `${this.numbered ? `R${r + 1}C${c + 1}` : `${cols[c]?.name ?? ""}${r + 1}`}${cell?.field && cell.kind !== "header" ? `, ${cell.field}` : ""}`;
    const label = `${where}: ${loaded ? text || "empty" : "loading"}${cell?.stale && !cell.waiting ? ", old value, calculating" : ""}${this.facts(cell)}`;
    this.a11yCell.setAttribute("role", cell?.kind === "header" ? "columnheader" : "gridcell");
    if (cell?.kind === "header") this.a11yCell.setAttribute("aria-sort", cell.sort ? (cell.sort === "asc" ? "ascending" : "descending") : "none");
    else this.a11yCell.removeAttribute("aria-sort");
    this.a11yRow.setAttribute("aria-rowindex", String(r + 2));
    this.a11yCell.setAttribute("aria-colindex", String(c + 1));
    this.a11yCell.setAttribute("aria-label", label);
    this.a11yCell.textContent = text;
    const sel = this.selection();
    const cells = (sel.r1 - sel.r0 + 1) * (sel.c1 - sel.c0 + 1);
    const message = cells > 1 ? `${label}. ${sel.r1 - sel.r0 + 1} by ${sel.c1 - sel.c0 + 1} selected` : label;
    if (message !== this.announced && loaded) {
      this.announced = message;
      clearTimeout(this.announceTimer);
      this.announceTimer = window.setTimeout(() => (this.announcer.textContent = message), 150);
    }
  }

  /** What the canvas shows around the active cell's text, in words. */
  private facts(cell: GridCell | null | undefined): string {
    const { r, c } = this.active, header = cell?.kind === "header";
    return [
      header && cell.sort && `sorted ${cell.sort === "asc" ? "ascending" : "descending"}`,
      header && cell.filtered && "filtered",
      header && cell.tag && `label ${cell.tag}`,
      (header ? cell.glyph === "formula" : cell?.computed || (!cell?.owned && this.model.editText(r, c).startsWith("="))) && "formula",
      this.model.comment(r, c) && "has comment",
      cell?.about?.toLowerCase(),
      this.agentAt(r, c)?.title,
    ].filter(Boolean).map((s) => `, ${s}`).join("");
  }

  invalidate(): void {
    if (this.dirty || this.disposed) return;
    this.dirty = true;
    this.frame = requestAnimationFrame(() => {
      this.dirty = false;
      for (const p of this.panes()) this.inPaneAt(p, () => this.growRows());
      this.updateSpacer();
      this.drawPanes();
      this.updateA11y();
      this.handlers.afterDraw?.();
    });
  }

  selection(): Range {
    return {
      r0: Math.min(this.anchor.r, this.active.r), r1: Math.max(this.anchor.r, this.active.r),
      c0: Math.min(this.anchor.c, this.active.c), c1: Math.max(this.anchor.c, this.active.c),
    };
  }

  select(active: Cell, anchor: Cell = active, scroll = true): void {
    this.run = null;
    const maxR = Math.max(0, this.displayRows() - 1);
    const maxC = Math.max(0, this.widths.length - 1);
    const clamp = (p: Cell): Cell => ({ r: Math.max(0, Math.min(maxR, p.r)), c: Math.max(0, Math.min(maxC, p.c)) });
    // A protected sheet can keep cells from being selected.
    if (this.handlers.selectable && !(this.handlers.selectable(clamp(active)) && this.handlers.selectable(clamp(anchor)))) return;
    this.active = clamp(active);
    this.anchor = clamp(anchor);
    // A merged cell is selected whole, with its top-left cell active.
    const m = this.active.r === this.anchor.r && this.active.c === this.anchor.c ? this.mergeAt(this.active) : undefined;
    if (m) { this.active = { r: m.r0, c: m.c0 }; this.anchor = { r: m.r1, c: m.c1 }; }
    if (scroll) this.scrollIntoView(this.active);
    this.handlers.selectionChanged(this.selection(), this.active);
    this.invalidate();
  }

  /** Entering cells with Tab: the column it began in, where Enter goes on in the next row, and
   *  whether anything was typed. Any other move of the selection ends it. */
  private run: { c: number; typed: boolean } | null = null;

  focus(): void {
    this.host.focus({ preventScroll: true });
  }

  /** The pointer is down. When that ended an entry (`left`), the cell is still selected: a key now
   *  would write over what was just typed in it, so it does nothing until the pointer is up. */
  private pointing: { since: number; left: boolean } | null = null;

  /** Something over the grid (a chart) is selected: the cells show no selection of their own. */
  setQuiet(on: boolean): void {
    if (this.quiet === on) return;
    this.quiet = on;
    this.invalidate();
  }
  private quiet = false;
  private tinted = true;
  /** Whether several selected cells are tinted; the page-break preview keeps only their outline. */
  setTinted(on: boolean): void { this.tinted = on; this.invalidate(); }

  /** Outline `range` as copied (or clear the outline with null). */
  setCopied(range: Range | null): void {
    this.copied = range;
    this.invalidate();
  }

  /** The format painter is on: what is selected next goes to `painted`, and a press on a cell
   *  only selects it (no checkbox, menu, fill or edit). Null ends it. */
  setPainting(painted: (() => void) | null): void {
    this.painted = painted;
    this.scroller.style.cursor = painted ? PAINT_CURSOR : "default";
  }
  private painted: (() => void) | null = null;
  private pressed = false;

  /** Outline the cells a format is taken from. */
  setPaintSource(range: Range | null): void {
    this.paintSource = range;
    this.invalidate();
  }
  private paintSource: Range | null = null;

  /** U.11a: a note at the active cell saying why a paste or cut did nothing (or what to do
   *  next), announced as an alert. It stays until the next key (other than a paste), click
   *  or note; `onClose` runs when the person dismisses it. */
  showNote(message: string, onClose?: () => void): void {
    this.clearNote();
    const note = document.createElement("div");
    // A refusal carries the warning mark; a paste that waits for its next step does not.
    note.className = onClose ? "grid-note" : "grid-note grid-note-warn";
    note.setAttribute("role", "alert");
    note.textContent = message;
    const host = this.host.getBoundingClientRect(), box = this.cellBox(this.active.r, this.active.c);
    const left = Math.min(Math.max(host.left + 8, host.left + box.x), Math.max(host.left + 8, host.right - 320));
    const top = Math.min(host.top + box.y + 28, Math.max(host.top + 8, host.bottom - 60));
    note.style.left = `${left}px`;
    note.style.top = `${top}px`;
    document.body.append(note);
    this.note = { el: note, onClose };
    // Pressing anywhere else puts a plain reason away (a waiting paste keeps its note).
    if (!onClose) document.addEventListener("pointerdown", () => { if (this.note?.el === note) this.clearNote(); }, { capture: true, once: true, signal: this.abort.signal });
  }

  /** Remove the note, if any; `dismissed` runs its `onClose`. */
  clearNote(dismissed = false): void {
    const note = this.note;
    if (!note) return;
    this.note = null;
    note.el.remove();
    if (dismissed) note.onClose?.();
  }

  /** The note's text, if one is shown. */
  noteText(): string | null {
    return this.note?.el.textContent ?? null;
  }

  /** The fill handle: a small square at the selection's bottom-right corner (sheets). */
  private fillHandleBox(): { x: number; y: number; size: number } | null {
    if (!this.handlers.dragFill || this.editing || this.quiet) return null;
    const s = this.selection();
    if (this.inTable(s) && !this.handlers.fillsTable?.(s)) return null;
    const b = this.cellRect({ r: s.r1, c: s.c1 });
    if (b.w <= 0 || b.h <= 0) return null;
    // Scrolled under the frozen columns or rows: not there to take.
    if (s.c1 >= this.frozenCount() && b.x + b.w < this.rowHeaderWidth() + this.frozenWidth()) return null;
    if (s.r1 >= this.frozenRowCount() && b.y + b.h < HEADER_H + this.frozenHeight()) return null;
    return { x: b.x + b.w, y: b.y + b.h, size: 7 };
  }

  /** Whether a Table has a column in `s`. */
  private inTable(s: Range): boolean {
    return this.model.tables().some((t) => t.c0 <= s.c1 && t.c1 >= s.c0);
  }

  private onFillHandle(x: number, y: number): boolean {
    const h = this.fillHandleBox();
    return !!h && Math.abs(x - h.x) <= h.size && Math.abs(y - h.y) <= h.size;
  }

  /** Ctrl/Cmd+A: first the Table or filled block around the active cell, then (pressed
   *  again, or from an empty cell) the whole grid. Keys pressed while the server is asked
   *  wait for it: a copy or Delete must never act on the selection from before. */
  async contextSelectAll(): Promise<void> {
    if (!this.handlers.region) { this.selectAll(); return; }
    const before = this.selection();
    const late = new Promise<"late">((done) => window.setTimeout(done, 5000, "late"));
    const run = Promise.race([this.handlers.region(this.active), late]).then((region) => {
      if (this.jumping !== run) return false; // asked again meanwhile: that one answers
      this.jumping = this.selectingFrom = null;
      const keys = this.held;
      this.held = [];
      // The user moved on meanwhile: the keys were meant for what is not selected.
      if (this.disposed || !sameRange(before, this.selection())) return false;
      if (region === "late") { this.showNote("Select all took too long, so nothing was selected. Press it again."); return false; }
      this.selectRegion(region, before);
      this.replay(keys);
      return true;
    });
    this.jumping = run;
    this.held = [];
    this.selectingFrom = before;
    await run;
  }

  private selectRegion(region: Range | null, before: Range): void {
    const single = region && region.r0 === region.r1 && region.c0 === region.c1;
    if (region && !single && !sameRange(region, before)) this.select({ r: region.r1, c: region.c1 }, { r: region.r0, c: region.c0 }, false);
    else this.selectAll();
  }

  selectAll(): void {
    this.select({ r: Math.max(0, this.model.rowCount() - 1), c: this.widths.length - 1 }, { r: 0, c: 0 }, false);
  }

  /** Extend the selection to whole rows (Shift+Space) or whole columns (Ctrl+Space). */
  selectEntire(what: "rows" | "columns"): void {
    const s = this.selection();
    const lastRow = Math.max(0, this.model.rowCount() - 1), lastCol = this.widths.length - 1;
    if (what === "rows") this.select({ r: s.r0, c: lastCol }, { r: s.r1, c: 0 }, false);
    else this.select({ r: lastRow, c: s.c0 }, { r: 0, c: s.c1 }, false);
  }

  /** Whether the selection is of whole rows or of whole columns. */
  entire(): "rows" | "columns" | null {
    const s = this.selection();
    if (s.c0 === 0 && s.c1 >= this.widths.length - 1) return "rows";
    return s.r0 === 0 && s.r1 >= this.displayRows() - 1 ? "columns" : null;
  }

  /** Whether all cells are selected. */
  everything(): boolean {
    const s = this.selection();
    return s.c0 === 0 && s.c1 >= this.widths.length - 1 && s.r0 === 0 && s.r1 >= this.displayRows() - 1;
  }

  scrollToTop(): void {
    this.placed = null;
    this.scrollY = 0;
    this.syncScroller();
    this.invalidate();
  }

  /** Where the person is in the sheet: what is selected, and how far it is scrolled. */
  place(): GridPlace { return { active: { ...this.active }, anchor: { ...this.anchor }, x: this.scrollX, y: this.scrollY }; }

  /** Go back to a place. The sizes of the lines come later than the sheet: `settle` then puts the
   *  scroll right, unless the person scrolled in the meantime. */
  setPlace(place: GridPlace): void {
    this.select(place.active, place.anchor, false);
    this.scrollTo(place);
    this.placed = { place, x: this.scrollX, y: this.scrollY };
  }
  settle(): void {
    const p = this.placed;
    this.placed = null;
    if (p && Math.abs(p.x - this.scrollX) < 2 && Math.abs(p.y - this.scrollY) < 2) this.scrollTo(p.place);
  }
  private placed: { place: GridPlace; x: number; y: number } | null = null;

  private scrollTo({ x, y }: GridPlace): void {
    this.scrollX = Math.max(0, x);
    this.scrollY = Math.max(0, Math.min(this.maxScrollY(), y));
    this.syncScroller();
    this.invalidate();
  }

  startEdit(initial?: string): void {
    if (!this.model.columns()[this.active.c] || !this.handlers.beforeEdit({ ...this.active }, initial)) return;
    const cell = this.model.cell(this.active.r, this.active.c);
    this.editing = { ...this.active };
    this.editingBase = this.model.base(this.active.r, this.active.c);
    this.editingBegan = this.handlers.began?.({ ...this.active });
    this.editor.value = initial ?? this.currentText(this.active);
    this.placeEditor();
    this.editorRow.hidden = false;
    this.editor.style.display = "block";
    this.editor.style.textAlign = cell?.owned && cell.align === "right" && initial === undefined ? "right" : "left";
    this.editor.focus();
    // The caret is at the end of what is there.
    this.editor.setSelectionRange(this.editor.value.length, this.editor.value.length);
    this.handlers.editing?.(this.editor.value);
  }

  /** Go on typing at the end of the open editor. */
  typeOn(text: string): void {
    if (!this.editing || !text) return;
    this.editor.setRangeText(text, this.editor.value.length, this.editor.value.length, "end");
    this.editor.dispatchEvent(new Event("input", { bubbles: true }));
  }

  /** Text in the place of what is selected in the open editor. */
  private insert(text: string): void {
    const { selectionStart, selectionEnd, value } = this.editor;
    this.setEditor(putText({ value, anchor: selectionStart, focus: selectionEnd }, text));
  }

  /** The input that is placed over a cell while it is edited (help for formulas attaches to it). */
  get cellInput(): HTMLTextAreaElement { return this.editor; }

  /** The input of the cell being edited in place, if any. */
  editField(): HTMLTextAreaElement | null {
    return this.editing ? this.editor : null;
  }

  private currentText(cell: Cell): string {
    return this.model.editText(cell.r, cell.c);
  }

  // -------------------------------------------------------------- geometry

  private displayRows(): number {
    return this.model.rowCount();
  }

  private gridlines = true;
  /** Whether the open sheet shows its gridlines, and its row and column headings. */
  setShows(gridlines: boolean, headings: boolean): void {
    if (this.gridlines === gridlines && (HEADER_H > 0) === headings) return;
    this.gridlines = gridlines;
    HEADER_H = headings ? 24 : 0;
    this.updateSpacer();
    this.invalidate();
  }

  private rowHeaderWidth(): number {
    if (!HEADER_H) return 0;
    const digits = String(Math.max(1, this.displayRows())).length;
    // Wide enough for the longest number, and for a Table's name in the corner.
    return Math.max(48, Math.ceil(digits * 7.2) + 22, ...this.model.tables().map((t) => Math.min(112, this.tagWidth(t) + 9)));
  }

  /** The width of a Table's name tag: its name, and a lock when it is read-only. */
  private tagWidth(t: GridTable): number {
    let w = this.tagWidths.get(t.name);
    if (w === undefined) {
      this.ctx.save();
      this.ctx.font = `600 12px ${this.colors.ui}`;
      w = Math.ceil(this.ctx.measureText(t.name).width) + 16;
      this.ctx.restore();
      this.tagWidths.set(t.name, w);
    }
    return w + (t.readOnly ? 13 : 0);
  }

  private bodyHeight(): number {
    return Math.max(0, this.height - HEADER_H);
  }

  private contentHeight(): number {
    return this.rowTop(this.displayRows());
  }

  /** Top-left of a cell in CSS pixels relative to the grid (zoom applied). */
  cellBox(r: number, c: number): { x: number; y: number; w: number; h: number } {
    const rect = this.cellRect({ r, c });
    return { x: (rect.x + this.originX) * this.zoom, y: (rect.y + this.originY) * this.zoom, w: rect.w * this.zoom, h: rect.h * this.zoom };
  }

  /** Where a run of lines is, in CSS pixels along its axis, cut to the body; null off screen. */
  lineSpan(axis: "rows" | "columns", start: number, count: number): { from: number; to: number } | null {
    const rows = axis === "rows", first = rows ? HEADER_H : this.rowHeaderWidth(), end = rows ? this.height : this.width;
    const frozen = rows ? this.frozenRowCount() : this.frozenCount();
    const at = (i: number) => (rows ? this.rowY(i) : this.columnX(Math.min(i, this.colX.length - 1)));
    if (!rows && start >= this.colX.length - 1) return null;
    // Lines under the frozen part do not show, except the frozen ones themselves.
    const edge = first + (start >= frozen ? (rows ? this.frozenHeight() : this.frozenWidth()) : 0);
    const last = start + count - 1;
    const stop = rows ? this.rowY(last) + this.rowTop(last + 1) - this.rowTop(last) : at(last) + (this.widths[Math.min(last, this.widths.length - 1)] ?? 0);
    const from = Math.max(edge, at(start)), to = Math.min(end, stop);
    const origin = rows ? this.originY : this.originX;
    return to - from > 0 ? { from: (from + origin) * this.zoom, to: (to + origin) * this.zoom } : null;
  }

  /** The body's top-left in CSS pixels (below the header, right of the row numbers), and its
   *  size; of the pane worked in, when the sheet is split. */
  bodyOrigin(): { x: number; y: number; w: number; h: number } {
    const x = this.rowHeaderWidth();
    return { x: (x + this.originX) * this.zoom, y: (HEADER_H + this.originY) * this.zoom, w: Math.max(0, this.width - x) * this.zoom, h: this.bodyHeight() * this.zoom };
  }

  /** The cell under a viewport point, or null outside the cells. */
  cellAtPoint(clientX: number, clientY: number): Cell | null {
    return this.inPaneAt(this.paneUnder(clientX, clientY), () => this.cellInPane(clientX, clientY));
  }

  private cellInPane(clientX: number, clientY: number): Cell | null {
    const r = this.host.getBoundingClientRect();
    const x = (clientX - r.left) / this.zoom - this.originX, y = (clientY - r.top) / this.zoom - this.originY;
    if (x < this.rowHeaderWidth() || y < HEADER_H || x > this.width || y > this.height) return null;
    const c = this.colAt(x), row = this.rowAt(y);
    return c >= 0 && row >= 0 ? { r: row, c } : null;
  }

  /** True while a column or row edge is being dragged (sizes from elsewhere wait). */
  isResizing(): boolean {
    return !!(this.resizing || this.resizingRow);
  }

  setMerges(list: Range[]): void {
    this.merges = list.slice(0, 10_000);
    if (this.active.r === this.anchor.r && this.active.c === this.anchor.c && this.mergeAt(this.active)) this.select(this.active, this.anchor, false);
    this.invalidate();
  }

  private mergeAt(cell: Cell): Range | undefined {
    return this.merges.find((m) => cell.r >= m.r0 && cell.r <= m.r1 && cell.c >= m.c0 && cell.c <= m.c1);
  }

  /** S.05: set the rows whose height differs from the default (size 0 hides a row). */
  setRowSizes(list: { index: number; size: number }[]): void {
    this.ownRows = list;
    this.grownRows.clear();
    this.layoutRows();
    this.updateSpacer();
    // The active cell never rests on a row that is now hidden: move it to the next shown row.
    if (this.rowHeight(this.active.r) === 0) {
      const last = Math.max(Math.max(0, this.model.rowCount() - 1), this.displayRows() - 1);
      const r = this.shownLine(this.active.r, 1, last, (i) => this.rowHeight(i) === 0);
      if (r !== this.active.r) this.select({ r, c: this.active.c });
    }
    this.invalidate();
  }

  private layoutRows(): void {
    const own = new Set(this.ownRows.map((x) => x.index));
    const list = [...this.ownRows, ...[...this.grownRows].filter(([index]) => !own.has(index)).map(([index, size]) => ({ index, size }))];
    const sorted = list.filter((x) => x.size !== ROW_H).sort((a, b) => a.index - b.index);
    this.rowIdx = sorted.map((x) => x.index);
    this.rowSize = sorted.map((x) => Math.max(0, x.size));
    this.rowCum = [0];
    for (const h of this.rowSize) this.rowCum.push(this.rowCum[this.rowCum.length - 1] + h - ROW_H);
  }

  /** Rows of a Table with a wrapped column grow to show its lines, up to five. A Table has no
   *  heights of its own, so they are worked out for the rows in view. */
  private growRows(): void {
    const wrapped = this.model.tables().flatMap((t) => Array.from({ length: t.c1 - t.c0 + 1 }, (_, i) => t.c0 + i)
      .filter((c) => (this.widths[c] ?? 0) > 0 && this.model.style(1, c)?.wrap).map((c) => ({ c, last: t.lastRow })));
    if (!wrapped.length) {
      if (this.grownRows.size) { this.grownRows.clear(); this.layoutRows(); }
      return;
    }
    const own = new Set(this.ownRows.map((x) => x.index)), top = this.rowAtContent(this.scrollY), last = Math.min(this.displayRows() - 1, this.rowAtContent(this.scrollY + this.bodyHeight()));
    const before = this.rowTop(top + 1), cut = this.rowTop(top) < this.scrollY - 0.5;
    let changed = false;
    const rows = Array.from({ length: Math.max(0, last - top + 1) }, (_, i) => top + i);
    for (let r = 0; r < Math.min(top, this.frozenRowCount()); r++) rows.push(r);
    for (const r of rows) {
      if (r < 1 || own.has(r)) continue;
      let h = ROW_H, waits = false;
      for (const { c, last } of wrapped) {
        if (r > last) continue;
        const cell = this.model.cell(r, c);
        if (cell === undefined || cell?.loading) { waits = true; continue; }
        if (cell?.text) h = Math.max(h, Math.min(WRAPPED_MOST, neededHeight(this.ctx, cell.text, this.model.style(r, c), this.widths[c], this.colors.ui)));
      }
      if (waits || h === (this.grownRows.get(r) ?? ROW_H)) continue;
      changed = true;
      if (h > ROW_H) this.grownRows.set(r, h); else this.grownRows.delete(r);
    }
    if (!changed) return;
    if (this.grownRows.size > GROWN_KEPT) for (const r of this.grownRows.keys()) if (Math.abs(r - top) > GROWN_KEPT / 5) this.grownRows.delete(r);
    this.layoutRows();
    // The rows below a cut first row stay where they were on the screen.
    if (cut) { this.scrollY = Math.max(0, this.scrollY + this.rowTop(top + 1) - before); this.syncScroller(); }
    this.keepScroll();
    if (this.editing) this.placeEditor();
  }

  rowSizes(): { index: number; size: number }[] { return this.ownRows; }

  private setRowSize(row: number, size: number): void {
    const list = this.rowSizes().filter((x) => x.index !== row);
    list.push({ index: row, size });
    this.setRowSizes(list);
  }

  /** Number of size overrides before row `r`. */
  private before(r: number): number {
    let lo = 0, hi = this.rowIdx.length;
    while (lo < hi) { const m = (lo + hi) >> 1; if (this.rowIdx[m] < r) lo = m + 1; else hi = m; }
    return lo;
  }

  /** Top of row `r` in content coordinates (unscrolled). */
  private rowTop(r: number): number {
    return r * ROW_H + this.rowCum[this.before(r)];
  }

  rowHeight(r: number): number {
    const k = this.before(r);
    return this.rowIdx[k] === r ? this.rowSize[k] : ROW_H;
  }

  /** The row at content `y`: the last row whose top is at or above it (hidden rows are skipped). */
  private rowAtContent(y: number): number {
    if (!this.rowIdx.length || y < 0) return Math.floor(y / ROW_H);
    let lo = 0, hi = this.displayRows();
    while (lo < hi) { const m = (lo + hi + 1) >> 1; if (this.rowTop(m) <= y) lo = m; else hi = m - 1; }
    return lo;
  }

  private frozenRowCount(): number {
    // A split sheet has its panes in place of frozen rows and columns.
    const requested = this.split ? 0 : Math.min(this.model.frozenRows(), this.displayRows(), 100);
    let n = 0;
    while (n < requested && this.rowTop(n + 1) < this.bodyHeight() - 80) n++;
    return n;
  }

  private frozenHeight(): number { return this.rowTop(this.frozenRowCount()); }

  private rowY(r: number): number {
    return HEADER_H + this.rowTop(r) - (r < this.frozenRowCount() ? 0 : this.scrollY);
  }

  /** The nearest shown row or column from `i` in direction `dir` (then the other way). */
  private shownLine(i: number, dir: number, last: number, hidden: (i: number) => boolean): number {
    i = Math.max(0, Math.min(last, i));
    for (const d of [dir || 1, -(dir || 1)]) {
      let j = i;
      while (j >= 0 && j <= last && hidden(j)) j += d;
      if (j >= 0 && j <= last) return j;
    }
    return i;
  }

  private maxScrollY(): number {
    return Math.max(0, this.contentHeight() - this.bodyHeight() + ROW_H);
  }

  private ratio(): number {
    const content = this.contentHeight() + ROW_H;
    if (content <= MAX_SCROLL_PX) return 1;
    return (content - this.bodyHeight()) / (MAX_SCROLL_PX - this.bodyHeight());
  }

  private layoutColumns(): void {
    this.colX = [0];
    for (const w of this.widths) this.colX.push(this.colX[this.colX.length - 1] + w);
  }

  private frozenCount(): number {
    const requested = this.split ? 0 : Math.min(this.model.frozen(), this.widths.length, 8);
    let n = 0;
    while (n < requested && this.colX[n + 1] < this.width - this.rowHeaderWidth() - 80) n++;
    return n;
  }
  private frozenWidth(): number { return this.colX[this.frozenCount()] ?? 0; }
  private columnX(c: number): number { return this.rowHeaderWidth() + this.colX[c] - (c < this.frozenCount() ? 0 : this.scrollX); }
  private colAt(x: number): number {
    const target = x + (x < this.rowHeaderWidth() + this.frozenWidth() ? 0 : this.scrollX) - this.rowHeaderWidth();
    if (target < 0) return -1;
    let lo = 0, hi = this.widths.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (this.colX[mid + 1] <= target) lo = mid + 1;
      else if (this.colX[mid] > target) hi = mid - 1;
      else return mid;
    }
    return -1;
  }

  private rowAt(y: number): number {
    const fh = this.frozenHeight();
    if (fh && y >= HEADER_H && y < HEADER_H + fh) return this.rowAtContent(y - HEADER_H);
    return this.rowAtContent(y - HEADER_H + this.scrollY);
  }

  private cellRect(cell: Cell): { x: number; y: number; w: number; h: number } {
    return {
      x: this.columnX(cell.c),
      y: this.rowY(cell.r),
      w: this.widths[cell.c] ?? 0,
      h: this.rowHeight(cell.r),
    };
  }

  /** The box of the active cell: all of it when it is merged. */
  private activeBox(): { x: number; y: number; w: number; h: number } {
    const a = this.cellRect(this.active), m = this.merges.length ? this.mergeAt(this.active) : undefined;
    if (!m) return a;
    const b = this.cellRect({ r: m.r1, c: m.c1 });
    return { x: a.x, y: a.y, w: b.x + b.w - a.x, h: b.y + b.h - a.y };
  }

  // ----------------------------------------------------------- split panes

  private fullW = 0;
  private fullH = 0;

  /** The split of the sheet on screen, to be kept for when it is opened again. */
  getSplit(): Split | null {
    this.keepScroll();
    return this.split && { ...this.split, sx: [...this.split.sx], sy: [...this.split.sy] };
  }

  setSplit(split: Split | null): void {
    this.keepScroll();
    this.split = split && (split.x > 0 || split.y > 0) ? { x: split.x, y: split.y, sx: [...split.sx], sy: [...split.sy] } : null;
    this.pane = { x: this.split && this.split.x > 0 ? 1 : 0, y: this.split && this.split.y > 0 ? 1 : 0 };
    if (this.split) { this.scrollX = this.split.sx[this.pane.x]; this.scrollY = this.split.sy[this.pane.y]; }
    this.layoutPanes();
    this.updateSpacer();
    this.syncScroller();
    if (this.editing) this.placeEditor();
    this.invalidate();
  }

  /** Split above and left of the active cell where it is on screen; in the middle when it is the
   *  first cell in view. */
  splitHere(across = true, down = true): void {
    this.setSplit(null);
    this.scrollIntoView(this.active);
    const { r, c } = this.active, body = { w: this.fullW - this.rowHeaderWidth(), h: this.fullH - HEADER_H };
    const fits = (at: number, room: number) => at >= LEAST && at <= room - LEAST;
    const top = this.rowAtContent(this.scrollY), left = Math.max(0, this.colAt(this.rowHeaderWidth()));
    let x = this.columnX(c) - this.rowHeaderWidth(), y = this.rowY(r) - HEADER_H, toC = c, toR = r;
    if (across && !fits(x, body.w)) { toC = Math.max(left, this.colAt(this.rowHeaderWidth() + body.w / 2)); x = this.columnX(toC) - this.rowHeaderWidth(); }
    if (down && !fits(y, body.h)) { toR = Math.max(top, this.rowAt(HEADER_H + body.h / 2)); y = this.rowY(toR) - HEADER_H; }
    const from = [this.scrollX, this.scrollY];
    this.setSplit({ x: across ? x : 0, y: down ? y : 0, sx: [from[0], across ? this.colX[toC] : from[0]], sy: [from[1], down ? this.rowTop(toR) : from[1]] });
    // The active cell stays in the pane it was in.
    this.goInto({ x: across && c >= toC ? 1 : 0, y: down && r >= toR ? 1 : 0 });
  }

  private moveSplit(axis: "x" | "y", to: number): void {
    const s = this.getSplit();
    if (!s) return;
    const room = axis === "x" ? this.fullW - this.rowHeaderWidth() : this.fullH - HEADER_H;
    const gone = to < LEAST / 2 || to > room - LEAST / 2, scroll = axis === "x" ? s.sx : s.sy;
    if (gone) { if (to < LEAST / 2) scroll[0] = scroll[1]; s[axis] = 0; } else s[axis] = Math.max(LEAST, Math.min(room - LEAST, to));
    const at = { ...this.pane };
    this.setSplit(s);
    if (!gone) this.goInto(at);
    this.handlers.splitChanged?.();
  }

  /** The pane under a point of the window. */
  private paneUnder(clientX: number, clientY: number): PaneAt {
    if (!this.split) return this.pane;
    const r = this.host.getBoundingClientRect(), { x, y } = this.split;
    return { x: x && (clientX - r.left) / this.zoom > this.rowHeaderWidth() + x ? 1 : 0, y: y && (clientY - r.top) / this.zoom > HEADER_H + y ? 1 : 0 };
  }

  private keepScroll(): void {
    if (this.split) { this.split.sx[this.pane.x] = this.scrollX; this.split.sy[this.pane.y] = this.scrollY; }
  }

  /** Where the pane worked in is, and how large. A split that no longer fits is drawn smaller. */
  private layoutPanes(): void {
    const s = this.split, rhw = this.rowHeaderWidth();
    const x = s?.x ? Math.max(1, Math.min(s.x, this.fullW - rhw - LEAST)) : 0, y = s?.y ? Math.max(1, Math.min(s.y, this.fullH - HEADER_H - LEAST)) : 0;
    this.originX = this.pane.x && x ? x + BAR : 0;
    this.originY = this.pane.y && y ? y + BAR : 0;
    this.width = x && !this.pane.x ? rhw + x : this.fullW - this.originX;
    this.height = y && !this.pane.y ? HEADER_H + y : this.fullH - this.originY;
    this.bars.place(x ? (rhw + x) * this.zoom : null, y ? (HEADER_H + y) * this.zoom : null);
  }

  private enter(at: PaneAt): void {
    if (!this.split) return;
    this.keepScroll();
    this.pane = at;
    this.scrollX = this.split.sx[at.x]; this.scrollY = this.split.sy[at.y];
    this.layoutPanes();
  }

  /** Work in a pane from now on: keys scroll it, and the scroll bars are its own. */
  private goInto(at: PaneAt): void {
    if (at.x === this.pane.x && at.y === this.pane.y) return;
    this.enter(at);
    this.updateSpacer();
    this.syncScroller();
    this.invalidate();
  }

  /** Answer something as one of the panes. */
  private inPaneAt<T>(at: PaneAt, what: () => T): T {
    const home = this.pane;
    if (at.x === home.x && at.y === home.y) return what();
    this.enter(at);
    try { return what(); } finally { this.enter(home); }
  }

  private panes(): PaneAt[] {
    if (!this.split) return [this.pane];
    const xs: (0 | 1)[] = this.split.x ? [0, 1] : [0], ys: (0 | 1)[] = this.split.y ? [0, 1] : [0];
    return ys.flatMap((y) => xs.map((x) => ({ x, y })));
  }

  /** Every pane over its part of the canvas, each with the headings that touch the edge. */
  private drawPanes(): void {
    const wrap = this.host.parentElement;
    wrap?.classList.toggle("is-split", !!this.split);
    if (!this.split) { this.draw(); return; }
    // Charts, pictures, shapes and slicers show in the pane worked in and end where it ends.
    const edge = this.bodyOrigin();
    wrap?.style.setProperty("--pane-right", `${this.fullW * this.zoom - edge.x - edge.w}px`);
    wrap?.style.setProperty("--pane-bottom", `${this.fullH * this.zoom - edge.y - edge.h}px`);
    const { ctx, colors } = this;
    // The rows and columns of all panes are asked for together: the last to ask is the one heard.
    const wanted = this.panes().flatMap((p) => this.inPaneAt(p, () => this.inView()));
    for (const p of this.panes()) this.inPaneAt(p, () => {
      const x = p.x ? this.originX + this.rowHeaderWidth() : 0, y = p.y ? this.originY + HEADER_H : 0;
      ctx.save();
      ctx.beginPath(); ctx.rect(x, y, this.originX + this.width - x, this.originY + this.height - y); ctx.clip();
      ctx.translate(this.originX, this.originY);
      this.draw(wanted);
      ctx.restore();
    });
    ctx.fillStyle = colors.headerBg;
    const s = this.split;
    if (s.x) ctx.fillRect(this.rowHeaderWidth() + s.x, 0, BAR, this.fullH);
    if (s.y) ctx.fillRect(0, HEADER_H + s.y, this.fullW, BAR);
  }

  /** The cells of the pane worked in, to be loaded. Only a split sheet asks for them here. */
  private inView(): Range[] {
    const last = Math.min(this.displayRows() - 1, this.rowAtContent(this.scrollY + this.bodyHeight()), this.model.rowCount() - 1);
    const c0 = Math.max(0, this.colAt(this.rowHeaderWidth() + 1)), c1 = this.colAt(this.width - 1);
    const g = { r0: this.rowAtContent(this.scrollY), r1: last, c0, c1: c1 < 0 ? this.widths.length - 1 : c1 };
    return g.r0 <= g.r1 && g.c0 <= g.c1 ? [g] : [];
  }

  /** The largest zoom at which the selection fits in the grid, and the selection in view. */
  zoomToSelection(): void {
    const s = this.selection(), rows = this.model.rowCount();
    const w = this.colX[Math.min(s.c1 + 1, this.colX.length - 1)] - this.colX[s.c0], h = this.rowTop(Math.min(s.r1 + 1, rows)) - this.rowTop(s.r0);
    const free = { w: this.width * this.zoom - 16, h: this.height * this.zoom - 16 };
    this.setZoom(Math.floor(100 * Math.min(free.w / (w + this.rowHeaderWidth()), free.h / (h + HEADER_H))) / 100);
    if (s.c0 >= this.frozenCount()) this.scrollX = Math.max(0, this.colX[s.c0] - this.frozenWidth());
    if (s.r0 >= this.frozenRowCount()) this.scrollY = Math.max(0, Math.min(this.maxScrollY(), this.rowTop(s.r0) - this.frozenHeight()));
    this.syncScroller();
    this.invalidate();
  }

  /** Column headings as numbers (R1C1) or letters. */
  numbered = false;

  /** S.08: drawing scale (0.5–2); layout works in unscaled units, the canvas stays crisp. */
  private zoom = 1;

  setZoom(z: number): void {
    this.zoom = Math.max(0.5, Math.min(2, Math.round(z * 100) / 100));
    this.resize();
    this.updateSpacer();
    this.syncScroller();
    if (this.editing) this.placeEditor();
  }

  getZoom(): number {
    return this.zoom;
  }

  private resize(): void {
    const dpr = window.devicePixelRatio || 1;
    const pw = this.host.clientWidth, ph = this.host.clientHeight;
    this.fullW = pw / this.zoom;
    this.fullH = ph / this.zoom;
    this.layoutPanes();
    this.canvas.width = Math.round(pw * dpr);
    this.canvas.height = Math.round(ph * dpr);
    this.canvas.style.width = `${pw}px`;
    this.canvas.style.height = `${ph}px`;
    this.ctx.setTransform(dpr * this.zoom, 0, 0, dpr * this.zoom, 0, 0);
    this.invalidate();
  }

  private updateSpacer(): void {
    if (this.split) this.layoutPanes();
    // The scroll bars reach as far as the pane worked in does.
    const h = Math.min(this.contentHeight() + ROW_H, MAX_SCROLL_PX) + HEADER_H + this.fullH - this.height;
    const w = this.colX[this.colX.length - 1] + this.rowHeaderWidth() + 80 + this.fullW - this.width;
    this.spacer.style.height = `${h * this.zoom}px`;
    this.spacer.style.width = `${w * this.zoom}px`;
    this.scrollY = Math.min(this.scrollY, this.maxScrollY());
  }

  private syncScroller(): void {
    const top = Math.round((this.scrollY / this.ratio()) * this.zoom);
    this.scroller.scrollTop = top;
    this.scroller.scrollLeft = this.scrollX * this.zoom;
    this.expectTop = this.scroller.scrollTop;
  }

  /** Scroll no further than it takes to have a cell in view; the selection stays. */
  show(cell: Cell): void { this.scrollIntoView(cell); this.invalidate(); }

  private scrollIntoView(cell: Cell): void {
    const rect = this.cellRect(cell);
    const rhw = this.rowHeaderWidth();
    if (cell.r < this.frozenRowCount()) { /* Frozen rows need no vertical scrolling. */ }
    else if (rect.y < HEADER_H + this.frozenHeight()) this.scrollY = this.rowTop(cell.r) - this.frozenHeight();
    else if (rect.y + rect.h > this.height) this.scrollY = this.rowTop(cell.r) + rect.h - this.bodyHeight();
    if (cell.c < this.frozenCount()) { /* Frozen cells need no horizontal scrolling. */ }
    else if (rect.x < rhw + this.frozenWidth()) this.scrollX = this.colX[cell.c] - this.frozenWidth();
    else if (rect.x + rect.w > this.width) this.scrollX = Math.max(0, this.colX[cell.c + 1] - (this.width - rhw));
    this.scrollY = Math.max(0, Math.min(this.maxScrollY(), this.scrollY));
    this.syncScroller();
  }

  // ---------------------------------------------------------------- events

  private onScroll(): void {
    if (Math.abs(this.scroller.scrollTop - this.expectTop) > 1) {
      this.scrollY = Math.min(this.maxScrollY(), (this.scroller.scrollTop / this.zoom) * this.ratio());
    }
    this.expectTop = -1;
    this.scrollX = this.scroller.scrollLeft / this.zoom;
    if (this.editing) this.placeEditor();
    this.invalidate();
  }

  private onWheel(e: WheelEvent): void {
    // Wheel scrolling is exact (pixel/row precise) even when the scrollbar is scaled.
    e.preventDefault();
    // One passed on by a chart or a picture has no place: it is for the pane worked in.
    this.inPaneAt(e.isTrusted ? this.paneUnder(e.clientX, e.clientY) : this.pane, () => this.wheelBy(e));
    this.syncScroller();
    if (this.editing) this.placeEditor();
    this.invalidate();
  }

  private wheelBy(e: WheelEvent): void {
    const unit = e.deltaMode === 1 ? ROW_H : e.deltaMode === 2 ? this.bodyHeight() : 1;
    let dx = e.deltaX * unit;
    let dy = e.deltaY * unit;
    if (e.shiftKey && dx === 0) { dx = dy; dy = 0; }
    this.scrollY = Math.max(0, Math.min(this.maxScrollY(), this.scrollY + dy));
    const maxX = Math.max(0, this.colX[this.colX.length - 1] + this.rowHeaderWidth() + 80 - this.width);
    this.scrollX = Math.max(0, Math.min(maxX, this.scrollX + dx));
  }

  private point(e: MouseEvent): { x: number; y: number } {
    const r = this.host.getBoundingClientRect();
    return { x: (e.clientX - r.left) / this.zoom - this.originX, y: (e.clientY - r.top) / this.zoom - this.originY };
  }

  private resizeHandleAt(x: number, y: number): number {
    if (y > HEADER_H) return -1;
    const rhw = this.rowHeaderWidth();
    for (let c = 0; c < this.widths.length; c++) {
      const edge = this.columnX(c) + this.widths[c];
      if ((c < this.frozenCount() || edge > rhw + this.frozenWidth()) && Math.abs(x - edge) <= 4) return c;
    }
    return -1;
  }

  /** The row whose bottom edge is under (x, y) in the row header, or -1. */
  private rowResizeHandleAt(x: number, y: number): number {
    if (x >= this.rowHeaderWidth() || y < HEADER_H) return -1;
    const r = this.rowAt(y);
    if (r < 0) return -1;
    const top = this.rowY(r), bottom = top + this.rowHeight(r);
    if (Math.abs(bottom - y) <= 3) return r;
    if (Math.abs(y - top) <= 3 && r > 0) return this.shownLine(r - 1, -1, r - 1, (i) => this.rowHeight(i) === 0);
    return -1;
  }

  private onHover(e: MouseEvent): void {
    if (this.dragging || this.resizing || this.resizingRow || this.fillDrag) return;
    const { x, y } = this.point(e);
    this.pointAt(y < HEADER_H || x < this.rowHeaderWidth() ? null : { r: this.rowAt(y), c: this.colAt(x) });
    this.scroller.style.cursor = this.painted && this.resizeHandleAt(x, y) < 0 && this.rowResizeHandleAt(x, y) < 0 ? PAINT_CURSOR : this.resizeHandleAt(x, y) >= 0 ? "col-resize" : this.rowResizeHandleAt(x, y) >= 0 ? "row-resize"
      : this.onFillHandle(x, y) ? "crosshair" : this.partAt(x, y) ? "pointer" : "default";
    const title = y < HEADER_H ? "" : x < this.rowHeaderWidth() ? this.model.rowTitle(this.rowAt(y)) : this.waitTitle(x, y);
    if (this.scroller.title !== title) this.scroller.title = title;
  }

  private pointAt(cell: Cell | null): void {
    const was = this.pointed;
    if (was?.r === cell?.r && was?.c === cell?.c) return;
    this.pointed = cell;
    if ([was, cell].some((p) => p && p.r >= 0 && p.c >= 0 && this.model.picks(p.r, p.c) === "always")) this.invalidate();
  }

  private waitTitle(x: number, y: number): string {
    const c = this.colAt(x), r = this.rowAt(y);
    const cell = c >= 0 && r >= 0 && r < this.displayRows() ? this.model.cell(r, c) : null;
    const wrong = c >= 0 && r >= 0 ? this.model.problem(r, c) : undefined;
    const note = c >= 0 && r >= 0 ? this.model.note(r, c) : undefined;
    const check = c >= 0 && r >= 0 ? this.model.check?.(r, c) : undefined;
    return wrong ? wrong : note ? note : cell?.about ? cell.about : cell?.waiting ? "Calculating" : cell?.stale ? "Old value. Waiting for the new result." : check ? check : c >= 0 && r >= 0 ? this.agentAt(r, c)?.title ?? "" : "";
  }

  /** The control under a point in the cells: a header's caret, a checkbox, "Add column". */
  private partAt(x: number, y: number): "caret" | "check" | "add" | "pick" | null {
    if (y < HEADER_H || x < this.rowHeaderWidth()) return null;
    const c = this.colAt(x), r = this.rowAt(y);
    if (c < 0 || r < 0 || r >= this.displayRows()) return null;
    const cell = this.model.cell(r, c);
    const box = this.cellRect({ r, c });
    if (this.showsPick(r, c) && x > box.x + box.w - PICK_W) return "pick";
    if (!cell?.kind) return null;
    if (cell.kind === "add") return "add";
    if (cell.kind === "header") return x > box.x + box.w - CARET_W ? "caret" : null;
    return Math.abs(x - (box.x + box.w / 2)) <= 10 && Math.abs(y - (box.y + box.h / 2)) <= 10 ? "check" : null;
  }

  private onMouseDown(e: MouseEvent, waited = false): void {
    this.clearNote(true);
    if (e.button !== 0) return;
    // Let clicks on the native scrollbar through.
    if (!waited && this.onScrollBar(e)) return;
    e.preventDefault();
    this.referencePicked = false;
    const { x, y } = this.point(e);
    const pickColumn = this.colAt(x), pickRow = this.rowAt(y);
    if (y >= HEADER_H && x >= this.rowHeaderWidth() && pickColumn >= 0
      && this.handlers.referencePick?.({ r0: pickRow, r1: pickRow, c0: pickColumn, c1: pickColumn }, "start")) {
      this.referenceAnchor = { r: pickRow, c: pickColumn };
      this.referencePicked = true;
      return;
    }
    // A column's letter stands for the whole column in a formula being written.
    if (y < HEADER_H && x >= this.rowHeaderWidth() && pickColumn >= 0 && this.resizeHandleAt(x, y) < 0) {
      const whole = { r0: 0, r1: MAX_SHEET_ROWS - 1, c0: pickColumn, c1: pickColumn };
      if (this.handlers.referencePick?.(whole, "start")) {
        this.handlers.referencePick(whole, "end");
        this.referencePicked = true;
        return;
      }
    }
    this.focus();
    const handle = this.resizeHandleAt(x, y);
    if (handle >= 0) {
      this.resizing = { col: handle, startX: e.clientX, startW: this.widths[handle] };
      return;
    }
    const rowHandle = this.rowResizeHandleAt(x, y);
    if (rowHandle >= 0) {
      this.resizingRow = { row: rowHandle, startY: e.clientY, startH: this.rowHeight(rowHandle) };
      return;
    }
    this.pressed = !!this.painted;
    if (!this.painted && this.onFillHandle(x, y)) {
      const source = this.selection();
      this.fillDrag = { source, target: source };
      return;
    }
    const rhw = this.rowHeaderWidth();
    const c = this.colAt(x);
    const r = this.rowAt(y);
    const last = Math.max(0, this.displayRows() - 1);
    if (y < HEADER_H && x >= rhw && c >= 0) {
      this.dragging = "cols";
      const anchorC = e.shiftKey ? this.anchor.c : c;
      this.select({ r: last, c }, { r: 0, c: anchorC }, false);
      return;
    }
    if (x < rhw && y >= HEADER_H) {
      this.dragging = "rows";
      const anchorR = e.shiftKey ? this.anchor.r : r;
      this.select({ r, c: this.widths.length - 1 }, { r: anchorR, c: 0 }, false);
      return;
    }
    if (x < rhw && y < HEADER_H) {
      this.select({ r: last, c: this.widths.length - 1 }, { r: 0, c: 0 }, false);
      return;
    }
    if (c < 0) return;
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && this.handlers.follow?.({ r, c })) return;
    const part = e.shiftKey || this.painted ? null : this.partAt(x, y);
    if (part) {
      this.select({ r, c }, undefined, false);
      if (part === "caret") this.openFilter(c);
      else if (part === "pick") this.openPick({ r, c });
      else if (part === "check") this.handlers.toggleCheck({ r, c });
      else this.handlers.addColumn(c);
      return;
    }
    this.dragging = "cells";
    this.select({ r, c }, e.shiftKey ? this.anchor : { r, c }, false);
  }

  /** The cell under the pointer. */
  private pointed: Cell | null = null;

  /** Whether a cell shows the arrow of its list now. */
  private showsPick(r: number, c: number): boolean {
    const when = this.model.picks(r, c);
    if (!when) return false;
    if (r === this.active.r && c === this.active.c) return true;
    // On filled cells and the one pointed at: not down a whole empty column.
    return when === "always" && ((this.pointed?.r === r && this.pointed.c === c) || !!this.model.cell(r, c)?.text);
  }

  /** Offer the values of a cell's list under it. */
  openPick(at: Cell): void {
    const host = this.host.getBoundingClientRect(), b = this.cellRect(at);
    this.handlers.pick(at, new DOMRect(host.left + (Math.max(b.x, this.rowHeaderWidth()) + this.originX) * this.zoom, host.top + (b.y + this.originY) * this.zoom, b.w * this.zoom, b.h * this.zoom));
  }

  /** Open the filter of Table column `c` under its header cell. */
  private openFilter(c: number): void {
    const host = this.host.getBoundingClientRect(), box = this.cellRect({ r: 0, c });
    this.handlers.headerFilter(c, host.left + (Math.max(box.x, this.rowHeaderWidth()) + this.originX) * this.zoom, host.top + (box.y + box.h + this.originY) * this.zoom);
  }

  private dragAt: MouseEvent | null = null;
  /** Scrolls on while a drag is held at an edge, and drags on over the new cells. */
  private edge = new EdgeScroll(() => {
    const e = this.dragAt;
    if (!e || (!this.referenceAnchor && !this.fillDrag && !this.dragging)) return false;
    const { x, y } = this.point(e);
    const step = edgeStep(x, y, { left: this.rowHeaderWidth() + this.frozenWidth(), top: HEADER_H + this.frozenHeight(), right: this.width, bottom: this.height });
    if (this.dragging === "cols") step.dy = 0;
    if (this.dragging === "rows") step.dx = 0;
    if (!step.dx && !step.dy) return false;
    const before = [this.scrollX, this.scrollY];
    const maxX = Math.max(0, this.colX[this.colX.length - 1] + this.rowHeaderWidth() + 80 - this.width);
    this.scrollX = Math.max(0, Math.min(maxX, this.scrollX + step.dx));
    this.scrollY = Math.max(0, Math.min(this.maxScrollY(), this.scrollY + step.dy));
    this.syncScroller();
    if (this.editing) this.placeEditor();
    this.onDrag(e);
    this.invalidate();
    return this.scrollX !== before[0] || this.scrollY !== before[1];
  });

  private onDrag(e: MouseEvent): void {
    if (this.referenceAnchor || this.fillDrag || this.dragging) { this.dragAt = e; this.edge.run(); }
    if (this.referenceAnchor) {
      const { x, y } = this.point(e);
      const c = this.colAt(Math.min(Math.max(x, this.rowHeaderWidth() + 1), this.width - 1));
      const r = Math.max(0, this.rowAt(Math.min(Math.max(y, HEADER_H + 1), this.height - 1)));
      if (c >= 0) this.handlers.referencePick?.({ r0: Math.min(r, this.referenceAnchor.r), r1: Math.max(r, this.referenceAnchor.r), c0: Math.min(c, this.referenceAnchor.c), c1: Math.max(c, this.referenceAnchor.c) }, "move");
      return;
    }
    if (this.fillDrag) {
      const { x, y } = this.point(e);
      const c = this.colAt(Math.min(Math.max(x, this.rowHeaderWidth() + 1), this.width - 1));
      const r = Math.max(0, this.rowAt(Math.min(Math.max(y, HEADER_H + 1), this.height - 1)));
      const source = this.fillDrag.source;
      // A Table's column fills up and down, over its records: row 1 is its header.
      this.fillDrag.target = this.inTable(source) ? fillTarget(source, Math.max(1, r), source.c0) : fillTarget(source, r, c < 0 ? source.c1 : c);
      this.invalidate();
      return;
    }
    if (this.resizingRow) {
      const h = Math.max(8, Math.min(2000, Math.round(this.resizingRow.startH + (e.clientY - this.resizingRow.startY) / this.zoom)));
      this.setRowSize(this.resizingRow.row, h);
      return;
    }
    if (this.resizing) {
      const w = Math.max(MIN_COLUMN, this.resizing.startW + (e.clientX - this.resizing.startX) / this.zoom);
      this.widths[this.resizing.col] = w;
      this.layoutColumns();
      this.invalidate();
      return;
    }
    if (!this.dragging) return;
    const { x, y } = this.point(e);
    let c = this.colAt(Math.min(Math.max(x, this.rowHeaderWidth() + 1), this.width - 1));
    if (c < 0) c = this.active.c;
    const r = Math.max(0, this.rowAt(Math.min(Math.max(y, HEADER_H + 1), this.height - 1)));
    if (this.dragging === "cells") this.select({ r, c }, this.anchor, false);
    else if (this.dragging === "cols") this.select({ r: this.active.r, c }, this.anchor, false);
    else this.select({ r, c: this.active.c }, this.anchor, false);
  }

  private onMouseUp(): void {
    this.dragAt = null;
    this.edge.stop();
    if (this.fillDrag) {
      const { source, target } = this.fillDrag;
      this.fillDrag = null;
      if (!sameRange(source, target)) {
        this.select({ r: target.r1, c: target.c1 }, { r: target.r0, c: target.c0 }, false);
        this.handlers.dragFill?.(source, target);
      }
      this.invalidate();
    }
    if (this.referenceAnchor) {
      const a = this.referenceAnchor;
      this.referenceAnchor = null;
      this.handlers.referencePick?.({ r0: a.r, r1: a.r, c0: a.c, c1: a.c }, "end");
    }
    if (this.resizing) {
      this.handlers.columnResized(this.resizing.col, this.widths[this.resizing.col]);
      this.resizing = null;
    }
    if (this.resizingRow) {
      this.handlers.rowResized?.(this.resizingRow.row, this.rowHeight(this.resizingRow.row));
      this.resizingRow = null;
    }
    this.dragging = null;
    if (this.pressed) { this.pressed = false; this.paintedAt = performance.now(); this.painted?.(); }
  }
  /** The second click of a double click on a painted cell does not open it. */
  private paintedAt = -Infinity;

  private onDoubleClick(e: MouseEvent): void {
    if (this.referencePicked || this.painted || performance.now() - this.paintedAt < 600) return;
    const { x, y } = this.point(e);
    const handle = this.resizeHandleAt(x, y);
    if (handle >= 0) {
      if (!this.handlers.autoFit?.(handle)) this.autoFit(handle);
      return;
    }
    const rowHandle = this.rowResizeHandleAt(x, y);
    if (rowHandle >= 0) {
      this.autoFitRow(rowHandle);
      return;
    }
    if (y < HEADER_H || x < this.rowHeaderWidth() || this.partAt(x, y)) return;
    if (this.handlers.doubleClick?.({ ...this.active })) return;
    this.startEdit();
  }

  private onContextMenu(e: MouseEvent): void {
    const { x, y } = this.point(e);
    e.preventDefault();
    if (y < HEADER_H) {
      const c = this.colAt(x);
      if (c < 0) return;
      // The menu acts on the selection: a column outside it is selected first.
      const s = this.selection();
      if (c < s.c0 || c > s.c1) this.select({ r: Math.max(0, this.displayRows() - 1), c }, { r: 0, c }, false);
      this.handlers.headerMenu(c, e.clientX, e.clientY);
    } else {
      const r = this.rowAt(y);
      const sel = this.selection();
      if (r < sel.r0 || r > sel.r1) this.select({ r, c: Math.max(0, this.colAt(x)) }, undefined, false);
      this.handlers.rowMenu(r, e.clientX, e.clientY);
    }
  }

  /** The context-menu key: the menu of the selected columns, else of the active cell and its row. */
  openMenu(): void {
    const { r, c } = this.active, entire = this.entire();
    if (!entire) this.scrollIntoView(this.active);
    const host = this.host.getBoundingClientRect(), origin = this.bodyOrigin(), box = this.cellRect(this.active);
    const x = host.left + (entire === "rows" ? origin.x : Math.max(origin.x, (box.x + this.originX) * this.zoom));
    if (entire === "columns") this.handlers.headerMenu(c, x, host.top + origin.y);
    else this.handlers.rowMenu(r, x, host.top + Math.max(origin.y, (box.y + box.h + this.originY) * this.zoom));
  }

  /** Fit a column to texts measured in the grid font (S.05: the server sends the longest). */
  fitColumn(col: number, texts: string[]): void {
    if (col < 0 || col >= this.widths.length) return;
    this.ctx.font = `13px ${this.colors.ui}`;
    let w = 48;
    for (const t of texts) w = Math.max(w, this.ctx.measureText(t).width + 20);
    this.widths[col] = Math.min(600, Math.ceil(w));
    this.layoutColumns();
    this.updateSpacer();
    this.handlers.columnResized(col, this.widths[col]);
    this.invalidate();
  }

  /** Fit a row to the largest font among its loaded cells (S.05). */
  autoFitRow(row: number): void {
    const h = this.fittingHeight(row);
    this.setRowSize(row, h);
    this.handlers.rowResized?.(row, h);
  }

  /** The height a row needs for its loaded cells; `change` gives some of them other formats. */
  fittingHeight(row: number, change?: (c: number, st: CellStyle | undefined) => CellStyle | undefined): number {
    let h = ROW_H;
    for (let c = 0; c < this.widths.length && c < 200; c++) {
      if (!this.widths[c] || (this.merges.length && this.mergeAt({ r: row, c }))) continue;
      const cell = this.model.cell(row, c), own = cell?.owned ? undefined : this.model.style(row, c), st = change ? change(c, own) : own;
      if (st && (cell?.text || st.size)) h = Math.max(h, neededHeight(this.ctx, cell?.text ?? "", st, this.widths[c], this.colors.ui));
    }
    return h;
  }

  /** The height of a row, for what is worked out from it elsewhere. */
  heightOf(row: number): number { return this.rowHeight(row); }

  /** Fit a column to the cells of it that are on screen, a Table's header included. */
  autoFit(col: number): void {
    const first = Math.max(0, this.rowAtContent(this.scrollY));
    const last = Math.min(this.model.rowCount() - 1, this.rowAtContent(this.scrollY + this.bodyHeight()));
    const { ctx, colors } = this;
    let w = 48;
    const head = this.model.cell(0, col);
    if (head?.kind === "header") {
      ctx.font = `600 13px ${colors.ui}`;
      w = ctx.measureText(head.text).width + HEADER_ROOM + (head.sort ? 14 : 0);
      // Room for the column's label tag too, so a fitted header shows both (C1).
      if (head.tag) { ctx.font = `500 11px ${colors.mono}`; w += ctx.measureText(head.tag).width + 14; }
    }
    ctx.font = `13px ${colors.ui}`;
    for (let r = first; r <= last; r++) {
      const text = r === 0 && head?.kind ? "" : this.model.cell(r, col)?.text;
      if (text) w = Math.max(w, ctx.measureText(text).width + 20);
    }
    this.widths[col] = Math.min(600, Math.ceil(w));
    this.layoutColumns();
    this.updateSpacer();
    this.handlers.columnResized(col, this.widths[col]);
    this.invalidate();
  }

  /** A jump waiting for its answer, and the keys pressed meanwhile: they follow it. */
  private jumping: Promise<boolean> | null = null;
  private held: KeyboardEvent[] = [];
  /** The selection a waiting select-all started from (null for a jump). */
  private selectingFrom: Range | null = null;

  /** Whether keys wait: not once the user selected something else during a select-all. */
  private waiting(): boolean {
    return !!this.jumping && (!this.selectingFrom || sameRange(this.selectingFrom, this.selection()));
  }

  /** Another sheet is shown: what waits for a cell of this one has none any more. Returns what was typed. */
  stopWaiting(): string {
    this.ends?.();
    const typed = this.waiting() ? this.held.map((e) => (e.key.length === 1 && !e.metaKey && !e.ctrlKey ? e.key : "")).join("") : "";
    this.jumping = this.selectingFrom = null;
    this.held = [];
    this.holds.clear();
    return typed + this.takeKept();
  }

  private replay(keys: KeyboardEvent[]): void { for (const e of keys) { this.handlers.again?.(); this.press(e); } }

  /** A key that was pressed before, for the cell or for the editor that is open now. False when it is
   *  not known what it does. */
  private press(pressed: KeyboardEvent): boolean {
    if (/^(Dead|Process|Unidentified)$/.test(pressed.key) || pressed.isComposing) return false;
    if (!this.editing && !this.into) { this.onKey(pressed); return true; }
    if (this.into) return this.pressInto(this.into, pressed);
    const { editor } = this;
    if (!prints(pressed)) {
      // The event itself is over: another one tells whether the editor takes the key.
      const { key, code, shiftKey, ctrlKey, metaKey, altKey } = pressed;
      const e = new KeyboardEvent("keydown", { key, code, shiftKey, ctrlKey, metaKey, altKey, cancelable: true });
      this.onEditorKey(e);
      if (e.defaultPrevented || !this.editing) return true;
    }
    const back = editor.selectionDirection === "backward", { selectionStart: a, selectionEnd: b, value } = editor;
    const now = editText({ value, anchor: back ? b : a, focus: back ? a : b }, pressed);
    if (!now) return false;
    this.setEditor(now);
    return true;
  }

  /** The text of the open editor, and its caret. */
  private setEditor(now: TypedText): void { this.setField(this.editor, now); }

  /** Commands of the person under way that move rows or columns: what the person does next waits for
   *  the rows as they will be, in its order, and is then for the cell that is selected. */
  private holds = new Set<object>();
  private kept: Kept[] = [];
  private keptTimer = 0;
  private keptAt = 0;
  /** Commands that move rows and are not done, and those since the last time that there was none, but for
   *  the ones that moved nothing. */
  private moving = 0;
  private moved = 0;
  /** A press that waits, while the pointer is still down. */
  private pressKept: Press | null = null;
  /** The bar, or another field, once a press on it that waited was done: what waits after it is typed there. */
  private into: HTMLInputElement | HTMLTextAreaElement | null = null;
  /** An entry that was sent just now. */
  private sent: Promise<boolean> | null = null;

  /** Do `work`, which moves rows or columns, and keep what the person does until it is done. */
  async holdKeys<T>(work: () => Promise<T>): Promise<T> {
    const on = {};
    this.holds.add(on);
    this.moving++;
    this.moved++;
    try { return await work(); } finally {
      if (!--this.moving) {
        // The rows are there: does each press that waits still mean what the person saw?
        if (this.moved) for (const x of this.kept) if ("press" in x && !x.gone) x.gone = !this.showsSame(x);
        this.moved = 0;
      }
      // Not when another sheet was opened meanwhile (see `stopWaiting`).
      if (this.holds.delete(on) && !this.disposed) this.letGo();
    }
  }
  /** The command under way moved nothing. */
  stayed(): void { this.moved--; }
  /** No command that moves rows is under way. */
  get still(): boolean { return !this.moving; }

  /** Rows or columns are being moved: what the person does for the cells waits. */
  get holding(): boolean { return !!this.holds.size; }
  /** Something the person did waits for the rows. */
  get keeping(): boolean { return !!this.kept.length; }
  /** Among it is a press on the cells. */
  get keepsPress(): boolean { return this.kept.some((x) => "press" in x); }
  /** The text in it: each entry as it is typed now. */
  get keptText(): string { return this.entries().map((t) => t.trim().replace(/\s+/g, " ")).join(" "); }
  private entries(): string[] {
    const all: string[] = [];
    let now = noText;
    for (const x of this.kept) {
      if ("press" in x || "command" in x || (x instanceof KeyboardEvent && /^(Enter|Tab|Escape)$/.test(x.key))) {
        if (!("key" in x && x.key === "Escape")) all.push(now.value);
        now = noText;
      } else now = x instanceof KeyboardEvent ? now.value || prints(x) ? editText(now, x) ?? now : now : putText(now, x.text);
    }
    return [...all, now.value].filter((t) => t.trim());
  }

  /** Something the person does with the pointer that acts on the cells waits behind the keys. */
  holdCommand(command: () => void): void { this.hold({ command }); }

  private hold(what: Kept): void {
    if (!this.kept.length) this.keptTimer = window.setTimeout(() => this.giveUp(), 30_000);
    this.kept.push(what);
    this.keptAt = Date.now();
    if (this.ends) this.givesUp?.(); else this.handlers.keeping?.(this.keptText);
  }

  /** Whether a key waits: every one that is for the cells. The others are the browser's, or open a
   *  field that takes what is typed next. */
  private keeps(e: KeyboardEvent): boolean {
    // Escape and F6 lead on from what was given up: to the cells, and to its note.
    if (this.ends && /^(Escape|F6)$/.test(e.key)) return false;
    if (!this.holds.size || this.editing || ["Shift", "Control", "Meta", "Alt", "AltGraph", "CapsLock"].includes(e.key)) return false;
    const mod = (e.metaKey || e.ctrlKey) && !prints(e);
    // Pasting has an event of its own; the others are the browser's. Mod+R fills right, as Ctrl+T makes a table.
    if (mod && !e.shiftKey && (/^[vwnql]$/i.test(e.key) || (e.metaKey && /^t$/i.test(e.key)))) return false;
    if (this.kept.length) return true;
    if (e.key === "Tab") return e.shiftKey ? this.active.c > 0 : this.active.c < this.widths.length - 1;
    return e.key !== "Escape" && !/^F([13-9]|1[12])$/.test(e.key) && !(mod && !e.shiftKey && /^[fghops/]$/i.test(e.key));
  }

  /** The pointer on the cells while rows are being moved: it waits as the keys do. */
  private pressWaits(e: MouseEvent, press: Press["press"]): boolean {
    if (!this.holds.size || (press === "down" && (e.button || this.onScrollBar(e)))) return false;
    // The person is done with the keys that are given up, and sees the rows as they are.
    this.ends?.();
    if (!this.holds.size || this.editing) return false;
    this.clearNote(true);
    e.preventDefault();
    this.focus();
    this.inPaneAt(this.paneUnder(e.clientX, e.clientY), () => {
      const { x, y } = this.point(e), at = { r: this.rowAt(y), c: this.colAt(x) }, { scrollX, scrollY } = this;
      // Shift extends from the cell that is selected then: known when no key comes before it.
      const last = this.kept.at(-1), from = press !== "down" || !e.shiftKey ? at : !last ? this.anchor : "press" in last ? last.at : null;
      const item: Press = { press, e, at, x: scrollX, y: scrollY, same: from ? this.look(from, at, x, y) : () => false, up: press !== "down" };
      if (press === "down") this.pressKept = item;
      this.hold(item);
    });
    return true;
  }

  private look(a: Cell, b: Cell, x: number, y: number): () => boolean {
    const beside = x < this.rowHeaderWidth(), above = y < HEADER_H;
    return this.handlers.seen?.({ r0: Math.min(a.r, b.r), r1: Math.max(a.r, b.r), c0: Math.max(0, Math.min(a.c, b.c)), c1: Math.max(0, a.c, b.c) }, above ? beside ? "all" : "columns" : "cells") ?? (() => true);
  }

  /** The pointer goes on from a press that waits. */
  private dragWaits(e: MouseEvent): boolean {
    const p = this.pressKept;
    if (!p) return false;
    this.inPaneAt(this.paneUnder(p.e.clientX, p.e.clientY), () => {
      const { x, y } = this.point(e), at = { r: this.rowAt(y), c: this.colAt(x) }, was = p.drag?.at ?? p.at;
      if (at.r === was.r && at.c === was.c) { if (p.drag) p.drag.e = e; return; }
      const from = this.point(p.e);
      p.drag = { e, at };
      // Both are as they were seen: where it began, and all that the pointer went over.
      const began = p.same, all = this.look(p.at, at, from.x, from.y);
      p.same = () => began() && all();
    });
    return true;
  }

  private onScrollBar(e: MouseEvent): boolean { return e.offsetX > this.scroller.clientWidth || e.offsetY > this.scroller.clientHeight; }

  /** As the grid was scrolled when the pointer was pressed. */
  private asScrolled<T>(p: Press, what: () => T): T {
    const { scrollX, scrollY } = this;
    this.scrollX = p.x;
    this.scrollY = p.y;
    try { return what(); } finally { this.scrollX = scrollX; this.scrollY = scrollY; }
  }

  /** Whether the place of a press has what it had, also after a filter or a fold. */
  private showsSame(p: Press): boolean {
    const under = (e: MouseEvent, at: Cell) => { const { x, y } = this.point(e); return this.rowAt(y) === at.r && this.colAt(x) === at.c; };
    return this.inPaneAt(this.paneUnder(p.e.clientX, p.e.clientY), () => this.asScrolled(p, () => under(p.e, p.at) && (!p.drag || under(p.drag.e, p.drag.at)))) && p.same();
  }

  private doPress(p: Press): void {
    this.goInto(this.paneUnder(p.e.clientX, p.e.clientY));
    this.asScrolled(p, () => {
      if (p.press === "double") this.onDoubleClick(p.e);
      else if (p.press === "menu") this.onContextMenu(p.e);
      else {
        this.onMouseDown(p.e, true);
        if (p.drag) this.onDrag(p.drag.e);
        if (p.up) this.onMouseUp();
      }
    });
    if (this.pressKept === p) this.pressKept = null;
  }

  /** A press on a place that has something else now: what is there is selected, as by any press, and
   *  nothing else is done. False when more was asked for than that. */
  private pressMoved(p: Press, focus = true): boolean {
    if (this.pressKept === p) this.pressKept = null;
    if (focus) { this.goInto(this.paneUnder(p.e.clientX, p.e.clientY)); this.focus(); }
    return this.asScrolled(p, () => {
      const { x, y } = this.point(p.e), c = this.colAt(x), r = this.rowAt(y), last = Math.max(0, this.displayRows() - 1), s = this.selection();
      const above = y < HEADER_H, beside = x < this.rowHeaderWidth(), all = this.widths.length - 1, shift = p.e.shiftKey && p.press === "down";
      if (this.resizeHandleAt(x, y) >= 0 || this.rowResizeHandleAt(x, y) >= 0 || (p.press === "down" && this.onFillHandle(x, y))) return false;
      if (p.press === "menu" && (above ? c >= s.c0 && c <= s.c1 && s.r0 === 0 && s.r1 >= last : r >= s.r0 && r <= s.r1 && (beside || (c >= s.c0 && c <= s.c1)))) return false;
      if (above && beside) this.select({ r: last, c: all }, { r: 0, c: 0 }, false);
      else if (above) { if (c >= 0) this.select({ r: last, c }, { r: 0, c: shift ? this.anchor.c : c }, false); }
      else if (beside) this.select({ r, c: all }, { r: shift ? this.anchor.r : r, c: 0 }, false);
      else if (c >= 0) this.select({ r, c }, shift ? this.anchor : { r, c }, false);
      return p.press !== "menu" && !p.drag;
    });
  }

  /** Whether a double press there opens a cell for typing. */
  private opens(p: Press): boolean {
    return this.asScrolled(p, () => { const { x, y } = this.point(p.e); return y >= HEADER_H && x >= this.rowHeaderWidth() && !this.partAt(x, y); }) && !this.handlers.opensElse?.({ ...this.active });
  }

  /** What waits goes on when `work` is done, unless that says why it cannot. */
  private pause(work: Promise<string | null>): void {
    const on = {};
    this.holds.add(on);
    void work.catch(() => null).then((why) => {
      if (!this.holds.delete(on) || this.disposed) return;
      if (why) this.giveUp(why); else this.letGo();
    });
  }

  /** An entry was sent just now: what is still in the queue waits until it is saved. */
  private waitsForEntry(): boolean {
    const { sent } = this;
    this.sent = null;
    if (!sent || !this.kept.length) return false;
    this.pause(sent.then((ok) => (ok || !this.kept.length ? null : "What was typed before it was not saved")));
    return true;
  }

  /** The person's entry is on its way: what waits behind it goes on only when it was saved. */
  sends(work: Promise<boolean>): Promise<boolean> { this.sent = work; return work; }

  /** A press on a field that takes text waits: it is done, and what waits after it is typed there. */
  goInField(field: HTMLInputElement | HTMLTextAreaElement): void { this.into = field; }

  /** A key that waited, for the field that has the keyboard. */
  private pressInto(field: HTMLInputElement | HTMLTextAreaElement, pressed: KeyboardEvent): boolean {
    if (!prints(pressed)) {
      const { key, code, shiftKey, ctrlKey, metaKey, altKey } = pressed;
      if (!field.dispatchEvent(new KeyboardEvent("keydown", { key, code, shiftKey, ctrlKey, metaKey, altKey, bubbles: true, cancelable: true })) || document.activeElement !== field) return true;
    }
    const back = field.selectionDirection === "backward", a = field.selectionStart ?? 0, b = field.selectionEnd ?? a;
    const now = editText({ value: field.value, anchor: back ? b : a, focus: back ? a : b }, pressed);
    if (!now) return false;
    this.setField(field, now);
    return true;
  }
  private setField(field: HTMLInputElement | HTMLTextAreaElement, { value, anchor, focus }: TypedText): void {
    const other = field.value !== value;
    if (other) field.value = value;
    field.setSelectionRange(Math.min(anchor, focus), Math.max(anchor, focus), focus < anchor ? "backward" : "forward");
    if (other) field.dispatchEvent(new Event("input", { bubbles: true }));
  }

  /** Somebody else's change in the cells that `x` goes over was looked for. */
  private asked = new WeakSet<object>();
  private othersIn(x: Kept): Promise<string | null> | null {
    if (this.editing || this.into || this.asked.has(x) || "command" in x || "press" in x) return null;
    this.asked.add(x);
    if (x instanceof KeyboardEvent && !prints(x) && !/^(Delete|Backspace|F2)$/.test(x.key) && !((x.metaKey || x.ctrlKey) && /^[drx]$/i.test(x.key))) return null;
    return this.handlers.others?.(this.selection()) ?? null;
  }

  private letGo(): void {
    if (!this.kept.length || this.holds.size) return;
    // The person writes somewhere else by now: the keys must not take the keyboard from there.
    const away = () => {
      const on = document.activeElement;
      if (this.into && on !== this.into) this.into = null;
      return !!on && on !== document.body && on !== this.into && !this.host.contains(on);
    };
    if (away()) { this.pressesDone(false); this.dropKept(); return; }
    clearTimeout(this.keptTimer);
    /** What the open editor was typed with. */
    let entry: Kept[] = [];
    /** All that the last presses asked for was done. */
    let done = true;
    this.sent = null;
    // One of them can be a command that moves rows again: the rest waits for that.
    while (this.kept.length && !this.holds.size) {
      const others = this.othersIn(this.kept[0]);
      if (others) { this.pause(others); break; }
      const next = this.kept[0];
      if ("press" in next || "command" in next) {
        // An entry ends with a press elsewhere, as it does when nothing waits.
        if (this.editing) this.leaveEditor(); else if (this.into) this.focus();
        this.into = null;
        if (this.waitsForEntry()) break;
      }
      this.kept.shift();
      entry.push(next);
      this.handlers.again?.();
      let known = true;
      if ("press" in next) {
        if (next.gone) {
          // The cell that is there now is selected. What was done after the press was for another one, up to
          // the next press.
          done = this.pressMoved(next) && done;
          const more = this.kept.findIndex((x) => "press" in x), rest = more < 0 ? [] : this.kept.splice(more);
          if (more >= 0 && !this.kept.length) { this.kept = rest; entry = []; continue; }
          if (more >= 0) { this.dropKept(MOVED_BEFORE, { ...this.active }); this.kept = rest; entry = []; continue; }
          // The cell is opened as it is now. What is typed in the next moment is not for that.
          if (next.press === "double" && done && this.opens(next)) this.startEdit();
          this.giveUp(MOVED_BEFORE, { at: { ...this.active }, done });
          return;
        }
        done = true;
        this.doPress(next);
      } else if ("command" in next) next.command();
      else if (next instanceof KeyboardEvent) known = this.press(next);
      else if (this.editing) this.insert(next.text);
      else if (this.into) this.setField(this.into, putText({ value: this.into.value, anchor: this.into.selectionStart ?? 0, focus: this.into.selectionEnd ?? 0 }, next.text));
      // It finds out first which cells it is for: what comes after it goes over it, never before it.
      else this.pause(Promise.resolve(this.handlers.paste(this.active, next.text, next.html || undefined)).then(() => null));
      if (!known) {
        // Nothing of an entry that would be another one than the person typed.
        if (this.editing) this.cancelEditor();
        this.kept.unshift(...entry);
        this.giveUp();
        return;
      }
      this.waitsForEntry();
      if (!this.editing && !this.into) entry = [];
      if (away()) { this.pressesDone(false); this.dropKept(); return; }
    }
    // The line stays while something waits for an entry before it.
    if (!this.kept.length) { this.into = null; this.handlers.keeping?.(null); }
    const rest = this.kept.splice(0);
    for (const x of rest) this.hold(x);
  }

  /** What waits is for no cell that is known, or is not what the person typed. That is said at once. What
   *  they still do is given up with it: the end of an entry that is given up must not become an entry of
   *  its own. It ends when they press the pointer on the cells, Escape or a button of the message, or stop
   *  for a moment. After something was given up behind a press on another place (`pressed`), a pause does
   *  not end it: the selected cell is not the one they had in mind. */
  giveUp(why?: string, pressed?: { at: Cell; done: boolean }): void {
    if ((!this.kept.length && !pressed) || this.ends) return;
    const on = {}, stays = !!pressed;
    let told = false, later = 0;
    const tell = (held: boolean) => { told = this.tellDropped(why, pressed?.at, held) || told; };
    this.holds.add(on);
    // The first of it at once. The rest is added a few times a second: a screen reader says each change.
    this.givesUp = () => {
      if (!told) tell(stays);
      else later ||= window.setTimeout(() => { later = 0; tell(stays); }, 300);
    };
    this.ends = () => {
      this.ends = this.givesUp = null;
      clearInterval(timer);
      clearTimeout(later);
      this.holds.delete(on);
      if (told && (stays || later)) tell(false);
      this.takeKept();
    };
    // The person sees the rows from now on.
    if (pressed || this.pressesDone()) this.keptAt = Date.now();
    this.handlers.keeping?.(null);
    if (this.kept.length && this.kept.every((x) => "press" in x)) this.handlers.notEntered?.([], false, why ?? STILL_MOVED);
    else {
      tell(stays);
      if (!told && pressed && !pressed.done) this.handlers.notEntered?.([], false, why);
    }
    const timer = window.setInterval(() => {
      if (this.disposed || !this.holds.has(on) || (!(told && stays) && Date.now() - this.keptAt >= 1000)) this.ends?.();
    }, 50);
  }
  private ends: (() => void) | null = null;
  private givesUp: (() => void) | null = null;
  /** What the person does is being given up (see `giveUp`). */
  get givingUp(): boolean { return !!this.ends; }
  /** They saw the message: what they do from now on counts. False when nothing was given up. */
  goOn(): boolean {
    const lost = !!this.ends && !!this.kept.length;
    this.ends?.();
    return lost;
  }

  /** What waits is given up, but the selection goes where the person pressed: never does it stay on a
   *  cell that they left. */
  private pressesDone(focus = true): boolean {
    const presses = this.kept.filter((x) => "press" in x);
    for (const p of presses) this.pressMoved(p, focus);
    return !!presses.length;
  }

  /** What waits is given up, and that is said. `pressed`: the cell that it was typed for. */
  private dropKept(why?: string, pressed?: Cell): void {
    if (this.kept.length && this.kept.every((x) => "press" in x)) this.handlers.notEntered?.([], false, why ?? STILL_MOVED);
    else this.tellDropped(why, pressed, false);
    this.takeKept();
  }

  /** Say what is given up; false when that is nothing. Moving the selection is nothing that is lost, but for
   *  what is typed after it in the cell that was `pressed`. */
  private tellDropped(why: string | undefined, pressed: Cell | undefined, held: boolean): boolean {
    const { kept } = this, done = kept.filter((x) => !(x instanceof KeyboardEvent && x.key === "Escape"));
    const pasted = kept.some((x) => "text" in x);
    const commands = kept.some((x) => "command" in x || (x instanceof KeyboardEvent && x.key === "Delete") || (x instanceof KeyboardEvent && !prints(x) && (x.metaKey || x.ctrlKey) && !/^(Arrow|Home|End|Backspace|Delete)/.test(x.key) && x.key.toLowerCase() !== "a"));
    const moves = done.every((x) => x instanceof KeyboardEvent && /^(Arrow|Page|Home$|End$|Tab$)/.test(x.key));
    const entries = this.entries();
    // A word with Escape behind it was given up by the person.
    const cancelled = !entries.length && !commands && !pasted && done.length < kept.length;
    if (!done.length || cancelled || (moves && !pressed)) return false;
    this.handlers.notEntered?.(entries, commands, why, pasted ? undefined : pressed, held);
    return true;
  }

  /** Forget what waits; the text in it. */
  private takeKept(): string {
    const text = this.keptText;
    if (this.kept.length) this.handlers.keeping?.(null);
    this.kept = [];
    this.into = null;
    clearTimeout(this.keptTimer);
    return text;
  }

  /** Ctrl/Cmd and an arrow: to the edge of the filled cells (`extend`: the selection's
   *  active end goes there). */
  private jump(dr: number, dc: number, extend: boolean): void {
    const from = { ...this.active }, before = this.selection();
    const land = (to: Cell) => {
      if (dr) to.r = this.shownLine(to.r, Math.sign(dr), Math.max(this.model.rowCount(), this.displayRows()) - 1, (i) => this.rowHeight(i) === 0);
      if (dc) to.c = this.shownLine(to.c, Math.sign(dc), this.widths.length - 1, (i) => this.widths[i] === 0);
      this.select(to, extend ? this.anchor : to);
    };
    if (!this.handlers.jump) { land(this.model.edge(from, dr, dc)); return; }
    // A lost connection must not hold the keyboard.
    const late = new Promise<null>((done) => window.setTimeout(done, 1500, null));
    const run: Promise<boolean> = Promise.race([this.handlers.jump(from, dr, dc).catch(() => null), late]).then((to) => {
      if (this.jumping !== run) return false; // another sheet was asked for meanwhile
      this.jumping = null;
      if (this.disposed) return false;
      // Not when the user selected something else meanwhile.
      if (sameRange(before, this.selection()) && from.r === this.active.r && from.c === this.active.c) land(to ?? this.model.edge(from, dr, dc));
      const keys = this.held;
      this.held = [];
      this.replay(keys);
      return true;
    });
    this.jumping = run;
    // Keys left from a select-all that was given up are not for this jump.
    this.held = [];
    this.selectingFrom = null;
  }

  /** A key for the cells. */
  onKey(e: KeyboardEvent): void {
    if (e.key === "Escape" && this.goOn()) { e.preventDefault(); return; }
    if (this.pointing?.left && Date.now() - this.pointing.since < 2000) { e.preventDefault(); return; }
    if (this.keeps(e)) { this.hold(e); e.preventDefault(); return; }
    if (this.waiting() && !["Shift", "Control", "Meta", "Alt"].includes(e.key)) {
      // The browser's paste event waits by itself (see the listener).
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v" && !e.shiftKey) return;
      this.held.push(e);
      e.preventDefault();
      return;
    }
    // A note stays through modifier keys and the paste it may be waiting for.
    const pasteKey = (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v";
    if (this.note && !pasteKey && !["Shift", "Control", "Meta", "Alt"].includes(e.key)) this.clearNote(true);
    if (this.editing) return;
    if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) { e.preventDefault(); this.openMenu(); return; }
    if (this.handlers.command?.(e)) { e.preventDefault(); return; }
    const mod = e.metaKey || e.ctrlKey;
    if (this.painted && e.key === "Enter") { e.preventDefault(); this.painted(); return; }
    // The painter's own listener ends it; the selection and a copied range stay.
    if (this.painted && e.key === "Escape") return;
    if (e.altKey && e.key === "ArrowDown" && this.model.picks(this.active.r, this.active.c)) {
      e.preventDefault();
      this.openPick({ ...this.active });
      return;
    }
    // Alt+↓ opens the column's filter, as in other spreadsheets.
    if (e.altKey && e.key === "ArrowDown" && this.model.cell(0, this.active.c)?.kind === "header") {
      e.preventDefault();
      this.openFilter(this.active.c);
      return;
    }
    const pageRows = Math.max(1, Math.floor(this.bodyHeight() / ROW_H) - 1);
    const lastRow = Math.max(0, this.model.rowCount() - 1);
    const lastCol = this.widths.length - 1;
    const move = (dr: number, dc: number, far = false) => {
      if (far) { this.jump(dr, dc, e.shiftKey); return; }
      // Leave a merged cell from its far edge.
      const m = e.shiftKey ? undefined : this.mergeAt(this.active);
      let r = (m && dr > 0 ? m.r1 : this.active.r) + dr;
      let c = (m && dc > 0 ? m.c1 : this.active.c) + dc;
      if (dr) r = this.shownLine(r, Math.sign(dr), Math.max(lastRow, this.displayRows() - 1), (i) => this.rowHeight(i) === 0);
      if (dc) c = this.shownLine(c, Math.sign(dc), lastCol, (i) => this.widths[i] === 0);
      this.select({ r, c }, e.shiftKey ? this.anchor : { r, c });
    };
    switch (e.key) {
      case "ArrowDown": move(1, 0, mod); break;
      case "ArrowUp": move(-1, 0, mod); break;
      case "ArrowLeft": move(0, -1, mod); break;
      case "ArrowRight": move(0, 1, mod); break;
      case "PageDown": move(pageRows, 0); break;
      case "PageUp": move(-pageRows, 0); break;
      case "Home": case "End": {
        const home = e.key === "Home", to = home ? { r: mod ? 0 : this.active.r, c: 0 } : mod ? this.model.lastUsed() : { r: this.active.r, c: lastCol };
        // The first or last cell that is shown: typing must never reach a hidden one.
        to.r = this.shownLine(to.r, home ? 1 : -1, Math.max(lastRow, this.displayRows() - 1), (i) => this.rowHeight(i) === 0);
        to.c = this.shownLine(to.c, home ? 1 : -1, lastCol, (i) => this.widths[i] === 0);
        this.select(to, e.shiftKey ? this.anchor : to);
        break;
      }
      case "Tab":
        // At the grid's edge Tab leaves the grid, so keyboard users are never trapped.
        if (e.shiftKey ? this.active.c === 0 : this.active.c >= lastCol) return;
        {
          const run = this.run ?? { c: this.active.c, typed: false };
          const c = this.shownLine(this.active.c + (e.shiftKey ? -1 : 1), e.shiftKey ? -1 : 1, lastCol, (i) => this.widths[i] === 0);
          if (e.shiftKey) this.select({ r: this.active.r, c }); else move(0, 1);
          this.run = run;
        }
        break;
      case "Enter": case "F2":
        if (e.key === "Enter" && this.run?.typed) this.select(this.next({ r: this.active.r, c: this.run.c }, e.shiftKey ? -1 : 1, 0));
        else this.startEdit();
        break;
      case "Escape":
        if (this.copied) { this.copied = null; this.handlers.copyCancelled?.(); }
        else this.handlers.escaped?.();
        this.select(this.active); break;
      case "Delete": case "Backspace": this.clearSelection(); break;
      default:
        if (mod && e.key.toLowerCase() === "z") {
          if (e.shiftKey) this.handlers.redo?.();
          else this.handlers.undo?.();
        } else if (mod && e.key.toLowerCase() === "y") {
          this.handlers.redo?.();
        } else if (mod && e.key.toLowerCase() === "c") {
          this.handlers.copy(this.selection());
        } else if (mod && e.key.toLowerCase() === "a") {
          void this.contextSelectAll();
        } else if (e.key === " " && !mod && !e.altKey && this.model.cell(this.active.r, this.active.c)?.kind === "check") {
          this.handlers.toggleCheck({ ...this.active });
        } else if (!mod && !e.altKey && e.key.length === 1) {
          this.startEdit(e.key);
        } else {
          return;
        }
    }
    e.preventDefault();
  }

  /** Clear the selected cells (Delete), for menus. */
  clearSelection(): void {
    const s = this.selection();
    const cells = (s.r1 - s.r0 + 1) * (s.c1 - s.c0 + 1);
    if (cells > CLEAR_LIMIT) { this.handlers.tooManyToClear(cells, CLEAR_LIMIT); return; }
    const edits: GridEdit[] = [];
    for (let r = s.r0; r <= Math.min(s.r1, this.model.rowCount() - 1); r++)
      for (let c = s.c0; c <= s.c1; c++) edits.push({ r, c, value: null });
    if (edits.length) void this.sends(this.handlers.commitEdits(edits));
  }

  private placeEditor(): void {
    if (!this.editing) return;
    const rect = this.cellRect(this.editing);
    // It starts where its cell does and grows over the empty cells at its right, column by
    // column; longer text scrolls inside it, and the formula bar shows all of it. A formula grows
    // over filled cells too, and goes on in more lines: all of it is needed to change it.
    this.ctx.save();
    this.ctx.font = `13px ${this.colors.ui}`;
    const { value } = this.editor;
    const text = Math.ceil(Math.max(...value.split("\n").map((line) => this.ctx.measureText(line).width))) + 24;
    this.ctx.restore();
    const { r, c } = this.editing;
    let width = rect.w;
    const formula = value.startsWith("=");
    if (formula || !this.model.cell(r, c)?.owned) for (let k = c + 1; k < this.widths.length && width < text && rect.x + width < this.width && (formula || !this.model.cell(r, k)); k++) width += this.widths[k];
    width = Math.max(Math.min(rect.w, 40), Math.min(width, this.width - rect.x));
    Object.assign(this.editor.style, {
      left: `${(rect.x + this.originX) * this.zoom}px`, top: `${(rect.y + this.originY) * this.zoom}px`,
      width: `${width * this.zoom}px`, height: `${rect.h * this.zoom}px`, fontSize: `${13 * this.zoom}px`,
    });
    editorLines(this.editor, value.includes("\n") || !!this.model.style(r, c)?.wrap || (formula && text > width), rect.h * this.zoom, (this.height - rect.y) * this.zoom, this.zoom);
    placeInk(this.editor);
  }

  private onEditorKey(e: KeyboardEvent): void {
    // Keys the editor handles must not bubble to the grid, which would treat the same
    // Enter as "start editing the next cell".
    if (this.handlers.editorKey?.(e, this.editor)) e.stopPropagation();
    else if (e.key === "F4" && !e.isComposing) { e.preventDefault(); e.stopPropagation(); applyReferenceLock(this.editor); }
    else if (isLineBreak(e)) { e.preventDefault(); e.stopPropagation(); insertLineBreak(this.editor); }
    // While a word is composed, Enter takes the word.
    else if (e.isComposing) e.stopPropagation();
    else if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); this.commitEditor(e.shiftKey ? -1 : 1, 0); }
    else if (e.key === "Tab") { e.preventDefault(); e.stopPropagation(); this.commitEditor(0, e.shiftKey ? -1 : 1); }
    else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); this.cancelEditor(); }
    else e.stopPropagation();
  }

  /** What is being typed in this cell goes over `write`, which the same person saved there meanwhile. */
  goesOver(r: number, c: number, write: Write): void {
    if (this.editing?.r !== r || this.editing.c !== c || !this.editingBegan) return;
    this.editingBase = undefined;
    this.editingBegan = { ...this.editingBegan, over: write, since: undefined };
  }

  /** Go on with an edit that was refused: its cell, what was typed, and the caret where it went wrong. It is
   *  still checked against what the cell had, and where it was, when the person typed it (`from`): as far as
   *  that is known, or else as they are now. */
  resumeEdit(cell: Cell, text: string, caret: number, from: EditStart): boolean {
    this.select(cell);
    this.startEdit(text);
    if (!this.editing) return false;
    if (from.base !== undefined || from.began?.over) this.editingBase = from.base;
    if (from.began) this.editingBegan = goesOn(from.began);
    this.editor.setSelectionRange(caret, caret);
    return true;
  }

  /** Close the editor without saving, and give back what was in it: the edit goes on elsewhere. */
  takeDraft(): { cell: Cell; text: string; start: number; end: number; from: EditStart } | null {
    if (!this.editing) return null;
    const { value, selectionStart, selectionEnd } = this.editor, cell = this.editing;
    this.editing = null;
    this.editorRow.hidden = true;
    this.editor.style.display = "none";
    return { cell, text: value, start: selectionStart ?? value.length, end: selectionEnd ?? value.length, from: { base: this.editingBase, began: this.editingBegan } };
  }

  /** The shown cell next to `cell`, or the cell itself at the edge of the sheet. */
  next(cell: Cell, dr: number, dc: number): Cell {
    return {
      r: dr ? this.shownLine(cell.r + dr, dr, this.displayRows() - 1, (i) => this.rowHeight(i) === 0) : cell.r,
      c: dc ? this.shownLine(cell.c + dc, dc, this.widths.length - 1, (i) => this.widths[i] === 0) : cell.c,
    };
  }

  private found: Range[] = [];
  /** Outline cells that were looked for. */
  setFound(ranges: Range[]): void {
    if (!ranges.length && !this.found.length) return;
    this.found = ranges;
    this.invalidate();
  }

  private scope: Range | null = null;
  /** Outline the cells that Find is kept to. */
  setScope(range: Range | null): void {
    if (!range && !this.scope) return;
    this.scope = range;
    this.invalidate();
  }

  private cancelEditor(): void {
    this.editing = null;
    this.editorRow.hidden = true;
    this.editor.style.display = "none";
    this.focus();
    this.handlers.editing?.(null);
  }

  /** Whether the text in the open editor is another one than the cell has. */
  get changed(): boolean { return !!this.editing && this.editor.value !== this.currentText(this.editing).replace(/\r\n?/g, "\n"); }

  /** The editor closes because the person goes elsewhere, and what it held is saved. */
  leaveEditor(): void { this.commitEditor(0, 0); }

  /** An entry in `cell` is over: Enter or Tab goes on from there. */
  moveOn(cell: Cell, dr: number, dc: number, changed: boolean): void {
    // Never to a line that is hidden: the next entry would go where nobody sees it.
    const run = this.run, on = this.next(cell, dr, dc), next = { r: Math.max(0, on.r), c: dr && run ? run.c : Math.max(0, on.c) };
    this.select(next, next);
    if (dc) this.run = { c: run?.c ?? cell.c, typed: run?.typed || changed };
  }

  /** The entry ends here and now: its text and its cell are taken, the keyboard goes on, and only
   *  then is it sent. The answer is for whoever sends it. */
  private commitEditor(dr: number, dc: number): void {
    const cell = this.editing;
    if (!cell) return;
    // The editor writes every line break as \n.
    const { changed } = this, { value } = this.editor;
    this.editing = null;
    this.editorRow.hidden = true;
    this.editor.style.display = "none";
    this.focus();
    this.handlers.editing?.(null);
    if (dr || dc) this.moveOn(cell, dr, dc, changed);
    if (changed) void this.sends(this.handlers.commitEdits([{ r: cell.r, c: cell.c, value: value === "" ? null : value, base: this.editingBase, typed: true, began: this.editingBegan }]));
  }

  // --------------------------------------------------------------- drawing

  /** Text wider than its column, in ordinary cells with empty neighbours at the right: the cell and
   *  the last column its text reaches. Numbers, wrapped, merged and centred or right-aligned
   *  cells stay in their column. Cells scrolled off at the left count too, for the part of
   *  their text that is still in view. */
  private spills(rows: number[], c0: number, c1: number, frozen: number, rowCount: number): Spill[] {
    const { ctx, colors, widths } = this, cell = this.model.cell.bind(this.model);
    const out: Spill[] = [];
    const add = (r: number, from: number, to: number) => {
      for (let c = from; c <= to; c++) {
        if (!widths[c]) continue;
        const it = cell(r, c);
        if (!it?.text || it.align !== "left" || it.owned || it.kind || it.chips) continue;
        const st = this.model.style(r, c);
        if (isShaped(st) || st?.h === "center" || st?.h === "right" || st?.h === "centercontinuous") continue;
        ctx.font = this.font(it, st, this.rowHeight(r));
        const need = ctx.measureText(it.text).width + textPad(st);
        if (need <= widths[c] || (this.merges.length && this.mergeAt({ r, c }))) continue;
        let end = c;
        for (let k = c + 1, room = widths[c]; k <= to && room < need && cell(r, k) === null && !(this.merges.length && this.mergeAt({ r, c: k })); k++) {
          room += widths[k];
          end = k;
        }
        if (end > c && (c < frozen || end >= c0)) out.push({ r, c, end, width: need - textPad(st) });
      }
    };
    for (const r of rows) {
      if (r >= rowCount) continue;
      if (frozen) add(r, 0, frozen - 1);
      // The nearest filled cell left of the view is the only one that can reach into it.
      let from = c0;
      if (cell(r, c0) === null) while (from > frozen && cell(r, --from) === null);
      add(r, from, c1);
    }
    ctx.font = `13px ${colors.ui}`;
    return out;
  }

  /** One spilling text, over the column lines it crosses; `left` and `top` are its pane's edges. */
  private drawSpill(s: Spill, left: number, top: number, inset = 0): void {
    const { ctx, colors } = this;
    const x = this.columnX(s.c), y = this.rowY(s.r), h = this.rowHeight(s.r);
    const right = this.columnX(s.end) + this.widths[s.end];
    const st = this.model.style(s.r, s.c);
    ctx.save();
    ctx.beginPath();
    ctx.rect(Math.max(x, left), Math.max(y, top), right - 1 - Math.max(x, left), y + h - Math.max(y, top));
    ctx.clip();
    for (let k = s.c; k < s.end; k++) {
      const own = this.model.style(s.r, k), next = this.model.style(s.r, k + 1);
      const edge = Math.round(this.columnX(k) + this.widths[k]) - 1;
      // Only where the text crosses it, and never a border someone drew.
      if (edge > x + textPad(st) + s.width || own?.borders?.includes("r") || next?.borders?.includes("l")) continue;
      // `inset`: the outline of the active cell, at its right edge, gives way too.
      const wide = inset && k === s.c ? inset : 1, off = wide > 1 ? wide : 0;
      for (const fill of [colors.bg, own?.fill]) if (fill) { ctx.fillStyle = fill; ctx.fillRect(edge + 1 - wide, Math.round(y) + 1 + off, wide, h - 1 - 2 * off); }
    }
    const ty = textBaseline(st, y, h), cell = this.model.cell(s.r, s.c)!;
    ctx.font = this.font(cell, st, h);
    ctx.textAlign = "left";
    const write = () => {
      ctx.fillText(cell.text, x + textPad(st), ty);
      if (st) rules(ctx, st, x + textPad(st), ty, s.width, fontSize(st, h));
    };
    // Each cell it crosses may have a fill of its own.
    const inks: string[] = [];
    for (let k = s.c; k <= s.end; k++) inks.push(this.ink(cell, st, k === s.c ? st?.fill : this.model.style(s.r, k)?.fill));
    if (inks.every((i) => i === inks[0])) { ctx.fillStyle = inks[0]; write(); }
    else for (const [i, ink] of inks.entries()) {
      ctx.save();
      ctx.beginPath(); ctx.rect(this.columnX(s.c + i), y, this.widths[s.c + i], h); ctx.clip();
      ctx.fillStyle = ink;
      write();
      ctx.restore();
    }
    ctx.restore();
  }

  private font(cell: GridCell, st: CellStyle | undefined, h = ROW_H): string {
    return cell.code ? `12px ${this.colors.mono}` : cellFont(st, this.colors.ui, h);
  }

  /** Text centred across its cell and the empty ones after it that ask for the same. */
  private drawAcross(r: number, c: number): void {
    const { ctx, colors } = this, cell = this.model.cell(r, c), st = this.model.style(r, c);
    if (!cell?.text) return;
    let end = c;
    while (end + 1 < this.widths.length && this.model.cell(r, end + 1) === null && this.model.style(r, end + 1)?.h === "centercontinuous") end++;
    const x = this.columnX(c), y = this.rowY(r), w = this.columnX(end) + this.widths[end] - x, h = this.rowHeight(r);
    ctx.save();
    ctx.beginPath(); ctx.rect(x, y, w - 1, h); ctx.clip();
    ctx.font = this.font(cell, st, h);
    const width = ctx.measureText(cell.text).width, from = x + Math.max(0, (w - width) / 2);
    for (let k = c; k < end; k++) {
      const edge = Math.round(this.columnX(k) + this.widths[k]) - 1;
      if (edge < from - 2 || edge > from + width + 2 || this.model.style(r, k)?.borders?.includes("r")) continue;
      for (const fill of [colors.bg, this.model.style(r, k)?.fill]) if (fill) { ctx.fillStyle = fill; ctx.fillRect(edge, Math.round(y) + 1, 1, h - 1); }
    }
    ctx.fillStyle = this.ink(cell, st, st?.fill);
    ctx.textAlign = "left";
    const ty = textBaseline(st, y, h);
    ctx.fillText(cell.text, from, ty);
    if (st) rules(ctx, st, from, ty, width, fontSize(st, h));
    ctx.restore();
  }

  /** Where the active cell's padlock stands: on the side its value leaves free, or beside the
   *  row's number when the value needs the whole cell. Never over the value. */
  private lockPlace(): "left" | "right" | "gutter" | null {
    const { r, c } = this.active;
    if (this.quiet || !this.model.locked(r, c)) return null;
    const cell = this.model.cell(r, c), st = this.model.style(r, c), box = this.activeBox();
    const side = st?.h ?? cell?.align;
    if (cell?.text) {
      this.ctx.save();
      this.ctx.font = this.font(cell, st);
      const width = this.ctx.measureText(cell.text).width;
      this.ctx.restore();
      if (side === "center" ? box.w / 2 - width / 2 < LOCK_W + 2 : width + 8 + LOCK_W > box.w) return "gutter";
    } else if (this.model.spark(r, c) || box.w < LOCK_W + 8) return "gutter";
    return side === "right" ? "left" : "right";
  }

  private drawLock(left: number, mid: number, fill: string | undefined): void {
    const { ctx, colors } = this;
    ctx.save();
    ctx.fillStyle = ctx.strokeStyle = readable(colors.muted, fill, colors.bg); ctx.lineWidth = 1.5;
    ctx.fillRect(left, mid - 1, 10, 7);
    ctx.beginPath(); ctx.moveTo(left + 2, mid - 1); ctx.lineTo(left + 2, mid - 3); ctx.arc(left + 5, mid - 3, 3, Math.PI, 0); ctx.lineTo(left + 8, mid - 1); ctx.stroke();
    ctx.restore();
  }

  /** The colour of a cell's text on `fill`: the chosen one, red for an error, else the theme's,
   *  quieter while a new result is calculated; always one that reads there. */
  private ink(cell: GridCell, st: CellStyle | undefined, fill: string | undefined): string {
    const { colors } = this;
    // On the plain light sheet a colour stays exactly as it was picked.
    const own = cellInk(st, cell.text, colors.danger);
    if (own && !fill && !cell.stale && isLight(colors.bg)) return own;
    const error = cell.text.startsWith("#") && cell.align === "center";
    return readable(own ?? (error ? colors.danger : cell.stale ? colors.faint : colors.text), fill, colors.bg);
  }

  /** Draw the pane worked in. `wanted`: the cells of every pane, when there are several. */
  private draw(all?: Range[]): void {
    const { ctx, colors } = this;
    const W = this.width, H = this.height;
    if (!W || !H) return;
    const cols = this.model.columns();
    const rhw = this.rowHeaderWidth();
    const rowCount = this.model.rowCount();
    const display = this.displayRows();
    const fr = this.frozenRowCount(), fh = this.frozenHeight();
    const first = Math.max(fr, this.rowAtContent(this.scrollY + fh));
    const last = Math.min(display - 1, this.rowAtContent(this.scrollY + this.bodyHeight()));
    // Scrolled rows first, then the frozen rows over them (S.05).
    const rowList: number[] = [];
    for (let r = first; r <= last; r++) if (this.rowHeight(r) > 0) rowList.push(r);
    for (let r = 0; r < fr; r++) if (this.rowHeight(r) > 0) rowList.push(r);

    let c0 = Math.max(this.frozenCount(), this.colAt(rhw + this.frozenWidth() + 1));
    let c1 = this.colAt(W - 1);
    if (c1 < 0) c1 = cols.length - 1;
    if (!cols.length) { c0 = 0; c1 = -1; }
    const frozen = this.frozenCount();
    const down = Math.min(last, rowCount - 1), frozenDown = Math.min(fr, rowCount) - 1;
    const wanted = [
      { r0: first, r1: down, c0, c1: Math.max(c0, c1) }, { r0: 0, r1: frozenDown, c0, c1: Math.max(c0, c1) },
      { r0: first, r1: down, c0: 0, c1: frozen - 1 }, { r0: 0, r1: frozenDown, c0: 0, c1: frozen - 1 },
    ];
    this.model.ensure(all ?? (cols.length ? wanted.filter((g) => g.r0 <= g.r1 && g.c0 <= g.c1) : []));
    const visible = [...Array.from({ length: Math.max(0, c1 - c0 + 1) }, (_, i) => c0 + i), ...Array.from({ length: frozen }, (_, i) => i)].filter((c) => (this.widths[c] ?? 0) > 0);
    ctx.fillStyle = colors.bg;
    ctx.fillRect(0, 0, W, H);
    const sel = this.quiet ? { r0: -1, r1: -1, c0: -1, c1: -1 } : this.selection();

    // Body
    const cells = this.model.cell.bind(this.model);
    const tables = this.model.tables();
    ctx.textBaseline = "alphabetic";
    ctx.font = `13px ${colors.ui}`;
    const spills = this.spills(rowList, c0, c1, frozen, rowCount);
    const bordered: { r: number; c: number; st: CellStyle; back?: string }[] = [], across: { r: number; c: number }[] = [], filled: { r: number; c: number; fill: string }[] = [], commented: { r: number; c: number; fill?: string }[] = [], noted: { r: number; c: number; fill?: string }[] = [], wrong: { r: number; c: number; fill?: string }[] = [], doubtful: { r: number; c: number; fill?: string }[] = [], picks: { r: number; c: number; fill?: string }[] = [], stuck: { r: number; c: number; fill?: string; left: boolean }[] = [], agents: { r: number; c: number; fill?: string; shift: number }[] = [];
    const near = this.agentCells.length ? new Set(visible.filter((c) => this.agentCells.some((m) => c >= m.span.c0 && c <= m.span.c1))) : null;
    const spilling = new Set(spills.map((s) => `${s.r}:${s.c}`));
    for (const c of visible) {
      const x = this.columnX(c);
      const w = this.widths[c];
      ctx.save();
      ctx.beginPath();
      ctx.rect(Math.max(x, c < frozen ? rhw : rhw + this.frozenWidth()), HEADER_H, Math.max(0, x + w - Math.max(x, c < frozen ? rhw : rhw + this.frozenWidth())), H - HEADER_H);
      ctx.clip();
      if (c < frozen) { ctx.fillStyle = colors.bg; ctx.fillRect(x, HEADER_H, w, H - HEADER_H); }
      for (const r of rowList) {
        const y = this.rowY(r), rh = this.rowHeight(r);
        if (r < fr) { ctx.fillStyle = colors.bg; ctx.fillRect(x, y, w, rh); }
        if (r >= rowCount) continue;
        const cell = cells(r, c);
        const agent = near?.has(c) ? this.agentAt(r, c) : undefined;
        if (cell?.kind === "header") { this.drawHeaderCell(cell, x, y, w, rh); if (agent) agents.push({ r, c, fill: colors.tableHead, shift: 0 }); continue; }
        if (cell?.kind === "add") { this.drawAddCell(cell.text, x, y, w, rh); continue; }
        const st = this.model.style(r, c);
        const back = st?.fill ?? cell?.fill ?? (cell?.band ? colors.band : cell?.computed ? colors.formulaBg : undefined);
        if (back) { ctx.fillStyle = back; ctx.fillRect(x, y, w, rh); }
        // A whole column: a tint down to its last value, and the mark on its header.
        if (agent?.column) { if (cell && !st?.fill) { ctx.fillStyle = colors.agentTint; ctx.fillRect(x, y, w, rh); } }
        else if (agent) agents.push({ r, c, fill: back, shift: this.model.comment(r, c) ? 8 : 0 });
        const bar = this.model.bar(r, c);
        if (bar) {
          // A tint with an edge where the number ends: the number is written over it in the
          // usual ink. Under zero it is red and goes left, so not by colour alone.
          const room = w - 5, zero = Math.round(x + 2 + room * bar.zero), end = Math.round(x + 2 + room * bar.end), minus = end < zero;
          ctx.fillStyle = minus ? colors.danger : colors.accent;
          ctx.globalAlpha = BAR_ALPHA;
          ctx.fillRect(Math.min(zero, end), y + 3, Math.abs(end - zero), rh - 6);
          ctx.globalAlpha = 1;
          if (end !== zero) ctx.fillRect(minus ? end : end - 1, y + 3, 1, rh - 6);
          if (bar.axis) { ctx.fillStyle = colors.axis; ctx.fillRect(zero, y, 1, rh); }
        }
        const spark = this.model.spark(r, c);
        if (spark) drawSparkline(ctx, spark, { x, y, w, h: rh }, readable(colors.accentText, back, colors.bg), readable(colors.danger, back, colors.bg));
        if (this.model.problem(r, c)) wrong.push({ r, c, fill: back });
        if (this.model.check?.(r, c)) doubtful.push({ r, c, fill: back });
        const pick = this.showsPick(r, c);
        if (pick) picks.push({ r, c, fill: back });
        if (st?.fill || cell?.fill) filled.push({ r, c, fill: back! });
        if (cell?.pending) {
          // Amber waits to be sent, red goes or is in conflict. A bar at the cell's start, one for
          // a whole new or deleted row; none under the outline of the active cell.
          const red = cell.pending === "deleted" || cell.pending === "conflict", row = cell.pending === "new" || cell.pending === "deleted";
          if (!back) {
            ctx.globalAlpha = red ? 0.1 : 1;
            ctx.fillStyle = red ? colors.danger : colors.waitTint;
            ctx.fillRect(x, y, w, rh);
            ctx.globalAlpha = 1;
          }
          if ((!row || tables.some((t) => t.c0 === c)) && (this.quiet || r !== this.active.r || c !== this.active.c)) {
            ctx.fillStyle = red ? colors.danger : colors.wait;
            ctx.fillRect(x, y + 1, 3, rh - 2);
          }
          if (cell.pending === "conflict") stuck.push({ r, c, fill: back, left: cell.align === "right" });
        }
        if (st?.borders) bordered.push({ r, c, st, back });
        if (this.model.comment(r, c)) commented.push({ r, c, fill: back });
        if (this.model.note(r, c)) noted.push({ r, c, fill: back });
        if (cell === undefined || cell?.loading) {
          // A bar where the text will be; one per row while ordinary cells load, most are empty.
          if (cell || c === c0) {
            const bar = cell ? Math.min(w - 16, 28 + ((r * 7 + c * 13) % 40)) : 24;
            ctx.fillStyle = colors.placeholder;
            ctx.fillRect(cell?.align === "right" ? x + w - 8 - bar : x + 8, Math.round(y + rh / 2) - 3, bar, 6);
          }
          continue;
        }
        if (cell?.stale && !cell.waiting) this.drawStale(x, y, rh, back);
        if (!cell || !cell.text || spilling.has(`${r}:${c}`)) continue;
        if (cell.kind === "check") { this.drawCheck(!!cell.on, x + w / 2, y + rh / 2); continue; }
        if (cell.chips?.length) { this.drawChips(cell.chips, x + 4, y + rh / 2, w - (pick ? PICK_W : 4) - 4); continue; }
        ctx.fillStyle = this.ink(cell, st, back);
        const align: CanvasTextAlign = st?.h === "left" || st?.h === "center" || st?.h === "right" ? st.h : cell.align;
        if (st?.h === "centercontinuous") { across.push({ r, c }); continue; }
        const size = fontSize(st, rh);
        if (st && isShaped(st)) {
          // A number that cannot be read whole is not cut, unless it may take more lines or less room.
          ctx.font = this.font(cell, st, rh);
          const whole = cell.align !== "right" || st.shrink || st.rotation || st.h === "fill";
          drawShaped(ctx, whole ? cell.text : fitNumber(ctx, cell.text, w - textPad(st) - 2, !cell.exact && !st.num_fmt), st, { x, y, w: w - (pick ? PICK_W - 8 : 0), h: rh, align: cell.align, size: scriptSize(st, size) });
          ctx.font = `13px ${colors.ui}`;
          continue;
        }
        ctx.textAlign = align;
        if (st || cell.code) ctx.font = this.font(cell, st, rh);
        const pad = textPad(st);
        const tx = align === "right" ? x + w - (pick ? PICK_W : pad) : align === "center" ? x + w / 2 : x + pad;
        const ty = textBaseline(st, y, rh);
        // A number cut at its column's edge would read as another number.
        const text = cell.align === "right" ? fitNumber(ctx, cell.text, w - (pick ? PICK_W + 2 : pad + 2), !cell.exact && !st?.num_fmt) : cell.text;
        ctx.fillText(text, tx, ty);
        if (cell.pending === "deleted") {
          const tw = Math.min(ctx.measureText(text).width, w - 16);
          ctx.fillRect(align === "right" ? tx - tw : align === "center" ? tx - tw / 2 : tx, Math.round(y + rh / 2), tw, 1);
        }
        if (st?.u || st?.s) {
          const tw = Math.min(ctx.measureText(text).width, w - 16);
          rules(ctx, st, align === "right" ? tx - tw : align === "center" ? tx - tw / 2 : tx, ty, tw, size);
        }
        if (st || cell.code) ctx.font = `13px ${colors.ui}`;
      }
      ctx.restore();
    }

    // Grid lines
    ctx.strokeStyle = colors.grid;
    ctx.lineWidth = 1;
    ctx.beginPath();
    if (this.gridlines) for (const r of rowList) {
      const y = Math.round(this.rowY(r) + this.rowHeight(r)) + 0.5;
      if (r >= fr && y < HEADER_H + fh) continue;
      ctx.moveTo(rhw, y);
      ctx.lineTo(W, y);
    }
    if (this.gridlines) for (const c of visible) {
      const x = Math.round(this.columnX(c) + this.widths[c]) - 0.5;
      ctx.moveTo(x, HEADER_H);
      ctx.lineTo(x, H);
    }
    ctx.stroke();
    // A chosen fill covers the lines of its cell, so filled cells read as one area; the corner
    // that marks a comment goes over both.
    const inPane = (r: number, c: number, paint: () => void) => {
      const left = c < frozen ? rhw : rhw + this.frozenWidth(), top = r < fr ? HEADER_H : HEADER_H + fh;
      ctx.save();
      ctx.beginPath(); ctx.rect(left, top, W - left, H - top); ctx.clip();
      paint();
      ctx.restore();
    };
    for (const { r, c, fill } of filled) inPane(r, c, () => {
      const { x, y, w, h } = this.cellRect({ r, c }), right = Math.round(x + w) - 1, top = Math.round(y);
      for (const color of [colors.bg, fill]) {
        ctx.fillStyle = color;
        ctx.fillRect(right, top, 1, Math.round(h));
        ctx.fillRect(Math.round(x), top, right - Math.round(x), 1);
      }
    });
    for (const { r, c, fill } of commented) inPane(r, c, () => {
      const { x, y, w } = this.cellRect({ r, c });
      ctx.fillStyle = readable(colors.comment, fill, colors.bg);
      ctx.beginPath(); ctx.moveTo(x + w - 7, y); ctx.lineTo(x + w, y); ctx.lineTo(x + w, y + 7); ctx.closePath(); ctx.fill();
    });
    // A note: a hollow corner, or a second one inside a comment's.
    for (const { r, c, fill } of noted) inPane(r, c, () => {
      const { x, y, w } = this.cellRect({ r, c });
      ctx.strokeStyle = readable(colors.text, fill, colors.bg); ctx.lineWidth = 1;
      ctx.beginPath(); ctx.moveTo(x + w - 9.5, y + 0.5); ctx.lineTo(x + w - 1.5, y + 0.5); ctx.lineTo(x + w - 1.5, y + 8.5); ctx.closePath(); ctx.stroke();
    });
    // A value its rule does not allow: a corner at the bottom left, apart from the comment's.
    const circled = !!this.model.circled?.();
    // The ring says the same: with it the corner is left out.
    if (!circled) for (const { r, c, fill } of wrong) inPane(r, c, () => {
      const { x, y, h } = this.cellRect({ r, c });
      ctx.fillStyle = readable(colors.danger, fill, colors.bg);
      ctx.beginPath(); ctx.moveTo(x, y + h - 9); ctx.lineTo(x + 8, y + h - 1); ctx.lineTo(x, y + h - 1); ctx.closePath(); ctx.fill();
    });
    // Asked to be shown: a ring around the value, which reads without its colour.
    if (circled) for (const { r, c, fill } of wrong) inPane(r, c, () => {
      const { x, y, w, h } = this.cellRect({ r, c });
      ctx.strokeStyle = readable(colors.danger, fill, colors.bg); ctx.lineWidth = 2;
      // Inside the cell and round at its ends, clear of the first and last letter.
      ctx.beginPath(); ctx.roundRect(x + 2, y + 2, Math.max(4, w - 5), Math.max(4, h - 5), Math.min(9, h / 2)); ctx.stroke();
    });
    // What may be a mistake: a hollow corner at the top left, where no other mark is.
    for (const { r, c, fill } of doubtful) inPane(r, c, () => {
      const { x, y } = this.cellRect({ r, c });
      ctx.strokeStyle = readable(colors.danger, fill, colors.bg); ctx.lineWidth = 1.5;
      ctx.beginPath(); ctx.moveTo(x + 1.5, y + 1.5); ctx.lineTo(x + 8.5, y + 1.5); ctx.lineTo(x + 1.5, y + 8.5); ctx.closePath(); ctx.stroke();
    });
    for (const { r, c, fill } of picks) inPane(r, c, () => {
      const { x, y, w, h } = this.cellRect({ r, c }), cx = Math.round(x + w - 11), cy = Math.round(y + h / 2);
      // Over text that ran under it.
      ctx.fillStyle = colors.bg; ctx.fillRect(x + w - PICK_W + 2, y + 2, PICK_W - 4, h - 4);
      if (fill) { ctx.fillStyle = fill; ctx.fillRect(x + w - PICK_W + 2, y + 2, PICK_W - 4, h - 4); }
      ctx.strokeStyle = readable(colors.muted, fill, colors.bg); ctx.lineWidth = 1.5;
      ctx.beginPath(); ctx.moveTo(cx - 4, cy - 2); ctx.lineTo(cx, cy + 2); ctx.lineTo(cx + 4, cy - 2); ctx.stroke();
    });
    // A value in conflict: a mark on the side away from the value, so not by colour alone.
    for (const { r, c, fill, left } of stuck) inPane(r, c, () => {
      const { x, y, w, h } = this.cellRect({ r, c }), at = left ? x + 5 : x + w - 15;
      ctx.fillStyle = fill ?? colors.bg; ctx.fillRect(at, y + 2, 11, h - 4);
      ctx.fillStyle = readable(colors.danger, fill, colors.bg);
      if (!fill) { ctx.globalAlpha = 0.1; ctx.fillRect(at, y + 2, 11, h - 4); ctx.globalAlpha = 1; }
      const mid = Math.round(y + h / 2);
      ctx.fillRect(at + 4, mid - 6, 2, 8);
      ctx.fillRect(at + 4, mid + 4, 2, 2);
    });
    const lock = visible.includes(this.active.c) && rowList.includes(this.active.r) ? this.lockPlace() : null;
    for (const { r, c, fill, shift } of agents) inPane(r, c, () => {
      const { x, y, w } = this.cellRect({ r, c }), right = Math.round(x + w) - shift, top = Math.round(y);
      ctx.fillStyle = readable(colors.agent, fill, colors.bg);
      // A square, so that it is not taken for the triangle of a comment.
      ctx.fillRect(right - 6, top, 6, 6);
    });
    // A Table's right edge, down to its last record, so its end shows without a box.
    ctx.fillStyle = colors.headerLine;
    for (const t of tables) {
      if (!visible.includes(t.c1)) continue;
      const end = t.lastRow > last ? H : Math.min(H, Math.round(this.rowY(t.lastRow) + this.rowHeight(t.lastRow)));
      ctx.fillRect(Math.round(this.columnX(t.c1) + this.widths[t.c1]) - 1, HEADER_H, 1, Math.max(0, end - HEADER_H));
    }
    for (const s of spills) this.drawSpill(s, s.c < frozen ? rhw : rhw + this.frozenWidth(), s.r < fr ? HEADER_H : HEADER_H + fh);
    // Cell borders go over the grid lines, so a rule under several cells has no gaps.
    for (const { r, c } of across) inPane(r, c, () => this.drawAcross(r, c));
    for (const { r, c, st, back } of bordered) inPane(r, c, () => {
      const { x, y, w, h } = this.cellRect({ r, c });
      const pane = c < frozen ? rhw : rhw + this.frozenWidth();
      // On the lines between the cells, so that two cells that share a side draw it once.
      const top = Math.round(y), low = Math.round(y + h), right = Math.round(x + w) - 1, left = Math.max(pane, Math.round(x) - 1);
      const side = (key: "t" | "r" | "b" | "l", at: number) => {
        if (!st.borders!.includes(key)) return;
        const line = st.lines?.[key] ?? { style: "thin" }, across = key === "t" || key === "b";
        const color = line.color ? (isLight(colors.bg) ? line.color : readable(line.color, undefined, colors.bg)) : st.lines ? colors.text : colors.faint;
        drawLine(ctx, line, across, at, across ? left : top, across ? right + 1 : low + 1, color, back ?? colors.bg);
      };
      side("t", top); side("b", low); side("l", left); side("r", right);
    });
    if (fr) {
      ctx.fillStyle = colors.headerLine;
      // On the line under the last frozen row, not beside it.
      ctx.fillRect(0, HEADER_H + Math.round(fh), W, 1);
    }
    // The rule under a Table's header row.
    ctx.fillStyle = colors.selBorder;
    for (const t of tables) {
      const y = Math.round(this.rowY(0) + this.rowHeight(0)) - 1;
      if (y < HEADER_H) continue;
      for (const c of visible) {
        if (c < t.c0 || c > t.c1) continue;
        const x = Math.max(this.columnX(c), c < frozen ? rhw : rhw + this.frozenWidth());
        ctx.fillRect(x, y, Math.max(0, this.columnX(c) + this.widths[c] - x), 2);
      }
    }
    // The selection is where the focus shows: 2 px while the grid (or its editor) has it, else 1 px.
    const focus = document.activeElement, ring = this.host.contains(focus) || focus?.classList.contains("formula-input") ? 2 : 1;
    // While something else has the focus, the selection is quieter in colour too.
    const outlined = ring === 2 || !focus || focus === document.body ? colors.selBorder : colors.faint;
    const selTop = (r: number) => (r < fr ? HEADER_H : HEADER_H + fh);

    // Merged cells: one box with the top-left cell's value (S.05).
    if (this.merges.length) {
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      for (const m of this.merges) {
        if (m.r0 > last || (m.r1 < first && m.r0 >= fr)) continue;
        const a = this.cellRect({ r: m.r0, c: m.c0 }), b = this.cellRect({ r: m.r1, c: m.c1 });
        const x = a.x, y = a.y, w = b.x + b.w - a.x, h = b.y + b.h - a.y;
        if (w <= 0 || h <= 0 || x > W || y > H || x + w < rhw || y + h < HEADER_H) continue;
        const st = this.model.style(m.r0, m.c0);
        ctx.fillStyle = st?.fill ?? colors.bg;
        ctx.fillRect(x, y, w, h);
        ctx.strokeStyle = colors.grid; ctx.lineWidth = 1;
        if (this.gridlines) ctx.strokeRect(Math.round(x) - 0.5, Math.round(y) - 0.5, Math.round(w), Math.round(h));
        const cell = cells(m.r0, m.c0);
        if (!cell?.text) continue;
        ctx.save(); ctx.beginPath(); ctx.rect(x, y, w, h); ctx.clip();
        if (cell.kind === "check") { this.drawCheck(!!cell.on, x + w / 2, y + h / 2); ctx.restore(); continue; }
        if (cell.chips?.length) { this.drawChips(cell.chips, x + 4, y + h / 2, w - 8); ctx.restore(); continue; }
        if (cell.stale && !cell.waiting) this.drawStale(x, y, h, st?.fill);
        ctx.fillStyle = this.ink(cell, st, st?.fill);
        ctx.font = cellFont(st, colors.ui, h);
        if (st && isShaped(st)) { drawShaped(ctx, cell.text, st, { x, y, w, h, align: cell.align, size: scriptSize(st, fontSize(st, h)) }); ctx.restore(); continue; }
        const align: CanvasTextAlign = st?.h === "left" || st?.h === "center" || st?.h === "right" ? st.h : cell.align;
        ctx.textAlign = align;
        const tx = align === "right" ? x + w - textPad(st) : align === "center" ? x + w / 2 : x + textPad(st), ty = textBaseline(st, y, h);
        ctx.fillText(cell.text, tx, ty);
        if (st) { const tw = ctx.measureText(cell.text).width; rules(ctx, st, align === "right" ? tx - tw : align === "center" ? tx - tw / 2 : tx, ty, tw, fontSize(st, h)); }
        ctx.restore();
      }
      ctx.restore();
      ctx.font = `13px ${colors.ui}`;
    }

    // One cell, or one merged cell, has a border and no tint.
    const whole = this.merges.length ? this.mergeAt(this.active) : undefined;
    const single = (sel.r0 === sel.r1 && sel.c0 === sel.c1) || (!!whole && sameRange(sel, whole));
    // Clip selection to each pane so scrolling cells cannot highlight frozen cells.
    if (cols.length && frozen && !this.quiet) {
      const y = this.rowY(sel.r0);
      const h = Math.max(0, this.rowY(sel.r1) + this.rowHeight(sel.r1) - y);
      for (const c of visible) {
        if (c < sel.c0 || c > sel.c1) continue;
        const x = this.columnX(c), w = this.widths[c];
        ctx.save(); ctx.beginPath();
        const left = c < frozen ? rhw : rhw + this.frozenWidth();
        ctx.rect(left, selTop(sel.r0), W - left, H - selTop(sel.r0)); ctx.clip();
        if (!single && this.tinted) { ctx.fillStyle = colors.selFill; ctx.fillRect(x, y, w, h); }
        ctx.strokeStyle = outlined; ctx.lineWidth = ring; ctx.beginPath();
        const i = ring / 2;
        ctx.moveTo(x, y + i); ctx.lineTo(x + w, y + i); ctx.moveTo(x, y + h - i); ctx.lineTo(x + w, y + h - i);
        if (c === sel.c0) { ctx.moveTo(x + i, y); ctx.lineTo(x + i, y + h); }
        if (c === sel.c1) { ctx.moveTo(x + w - i, y); ctx.lineTo(x + w - i, y + h); }
        ctx.stroke(); ctx.restore();
      }
      const active = this.activeBox(), left = this.active.c < frozen ? rhw : rhw + this.frozenWidth();
      ctx.save(); ctx.beginPath(); ctx.rect(left, selTop(this.active.r), W - left, H - selTop(this.active.r)); ctx.clip();
      ctx.strokeStyle = outlined; ctx.lineWidth = ring; ctx.strokeRect(active.x + ring / 2, active.y + ring / 2, active.w - ring, active.h - ring); ctx.restore();
    }
    if (cols.length && !frozen && !this.quiet) {
      const a = this.cellRect({ r: sel.r0, c: sel.c0 });
      const b = this.cellRect({ r: sel.r1, c: sel.c1 });
      const sx = a.x, sy = a.y, sw = b.x + b.w - a.x, sh = Math.max(0, b.y + b.h - a.y);
      ctx.save();
      ctx.beginPath();
      ctx.rect(rhw, selTop(sel.r0), W - rhw, H - selTop(sel.r0));
      ctx.clip();
      if (!single && this.tinted) {
        ctx.fillStyle = colors.selFill;
        ctx.fillRect(sx, sy, sw, sh);
      }
      ctx.strokeStyle = outlined;
      ctx.lineWidth = ring;
      ctx.strokeRect(sx + ring / 2, sy + ring / 2, sw - ring, sh - ring);
      const act = this.activeBox();
      ctx.strokeRect(act.x + ring / 2, act.y + ring / 2, act.w - ring, act.h - ring);
      ctx.restore();
    }

    // The active cell's own text runs over its outline, as it runs over the column lines.
    const spill = single && !this.quiet ? spills.find((s) => s.r === this.active.r && s.c === this.active.c) : undefined;
    if (spill) this.drawSpill(spill, spill.c < frozen ? rhw : rhw + this.frozenWidth(), spill.r < fr ? HEADER_H : HEADER_H + fh, ring);

    if (this.found.length) {
      const shown = this.found.filter((x) => x.r1 >= first && x.r0 <= last || x.r0 < fr).slice(0, 500);
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      ctx.strokeStyle = colors.accent; ctx.lineWidth = 1.5;
      for (const x of shown) {
        const a = this.cellRect({ r: Math.max(x.r0, Math.min(x.r1, Math.max(0, first - 50))), c: Math.min(x.c0, cols.length - 1) }), b = this.cellRect({ r: Math.min(x.r1, last + 50), c: Math.min(x.c1, cols.length - 1) });
        ctx.strokeRect(a.x + 0.5, a.y + 0.5, b.x + b.w - a.x - 1, b.y + b.h - a.y - 1);
      }
      ctx.restore();
    }

    if (this.scope && this.scope.r1 >= first && this.scope.r0 <= last && this.scope.c0 < cols.length) {
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      // Only as far as the screen: a dashed line down a million rows takes seconds to draw.
      const a = this.cellRect({ r: Math.max(this.scope.r0, first - 1), c: this.scope.c0 }), b = this.cellRect({ r: Math.min(this.scope.r1, last + 1), c: Math.min(this.scope.c1, cols.length - 1) });
      ctx.strokeStyle = colors.accent; ctx.lineWidth = 1.5; ctx.setLineDash([5, 3]);
      ctx.strokeRect(a.x + 1, a.y + 1, b.x + b.w - a.x - 2, b.y + b.h - a.y - 2);
      ctx.restore();
    }

    if (this.ghosts.length) this.drawGhosts(first, last, fr, W, H, rhw);

    if (this.trace) {
      const { at, reads, readBy } = this.trace;
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      const near = Math.max(0, first - 200), far = last + 200;
      const box = (x: Range) => {
        const a = this.cellRect({ r: Math.max(x.r0, Math.min(near, x.r1)), c: Math.min(x.c0, cols.length - 1) }), b = this.cellRect({ r: Math.min(x.r1, Math.max(far, x.r0)), c: Math.min(x.c1, cols.length - 1) });
        return { x: a.x, y: a.y, w: b.x + b.w - a.x, h: b.y + b.h - a.y, row: a.h };
      };
      type Box = ReturnType<typeof box>;
      const home = box({ r0: at.r, c0: at.c, r1: at.r, c1: at.c });
      // Along the lines between cells, in the 8 px that text leaves free at a cell's sides, so an
      // arrow never crosses a value. It ends inside the edge of the cell the value goes to.
      const arrow = (from: Box, to: Box) => {
        const right = to.x >= from.x + from.w - 1, left = to.x + to.w <= from.x + 1;
        const out = right ? from.x + from.w - 3 : from.x - 3 < rhw ? from.x + 3 : from.x - 3;
        const enter = left ? to.x + to.w + 2 : to.x - 3 < rhw ? to.x + 3 : to.x - 3;
        const goal = Math.round(to.y + to.row / 2), above = from.y + from.h <= to.y + 1, below = from.y >= to.y + to.h - 1;
        const lane = Math.round(above ? to.y : to.y + to.h) - 0.5;
        const start = above ? from.y + from.h - from.row / 2 : below ? from.y + from.row / 2 : goal;
        const tip = left ? to.x + to.w - 1 : Math.max(enter, to.x) + 6, back = left ? tip + 6 : tip - 6;
        ctx.beginPath(); ctx.arc(out, start, 2.5, 0, Math.PI * 2); ctx.fill();
        ctx.beginPath(); ctx.moveTo(out, start);
        // Neighbours in one row: straight across the line between them.
        if (above || below || Math.abs(enter - out) > 12) { ctx.lineTo(out, lane); ctx.lineTo(enter, lane); }
        ctx.lineTo(enter, goal); ctx.lineTo(back, goal); ctx.stroke();
        ctx.beginPath(); ctx.moveTo(tip, goal); ctx.lineTo(back, goal - 4); ctx.lineTo(back, goal + 4); ctx.closePath(); ctx.fill();
      };
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = ctx.fillStyle = colors.muted;
      for (const [list, reading] of [[reads, true], [readBy, false]] as const) {
        // Solid: it reads these. Dashed: these read it. The arrow points where the value goes.
        for (const x of list) {
          if (x.c0 >= cols.length) continue;
          const b = box(x);
          ctx.setLineDash(reading ? [] : [5, 3]);
          ctx.strokeRect(b.x + 1, b.y + 1, b.w - 3, b.h - 3);
          if (reading) arrow(b, home); else arrow(home, b);
        }
      }
      ctx.setLineDash([]);
      ctx.restore();
    }

    if (lock === "left" || lock === "right") inPane(this.active.r, this.active.c, () => {
      const { x, y, w, h } = this.activeBox();
      this.drawLock(Math.round(lock === "left" ? x + 6 : x + w - 16), Math.round(y + h / 2), this.model.style(this.active.r, this.active.c)?.fill);
    });

    // Reference outlines never fetch cells or change the active edit destination.
    if (this.references.length) {
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      for (const [i, ref] of this.references.entries()) {
        if (ref.c0 >= cols.length || ref.r1 < first || ref.r0 > last) continue;
        // Only as far as the screen: a dashed line down a million rows takes seconds to draw.
        const a = this.cellRect({ r: Math.max(ref.r0, first - 1), c: ref.c0 });
        const b = this.cellRect({ r: Math.min(ref.r1, last + 1), c: Math.min(ref.c1, cols.length - 1) });
        ctx.strokeStyle = colors.references[(this.referenceHues[i] ?? i) % 4];
        ctx.lineWidth = 2; ctx.setLineDash([5, 3]);
        ctx.strokeRect(a.x + 2, a.y + 2, b.x + b.w - a.x - 4, b.y + b.h - a.y - 4);
        // Which part of the formula it is, not by colour alone.
        const name = this.references.length > 1 ? this.referenceNames[i] : undefined;
        if (!name || ref.r0 < first - 1) continue;
        ctx.setLineDash([]);
        ctx.font = `600 10px ${colors.ui}`;
        const tw = Math.ceil(ctx.measureText(name).width) + 8;
        if (tw > b.x + b.w - a.x) continue;
        ctx.fillStyle = colors.references[(this.referenceHues[i] ?? i) % 4]; ctx.fillRect(a.x + 1, a.y + 1, tw, 13);
        ctx.fillStyle = colors.bg; ctx.textAlign = "left";
        ctx.fillText(name, a.x + 5, baseline(a.y + 1, a.y + 14, 10));
      }
      ctx.font = `13px ${colors.ui}`;
      ctx.restore();
    }

    // What a waiting change of an agent touches: blue, or red when it deletes, with its name.
    let nameTag: (() => void) | null = null;
    if (this.agentOutline && cols.length) {
      const { ranges, name, danger } = this.agentOutline, color = danger ? colors.danger : colors.agent;
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      for (const [i, s] of ranges.entries()) {
        if (s.c0 >= cols.length || s.r0 > last || (s.r1 < first && s.r0 >= fr)) continue;
        const a = this.cellRect({ r: s.r0 < fr ? s.r0 : Math.max(s.r0, first - 1), c: s.c0 }), b = this.cellRect({ r: Math.min(s.r1, last + 1), c: Math.min(s.c1, cols.length - 1) });
        const w = b.x + b.w - a.x, h = b.y + b.h - a.y;
        ctx.globalAlpha = 0.1; ctx.fillStyle = color; ctx.fillRect(a.x, a.y, w, h); ctx.globalAlpha = 1;
        ctx.strokeStyle = color; ctx.lineWidth = 2; ctx.strokeRect(a.x + 1, a.y + 1, w - 2, h - 2);
        if (i) continue;
        // The name stands on the outline.
        ctx.font = `500 11px ${colors.ui}`;
        const tw = Math.ceil(ctx.measureText(name).width) + 12, tx = Math.max(rhw, a.x), top = HEADER_H + (s.r0 < fr ? 0 : this.frozenHeight());
        // No room above, or something written there: right of the outline, or at the end of its
        // last row, so that no other row is covered.
        const above = a.y - 18, end = Math.min(b.y + b.h, H), onHeader = this.model.tables().some((t) => s.c0 <= t.c1 && s.c1 >= t.c0) && above < this.rowY(0) + this.rowHeight(0);
        const written = () => { for (let c = s.c0; c < cols.length && this.cellRect({ r: s.r0 - 1, c }).x < tx + tw; c++) if (this.model.cell(s.r0 - 1, c)?.text) return true; return false; };
        const free = above >= top && !onHeader && !(s.r0 > 0 && written()), right = a.x + w + 2, beside = right + tw <= W;
        const ty = free ? above : end - 21 < top ? null : beside ? Math.max(top, a.y + 3) : end - 21;
        const write = (x: number, y: number) => {
          ctx.font = `500 11px ${colors.ui}`;
          ctx.fillStyle = color; ctx.beginPath(); ctx.roundRect(x, y, tw, 18, 3); ctx.fill();
          ctx.fillStyle = danger ? colors.dangerText : colors.agentText; ctx.textAlign = "left";
          ctx.fillText(name, x + 6, baseline(y, y + 18, 11));
          ctx.font = `13px ${colors.ui}`;
        };
        if (ty === null) nameTag = () => write(Math.max(rhw, Math.min(tx, W - tw - 4)), Math.round((HEADER_H - 18) / 2));
        else write(free ? tx : beside ? right : Math.max(rhw, Math.min(a.x + w, W) - tw - 3), ty);
      }
      ctx.font = `13px ${colors.ui}`;
      ctx.restore();
    }

    // Copied range (dashed), fill-drag target (dashed) and the fill handle.
    if (cols.length) {
      ctx.save(); ctx.beginPath(); ctx.rect(rhw, HEADER_H, W - rhw, H - HEADER_H); ctx.clip();
      const outline = (r: Range, dash: number[]) => {
        if (r.r1 < first || r.r0 > last || r.c0 >= cols.length) return;
        const a = this.cellRect({ r: r.r0, c: r.c0 }), b = this.cellRect({ r: r.r1, c: Math.min(r.c1, cols.length - 1) });
        ctx.strokeStyle = colors.selBorder; ctx.lineWidth = 1.5; ctx.setLineDash(dash);
        ctx.strokeRect(a.x + 1.5, a.y + 1.5, b.x + b.w - a.x - 3, b.y + b.h - a.y - 3);
      };
      if (this.copied) outline(this.copied, [4, 3]);
      if (this.paintSource) outline(this.paintSource, [2, 2]);
      if (this.fillDrag && !sameRange(this.fillDrag.source, this.fillDrag.target)) outline(this.fillDrag.target, [3, 2]);
      ctx.setLineDash([]);
      const h = this.fillHandleBox();
      if (h) {
        ctx.fillStyle = colors.bg; ctx.fillRect(h.x - 4.5, h.y - 4.5, 9, 9);
        ctx.fillStyle = colors.selBorder; ctx.fillRect(h.x - 3.5, h.y - 3.5, 7, 7);
      }
      ctx.restore();
    }

    if (!HEADER_H) { (nameTag as (() => void) | null)?.(); return; }
    // Row header. A tick at the left edge marks the rows of a filtered or sorted Table: their
    // numbers count the rows as they are shown.
    const arranged = tables.reduce((n, t) => (t.filtered || t.sorted ? Math.max(n, t.lastRow) : n), 0);
    ctx.fillStyle = colors.headerBg;
    ctx.fillRect(0, HEADER_H, rhw, H - HEADER_H);
    ctx.textAlign = "right";
    for (const r of rowList) {
      const y = this.rowY(r), rh = this.rowHeight(r);
      if (r < fr) { ctx.fillStyle = colors.headerBg; ctx.fillRect(0, y, rhw, rh); }
      const on = r >= sel.r0 && r <= sel.r1;
      if (on) {
        ctx.fillStyle = colors.activeHeader;
        ctx.fillRect(0, y, rhw, rh);
      }
      ctx.font = `${on ? "600 " : ""}12px ${colors.ui}`;
      ctx.fillStyle = on ? colors.accentText : colors.gutter;
      ctx.fillText(String(r + 1), rhw - 8, rowBaseline(y, rh, 12));
      const added = this.model.rowIsNew(r);
      if (added) {
        const mid = Math.round(y + rh / 2);
        ctx.fillStyle = added === "filled" ? colors.waitText : colors.gutter;
        ctx.fillRect(5, mid, 7, 1.5); ctx.fillRect(7.75, mid - 2.75, 1.5, 7);
      }
      if (lock === "gutter" && r === this.active.r) this.drawLock(5, Math.round(y + Math.min(rh, ROW_H) / 2), colors.activeHeader);
      if (r > 0 && r <= arranged) { ctx.fillStyle = colors.accentText; ctx.fillRect(0, y, 2, rh); }
    }
    ctx.strokeStyle = colors.headerLine;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(rhw - 0.5, 0);
    ctx.lineTo(rhw - 0.5, H);
    ctx.stroke();

    // Column header
    ctx.fillStyle = colors.headerBg;
    ctx.fillRect(0, 0, W, HEADER_H);
    for (const c of visible) {
      const col = cols[c];
      const x = this.columnX(c);
      const w = this.widths[c];
      if (c < frozen) { ctx.fillStyle = colors.headerBg; ctx.fillRect(x, 0, w, HEADER_H); }
      const on = c >= sel.c0 && c <= sel.c1;
      if (on) {
        ctx.fillStyle = colors.activeHeader;
        ctx.fillRect(x, 0, w, HEADER_H);
      }
      ctx.fillStyle = on ? colors.accentText : colors.gutter;
      ctx.font = `${on ? 600 : 500} 12px ${colors.ui}`;
      ctx.textAlign = "center";
      ctx.fillText(this.numbered ? String(c + 1) : col.name, x + w / 2, baseline(0, HEADER_H - 1, 12));
    }
    ctx.strokeStyle = colors.headerLine;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, HEADER_H - 0.5);
    ctx.lineTo(W, HEADER_H - 0.5);
    ctx.stroke();
    ctx.strokeStyle = colors.grid;
    ctx.beginPath();
    for (const c of visible) {
      const x = Math.round(this.columnX(c) + this.widths[c]) - 0.5;
      ctx.moveTo(x, 0);
      ctx.lineTo(x, HEADER_H - 1);
    }
    ctx.stroke();
    // The corner (it selects everything) names the Table the active cell is in, over columns
    // scrolled under it.
    ctx.fillStyle = colors.headerBg;
    ctx.fillRect(0, 0, rhw - 1, HEADER_H - 1);
    ctx.fillStyle = colors.headerLine;
    ctx.fillRect(rhw - 1, 0, 1, HEADER_H);
    const here = tables.find((t) => this.active.c >= t.c0 && this.active.c <= t.c1);
    if (here && !this.quiet) this.drawTag(here, rhw);
    (nameTag as (() => void) | null)?.();
  }

  /** A Table's name in the corner, with a lock when its values come from elsewhere. */
  private drawTag(t: GridTable, rhw: number): void {
    const { ctx, colors } = this;
    const w = Math.min(this.tagWidth(t), rhw - 9), x = Math.round((rhw - 1 - w) / 2), y = 3, h = HEADER_H - 7;
    ctx.fillStyle = colors.accentSoft;
    ctx.beginPath(); ctx.roundRect(x, y, w, h, h / 2); ctx.fill();
    ctx.fillStyle = colors.accentText;
    let left = x + 8;
    if (t.readOnly) {
      const my = y + h / 2;
      ctx.beginPath(); ctx.roundRect(left - 1, my - 1, 8, 6, 1.5); ctx.fill();
      ctx.strokeStyle = colors.accentText; ctx.lineWidth = 1.25;
      ctx.beginPath(); ctx.arc(left + 3, my - 1.5, 2.25, Math.PI, 0); ctx.stroke();
      left += 11;
    }
    ctx.font = `600 12px ${colors.ui}`;
    ctx.textAlign = "left";
    ctx.fillText(fitText(ctx, t.name, x + w - 7 - left), left, baseline(y, y + h, 12));
    ctx.font = `13px ${colors.ui}`;
  }

  /** A Table column's header: its kind, name, label tag, sort, and the caret or filter mark. */
  private drawHeaderCell(cell: GridCell, x: number, y: number, w: number, h: number): void {
    const { ctx, colors } = this;
    ctx.fillStyle = cell.band ? colors.tableHeadStrong : colors.tableHead;
    ctx.fillRect(x, y, w, h);
    const mid = Math.round(y + h / 2), base = rowBaseline(y, h);
    let right = x + w - CARET_W + 2;
    // The kind's mark gives way when the name would be cut beside the sort arrow.
    ctx.font = `600 13px ${colors.ui}`;
    const glyph = w > 60 && !(cell.sort && ctx.measureText(cell.text).width > right - 14 - (x + 26));
    if (glyph) drawGlyph(ctx, cell.glyph ?? "text", x + 8, mid, colors);
    const left = x + (glyph ? 26 : 8);
    if (cell.sort) {
      right -= 14;
      const up = cell.sort === "asc" ? -1 : 1;
      ctx.strokeStyle = colors.accentText;
      ctx.lineWidth = 1.5; ctx.lineCap = "round"; ctx.lineJoin = "round";
      ctx.beginPath();
      ctx.moveTo(right + 7, mid - 4); ctx.lineTo(right + 7, mid + 4);
      ctx.moveTo(right + 4, mid + up); ctx.lineTo(right + 7, mid + 4 * up); ctx.lineTo(right + 10, mid + up);
      ctx.stroke();
      ctx.lineCap = "butt"; ctx.lineJoin = "miter";
    }
    // The label (C1), a small mono tag: name and tag share the cell, and when it is too narrow
    // for both the tag gives way (the column menu still shows it).
    const tag = cell.tag ?? "";
    if (tag) {
      ctx.font = `600 13px ${colors.ui}`;
      const name = ctx.measureText(cell.text).width;
      ctx.font = `500 11px ${colors.mono}`;
      const tw = Math.ceil(ctx.measureText(tag).width) + 8;
      if (right - tw - 6 - left >= Math.min(name, 40)) {
        right -= tw + 6;
        const tx = Math.round(right + 4), ty = mid - 8;
        ctx.strokeStyle = colors.muted; ctx.lineWidth = 1;
        if (tag === "RESTR") { ctx.fillStyle = colors.headerText; ctx.fillRect(tx, ty, tw, 16); }
        else {
          if (tag === "PUBLIC") ctx.setLineDash([2, 2]);
          ctx.strokeRect(tx + 0.5, ty + 0.5, tw - 1, 15);
          ctx.setLineDash([]);
        }
        ctx.fillStyle = tag === "RESTR" ? colors.headerBg : colors.muted;
        ctx.textAlign = "center";
        ctx.fillText(tag, tx + tw / 2, baseline(ty, ty + 16, 11));
      }
    }
    ctx.textAlign = "left";
    ctx.fillStyle = colors.headerText;
    ctx.font = `600 13px ${colors.ui}`;
    ctx.fillText(fitText(ctx, cell.text, right - left), left, base);
    ctx.font = `13px ${colors.ui}`;
    const cx = x + w - 13;
    if (cell.filtered) {
      ctx.fillStyle = colors.accentSoft;
      ctx.beginPath(); ctx.roundRect(cx - 8, mid - 9, 18, 18, 4); ctx.fill();
      ctx.fillStyle = colors.accentText;
      ctx.beginPath();
      ctx.moveTo(cx - 4, mid - 4.5); ctx.lineTo(cx + 6, mid - 4.5); ctx.lineTo(cx + 2.5, mid); ctx.lineTo(cx + 2.5, mid + 4.5);
      ctx.lineTo(cx - 0.5, mid + 3); ctx.lineTo(cx - 0.5, mid); ctx.closePath(); ctx.fill();
    } else {
      ctx.strokeStyle = colors.muted;
      ctx.lineWidth = 1.5; ctx.lineCap = "round"; ctx.lineJoin = "round";
      ctx.beginPath();
      ctx.moveTo(cx - 3.5, mid - 1.5); ctx.lineTo(cx, mid + 2); ctx.lineTo(cx + 3.5, mid - 1.5);
      ctx.stroke();
      ctx.lineCap = "butt"; ctx.lineJoin = "miter";
    }
  }

  /** The quiet mark of a cell whose value is being calculated again: its bottom-left corner. */
  private drawStale(x: number, y: number, h: number, fill: string | undefined): void {
    const { ctx, colors } = this;
    ctx.fillStyle = readable(colors.faint, fill, colors.bg);
    const end = Math.round(y + h);
    ctx.beginPath(); ctx.moveTo(x, end - 5); ctx.lineTo(x + 5, end); ctx.lineTo(x, end); ctx.closePath();
    ctx.fill();
  }

  /** The quiet cell right of a Table's header that adds a column to it. */
  /** A plus and its words; in a column too narrow for the words, the plus alone. */
  private drawAddCell(text: string, x: number, y: number, w: number, h: number): void {
    const { ctx, colors } = this;
    const mid = Math.round(y + h / 2);
    ctx.fillStyle = colors.faint;
    if (w < 30 + ctx.measureText(text).width) {
      const at = Math.round(x + w / 2);
      ctx.fillRect(at - 4.5, mid - 1, 9, 1.5);
      ctx.fillRect(at - 0.75, mid - 4.75, 1.5, 9);
      return;
    }
    ctx.fillRect(x + 9, mid - 1, 9, 1.5);
    ctx.fillRect(x + 12.75, mid - 4.75, 1.5, 9);
    ctx.textAlign = "left";
    ctx.fillText(text, x + 24, rowBaseline(y, h));
  }

  /** A true/false value: a 14 px box, filled with a tick when true. */
  /** Values as chips, from the left; "+2" for those there is no room for. */
  private drawChips(chips: Chip[], x: number, mid: number, room: number): void {
    const { ctx, colors } = this;
    ctx.font = `500 12px ${colors.ui}`;
    ctx.textAlign = "left";
    let at = x;
    chips.forEach((chip, i) => {
      if (at < 0) return;
      const left = x + room - at, rest = chips.length - i, more = `+${rest}`, tail = rest > 1 ? ctx.measureText(more).width + 6 : 0;
      const need = ctx.measureText(chip.text).width + 12;
      if (i && need + tail > left) {
        ctx.fillStyle = colors.muted; ctx.fillText(more, at + 2, Math.round(mid) + 4);
        at = -1;
        return;
      }
      const w = Math.max(12, Math.min(need, left));
      ctx.save();
      ctx.fillStyle = chip.fill;
      ctx.beginPath(); ctx.roundRect(at, Math.round(mid) - 9, w, 18, 5); ctx.fill(); ctx.clip();
      ctx.fillStyle = chip.ink; ctx.fillText(chip.text, at + 6, Math.round(mid) + 4);
      ctx.restore();
      at += w + 4;
    });
    ctx.font = `13px ${colors.ui}`;
  }

  private drawCheck(on: boolean, cx: number, cy: number): void {
    const { ctx, colors } = this;
    const x = Math.round(cx) - 7, y = Math.round(cy) - 7;
    ctx.beginPath();
    if (on) {
      ctx.roundRect(x, y, 14, 14, 3.5);
      ctx.fillStyle = colors.checkFill;
      ctx.fill();
      ctx.strokeStyle = colors.checkMark;
      ctx.lineWidth = 1.75; ctx.lineCap = "round"; ctx.lineJoin = "round";
      ctx.beginPath(); ctx.moveTo(x + 3.75, y + 7.25); ctx.lineTo(x + 6, y + 9.5); ctx.lineTo(x + 10.25, y + 4.75); ctx.stroke();
      ctx.lineCap = "butt"; ctx.lineJoin = "miter";
    } else {
      ctx.roundRect(x + 0.75, y + 0.75, 12.5, 12.5, 3);
      ctx.strokeStyle = colors.faint;
      ctx.lineWidth = 1.5;
      ctx.stroke();
    }
  }
}

/** A column kind's mark, 12 px wide from `x`, around the middle line `mid`. */
function drawGlyph(ctx: CanvasRenderingContext2D, kind: NonNullable<GridCell["glyph"]>, x: number, mid: number, colors: Palette): void {
  ctx.strokeStyle = colors.muted;
  ctx.lineWidth = 1.25; ctx.lineCap = "round"; ctx.lineJoin = "round";
  ctx.beginPath();
  if (kind === "formula") {
    ctx.fillStyle = colors.muted;
    ctx.textAlign = "left";
    ctx.font = `italic 500 13px ${colors.ui}`;
    ctx.fillText("fx", x, baseline(mid - 6, mid + 6, 13));
  } else if (kind === "text") {
    ctx.moveTo(x + 1.5, mid - 2.5); ctx.lineTo(x + 1.5, mid - 4.5); ctx.lineTo(x + 10.5, mid - 4.5); ctx.lineTo(x + 10.5, mid - 2.5);
    ctx.moveTo(x + 6, mid - 4.5); ctx.lineTo(x + 6, mid + 4.5);
    ctx.moveTo(x + 4, mid + 4.5); ctx.lineTo(x + 8, mid + 4.5);
  } else if (kind === "number") {
    ctx.moveTo(x + 4.75, mid - 5); ctx.lineTo(x + 3.25, mid + 5);
    ctx.moveTo(x + 8.75, mid - 5); ctx.lineTo(x + 7.25, mid + 5);
    ctx.moveTo(x + 1.5, mid - 2); ctx.lineTo(x + 10.75, mid - 2);
    ctx.moveTo(x + 1.25, mid + 2); ctx.lineTo(x + 10.5, mid + 2);
  } else {
    ctx.roundRect(x + 0.75, mid - 5.25, 10.5, 10.5, 2.5);
    if (kind === "bool") { ctx.moveTo(x + 3.5, mid + 0.25); ctx.lineTo(x + 5.25, mid + 2); ctx.lineTo(x + 8.5, mid - 1.75); }
    else { ctx.moveTo(x + 0.75, mid - 2); ctx.lineTo(x + 11.25, mid - 2); ctx.moveTo(x + 3.75, mid - 6.5); ctx.lineTo(x + 3.75, mid - 4); ctx.moveTo(x + 8.25, mid - 6.5); ctx.lineTo(x + 8.25, mid - 4); }
  }
  ctx.stroke();
  ctx.lineCap = "butt"; ctx.lineJoin = "miter";
}

/** A text drawn past its own column `c`, up to the end of column `end`. */
interface Spill { r: number; c: number; end: number; width: number }

/** The size text is drawn in: as large as was asked, as far as a row of height `h` holds it. */
export const fontSize = (st: CellStyle | undefined, h = ROW_H): number => Math.min(st?.size ?? 13, Math.max(20, Math.floor((h - 4) / 1.2)));
export const cellFont = (st: CellStyle | undefined, family: string, h = ROW_H): string =>
  `${st?.i ? "italic " : ""}${st?.b ? "600 " : ""}${scriptSize(st, fontSize(st, h))}px ${fontStack(st?.font, family)}`;

function textBaseline(st: CellStyle | undefined, y: number, h: number): number {
  // Aligned to the top: as in a row of the usual height.
  const size = fontSize(st, h);
  return rowBaseline(y, st?.v === "top" ? Math.min(h, Math.max(ROW_H, size * 1.4)) : h, size) + scriptShift(st, size);
}

/** A number (or date) as drawn in `max` pixels: whole, with fewer decimals when it may be
 *  `rounded`, or "###" when it does not fit; never cut. */
export function fitNumber(ctx: CanvasRenderingContext2D, text: string, max: number, rounded: boolean): string {
  if (text.length * 10 <= max || ctx.measureText(text).width <= max) return text;
  const m = rounded ? /^-?[\d,]+\.(\d+)$/.exec(text) : null;
  if (m) {
    const value = Number(text.replace(/,/g, "")), grouped = text.includes(",");
    for (let d = Math.min(m[1].length - 1, 15); d >= 0; d--) {
      const t = grouped ? value.toLocaleString("en-US", { maximumFractionDigits: d }) : value.toFixed(d).replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, "");
      if (ctx.measureText(t).width <= max) return t;
    }
  }
  return "#".repeat(Math.max(1, Math.floor(max / ctx.measureText("#").width)));
}

/** `text` as drawn in `max` pixels with the context's font: whole, or cut with an ellipsis. */
export function fitText(ctx: CanvasRenderingContext2D, text: string, max: number): string {
  if (ctx.measureText(text).width <= max) return text;
  let lo = 0, hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (ctx.measureText(text.slice(0, mid).trimEnd() + "…").width <= max) lo = mid; else hi = mid - 1;
  }
  return lo > 0 ? text.slice(0, lo).trimEnd() + "…" : "";
}

export function sameRange(a: Range, b: Range): boolean {
  return a.r0 === b.r0 && a.r1 === b.r1 && a.c0 === b.c0 && a.c1 === b.c1;
}

/** Where dragging the fill handle of `s` to cell (r, c) fills: the selection grown along the
 *  axis the pointer left it furthest on (down/up or right/left), else the selection itself. */
function fillTarget(s: Range, r: number, c: number): Range {
  const rows = r > s.r1 ? r - s.r1 : r < s.r0 ? s.r0 - r : 0;
  const cols = c > s.c1 ? c - s.c1 : c < s.c0 ? s.c0 - c : 0;
  if (rows === 0 && cols === 0) return s;
  if (rows >= cols) return { ...s, r0: Math.min(s.r0, r), r1: Math.max(s.r1, r) };
  return { ...s, c0: Math.min(s.c0, c), c1: Math.max(s.c1, c) };
}
