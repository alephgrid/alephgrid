import { Aim, among, sure, type Seen } from "./aim";
import { CellTools } from "./celltools";
import { insertLineBreak, isLineBreak } from "./textlines";
import { TableLooks } from "./tablelook";
import { pickSeveral, valuesIn } from "./chips";
import { commentDialog, loadPeople } from "./mentions";
import { SHAPE_ICONS, SHAPE_NAMES, SheetShapesLayer } from "./sheetshapes";
import { iconDialog, symbolDialog } from "./symbols";
import { firstTotals, TotalRow } from "./totalrow";
import { SlicersLayer } from "./slicers";
import { Pivots } from "./pivots";
import { appPath, withBase } from "./base";
import { formulaHelp } from "./catalog";
import { tableStyles } from "./tablestyles";
import { inkReferences } from "./formulaink";
import { closeBrackets, errorWords, refusedFormula } from "./formulawords";
import { applyReferenceLock, columnReference, placedReferences, rangeAddress, referenceInsertion, type ReferenceToken } from "./references";
import { goToDialog, namesDialog, parseAddress, quoteSheet, resolveTarget, type Address, type NamesContext, TABLE_NAME_HINT, tableName } from "./names";
import { CommandRegistry, commandPalette, isMac, shortcutHelp, type Command, type PalettePlace } from "./commands";
import { type DataTool, workbookCommands } from "./workbookcommands";
import { PrintTools } from "./print/tools";
import { startTour } from "./tour";
import type { ColorFilter, CellArea, CellComment, CellEdit, CellStyle, CellValue, ChartSource, Column, EditOutcome, GridRange, MaterializedTable, PastedCell, PasteMode, PasteShape, RangeTable, RuntimeStatus, SavedQuery, SheetInput, SheetLayout, SheetLocks, SheetOutline, SheetRules, ShapeKind, SpaceRole, StylePatch, TracePlace, WorkbookFunction } from "./protocol";
import { codeOfFormat, formatFromCode, presentationDialog } from "./presentation";
import { columnStyle, FormatPainter } from "./formatpainter";
import { dashboardsDialog } from "./analysis";
import { AnalyzePane } from "./analyzepane";
import { exportParts } from "./exportnotes";
import { FindBar, type FindTarget } from "./findbar";
import { scopeOf, sheetFinder, tableFinder, type FinderHost } from "./finders";
import { removeRepeatsDialog, splitColumnDialog, type CleanDone, type CleanTarget } from "./cleanup";
import { dataToolsDialog } from "./tools";
import { functionCompletion } from "./functions";
import { dropUnused, keepWorkbook } from "./newworkbook";
import { SAMPLE_ABOUT, SAMPLE_LABEL, SAMPLE_ROWS } from "./sample";
import { functionPanel, type FunctionPanel } from "./shell/functionspanel";
import { api, HttpError, isRuntimeFailure, localSecret, onLocalSession, Rpc, RpcError, type CallOptions } from "./api";
import { getData, type Added } from "./shell/getdata";
import { SourceChip, sourceName, writable } from "./shell/sourcechip";
import { changeCount, draftKey, dropText, reviewDrafts, unsentText, turnOffWriteBack, turnOnWriteBack } from "./shell/sourcesend";
import { ago, disconnectDialog, freshness, KIND_LABEL, linkedTablesDialog, sourcesApi } from "./sources";
import { historyDialog } from "./history";
import { controlsDialog } from "./controls";
import { computeDialog, pausedText, profileLabel, waitForCompute } from "./compute";

import { cellKey, COL_BLOCK, MAX_SHEET_ROWS, nextTurn, ROW_BLOCK, type Write } from "./cache";
import { NAMES_SOMETHING } from "./plainnumbers";
import { COLUMN_WIDTH, Drafts, HEADER_ROW_HEIGHT, SheetModel, type TableArea } from "./sheetmodel";
import { describeFilter, TableColumns } from "./tablecolumns";
import { confirmTableDelete } from "./tabledelete";
import { SavedViews } from "./savedviews";
import { UndoLog, undoneText } from "./undolog";
import { columnLetter, counted, exportSays, formatCompact, formatCount, formatStat, isNumericKind, newSheetName, shortStamp, shortStat } from "./format";
import { parseTsv, tsvCell } from "./tsv";
import { parseClipboardHtml } from "./clipboardhtml";
import { staysInside } from "./clipboardshape";
import { FormulaChecks } from "./formulachecks";
import { PointMode } from "./pointmode";
import { clipboardHtml, readClipboard, writeClipboard, type OutCell } from "./clipboardout";
import { tableCell, valueOut } from "./tablevalues";
import { store, stored } from "./storage";
import { refused, SheetRuleView } from "./sheetrules";
import { CellCard } from "./cellcard";
import { isImage, SheetImagesLayer, type ImagesHost } from "./sheetimages";
import { CellPick } from "./cellpick";
import { goalSeekDialog } from "./goalseek";
import { advancedFilterDialog, consolidateDialog, subtotalsDialog } from "./datacommands";
import { FlashFillPreview } from "./flashfill";
import type { SheetHost } from "./sheettools";
import { solverDialog } from "./solver";
import { dataTableDialog, forecastDialog, scenariosDialog } from "./whatif";
import { sparklineDialog, Sparklines } from "./sparklines";
import { TracePanel, type Traced } from "./shell/tracepanel";
import { EvaluatePanel } from "./shell/evaluatepanel";
import { SpecialPanel } from "./shell/specialpanel";
import { WatchPanel } from "./shell/watchpanel";
import { areaText, dayText as dayOf, RulesPanel, type RuleTab } from "./shell/rulespanel";
import { lockPopover, type LockReason } from "./shell/lockpopover";
import { groupAt, OutlineStrips, type LineAxis } from "./outline";
import { areaContains, areaOf, rangeOf } from "./sheetarea";
import { Mine, NEVER, type Since } from "./known";
import { Grid, goesOn, sameRange, type AgentOutline, type Began, type Cell, type GridEdit, type GridPlace, type NewRow, type PressedOn, type Range } from "./grid";
import type { AreaRead, HistoryEntry, RowHeights, RuleAnswer, SheetRange, SheetShows } from "./protocol";
import type {
  ColumnLabel, ServerEvent, SheetCopy, SheetInfo, ViewSpec, WorkbookMeta,
} from "./types";
import { labelApi, labelOf, labelTag } from "./labels";
import type { ExportNotes, Kind, LinkedTable, SheetsExported } from "./protocol";
import { quoteIdent } from "./sqltext";
import { SqlWorkspace } from "./sqlworkspace";
import { choiceDialog, clause, closeMenu, submenu, confirmDialog, disabledFor, edges, el, formDialog, markInvalid, openModal, refusal, sentence, showMenu, toast, toastError, unwatch, type MenuItem, type ToastAction, wrong } from "./ui";
import { sheetList } from "./sheetlist";
import { canAudit, canComment, forViewer, readerWords, readOnly, VIEW_ONLY } from "./roles";
import { evidenceDialog } from "./evidence";
import { features } from "./features";
import { icon, type IconName } from "./icons";
import { regionKeys } from "./regions";
import { dockPanel } from "./dock";
import { closeFilterPopup, filterPopup, guessKind, sortPhrase } from "./filterpopup";
import { formatBar } from "./formatbar";
import { swatchPopup } from "./shell/dropdown";
import { openFormatCells, patched, type FormatTab } from "./formatcells";
import { openCellStyles } from "./cellstyles";
import { type FormulaBar, formulaBar, nameBox } from "./shell/formulabar";
import { RightPanel } from "./shell/rightpanel";
import { statusbar, zoomControl } from "./shell/statusbar";
import { connectAgent, titlebar } from "./shell/titlebar";
import { ViewOptions } from "./viewoptions";
import { CalculationControl } from "./calculation";
import { AgentPanel, type Shown } from "./shell/agentpanel";
import { agentName, spanText, spansOf } from "./agentwords";
import { toolbarOverflow, type ToolbarOverflow } from "./shell/overflow";
import { divider, extra, tool } from "./shell/toolbar";
import { CommentsPane } from "./commentspane";
import { chartName, readsText, SheetChartsLayer, type ChartKeeps, type ChartValues, type PlacedChart } from "./sheetcharts";
import type { ChartOptions } from "./charts";
import { cellValues, readChart, recordValues, groupedValues } from "./chartdata";
import { ChartMenu } from "./chartmenu";
import { ChartPanel } from "./shell/chartpanel";
import { SummarizePanel } from "./shell/summarizepanel";
import { setTheme, THEME_CHOICES, themeButton, themePreference } from "./theme";
import { byLink } from "./sharelinks";
import { allowEditing, protectDialog, protectWorkbook, reserved, unprotectSheet, type ProtectHost } from "./protect";
import { shareDialog } from "./share";
import { saveTemplate, templatesDialog } from "./templates";
import { restoreVersion, saveVersion, versionsDialog } from "./versions";

/** Most cells copied at once, and most records one change names (`MAX_AREA_CELLS` of the server). */
/** The longest name a sheet can have, as the server checks it. */
const SHEET_NAME_MAX = 31;
const MAX_COPY_CELLS = 100_000;
const ROWS_MOVED = "The rows changed while you were working; they are being refreshed. Try again in a moment.";
/** What the person does to give a command, and a menu that opens (see `takeAim`). The end of a press is none: what is
 *  dragged is for what was there when the press began. */
const PRESSES = ["pointerdown", "keydown", "click", "contextmenu", "copy", "cut", "paste", "drop", "menuopens"];
/** Not every browser sends a pointerup for every press. */
const TAB_ENDS = ["pointerup", "pointercancel", "dragend", "mouseup", "click"];
/** Steps whose Undo and Redo leave every cell in its place. */
const STAYS = /^(edit|fill|paste|clear cells|format|clear format|replace)$/i;
const MOVED = "rows, columns or cells of the sheet were added, deleted or moved before it was saved.";
const SHEET_MOVED = "The sheet changed while you were working; it is being refreshed. Try again in a moment.";
const TAKEN = "Nothing was changed: sheets, rows, columns or cells were added, deleted or moved meanwhile. Look at it and try again.";
/** What a change names a place of a sheet with, when it has no layout to tell how the cells lay. */
const PLACES = ["area", "row", "start", "into", "rows", "columns"];
/** Changes that leave what every cell holds as it is, in a sheet that is still there. */
const HARMLESS = ["calculate", "calculate_sheets", "sheet_style", "sheet_format_cells", "sheet_clear_format", "sheet_border", "sheet_resize", "sheet_freeze", "sheet_color",
  "set_sheet_charts", "sheet_create", "sheet_reorder", "sheet_duplicate", "sheet_hide", "sheet_unhide"];
/** Changes that leave every cell of such a sheet at its address. */
const STILL = [...HARMLESS, "edit", "insert_rows", "delete_rows", "table_fill", "sheet_set", "sheet_fill", "sheet_drag_fill", "sheet_paste", "sheet_paste_cells", "sheet_rename", "sheet_delete"];
/** Steps that put into cells what other cells held, though the layout of the sheet stays, and the changes that make them: a
 *  step is not kept for ever. */
const SORTS = ["sort", "removal of repeated rows", "sheet_sort", "remove_repeats"];
/** Steps after which every cell holds the same, though a number can be written in another way. */
const LOOKS = ["format", "clear format", "cell style"];
const GO_ON = " Click a cell or press Escape to go on.";
const KEEPING = "What you type is entered when the rows are there", WAITING = "Waiting for the rows";
const SHIFTED = "rows or columns were added, deleted or moved while you were typing.";
const ROW_LOST = "the row typed above it was not saved.";
const ROW_SAME = "the entry made just before it in the same new row was not saved.";
const NO_TABLE = "Select a cell in a table first";
/** A formula that ends at an open bracket: closed there, it would be saved as an error. */
const unfinished = (value: string | null): boolean => !!value?.trimStart().startsWith("=") && /\(\s*$/.test(value);
const UNFINISHED = "Formula not saved: it ends at an open bracket. Correct it, or press Escape to discard it.";
/** Between the command for a new sheet and the sheet. */
const MADE = { label: "Adding the sheet…", why: "the new sheet was not there yet" };
const CHART_NEEDS = "Choose a column of numbers, or use Summarize";
const RESTARTED = "Alephgrid was restarted. Open it again to edit; this window then continues by itself.";

/** A cell, by the id of its sheet: that stays the same while sheets are moved, added and deleted. Of an
 *  entry also where the cell was when the person began to type, what it had then, and when it was entered. */
interface Place { sheet: number; r: number; c: number; base?: CellValue; began?: Began; entered?: number }
/** The place of an entry of sheet `sheet`, for when it goes on being typed. */
const placeOf = (sheet: number, { r, c, base, began, over, entered }: GridEdit): Place => ({ sheet, r, c, base, entered, began: over && over !== "undo" ? { ...began, over } : began });
/** A typed text that was refused: how it reads (`shown`), with the caret at `at`, and why. `moved`: another cell can
 *  have its address by now, so that one is shown first (`seen`), and the person says into which cell the text goes. */
interface Refused extends Place { shown: string; at: number; why: string; inBar: boolean; moved: boolean; entered: number; seen?: boolean }
/** What is said at a typed value that was not saved. */
const notSaved = (why: string): string => `Not saved: ${clause(why)} Correct it, or press Escape to discard it.`;
/** Whether the server can compare each of these with what the person saw. A new row of a Table replaces
 *  nothing. */
const compared = (edits: GridEdit[]): boolean => edits.every((e) => e.base !== undefined || !!e.added);
/** When the cell of an edit was read last, if it was not read when the edit was made. */
const sinceOf = (e: GridEdit): Since | undefined => e.since ?? e.began?.since;
/** Edits that replace something: in ordinary cells, or in these records of a Table. */
interface Replacing { edits: GridEdit[]; area?: TableArea; records?: (number | undefined)[] }
/** The rectangle around the cells of edits. */
const boxOf = (edits: GridEdit[]): CellArea => areaOf(edits.reduce((b, { r, c }) => ({ r0: Math.min(b.r0, r), r1: Math.max(b.r1, r), c0: Math.min(b.c0, c), c1: Math.max(b.c1, c) }), { r0: Infinity, r1: 0, c0: Infinity, c1: 0 }));
/** Whether an Undo or a Redo of ours can have brought into a cell what the person did not see there. They know the cell as it
 *  was at revision `at`, so the Undo of a later step only brings that back. They know what a step of this page (`own`) put
 *  there, and also what it went over if they typed it over a cell that was read (`read`). Any other step is one of their
 *  agent, or of another window. */
function bringsBack({ op, step }: HistoryEntry, at: number, own: boolean, read: boolean): boolean {
  if (op !== "step_undo" && op !== "step_redo") return false;
  if (!step) return true;
  if (LOOKS.includes(step.label) || step.done !== (op === "step_redo")) return false;
  return step.done ? !own : step.step <= at && !(own && read && step.label === "edit");
}
/** What is said of cells that hold something which the person did not see, or that could not be looked at (`there` false). */
const unseen = (edits: GridEdit[], there = true): string => {
  const names = edits.slice(0, 3).map(({ r, c }) => `${columnLetter(c)}${r + 1}`).join(", "), more = edits.length - 3, [is, it, was] = edits.length > 1 ? ["are", "them", "they were"] : ["is", "it", "it was"];
  return `${more > 0 ? `${names} and ${formatCount(more)} more` : names.replace(/, ([^,]+)$/, " and $1")} ${is} ${there ? `not empty: you or someone else changed ${it} before ${was} on the screen` : "not on the screen yet, and can hold something"}`;
};
/** How the person is asked before a paste, a fill or a move goes over what they did not see. `did` and `name` say what it
 *  is, `again` does the same without asking. */
interface Asking { aim: Aim; did: string; name: string; again: () => void }
/** Each such change says which it is: it asks, the person was asked, or it is formats alone. Those replace nothing that a
 *  cell holds, and nobody knows a cell by them. */
type Ask = Asking | "asked" | "formats";
/** The stamp of a sheet's rows and columns, and the revision known to be in it. */
type Lay = NonNullable<Began["lay"]>;
/** What is typed in the formula bar, what the cell had when that began, and what the bar said. */
interface BarEdit { index: number; r: number; c: number; text: string; base?: CellValue; was?: string; began?: Began }

/** What the server has in a cell once an entry of ours was saved there, when its text tells that:
 *  a date, an amount or a formula is written in another way there. */
function told(value: CellValue | undefined): CellValue | undefined {
  return typeof value !== "string" || (/^(-?\d+(\.\d+)?|[^\d=+\-'$€£¥₹(.%][^\d]*)?$/.test(value) && !/^(true|false)$/i.test(value)) ? value : undefined;
}

/** An entry that goes on from `base`, in the place it had. */
const afresh = (e: GridEdit, base: CellValue | undefined): GridEdit => ({ ...e, base, over: undefined, since: undefined, began: e.began && { ...e.began, over: undefined, since: undefined } });
/** An entry without the ones of ours under it that were not saved: it goes on from what its cell had before them. */
function without(e: GridEdit): GridEdit {
  let w = e.over;
  if (!w) return e;
  if (w === "undo") return afresh(e, undefined);
  while (w.over && (w.state === "refused" || w.state === "unsent")) w = w.over;
  const saved = w.state === "saved", base = saved ? told(w.text) : w.state && w.base;
  return saved && base === undefined ? { ...e, over: w } : afresh(e, base);
}
/** The person was told that somebody else changed the cells of these entries. So an entry made over one of them
 *  is not asked about that again. */
const asked = (edits: GridEdit[]): void => { for (const { write } of edits) if (write) { write.base = undefined; write.asked = true; } };

/** No workbook has this many sheets. */
const NO_SHEET = 4_000_000_000;

/** A new chart is taller when its legend needs more rows. */
const chartHeight = (series: number): number => 304 + 20 * Math.max(0, Math.ceil(series / 4) - 2);

/** The name a new chart of a summary gets. One series other than the count is named under it. */
const chartHead = (title: string, v: ChartValues): { title?: string; options?: { subtitle: string } } => {
  const names = (v.text[0] ?? []).slice(1).filter(Boolean);
  const said = names.length !== 1 || /^count$/i.test(names[0]) || title.toLowerCase().startsWith(names[0].toLowerCase());
  return title ? { title: title.slice(0, 200), ...(said ? {} : { options: { subtitle: names[0].slice(0, 200) } }) } : {};
};

const gridRange = (r: Range): GridRange => ({ row: r.r0, column: r.c0, rows: r.r1 - r.r0 + 1, columns: r.c1 - r.c0 + 1 });

/** Whether a number format writes a number as a date or a time. */
/** A number written the way a cell of the sheet writes its own: `shown` is what that cell says. */
const writtenLike = (shown: string, n: number): string => {
  const money = /^[-(]?\s*([$€£₹¥])/.exec(shown)?.[1] ?? "", percent = shown.trim().endsWith("%");
  const places = /\.(\d+)/.exec(shown)?.[1].length ?? 0, v = percent ? n * 100 : n;
  const most = Math.max(places, money ? 2 : percent ? 2 : Math.min(8, Math.max(4, 5 - Math.floor(Math.log10(Math.abs(v) || 1)))));
  const text = Math.abs(v).toLocaleString("en-US", { useGrouping: !!money || shown.includes(",") || Math.abs(v) >= 10_000, minimumFractionDigits: money && !Number.isInteger(v) ? 2 : Math.min(places, most), maximumFractionDigits: most });
  return `${v < 0 ? "-" : ""}${money}${text}${percent ? "%" : ""}`;
};

/** A number format without its quoted text, colours and languages. */
const bare = (code: string | undefined): string => (code ?? "").replace(/"[^"]*"|\[[^\]]*\]|\\./g, "");
const dateFormat = (code: string | undefined): boolean => /[ymdhs]/i.test(bare(code));

/** The day a spreadsheet's serial number stands for, with its time when it has one. */
const serialDay = (v: CellValue | undefined): string | undefined => {
  const n = Number(v);
  if (v === null || v === undefined || !Number.isFinite(n) || n < 0 || n > 2_958_466) return undefined;
  return new Date(Math.round((n - 25_569) * 86_400) * 1000).toISOString().slice(0, 19).replace("T", " ");
};
/** A date from the server, short: midnight goes without its time. */
const dayText = (v: CellValue | undefined): string => (v === null || v === undefined ? "–" : String(v).replace("T", " ").replace(/\.\d+$/, "").replace(/ 00:00:00$/, ""));

/** What a copied cell pastes as in a Table: its value; a date (a number with a date format) in the one
 *  order that is read the same everywhere, with its format, and a time without a day as shown. */
function pastedValue(c: OutCell): PastedCell {
  if (c.kind === "text") return { value: c.display, text: true };
  if (c.from) return tableCell(c);
  const code = c.style?.num_fmt;
  if (c.kind !== "number") return { value: c.display };
  if (!dateFormat(code)) return { value: String(c.number) };
  const day = c.number !== undefined && c.number >= 1 && /[yd]/i.test(bare(code)) ? serialDay(c.number) : undefined;
  return { value: day ? dayText(day) : c.display, style: { num_fmt: code } };
}

/** What a dialog says about undo: the log keeps a step of up to 64 MB of cells. */
const undoSays = (cells: number): string => (cells > 250_000 ? "Undo may not take this back: these are more cells than it can always keep." : "Undo takes this back.");

/** By column of a Table, the cells its new values were copied from. */
function copiedInto(area: TableArea, edits: GridEdit[]): Record<string, SheetRange> | null {
  const into: Record<string, SheetRange> = {};
  for (const e of edits) if (e.from?.length) into[area.column(e.c)!.name] ??= around(e.from);
  return Object.keys(into).length ? into : null;
}

/** The area around ranges of one sheet. */
function around(ranges: SheetRange[]): SheetRange {
  const all = ranges.map((r) => r.area), row = Math.min(...all.map((a) => a.row)), column = Math.min(...all.map((a) => a.column));
  return { sheet: ranges[0].sheet, area: { row, column, rows: Math.max(...all.map((a) => a.row + a.rows)) - row, columns: Math.max(...all.map((a) => a.column + a.columns)) - column } };
}

/** What typing, clearing or (`whole`, which says what a refusal means) pasting is called in the
 *  undo list; the server names the rest. */
function editLabel(edits: GridEdit[], whole = ""): string | undefined {
  return whole ? "paste" : edits.every((e) => e.value === null) ? "clear cells" : undefined;
}

/** The open sheet; `id` stays when sheets are moved or renamed. */
type Active = { id: number; index: number; name: string };

/** Runs tasks one after another in the order they were given; a failed task does not stop
 *  the ones after it. Each hears when it was given, and sends its change with that: when an earlier change
 *  was lost meanwhile, one that the server would not check is given up too (see `CallOptions`). */
function serialQueue(): <T>(task: (made: number) => Promise<T>) => Promise<T> {
  let queue: Promise<unknown> = Promise.resolve();
  return <T>(task: (made: number) => Promise<T>) => {
    const made = nextTurn(), turn = () => task(made), run = queue.then(turn, turn);
    queue = run.catch(() => undefined);
    return run;
  };
}

/** The workbook no longer exists (or is in the trash): the server answers "not found". */
function isGone(e: unknown): boolean {
  return e instanceof HttpError && (e.status === 404 || e.status === 410 || (e.status === 400 && /not found/i.test(e.message)));
}

/** Where a page of a saved version leaves word for its workbook that it was restored. */
const RESTORED = "alephgrid.restored";

/** What the Tables' columns hold, by sheet column. */
type Kinds = Map<number, Kind>;

/** What a paste special takes of the clipboard. */
interface PasteSpecial { mode: PasteMode; transpose: boolean; /** Column widths too. */ widths?: boolean }

export class WorkbookScreen {
  readonly root: HTMLElement;
  private rpc: Rpc;
  /** What the grid shows: the open sheet's Tables and ordinary cells. */
  private model: SheetModel;
  private grid: Grid;
  private meta: WorkbookMeta;
  /** Column labels of every table (C1): drawn in headers, set from the column menu. */
  private labels: ColumnLabel[] = [];
  private sheets: SheetInfo[] = [];
  private active: Active | null = null;
  private columns: TableColumns;
  private views: SavedViews;
  private undoLog: UndoLog;
  /** The print view, print areas and page breaks (print/). */
  private printing!: PrintTools;
  private allowSql = true;
  private toolbarEl!: HTMLElement;
  /** Controls shown only when the server allows SQL (U.20). */
  private sqlOnly: HTMLElement[] = [];
  /** Rows copied into a sheet at most (from /api/config). */
  private sheetCopyRows = 100_000;
  /** Largest request frame and edit the server accepts (from /api/config). */
  private maxMessageBytes = 16 << 20;
  private maxEditCells = 1_000_000;

  private titleEl = el("button", { class: "wb-title", title: "Rename workbook" });
  /** The menu bar button whose menu is open, for submenus that reopen beside it. */
  private menuAnchor: HTMLElement = document.body;
  private themeBtn: HTMLButtonElement | null = null;
  /** Separates the format tools; hidden with them. */
  private groupSep: HTMLElement = divider();
  private exportBtn: HTMLButtonElement | null = null;
  /** The workbook explorer (U.04): sheets, saved queries and functions; collapsible. */
  private explorerEl = el("nav", { class: "workbook-explorer", "aria-label": "Workbook explorer" });
  private explorerBtn: HTMLButtonElement | null = null;
  private explorerOpen = (() => {
    const v = stored("alephgrid-explorer"); if (v) return v === "open";
    return false; // collapsed until the person opens it (UI direction v2)
  })();
  private functionsList: WorkbookFunction[] = [];
  private functionsTimer = 0;
  /** The column that holds the formula bar, grid and docked panels. */
  private mainEl = el("div", { class: "workbook-main" });
  private statusDot = el("span", { class: "status-dot", title: "Connecting…" });
  private statusText = el("span", { class: "status-text" }, "Connecting…");
  private cellRef = el("button", { class: "cell-ref", type: "button", title: "Go to a cell, range or name" });
  private formulaInput = el("textarea", { class: "formula-input", rows: 1, wrap: "soft", spellcheck: false, "aria-label": "Cell value or formula" });
  private formulaBarEl: FormulaBar | null = null;
  private referenceLegend = el("div", { class: "reference-legend", role: "region", "aria-label": "Formula references", hidden: true });
  private referencePickState: { base: string; start: number; end: number } | null = null;
  /** The sheet cell a formula-bar edit belongs to; picking may show another sheet meanwhile. */
  private formulaOrigin: { index: number; r: number; c: number } | null = null;
  /** What was typed in the formula bar and is not saved yet, and the cell it is for. */
  private barEdit: BarEdit | null = null;
  /** Cells whose text from the formula bar is being saved: a refusal goes back to the bar. */
  private barSaving = new Set<Place>();
  /** Which cell a formula is for, while another sheet is shown to point at. */
  private elsewhere = el("div", { class: "over-note formula-elsewhere", role: "status", hidden: true, onmousedown: (e: Event) => e.preventDefault() });
  private formulaProblem = el("p", { class: "formula-problem", role: "alert", hidden: true });
  private cellNote = el("p", { class: "cell-note", role: "status", hidden: true });
  /** Shown while a Table is sorted or filtered by stale formula results, or its filter failed. */
  private staleNote = el("p", { class: "stale-note", role: "status", hidden: true });
  private cellNoteSeq = 0;
  /** The cell the note was last looked up for, so data loads do not repeat the request. */
  private cellNoteKey = "";
  private closeNames: (() => void) | null = null;
  private closeDashboards: (() => void) | null = null;
  private closeTools: (() => void) | null = null;
  private commands = new CommandRegistry();
  /** Cells last copied or cut in this workbook, so pasting their text pastes the cells
   *  (formulas, formats) rather than the displayed values; with the sheet's layout when
   *  copied (a paste is refused once it moved). */
  private clip: { sheet: number; range: Range; text: string; cut: boolean; layout?: Seen<number> } | null = null;
  /** Cells last copied from a Table, with their types, so pasting them elsewhere keeps
   *  text as text (leading zeros) and numbers as numbers; kept only up to the edit limit. */
  private valueClip: { text: string; cells: PastedCell[][]; sheet: number; rows: { row: number; rows: number }; columns: number[] } | null = null;
  /** Sheet changes run one after another in the order the user made them: a formula's parse
   *  check must not let a later edit (or undo) reach the server first. */
  private inSheetOrder = serialQueue();
  /** Table edits, like sheet changes, are sent one after another in the user's order: an
   *  edit of a row the previous one appended then knows its record id. */
  private inTableOrder = serialQueue();
  private tabsEl = el("div", { class: "tabs", role: "tablist", "aria-label": "Sheets" });
  private statsEl = el("div", { class: "stats", role: "group" });
  /** How many rows the current Table shows, and the way back to all of them. */
  private rowsEl = el("div", { class: "row-count" });
  /** "Calculating…" while formula results are worked out; screen readers hear it once. */
  private calculatingEl = el("div", { class: "row-count calculating", role: "status" });
  private calculatingTimer = 0;
  /** Where the current Table came from, at the right of the formula bar. */
  private readonly sourceChip = new SourceChip({
    viewer: () => readOnly(this.role),
    refresh: (t, quiet) => this.refreshSource(t, quiet),
    cancel: (t) => sourcesApi.cancel(this.meta.id, t.link.id).then(() => undefined, toastError),
    schedule: async (t, s) => {
      try { await sourcesApi.schedule(this.meta.id, t.link.id, s); await this.loadLinked(); } catch (e) { toastError(e); }
    },
    writeBack: (t, on) => void this.writeBack(t, on),
    review: (t) => this.reviewSource(t),
    discard: (t) => void this.discardDrafts(t),
    owner: () => this.role === "owner",
    copy: () => void this.editableCopy(),
    disconnect: (t) => void this.disconnectSource(t),
  });
  /** Linked tables by table name. */
  private linked = new Map<string, LinkedTable>();
  private gridWrap = el("div", { class: "grid-wrap", id: "sheet-panel", role: "tabpanel", "aria-label": "Sheet" });
  private busyEl = el("div", { class: "busy", hidden: true });
  /** Shown when the workbook cannot be opened (incompatible, held elsewhere, no capacity). */
  private failureEl = el("div", { class: "fatal workbook-failure", role: "alert", hidden: true,
    // A press on it does not end what is being typed under it.
    onmousedown: (e: MouseEvent) => { if (this.typing()) e.preventDefault(); } });
  /** Set while it says there that the workbook is paused. Aborted: a key does not open it any more. */
  private pauseShown: AbortController | null = null;
  /** When the person pressed a key or the pointer last. */
  private usedAt = 0;
  /** Toolbar buttons that act on the current Table. */
  private tableButtons: HTMLButtonElement[] = [];
  /** The Table's own tools at the toolbar's right end, while the selection is in one: its name
   *  (a menu), Add column and Summarize. */
  private tableChipName = el("span", { class: "table-chip-name" });
  private tableChip = el("button", { class: "table-chip", type: "button", "aria-haspopup": "menu", onclick: () => this.tableMenu() },
    icon("table"), this.tableChipName, icon("chevron", 12));
  private tableGroup = el("div", { class: "table-group", role: "group", hidden: true });
  private undoButtons: HTMLButtonElement[] = [];
  private zoomEl = zoomControl(() => this.grid.getZoom(), (z) => this.setZoom(z));
  /** The one panel at the right of the grid. */
  private right = new RightPanel();
  /** The connected agent: its button in the title row, its panel, and its marks in the grid. */
  private agents: AgentPanel;
  private agentShown: Shown | null = null;
  /** The open SQL workspace, if any (it receives server events). */
  private sql: SqlWorkspace | null = null;
  private analysis: AnalyzePane | null = null;
  private closePresentation: (() => void) | null = null;
  private findBar!: FindBar;
  /** S.11: comments of the open sheet (cell keys) and the comments pane. */
  private commentCells = new Set<string>();
  private commentsPane: CommentsPane | null = null;
  /** S.09: the open range chart, redrawn when the sheet changes. */
  private chartsLayer!: SheetChartsLayer;
  private chartPanel!: ChartPanel;
  private chartMenu!: ChartMenu;
  private summarizePanel!: SummarizePanel;
  private pivots!: Pivots;
  /** S.10: the open sheet's colour and validation rules. */
  private ruleView = new SheetRuleView();
  private rulesPanel!: RulesPanel;
  private tracePanel!: TracePanel;
  private evaluatePanel!: EvaluatePanel;
  private watchPanel!: WatchPanel;
  private specialPanel!: SpecialPanel;
  private checks!: FormulaChecks;
  /** Arrow keys that pick cells for the formula being typed. */
  private point = new PointMode({
    pick: (range, phase) => this.pickReference(range, phase),
    from: () => (this.formulaOrigin && this.formulaOrigin.index === this.active?.index ? this.formulaOrigin : this.grid.active),
    next: (cell, dr, dc) => this.grid.next(cell, dr, dc),
    jump: (cell, dr, dc) => this.jump(cell, dr, dc),
    show: (cell) => this.grid.show(cell),
    start: () => this.referencePickState?.start ?? null,
  });
  private cellCard!: CellCard;
  private sparklines = new Sparklines();
  private imagesLayer!: SheetImagesLayer;
  private shapesLayer!: SheetShapesLayer;

  private insertImage(inCell: boolean): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const sheet = this.activeSheet()?.index;
    if (sheet !== undefined) this.imagesLayer.choose(sheet, inCell);
  }


  /** Shapes, icons, symbols and checkboxes: what Insert puts on a sheet or in its cells. */
  private insertShape(kind: ShapeKind): void {
    const sheet = this.activeSheet()?.index;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    if (sheet === undefined) { this.refuse("Open a sheet first."); return; }
    if (kind !== "icon") { void this.shapesLayer.add(sheet, kind); return; }
    void iconDialog().then((name) => { if (name && this.activeSheet()?.index === sheet) void this.shapesLayer.add(sheet, "icon", name); });
  }

  private shapeItems(): MenuItem[] {
    return (["rectangle", "rounded", "ellipse", "line", "arrow", "callout", "text"] as const).map((k) => ({ label: SHAPE_NAMES[k], icon: SHAPE_ICONS[k], action: () => this.insertShape(k) }));
  }

  /** The shapes as a list of their own, from the command search. */
  private chooseShape(): void {
    const b = this.gridWrap.getBoundingClientRect();
    showMenu(this.shapeItems(), b.left + 60, b.top + 40, { label: "Shapes" });
  }

  private async insertSymbol(): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    if (!this.active) { this.refuse("Open a sheet first."); return; }
    // Text being typed in the cell goes on in the dialog, with its caret.
    const draft = this.grid.takeDraft(), cell = draft?.cell ?? { ...this.grid.active }, index = this.active.index;
    const before = this.model.editText(cell.r, cell.c), saw = this.guess(cell.r, cell.c, this.model) ?? { base: this.model.base(cell.r, cell.c) };
    const text = await symbolDialog(`${columnLetter(cell.c)}${cell.r + 1}`, draft?.text ?? before, draft?.start, draft?.end);
    this.grid.focus();
    const value = text ?? draft?.text;
    if (value === undefined || value === before || this.active?.index !== index || !this.beforeEdit(cell)) return;
    await this.commitEdits([{ ...cell, value: value || null, ...saw }]);
  }

  private async checkboxes(on: boolean): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const sheet = this.active?.index;
    if (sheet === undefined) return;
    try {
      const did = await this.rpc.call("sheet_checkboxes", { sheet, area: areaOf(this.grid.selection()), on });
      await Promise.all([this.loadComments(), this.refreshSheet()]);
      // Said when the grid shows them: before that, Space would start an edit.
      const { r, c } = this.grid.active;
      for (let i = 0; i < 40 && on && this.active?.index === sheet && !this.model.cell(r, c)?.text; i++) await new Promise((ok) => setTimeout(ok, 50));
      const left = did.others ? ` ${formatCount(did.others)} ${did.others === 1 ? "cell holds" : "cells hold"} something else and stayed as ${did.others === 1 ? "it was" : "they were"}.` : "";
      toast(`${on ? "Checkboxes added." : "Checkboxes removed. The cells keep TRUE and FALSE."}${left}`, "success", 5000, this.back());
    } catch (e) { toastError(e); }
    this.grid.focus();
  }

  /** Whether the cells whose values are not allowed are ringed. */
  private circles = false;

  private async circleInvalid(on: boolean): Promise<void> {
    if (!on) { this.circles = false; this.grid.invalidate(); return; }
    if (!this.active) { this.refuse("Open a sheet first."); return; }
    if (!this.ruleView.rules.validations.length) { toast("No cells on this sheet have a validation rule."); return; }
    await this.loadRuleState();
    const n = this.ruleView.problems;
    this.circles = n > 0;
    this.grid.invalidate();
    toast(!n ? "Every value on this sheet fits its rule." : n >= 1000 ? "The first 1,000 values that break a rule are circled." : `${formatCount(n)} ${n === 1 ? "value breaks" : "values break"} a rule.`, "info", 5000, n ? { label: "Clear circles", run: () => void this.circleInvalid(false) } : undefined);
  }

  /** A single typed value that a rule does not take: what to do with it. */
  private async ruleAllows(id: number, e: GridEdit): Promise<boolean> {
    if (e.value === null || !this.ruleView.find(e.r, e.c, (v) => v.alert || !v.warn)) return true;
    let answer: RuleAnswer | null;
    const sheet = this.indexOf(id)!;
    // The server checks again when the value is saved.
    try { answer = await this.rpc.call("sheet_rule_check", { sheet, row: e.r, column: e.c, value: e.value }); } catch { return true; }
    if (!answer) return true;
    // This kind of rule only tells: the value stays.
    if (answer.alert === "information") { toast([answer.title, answer.why].filter(Boolean).join(": "), "info", 8000); return true; }
    // Another sheet is shown by now: a question over it would take what is typed there.
    if (this.active?.id !== id) { if (!this.keepTyped(id, [e], answer.why)) this.refuse(answer.why); return false; }
    // The selection stands on the cell it is about, though Enter has moved on.
    const next = { ...this.grid.active };
    this.grid.select({ r: e.r, c: e.c });
    const keep = answer.alert !== "stop", at = `${columnLetter(e.c)}${e.r + 1}`;
    // The words of the person who made the rule, or else the rule in ours.
    const broken = this.ruleView.rules.validations.filter((v) => areaContains(v.area, e.r, e.c) && (v.alert ?? (v.warn ? "" : "stop")) === answer.alert);
    const from = (f: { sheet_id: number; area: CellArea }) => { if (!f.area.rows) return "cells that are gone"; const s = this.sheets.find((x) => x.id === f.sheet_id); return `${s && s.id !== id ? `${s.name}!` : ""}${areaText(f.area)}`; };
    const pick = await choiceDialog(answer.title || (keep ? "Keep this value?" : "Value not allowed"), broken.length === 1 && !broken[0].message ? refused(broken[0], e.value, at, dayOf, from) : sentence(answer.why),
      [{ value: "edit", label: "Edit again", primary: true }, ...(keep ? [{ value: "keep", label: "Keep the value" }] : [])]);
    if (pick === "keep") { if (this.active?.id === id) this.grid.select(next); this.grid.focus(); return true; }
    if (this.active?.id !== id) return false;
    this.grid.focus();
    if (pick === "edit") this.grid.resumeEdit({ r: e.r, c: e.c }, e.value, e.value.length, placeOf(id, e));
    return false;
  }

  /** A link's place in this workbook: a cell, a range or a name. */
  private async goToPlace(place: string): Promise<void> {
    if (parseAddress(place, this.maxRows())) { await this.goToAddress(place); return; }
    try {
      const target = resolveTarget(place, await this.rpc.call("sheet_names"), this.active?.index ?? -1, this.maxRows());
      if (target) await this.goToTarget(target); else toast(`There is no cell, range or name ${place} in this workbook any more`, "error");
    } catch (e) { toastError(e); }
  }

  private goalSeek(): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const here = this.activeSheet();
    if (!here) return;
    const { r, c } = this.grid.active;
    const read = (text: string) => {
      const t = parseAddress(text, this.maxRows());
      const sheet = t && (t.sheet === null ? here : this.sheets.find((s) => s.name.toLowerCase() === t.sheet!.toLowerCase()));
      return t && sheet && t.r0 === t.r1 && t.c0 === t.c1 ? { sheet: sheet.index, row: t.r0, column: t.c0 } : null;
    };
    const shown = (at: { sheet: number; row: number; column: number }) => (at.sheet === this.active?.index ? this.model.cells.cell(at.row, at.column)?.[0] ?? "" : "");
    goalSeekDialog(this.rpc, `${columnLetter(c)}${r + 1}`, {
      read,
      pick: (label, now) => this.pickText(label, true)(now),
      now: (at) => (at.sheet === this.active?.index ? this.model.cells.number(at.row, at.column) : null),
      like: (at, n) => writtenLike(shown(at), n),
      write: async (at, value, from) => {
        const { aim } = this, id = aim.sheets.find((s) => s.index === at.sheet)?.id ?? -1, { row, column } = at;
        await this.rpc.call("sheet_set", { sheet: at.sheet, layout: this.stamp(id, at), inputs: [{ row, column, value: String(value), base: id === aim.sheet ? this.sheetHost.had(at) : undefined }], reads: [{ sheet: from.sheet, area: { row: from.row, column: from.column, rows: 1, columns: 1 } }] });
        await this.refreshSheet();
        toast(`${columnLetter(at.column)}${at.row + 1} changed to ${writtenLike(shown(at), value)}`, "success", 5000, this.back());
        this.grid.focus();
      },
    });
  }


  /** What the tools of the Data menu work on. */
  private sheetHost: SheetHost = {
    // The connection is made in the constructor, after this.
    rpc: null as unknown as Rpc,
    sheet: () => this.activeSheet() ?? null,
    sheets: () => this.sheets,
    maxRows: () => this.maxRows(),
    cell: () => ({ row: this.grid.active.r, column: this.grid.active.c }),
    selection: () => areaOf(this.grid.selection()),
    block: async () => {
      const s = this.grid.selection(), block = s.r0 === s.r1 && s.c0 === s.c1 ? await this.sheetRegion(this.grid.active) : s;
      return block && areaOf(block);
    },
    text: (r, c) => this.model.cells.cell(r, c)?.[0] ?? "",
    like: (at, n) => writtenLike(this.model.cells.cell(at.row, at.column)?.[0] ?? "", n),
    layout: (id, at) => this.stamp(id, at),
    had: ({ row, column }) => { const { model } = this.aim, base = model.at(column) ? undefined : model.base(row, column); return base === undefined ? undefined : String(base); },
    changed: async () => { await this.rearranging(() => Promise.all([this.refreshSheet(), this.loadSheetLayout()])); },
    moving: (work) => this.rearranging(work),
    open: async (sheet) => { await this.loadItems(); await this.chooseSheet(sheet.index); },
    select: (a) => this.grid.select({ r: a.row, c: a.column }, { r: a.row + a.rows - 1, c: a.column + a.columns - 1 }),
    pick: (label, start, one) => this.pickCells(label, start, one),
    ghosts: (cells) => this.grid.setGhosts(cells),
    back: () => this.back(),
    focus: () => this.grid.focus(),
  };
  private cellPick = new CellPick({
    wrap: this.gridWrap,
    mark: (r) => { if (r) this.grid.setReferences([r]); else this.updateReferenceHints(); },
    next: (cell, dr, dc) => this.grid.next(cell, dr, dc),
    show: (cell) => this.grid.show(cell),
  });
  /** A field of a dialog asks for cells of the open sheet. */
  private async pickCells(label: string, start: CellArea, one?: boolean): Promise<CellArea | null> {
    const got = await this.cellPick.ask(label, { r0: start.row, r1: start.row + start.rows - 1, c0: start.column, c1: start.column + start.columns - 1 }, one);
    return got && areaOf(got);
  }
  /** The same for a field of a form, from the text it holds to the text it gets. */
  private pickText(label: string, one = false): (now: string) => Promise<string | null> {
    return async (now) => {
      const t = parseAddress(now, this.maxRows()), here = this.activeSheet()?.name.toLowerCase();
      const start = t && (t.sheet === null || t.sheet.toLowerCase() === here) ? { row: t.r0, column: t.c0, rows: t.r1 - t.r0 + 1, columns: t.c1 - t.c0 + 1 } : areaOf(this.grid.selection());
      const got = await this.pickCells(label, start, one);
      return got && areaText(got);
    };
  }
  private flash = new FlashFillPreview(this.sheetHost, this.gridWrap);

  private dataTool(what: DataTool): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    if (!this.activeSheet()) { this.refuse("Open a sheet first."); return; }
    const h = this.sheetHost;
    const open = { table: dataTableDialog, scenarios: scenariosDialog, solver: solverDialog, forecast: forecastDialog, subtotals: subtotalsDialog,
      consolidate: consolidateDialog, filter: advancedFilterDialog, flash: () => this.flash.start() }[what];
    void Promise.resolve(open(h)).catch(toastError);
  }

  private whatIfItems(): MenuItem[] {
    return [
      { label: "Goal seek…", hint: "Find the input for a result", action: () => this.goalSeek() },
      { label: "Solver…", hint: "Best values within limits", action: () => this.dataTool("solver") },
      { label: "Data table…", hint: "One formula, many values", action: () => this.dataTool("table") },
      { label: "Scenarios…", hint: "Named sets of values", action: () => this.dataTool("scenarios") },
      { label: "Forecast sheet…", hint: "Continue a series", action: () => this.dataTool("forecast") },
    ];
  }

  private staleTables = 0;
  private staleTimer = 0;

  /** Say so once when a data table is too slow to follow its inputs. */
  private checkDataTables(): void {
    clearTimeout(this.staleTimer);
    this.staleTimer = window.setTimeout(() => void (async () => {
      const sheet = this.activeSheet();
      if (!sheet) return;
      const stale = (await this.rpc.call("sheet_data_tables", { sheet: sheet.index })).filter((t) => t.stale && !t.reason).length;
      if (stale && !this.staleTables && !readOnly(this.role)) toast("A data table takes long to work out and shows older results.", "info", 10_000, { label: "Recalculate",
        run: () => void this.rpc.call("sheet_data_tables_recalculate", { sheet: sheet.index }).then(() => this.sheetHost.changed()).catch(toastError) });
      this.staleTables = stale;
    })().catch(() => undefined), 800);
  }

  private async loadSparklines(): Promise<void> {
    const sheet = this.activeSheet()?.index;
    if (sheet === undefined) { this.sparklines.clear(); return; }
    try { if (await this.sparklines.load(this.rpc, sheet)) this.grid.invalidate(); } catch { /* they stay as they were */ }
  }

  private async editSparkline(): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const sheet = this.activeSheet()?.index, sel = this.grid.selection();
    if (sheet === undefined) return;
    const old = sel.r0 === sel.r1 && sel.c0 === sel.c1 ? this.sparklines.get(sel.r0, sel.c0) : undefined;
    if (old?.formula) { toast("This sparkline comes from the cell's formula. Edit the formula to change it."); return; }
    const read = (text: string): CellArea | null => {
      const t = parseAddress(text, this.maxRows());
      return t && t.sheet === null ? { row: t.r0, column: t.c0, rows: t.r1 - t.r0 + 1, columns: t.c1 - t.c0 + 1 } : null;
    };
    await sparklineDialog(this.rpc, sheet, { row: sel.r0, column: sel.c0, rows: sel.r1 - sel.r0 + 1, columns: sel.c1 - sel.c0 + 1 }, old, read, (label) => this.pickText(label), (r, c) => (this.model.cells.cell(r, c)?.[0] ? this.model.cells.number(r, c) === null ? "text" : "number" : "empty"));
    this.grid.focus();
  }

  private async deleteSparklines(): Promise<void> {
    const sheet = this.activeSheet()?.index, sel = this.grid.selection();
    if (sheet === undefined) return;
    try { await this.rpc.call("sheet_sparklines_set", { sheet, into: { row: sel.r0, column: sel.c0, rows: sel.r1 - sel.r0 + 1, columns: sel.c1 - sel.c0 + 1 } }); toast("Sparklines deleted", "success", 5000, this.back()); } catch (e) { toastError(e); }
  }

  private traced: Traced | null = null;

  /** The part of the trace that lies on the open sheet. */
  private showTrace(): void {
    const t = this.traced, on = this.active?.index;
    const here = (list: TracePlace[]) => list.filter((p) => p.sheet === on).map((p) => rangeOf(p.area));
    this.grid.setTrace(t && t.sheet === on ? { at: { r: t.row, c: t.column }, reads: here(t.trace.reads), readBy: here(t.trace.read_by) } : null);
  }

  /** While formulas stand in the cells: it says so, and is the way back. */
  private formulasEl = el("button", { class: "status-chip", type: "button", hidden: true, title: "Show results (⌃`)", onclick: () => { this.toggleFormulas(); this.grid.focus(); } },
    el("span", {}, "Showing formulas"), el("b", {}, "Show results"));
  /** What the red corners mean, while some cell has one. */
  private problemsEl = el("button", { class: "status-chip status-problems", type: "button", hidden: true, title: "Show the rules of this sheet", onclick: () => this.openRules("values") });

  private toggleFormulas(): void {
    this.model.showsFormulas = !this.model.showsFormulas;
    this.grid.invalidate();
    this.formulasEl.hidden = !this.model.showsFormulas;
    this.fitStats();
    this.showTab();
  }

  /** Panes, full screen and R1C1 (this person's), and when the workbook calculates (everyone's). */
  private look!: ViewOptions;
  private calculation!: CalculationControl;

  /** S.01: the format toolbar; in a Table it sets the column's number format. */
  private formatBarEl = formatBar({
    current: () => {
      const { r, c } = this.grid.active, area = this.here();
      if (!area) return this.model.cells.style(r, c);
      const name = area.column(c)?.name ?? "";
      return { ...area.presentation.styles?.[name], num_fmt: codeOfFormat(area.presentation.formats[name]) } as CellStyle;
    },
    apply: (patch) => this.applyStyle(patch),
    clear: () => this.applyStyle(null),
    border: (kind, line, color) => this.applyBorder(kind, line, color),
    more: (tab) => this.formatCells(tab),
    merge: (mode) => this.mergeCells(mode),
    inTable: () => !!this.here(),
  });
  /** Copies the look of cells to the next ones selected. */
  private painter = new FormatPainter({
    rpc: () => this.rpc,
    grid: () => this.grid,
    sheet: () => (this.active ? { id: this.active.id, index: this.active.index, rows: this.model.info?.rows ?? 1 } : null),
    indexOf: (id) => this.sheets.find((s) => s.id === id)?.index ?? null,
    over: (c0, c1) => this.model.over(c0, c1),
    layout: (sheet, r0, r1) => this.pasteLayout(sheet, r0, r1, this.aim),
    tooLarge: (cells, frame) => {
      if (cells <= this.maxEditCells && (!frame || new TextEncoder().encode(JSON.stringify(frame)).length + 100 <= this.maxMessageBytes)) return null;
      return `Nothing was painted: ${Number.isFinite(cells) ? `${formatCount(cells)} cells` : "this"} is too much for one change. Select fewer rows.`;
    },
    inOrder: (work) => this.inSheetOrder(work),
    saveLook: (area, patch) => this.saveLook(area, patch),
    painted: async (area) => { await this.refreshSheet(); this.formatBarEl.sync?.(); this.personEdited(area); },
    failed: (e) => this.sheetConflict(e),
    refuse: (message) => this.refuse(message),
    changed: () => this.painterBtn?.setAttribute("aria-pressed", String(this.painter.on)),
  });
  private painterBtn: HTMLButtonElement | null = null;
  /** Tables made from a query, and the saved queries they may name. */
  private materialized: MaterializedTable[] = [];
  private savedQueries: SavedQuery[] = [];
  private snapshotEl = el("div", { class: "snapshot-banner", role: "region", "aria-label": "Snapshot of a query", hidden: true });
  private statsTimer = 0;
  private statsSeq = 0;
  private timers = new Set<number>();
  private disposed = false;
  /** The server is restarting this workbook's compute (a new size): say so once it is back. */
  private restarting = false;
  private closeFormulaHelp: (() => void) | null = null;
  private functions: FunctionPanel | null = null;
  private closeGetData: (() => void) | null = null;
  private disposeFunctionCompletion: (() => void) | null = null;

  /** Every command once; the menus, the toolbar, the top bar and the command registry share them. */
  private readonly act = {
    formatTable: async () => {
      const area = this.table();
      if (!area) { this.refuse(NO_TABLE); return; }
      this.closePresentation?.();
      try { this.closePresentation = await presentationDialog(this.rpc, area.name, () => this.loadTableSettings()); } catch (e) { toastError(e); }
    },
    findReplace: () => this.openFind(true),
    find: () => this.openFind(false),
    addColumn: () => { const area = this.table(); if (area) void this.columns.addDialog(area); else this.refuse(NO_TABLE); },
    filter: () => { const area = this.table(); if (area) void this.columns.filterDialog(area, this.grid.active.c); else if (this.active) void this.filterHere(); else this.refuse("Open a sheet first."); },
    names: async () => { this.closeNames?.(); try { this.closeNames = await namesDialog(this.namesContext()); } catch (e) { toastError(e); } },
    goTo: () => void this.goTo(),
    getData: () => this.getData(),
    analyze: () => this.openAnalyze(),
    summarize: () => { if (this.model.tables.length) this.summarizePanel.open(); else this.refuse(NO_TABLE); },
    chart: () => void this.insertChart(),
    dashboards: () => { this.closeDashboards?.(); this.closeDashboards = dashboardsDialog(this.rpc); },
    dataTools: () => {
      const area = this.table();
      if (!area) { this.refuse(NO_TABLE); return; }
      this.closeTools?.();
      this.closeTools = dataToolsDialog(this.rpc, area.name, area.info.columns, async (name) => { await this.openTable(name); });
    },
    sql: () => this.sqlPanel(),
    functions: () => { if (this.functions?.isOpen) this.functions.close(); else this.openFunctions(); },
    formulaHelp: () => { this.closeFormulaHelp?.(); this.closeFormulaHelp = formulaHelp({ list: () => this.rpc.call("functions", {}), manage: (name) => this.openFunctions(name),
      canInsert: () => !!this.active && !readOnly(this.role), insert: (name) => this.insertFunction(name) }); },
    commands: () => { commandPalette(this.commands, () => this.palettePlaces()); },
    shortcuts: () => { shortcutHelp(this.commands); },
    history: () => historyDialog(this.rpc, () => void this.resync()),
    compute: () => computeDialog(this.meta.id),
    controls: () => controlsDialog(this.meta.id, !readOnly(this.role), async () => this.tableNames()),
    // Linked tables (track E): tables read from a database, warehouse, Salesforce or spreadsheet.
    sources: () => linkedTablesDialog(this.meta.id, !readOnly(this.role), this.role === "owner", () => this.getData()),
  };

  /** The caller's role in the workbook's space: a viewer is offered no changes (U.04a). */
  private roleBadge = el("span", { class: "badge role-badge", hidden: true });
  private commentBtn: HTMLButtonElement | null = null;
  private pivotBtn: HTMLButtonElement | null = null;
  private findBtn: HTMLButtonElement | null = null;
  private toolSeps: HTMLElement[] = [];
  /** The saved version this is: the workbook it was saved from. */
  private get versionOf(): string | null { return this.meta.kept?.version_of ?? null; }
  /** Whether this person may restore this version in the workbook it was saved from. */
  private mayRestore = false;
  private importBtn: HTMLButtonElement | null = null;
  private sortBtn: HTMLButtonElement | null = null;
  private sumBtn: HTMLButtonElement | null = null;
  /** Command search opens wherever the focus is; the same key without Shift is Link, in the grid only. */
  private readonly searchKey = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.key.toLowerCase() !== "k" || !(e.metaKey || e.ctrlKey) || e.altKey || !e.shiftKey) return;
    e.preventDefault();
    if (document.querySelector("[aria-modal=true], .backdrop")) return;
    closeMenu();
    this.act.commands();
  };

  /** The server on this computer was restarted, which ended this window's session: it only reads
   *  until the person opens Alephgrid again. */
  private restarted = false;
  private forgetSession: () => void = () => {};
  private forgetRegions: () => void = () => {};
  private chartBtn: HTMLButtonElement | null = null;

  constructor(meta: WorkbookMeta, private goHome: () => void, private role: SpaceRole = "owner") {
    this.meta = meta;
    this.rpc = new Rpc(meta.id);
    this.tools = this.cellTools();
    this.looks = new TableLooks(this.rpc, () => this.model.tables, () => this.grid.invalidate());
    this.sheetHost.rpc = this.rpc;
    this.look = new ViewOptions({
      id: this.meta.id, grid: () => this.grid, root: () => this.root, sheet: () => this.active?.id ?? null,
      frozen: () => this.model.frozenColumns() + this.model.frozenRows() > 0,
      zoomed: () => { this.zoomEl.sync(); store(`alephgrid-zoom-${this.meta.id}`, String(this.grid.getZoom())); },
      notation: () => this.onSelection(this.grid.selection(), this.grid.active),
    });
    this.calculation = new CalculationControl({
      rpc: this.rpc, sheet: () => this.active?.index ?? null, sheetName: (i) => this.sheets.find((s) => s.index === i)?.name ?? "",
      locked: () => (readOnly(this.role) ? VIEW_ONLY : false),
      refresh: async () => { await this.refreshSheet(true); this.auditAgain(); void this.loadSheetCharts(); void this.loadSparklines(); },
      goTo: async (sheet, r, c) => { if (this.active?.index !== sheet && !await this.openSheet(sheet)) return; this.grid.select({ r, c }); this.grid.focus(); },
      focus: () => this.grid.focus(),
      marked: () => { this.fitStats(); this.showTab(); },
    });
    this.findBar = new FindBar({
      closed: () => this.grid.focus(),
      outline: (area) => this.grid.setScope(area && rangeOf(area)),
      rowsThere: () => this.rearranged,
      undoStep: () => this.undoLog.next(),
      undo: async (step) => {
        this.flipped = ++this.flips;
        this.flippedAt = nextTurn();
        try { await this.rpc.call("step_undo", { step }); await this.refreshSheet(true); } finally { this.flippedTo = this.flips; void this.afterUndo(); }
      },
    }, `alephgrid-replace-${meta.id}`);
    this.undoLog = new UndoLog(this.rpc, () => { this.showUndo(); this.findBar.undoKnown(); }, (step) => this.agents.words(step));
    this.agents = new AgentPanel({
      id: meta.id, rpc: this.rpc, right: this.right,
      space: () => this.meta.space,
      owner: () => !this.role || this.role === "owner",
      viewer: () => readOnly(this.role),
      connect: (o) => connectAgent(this.agents.button, this.meta.space, o),
      example: () => { const s = this.sheets.find((x) => x.tables?.length) ?? this.sheets[0]; return s ? `What stands out in ${s.tables?.[0]?.name ?? s.name}?` : `Make a budget in ${this.meta.name}`; },
      go: (s) => this.goToAgent(s),
      outline: (s, move) => this.outlineAgent(s, move),
      table: (name) => {
        const t = this.sheets.flatMap((s) => s.tables ?? []).find((x) => x.name === name);
        return t && { columns: t.columns.map((c) => ({ name: c.name, number: isNumericKind(c.kind) })), rows: t.total_rows, arranged: this.arranged().includes(name) };
      },
      flip: (step, redo) => this.flip(redo, step),
      marked: () => this.showAgentMarks(),
      chat: {
        examples: (writes) => this.askExamples(writes),
        look: () => { const r = this.active && this.grid.selection(); return { sheet: this.active?.name, ...(r ? { range: spanText(r) } : {}) }; },
        go: (sheet, range) => void this.goToAgent({ places: [{ sheet, range }], columns: [], danger: false, name: "Assistant" }),
        sheet: (name) => this.sheets.find((s) => s.name.toLowerCase() === name.toLowerCase())?.name,
      },
    });
    const onLoaded = () => {
      this.grid.invalidate();
      // Rows a change would delete are found among those that are loaded.
      const now = this.arranged().join("\n");
      if (now !== this.arrangedAs) { this.arrangedAs = now; this.agents.arranged(); }
      else if (this.agentShown?.gone) this.showAgentMarks();
      if (document.activeElement !== this.formulaInput) this.refreshFormulaValue();
      if (!this.here()) this.showCellNote(false);
      this.formatBarEl.sync?.();
      if (!this.hintEl.hidden) this.showHint();
    };
    this.model = new SheetModel(this.rpc, {
      loaded: onLoaded,
      error: (e) => toast(e.message, "error"),
      moved: () => void this.refreshSheet(),
      staleChanged: () => this.renderStale(),
      drafted: () => { this.renderRows(); this.showSource(); },
      tag: (table, column) => labelTag(labelOf(this.labels, table, column)?.label),
      canAddColumn: (area) => !this.columns.locked(area),
    });
    this.columns = new TableColumns({
      rpc: this.rpc, workbook: meta.id,
      viewer: () => readOnly(this.role),
      labels: { get: () => this.labels, set: (all) => { this.labels = all; this.showWidths(); this.grid.invalidate(); } },
      setView: (area, view) => this.setView(area, view),
      hide: (c) => this.hideLines("columns", c, 1, true),
      added: async (table, column) => {
        const before = this.grid.selection();
        await this.refreshSheet(true);
        // Not when the user selected something or began to type meanwhile (see setView).
        if (!sameRange(before, this.grid.selection()) || this.grid.editField()) return;
        const area = this.model.named(table);
        const i = area?.info.columns.findIndex((c) => c.name === column) ?? -1;
        if (area && i >= 0) this.grid.select({ r: this.grid.active.r, c: area.c0 + i });
        this.grid.focus();
      },
      back: () => this.back(),
      busy: (m) => this.busy(m),
      focus: () => this.grid.focus(),
      sheetLocked: () => !!this.active && !!this.locks.get(this.active.index)?.sheet,
      room: (area) => this.makeRoom(area, 1),
      colors: (area, column) => this.tools.tableColors(area, column),
    });
    this.views = new SavedViews({ rpc: this.rpc, setView: (area, view) => this.setView(area, view), openTable: async (name) => { await this.openTable(name); } });
    const model = this.model;
    const self = this;
    this.grid = new Grid(
      {
        frozen: () => model.frozenColumns(),
        frozenRows: () => model.frozenRows(),
        rowCount: () => model.rowCount(),
        columns: () => model.columns(),
        tables: () => model.gridTables(),
        picks: (r, c) => this.picks(r, c),
        locked: (r, c) => !!this.lockAt(r, c),
        problem: (r, c) => (model.at(c) ? undefined : this.ruleView.problem(r, c)),
        circled: () => this.circles,
        check: (r, c) => (model.at(c) ? undefined : this.checks?.title(r, c)),
        bar: (r, c) => (model.at(c) ? this.looks.bar(model.at(c)!, r, c) : !this.ruleView.hasScales ? undefined : this.ruleView.bar(r, c, () => model.cells.number(r, c))),
        ensure: (regions) => { model.ensure(regions); this.looks.ensure(regions); },
        cell: (r, c) => model.cell(r, c),
        style: (r, c) => (model.at(c) ? this.looks.style(model.at(c)!, r, c) : this.ruleStyle(r, c)),
        comment: (r, c) => this.commentCells.has(`${r}:${c}`),
        note: (r, c) => this.cellCard?.note(r, c),
        spark: (r, c) => this.sparklines.get(r, c),
        editText: (r, c) => (model.at(c) ? model.editText(r, c) : this.look.shown(model.editText(r, c), r, c)),
        rowTitle: (r) => this.recordTitle(r),
        rowIsNew: (r) => model.rowIsNew(r),
        base: (r, c) => self.baseOf(r, c),
        edge: (from, dr, dc) => model.edge(from, dr, dc),
        lastUsed: () => model.lastUsed(),
      },
      {
        selectionChanged: (range, active) => self.onSelection(range, active),
        selectable: (at) => self.selectable(at.r, at.c),
        follow: (at) => { const link = self.cellCard.link(at.r, at.c); if (link) self.cellCard.follow(link); return !!link; },
        referencePick: (range, phase) => {
          if (self.cellPick.point(range, phase)) return true;
          if (!self.pickReference(range, phase)) return false;
          if (phase !== "end") self.point.took(range, self.formulaField());
          return true;
        },
        beforeEdit: (cell, typed) => {
          const may = self.beforeEdit(cell, typed);
          if (may && typed === undefined && !self.known(cell.r, cell.c)) { void self.openWhenKnown(false); return false; }
          if (may) self.point.begin(typed !== undefined);
          return may;
        },
        editorKey: (e, input) => self.point.key(e, input),
        editorPressed: () => self.point.edit(),
        editing: (text) => {
          self.showProblem(null);
          if (text === null) { self.refreshFormulaValue(); self.showCellNote(false); } else { self.formulaInput.value = text; self.hideCellNote(); }
          self.updateReferenceHints();
        },
        doubleClick: (cell) => self.pivots.open(cell.r, cell.c),
        opensElse: (cell) => self.pivots.has(cell.r, cell.c),
        toggleCheck: (cell) => self.toggleCheck(cell),
        pick: (cell, box) => void self.pickValue(cell, box),
        addColumn: (c) => { const area = model.addsColumnTo(c); if (area) void self.columns.addDialog(area); },
        tooManyToClear: (n, limit) => self.refuse(`Nothing was cleared: that is ${formatCount(n)} cells, and at most ${formatCount(limit)} are cleared at once.`),
        commitEdits: (edits) => {
          try { return self.entry(self.commitEdits(self.claimed(edits.map((e) => (e.value?.trimStart().startsWith("=") ? { ...e, value: self.look.typed(e.value, e.r, e.c) } : e))))); }
          catch (x) { if (!self.active || !self.keepTyped(self.active.id, edits, (x as Error).message)) self.refuse((x as Error).message); return Promise.resolve(false); }
        },
        splitChanged: () => self.look.keep(),
        escaped: () => self.look.fullScreen(false),
        headerMenu: (c, x, y) => self.headerMenu(c, x, y),
        headerFilter: (c, x, y) => { const area = model.at(c); if (area) self.columns.filterByValues(area, c, x, y); },
        rowMenu: (r, x, y) => self.rowMenu(r, x, y),
        copy: (range) => self.copy(range),
        jump: (from, dr, dc) => self.jump(from, dr, dc),
        fillsTable: (source) => !self.noTableFill(source),
        dragFill: (source, target) => void self.dragFill(source, target),
        copyCancelled: () => { self.clip = null; },
        region: (at) => self.sheetRegion(at),
        again: () => self.aimNow(),
        began: ({ r, c }) => self.began(r, c),
        seen: (range, on) => self.seenAt(range, on),
        others: (range) => self.changedByOthers(range),
        copying: () => self.copying > 0,
        keeping: (text) => self.keepingKeys(text),
        notEntered: (entries, commands, why, pressed, held = false) => {
          // What is still given up is added to the same message.
          const given = this.given ?? {}, how = held ? GO_ON : "";
          this.given = held ? given : null;
          const text = entries.map((t) => t.trim().replace(/\s+/g, " ")).join(" "), id = self.active?.id;
          if (pressed && entries.length && id !== undefined) {
            // It is kept for the person to enter it, in the cell that they choose.
            const text = entries[0], reason = `Not saved: ${why![0].toLowerCase()}${why!.slice(1)}. The cell shows what is there now.${how}`;
            const { note } = given;
            if (!note) {
              self.keepDraft({ sheet: id, ...pressed }, text, text.length, reason, false, "moved");
              // In front of older ones: it says how to go on.
              given.note = self.refusedEntries.pop();
              if (given.note) self.refusedEntries.unshift(given.note);
              self.showRefused();
            } else {
              Object.assign(note, { shown: text, at: text.length, why: reason });
              self.showRefused();
            }
            if (entries.length === 1 && !commands) return;
          }
          const lost = text ? `“${text}” was not entered${commands ? ", and the command after it was not carried out" : ""}` : commands ? "The command after it was not carried out" : "The keys you pressed were not entered";
          // A press alone is nothing that is lost.
          if (why && !text && !commands && !pressed) toast(`${sentence(why)} Try again.`);
          else {
            const all = `${why ? `${sentence(why)} ${lost}.${pressed ? " The selected cell shows what is there now." : ""}` : `${text || !commands ? lost : "The command was not carried out"}: the rows or columns were still being moved.`}${how}`;
            if (given.toast?.isConnected) given.toast.querySelector(".toast-text")!.textContent = all;
            // It stays while what the person does is given up.
            else if (held || !given.toast) { toast(all, "error", held ? Infinity : 15_000); given.toast = document.querySelector<HTMLElement>(".toasts .toast"); }
            const { toast: shown } = given;
            if (!held && shown) window.setTimeout(() => shown.remove(), 30_000);
          }
        },
        paste: (at, text, html) => { const { aim } = self; return self.somewhere(() => self.paste(aim, at, text, html)); },
        columnResized: (c, w) => self.columnResized(c, w),
        rowResized: (r, h) => void self.resizeLines("rows", r, 1, h),
        autoFit: (c) => self.autoFitSheetColumn(c),
        afterDraw: () => { self.chartsLayer?.position(); self.imagesLayer?.position(); self.shapesLayer?.position(); self.slicersLayer?.position(); self.totals?.position(); self.outline?.place(); self.printing?.place(); self.checks?.place(); },
        undo: () => self.undo(false),
        redo: () => self.undo(true),
        command: (e) => self.commands.handle(e, "grid", (m) => toast(m)),
      },
    );
    this.grid.numbered = this.look.numbered;
    model.notation = (f, r, c) => this.look.shown(f, r, c);
    this.registerCommands();
    this.slicersLayer = new SlicersLayer({
      rpc: this.rpc,
      cellBox: (r, c) => this.grid.cellBox(r, c),
      zoom: () => this.grid.getZoom(),
      bodyOrigin: () => this.grid.bodyOrigin(),
      cellAt: (x, y) => this.grid.cellAtPoint(x, y),
      locked: () => readOnly(this.role),
      wheel: (e) => this.grid.host.querySelector(".grid-scroller")?.dispatchEvent(new WheelEvent("wheel", { deltaX: e.deltaX, deltaY: e.deltaY, deltaMode: e.deltaMode, shiftKey: e.shiftKey })),
      leave: () => this.grid.focus(),
      table: (name) => this.sheets.flatMap((s) => s.tables ?? []).find((t) => t.name === name),
      shown: (table, column, value) => { const area = this.model.named(table), col = area?.info.columns.find((c) => c.name === column); return area && col ? area.shown(value, col) : value; },
      filter: (table, view) => this.filterInPlace(table, view),
    });
    this.totals = new TotalRow({
      rpc: this.rpc,
      tables: () => model.tables,
      cellBox: (r, c) => this.grid.cellBox(r, c),
      bodyOrigin: () => this.grid.bodyOrigin(),
      frozen: () => model.frozenColumns(),
      show: (c) => this.grid.show({ r: this.grid.active.r, c }),
      locked: () => readOnly(this.role),
      save: (area, patch) => this.saveLook(area, patch),
      leave: () => this.grid.focus(),
    });
    model.decorate = (r, c, cell) => this.ruleView.decorate(r, c, cell);
    const floating: ImagesHost = {
      rpc: this.rpc,
      cellBox: (r, c) => this.grid.cellBox(r, c),
      zoom: () => this.grid.getZoom(),
      bodyOrigin: () => this.grid.bodyOrigin(),
      cellAt: (x, y) => this.grid.cellAtPoint(x, y),
      active: () => this.grid.active,
      show: (r, c) => this.grid.show({ r, c }),
      locked: () => readOnly(this.role),
      wheel: (e) => this.grid.host.querySelector(".grid-scroller")?.dispatchEvent(new WheelEvent("wheel", { deltaX: e.deltaX, deltaY: e.deltaY, deltaMode: e.deltaMode, shiftKey: e.shiftKey })),
      leave: () => this.grid.focus(),
    };
    this.imagesLayer = new SheetImagesLayer(floating);
    this.shapesLayer = new SheetShapesLayer(floating);
    this.chartsLayer = new SheetChartsLayer({
      cellBox: (r, c) => this.grid.cellBox(r, c),
      zoom: () => this.grid.getZoom(),
      bodyOrigin: () => this.grid.bodyOrigin(),
      cellAt: (x, y) => this.grid.cellAtPoint(x, y),
      clear: (x0, y0, x1, y1) => {
        const a = this.grid.cellAtPoint(x0, y0), b = this.grid.cellAtPoint(x1, y1);
        if (!a || !b) return true;
        for (let r = a.r; r <= b.r; r++) for (let c = a.c; c <= b.c; c++) if (r <= (this.model.at(c)?.lastRow ?? -1) || this.model.cells.cell(r, c)?.[0]) return false;
        return true;
      },
      values: (c) => readChart(this.rpc, c, this.active?.index),
      columns: async (name) => (this.model.named(name)?.info ?? (await this.rpc.call("schema")).find((t) => t.name === name))?.columns.map((x) => ({ name: x.name, numeric: isNumericKind(x.kind) })) ?? [],
      fills: (on) => { this.grid.host.inert = on; this.formulaInput.readOnly = on; },
      menu: (x, y) => this.chartMenu.open(x, y),
      keeps: () => this.chartKeeps(),
      save: async (sheet, charts) => { await this.rpc.call("set_sheet_charts", { sheet, charts }); },
      locked: () => readOnly(this.role),
      wheel: (e) => this.grid.host.querySelector(".grid-scroller")?.dispatchEvent(new WheelEvent("wheel", { deltaX: e.deltaX, deltaY: e.deltaY, deltaMode: e.deltaMode, shiftKey: e.shiftKey })),
      selected: (chart) => this.chartSelected(chart),
      edit: () => {
        this.chartPanel.open();
        // The panel takes room from the grid: keep the chart in view beside it.
        window.setTimeout(() => { const c = this.chartsLayer.selected; if (c) this.reveal({ r0: c.row, c0: c.column, ...this.chartsLayer.end(c) }); }, 60);
      },
      undo: (redo) => void this.undo(redo),
      leave: () => this.grid.focus(),
    });
    // Back on the cells, or in their formula: no chart is selected any more.
    for (const e of [this.grid.host, this.formulaInput]) e.addEventListener("focusin", () => this.chartsLayer.select(null), { capture: true });
    this.chartMenu = new ChartMenu({
      rpc: this.rpc, layer: this.chartsLayer,
      others: () => this.sheets.filter((s) => s.index !== this.active?.index).map((s) => ({ index: s.index, name: s.name })),
      sheet: () => this.active?.index,
      locked: () => readOnly(this.role),
      moved: (sheet) => void this.openMade(sheet),
    });
    this.chartPanel = new ChartPanel({
      right: this.right, layer: this.chartsLayer,
      refuses: (a) => { const t = this.model.over(a.column, a.column + a.columns - 1); return t ? `These columns belong to the table ${t.name}. Summarize it first, then chart the result.` : null; },
    });
    this.cellCard = new CellCard({
      rpc: this.rpc,
      sheet: () => this.activeSheet()?.index ?? null,
      at: () => this.grid.active,
      box: (r, c) => this.screenBox(r, c),
      text: (r, c) => this.model.cells.cell(r, c)?.[0] ?? "",
      sheets: () => this.sheets,
      prompt: (r, c) => { const v = this.model.at(c) ? undefined : this.ruleView.find(r, c, (x) => x.prompt); return v ? { title: v.prompt_title, text: v.prompt! } : null; },
      go: (place) => void this.goToPlace(place),
      canEdit: () => !readOnly(this.role),
      changed: () => this.refreshSheet(),
      took: (what) => toast(what === "link" ? "Link removed" : "Note deleted", "success", 5000, this.back()),
      repaint: () => this.grid.invalidate(),
      focus: () => this.grid.focus(),
    });
    this.gridWrap.append(this.cellCard.el);
    this.gridWrap.addEventListener("scroll", () => this.cellCard.follows(), { capture: true, passive: true });
    this.tracePanel = new TracePanel({
      rpc: this.rpc, right: this.right,
      here: () => { const s = this.activeSheet(); return s ? { sheet: s, row: this.grid.active.r, column: this.grid.active.c } : null; },
      sheets: () => this.sheets,
      go: (sheet, a) => this.goToArea(sheet, a),
      mark: (t) => { this.traced = t; this.showTrace(); },
      focus: () => this.grid.focus(),
    });
    this.addAuditTools();
    this.rulesPanel = new RulesPanel({
      rpc: this.rpc, right: this.right,
      place: () => {
        if (!this.active) return null;
        const area = this.here();
        if (area) { const col = area.column(this.grid.active.c); return col ? { sheet: this.active, table: area.name, column: col.name, kind: col.kind } : null; }
        return { sheet: this.active, area: this.ruleArea() };
      },
      columnProblem: (table, rule) => this.looks.problem(table, rule),
      columnKind: (table, column) => this.model.named(table)?.info.columns.find((c) => c.name === column)?.kind,
      sheets: () => this.sheets,
      select: (a) => { this.grid.select({ r: a.row, c: a.column }, { r: a.row + a.rows - 1, c: a.column + a.columns - 1 }); },
      changed: (rules, table) => { if (rules) { this.ruleView.set(rules); this.grid.invalidate(); void this.loadRuleState(); } else if (table) void this.loadTableSettings(); },
      focus: () => this.grid.focus(),
      owner: () => !this.role || this.role === "owner",
      locks: (sheet) => this.locks.get(sheet),
      back: () => this.back(),
      protect: (what) => void (what === "sheet" ? protectDialog(this.protectHost) : unprotectSheet(this.protectHost)),
      setLocks: async (sheet, locks) => { await this.rpc.call("set_sheet_locks", { sheet, locks }); await this.loadLocks(); },
    });
    this.pivots = new Pivots({
      rpc: this.rpc, right: this.right,
      sheets: () => this.sheets, sheet: () => this.activeSheet() ?? null,
      table: () => this.here()?.name ?? null,
      area: async () => {
        const s = this.grid.selection(), one = s.r0 === s.r1 && s.c0 === s.c1;
        const of = (one && await this.sheetRegion({ r: s.r0, c: s.c0 })) || s;
        return areaOf({ ...of, r1: Math.max(of.r0, Math.min(of.r1, (this.model.info?.rows ?? 1) - 1)) });
      },
      active: () => this.grid.active,
      canEdit: () => !readOnly(this.role),
      pick: (label) => this.pickText(label),
      layout: (sheet, row) => this.stamp(sheet.id, { row }),
      refuse: (m) => this.refuse(m),
      refresh: () => this.refreshSheet(),
      openSheet: async (index) => { await this.openMade(index); },
      openView: async (spec) => { const went = await this.openMade(spec.table), area = this.model.named(spec.table); if (went && area) await this.setView(area, spec); },
      view: (table) => { const v = this.sheets.flatMap((s) => s.tables ?? []).find((t) => t.name === table)?.view; return { sort: v?.sort ?? [], filters: v?.filters ?? [] }; },
      show: (a) => { const r = rangeOf(a); this.reveal(r); this.grid.select({ r: r.r0, c: r.c0 }, undefined, false); },
      leave: () => this.grid.focus(),
    });
    this.summarizePanel = new SummarizePanel({
      rpc: this.rpc, right: this.right,
      tables: () => { const now = this.table(); return now ? [now, ...this.model.tables.filter((t) => t !== now)] : []; },
      sheet: () => this.model.info,
      freeName: (name) => {
        const taken = new Set(this.sheets.map((s) => s.name.toLowerCase()));
        let free = name.slice(0, 31);
        for (let i = 2; taken.has(free.toLowerCase()); i++) free = `${name.slice(0, 27)} ${i}`;
        return free;
      },
      openSheet: async (sheet) => { await this.openMade(sheet.index); },
      refresh: () => this.refreshSheet(),
      show: (a) => { const r = rangeOf(a); this.reveal(r); this.grid.select({ r: r.r0, c: r.c0 }, { r: r.r1, c: r.c1 }, false); },
      format: (area, column) => codeOfFormat(area.presentation.formats[column]) ?? "",
      covered: (a) => {
        const t = this.model.over(a.column, a.column + a.columns - 1), chart = this.chartsLayer.rightOf(a);
        return t || chart !== null ? Math.max(t ? t.c1 + 3 : 0, chart ?? 0) : null;
      },
      chart: (a, title) => void this.insertChart(a, title),
      chartOf: (area, source, title) => this.insertTableChart(area, source, title),
      leave: () => this.grid.focus(),
    });
    this.outline = new OutlineStrips(this.gridWrap, {
      span: (axis, start, count) => this.grid.lineSpan(axis, start, count),
      origin: () => this.grid.bodyOrigin(),
      fold: (axis, g, collapsed) => void this.changeOutline(() => this.rpc.call("sheet_fold", { sheet: this.active!.index, axis, start: g.start, count: g.count, collapsed })),
      level: (axis, level) => void this.changeOutline(() => this.rpc.call("sheet_fold_level", { sheet: this.active!.index, axis, level })),
      name: (axis, line) => (axis === "rows" ? String(line + 1) : columnLetter(line)),
    });
    this.printing = new PrintTools({
      rpc: this.rpc,
      sheets: () => this.sheets,
      sheet: () => this.activeSheet() ?? null,
      tag: (table, column) => labelTag(labelOf(this.labels, table, column)?.label),
      chartValues: (c, sheet) => readChart(this.rpc, c, sheet),
      workbook: () => this.meta.name,
      viewer: () => readOnly(this.role),
      selection: () => this.grid.selection(),
      entire: () => this.grid.entire(),
      focus: () => this.grid.focus(),
      span: (axis, start, count) => this.grid.lineSpan(axis, start, count),
      box: (r, c) => this.grid.cellBox(r, c),
      origin: () => this.grid.bodyOrigin(),
      tint: (on) => this.grid.setTinted(on),
      back: () => this.back(),
    });
    this.commands.register(...this.printing.commands());
    this.gridWrap.append(this.outline.columns, this.outline.rows, this.grid.host, this.totals.el, this.imagesLayer.el, this.shapesLayer.el, this.slicersLayer.el, this.chartsLayer.el, this.printing.breaks.el, this.busyEl, this.keepingSaid, this.failureEl, this.findBar.el, this.overNotes = el("div", { class: "over-notes" }, this.refusedNote, this.elsewhere));
    this.root = this.render();
    for (const type of ["keydown", "pointerdown"]) this.root.addEventListener(type, () => { this.usedAt = Date.now(); }, true);
    this.titleEl.textContent = meta.name;
    this.rpc.onSaveState = () => this.renderStatus();
    this.rpc.onStatus = (s) => {
      const paused = this.rpc.isPaused && s !== "open";
      this.setStatus(paused ? "paused" : s);
      if (paused) void this.pause(); else this.endPause();
      if (s === "open") { this.failureEl.hidden = true; this.undoLog.refresh(); }
    };
    this.rpc.onEvent = (e) => this.onEvent(e);
    this.rpc.before = (params) => this.stillThere(params);
    this.rpc.mayChange = async () => {
      if (!features().accounts && localSecret()) this.restarted = (await api.me()).kind === "local_reader";
      return !this.restarted;
    };
    this.forgetSession = onLocalSession(() => { if (this.restarted || this.connection !== "open") this.rpc.renew(); });
    // The search box in the top bar shows this key, so it works wherever the focus is.
    document.addEventListener("keydown", this.searchKey);
    this.forgetRegions = regionKeys(() => [
      { el: this.toolbarEl }, { el: this.formulaBarEl!, focus: () => this.formulaInput.focus() },
      // It lies over the cells, so it comes before them.
      { el: this.findBar.el, focus: () => this.findBar.focus() }, { el: this.gridWrap, focus: () => this.grid.focus() },
      // It lies over the cells too, but comes after them: it is reached from them with one key.
      { el: this.refusedNote }, { el: this.tabsEl }, ...(this.right.openId ? [{ el: this.right.el }] : []),
    ]);
    this.rpc.onReconnect = async () => {
      this.renderStatus();
      window.dispatchEvent(new Event("alephgrid:reconnected"));
      await this.resync();
      this.agents.reconnected();
      if (this.restarting) {
        this.restarting = false;
        try {
          const s = await api.runtime(this.meta.id);
          toast(`Back, running with the ${profileLabel(s.allocation?.profile ?? s.profile)} profile.`, "success");
        } catch { /* the reconnect itself worked */ }
      }
    };
    this.rpc.onConnectFailed = () => this.checkFailure();
  }

  /** The Table the active cell is in. */
  private here(): TableArea | undefined {
    return this.model.at(this.grid.active.c);
  }

  /** The Table that table commands act on: the active cell's, else the sheet's first. */
  private table(): TableArea | undefined {
    return this.here() ?? this.model.tables[0];
  }

  private tableNames(): string[] {
    return this.sheets.flatMap((s) => s.tables ?? []).map((t) => t.name);
  }

  /** The top bar's theme button shows the current choice after the View menu changes it. */
  private syncThemeButton(): void {
    const next = themeButton();
    this.themeBtn?.replaceWith(next);
    this.themeBtn = next;
  }

  private connection: "connecting" | "open" | "closed" | "paused" = "connecting";

  private setStatus(s: "connecting" | "open" | "closed" | "paused"): void {
    this.connection = s;
    this.functions?.setConnection(s === "open" ? "open" : s === "paused" ? "paused" : "closed");
    this.statusDot.title = s === "open" ? "Connected" : s === "connecting" ? "Connecting…" : s === "paused" ? "Paused — resumes when you continue" : "Disconnected — retrying";
    this.renderStatus();
  }

  /** Connection and save state in words (U.11): "Saved" only once the server acknowledged every
   *  change this page sent, which it does after commit. */
  private renderStatus(): void {
    const s = this.connection;
    const { saveState: save, lost } = this.rpc, kept = lost ? `${lost} The others are` : "Your changes are";
    this.statusDot.className = `status-dot status-${s === "open" && this.restarted ? "closed" : s}`;
    const [text, tone, title] =
      save === "failed" || (lost && save === "saving") ? ["Not saved", "failed", lost]
      : save === "unsaved" ? this.restarted ? ["Not saved: open Alephgrid again", "unsaved", `${kept} kept in this window. Open Alephgrid again to save them.`]
        : ["Not saved yet: reconnecting", "unsaved", `${kept} kept and sent again when the connection is back.`]
      : s === "paused" ? ["Paused", "paused", this.statusDot.title]
      : s === "connecting" ? ["Connecting…", "connecting", this.statusDot.title]
      : this.restarted ? ["Open Alephgrid again to edit", "closed", RESTARTED]
      : s === "closed" ? ["Reconnecting…", "closed", this.statusDot.title]
      : save === "saving" ? ["Saving…", "saving", "Sending changes to the server."]
      : ["Saved", "saved", "Every change is saved on the server."];
    this.statusText.textContent = text;
    this.statusText.title = title;
    this.statusText.dataset.state = tone;
    // "Saved" says nothing to someone who changes nothing.
    this.statusText.toggleAttribute("hidden", tone === "saved" && readOnly(this.role));
    this.announceSave(tone, text, title);
  }

  private saveSaid = el("span", { class: "sr-only", role: "status", "data-testid": "save-announcer" });
  /** The state that was read out last, and one that is read out if it lasts. */
  private saveTold = "saved";
  private saveTimer = 0;

  /** Read the state of saving out when it changes. An ordinary save takes a moment and is not
   *  worth a word after each cell; one that takes longer, or cannot be made, is said, and so is
   *  its end. */
  private announceSave(tone: string, text: string, title: string): void {
    clearTimeout(this.saveTimer);
    const told = this.saveTold, waits = told === "unsaved" || told === "failed" || told === "closed" || told === "paused";
    // While the page tries to connect the state goes back and forth: nothing new.
    if (tone === told || tone === "connecting" || (tone === "closed" && told === "unsaved") || (tone === "saving" && waits)) return;
    const say = (words: string) => { this.saveTold = tone; this.saveSaid.textContent = words; };
    if (tone === "saved") say(told === "saving" ? "Saved" : told === "unsaved" ? "Connected again. Your changes are saved." : told === "failed" ? "Saved again" : "Connected again");
    else if (tone === "saving") this.saveTimer = window.setTimeout(() => say("Your last change is still being saved"), 1000);
    else if (tone === "closed") this.saveTimer = window.setTimeout(() => say(`${text.replace("…", "")}. ${title}`), 1000);
    else say(`${text}. ${title}`);
  }

  /**
   * The server closed this workbook's compute after a time without activity (7.16), and no change
   * waits to be sent (for one the page connects again by itself, see `Rpc.pause`): say what is
   * kept, and resume when the person continues.
   */
  private async pause(): Promise<void> {
    let status: RuntimeStatus | null = null;
    try { status = await api.runtime(this.meta.id); } catch { /* say it without the numbers */ }
    if (this.disposed || !this.rpc.isPaused || this.pauseShown) return;
    // Who is typing right now uses the workbook: it is opened again, and no message is in the way.
    if (this.typing() && Date.now() - this.usedAt < 60_000) { this.rpc.reconnectNow(); return; }
    // Nothing behind the message can be used, so nothing behind it looks as if it could.
    this.toolbarEl.toggleAttribute("inert", true);
    // But an entry that was left open stays as it is, with the keyboard: only the person knows
    // whether it is finished.
    const open = this.typing();
    if (!open) { this.formulaInput.value = ""; this.cellRef.textContent = ""; }
    const { signal } = this.pauseShown = new AbortController();
    const resume = (e?: Event) => {
      if (e instanceof KeyboardEvent && ["Shift", "Control", "Alt", "Meta"].includes(e.key)) return;
      this.pauseShown?.abort();
      void this.resume();
    };
    const unsaved = [this.rpc.lost, this.hasUnsaved() || this.typed() ? "Something you typed is not saved yet." : ""].filter(Boolean).join(" ");
    this.failureEl.replaceChildren(
      el("h2", {}, "This workbook is paused"),
      el("p", {}, pausedText(status, unsaved)),
      el("div", { class: "empty-actions" }, el("button", { class: "btn btn-primary", onclick: () => resume() }, "Open again")),
    );
    this.failureEl.hidden = false;
    if (!open) this.failureEl.querySelector("button")?.focus();
    for (const type of ["keydown", "pointerdown"]) this.root.addEventListener(type, resume, { capture: true, signal });
  }

  private async resume(): Promise<void> {
    // A change that is made meanwhile brings the page back before this does.
    const ready = await waitForCompute(this.meta.id, this.failureEl, () => this.goHome(), () => !this.disposed && this.rpc.isPaused);
    if (ready && !this.disposed) this.rpc.reconnectNow();
  }

  /** The page connects again, for the person or for a change that waits: what the message took away
   *  is back in the same step. */
  private endPause(): void {
    if (!this.pauseShown) return;
    this.pauseShown.abort();
    this.pauseShown = null;
    this.failureEl.hidden = true;
    this.toolbarEl.toggleAttribute("inert", false);
    // An entry that is open was left as it is, also the reason why it was refused.
    if (this.typing()) return;
    this.onSelection(this.grid.selection(), this.grid.active);
    // A dialog over the cells keeps the keyboard.
    if (!document.querySelector("[aria-modal=true]")) this.grid.focus();
  }

  private leaveDeleted(): void {
    if (this.disposed || this.rpc.isClosed) return;
    this.undoLog.stop();
    this.rpc.close();
    toast(`“${this.meta.name}” was moved to the trash. Restore it from Trash on the home screen.`, "error");
    this.goHome();
  }

  /** True (and the screen is left) when the workbook is no longer there. */
  private async goneToTrash(): Promise<boolean> {
    // While a deletion is under way the server may still answer "unavailable"; ask again
    // for a little while until it says either way.
    for (let attempt = 0; attempt < 10 && !this.disposed; attempt++) {
      try {
        await api.get(this.meta.id);
        return false;
      } catch (e) {
        if (isGone(e)) {
          this.leaveDeleted();
          return true;
        }
        if (!isRuntimeFailure(e)) return false;
      }
      await new Promise((r) => setTimeout(r, 200));
    }
    return false;
  }

  /** A reconnect failed: if the server refuses to open the workbook, say why. */
  private async checkFailure(): Promise<void> {
    try {
      await api.get(this.meta.id);
    } catch (e) {
      if (this.disposed) return;
      if (isGone(e)) { this.leaveDeleted(); return; }
      if (!isRuntimeFailure(e)) return;
      this.failureEl.replaceChildren(
        el("h2", {}, "This workbook can't be opened right now"),
        el("p", {}, (e as Error).message),
        el("button", { class: "btn btn-primary", onclick: () => { this.failureEl.hidden = true; this.rpc.reconnectNow(); } }, "Try again"),
      );
      this.failureEl.hidden = false;
    }
  }

  private showToolbar(): void {
    this.toolbarEl.classList.remove("toolbar-loading");
    this.toolbarEl.removeAttribute("aria-busy");
  }

  async start(): Promise<void> {
    try {
      await this.load();
    } finally {
      // Nothing to open, or opening failed: the toolbar is still the way in.
      this.showToolbar();
    }
  }

  private async load(): Promise<void> {
    try {
      const config = await api.config();
      this.allowSql = features().sql;
      // U.20: what the server has turned off is not shown at all.
      for (const e of this.sqlOnly) e.hidden = !this.allowSql;
      this.sheetCopyRows = config.sheet_copy_rows ?? this.sheetCopyRows;
      this.maxMessageBytes = config.max_message_bytes ?? this.maxMessageBytes;
      this.maxEditCells = config.max_edit_cells ?? this.maxEditCells;
    } catch { /* keep default */ }
    const z = Number(stored(`alephgrid-zoom-${this.meta.id}`)); if (z && z !== 1) requestAnimationFrame(() => { this.grid.setZoom(z); this.zoomEl.sync(); });
    try {
      await this.rpc.connect();
    } catch (e) {
      // Never connected: stop retrying (the caller shows what went wrong). The upgrade's
      // HTTP status is not visible to scripts, so ask the REST API why.
      this.undoLog.stop();
    this.rpc.close();
      await api.get(this.meta.id);
      throw e;
    }
    try {
      await this.loadItems();
    } catch (e) {
      // Deleted while connecting (before its event could reach this session)?
      if (await this.goneToTrash()) return;
      throw e;
    }
    void this.agents.start();
    const params = new URLSearchParams(location.search);
    const demo = Number(params.get("demo"));
    // U.03b: "New workbook" in the hub opens straight into a blank sheet (?start=sheet).
    // `start=data` also opens Get data over it, on the source named by `source`.
    const door = params.get("start") === "data";
    const blank = door || params.get("start") === "sheet";
    // A mention in Review opens its cell: `on` is the sheet, by its place.
    const cell = params.get("cell"), place = cell && parseAddress(cell);
    if (demo > 0 || blank || place) history.replaceState(null, "", location.pathname);
    this.calculation.soon();
    // "New window" names the sheet it opens on.
    const asked = Number(params.get("sheet") ?? NaN);
    if (this.sheets.length) await this.openSheet((this.sheets.find((s) => s.id === asked) ?? (place ? this.sheets.find((s) => s.index === Number(params.get("on"))) : undefined) ?? this.sheets[0]).index);
    else if (demo > 0) await this.createDemo(demo, params.has("summary"));
    else if (blank) await this.createSheet();
    else this.renderEmpty();
    this.sayRestored();
    if (place && !this.disposed && this.active) { await this.goToTarget({ ...place, sheet: null }); if (params.has("comments")) this.openComments(); }
    if (door && !this.disposed) { this.getData(undefined, params.get("source") ?? undefined, true); return; }
    // Opened to be used, not only to put data in.
    keepWorkbook(this.meta.id);
    // Start on the grid, unless the user has already moved focus while it was loading.
    const focused = document.activeElement;
    if (!focused || focused === document.body) this.grid.focus();
  }

  /** This page was opened by restoring a version from the page of that version. */
  private sayRestored(): void {
    try {
      const [id, name] = JSON.parse(sessionStorage.getItem(RESTORED) ?? "[]") as string[];
      if (!id) return;
      sessionStorage.removeItem(RESTORED);
      if (id === this.meta.id && name) this.toldRestored(name);
    } catch { /* nothing to say */ }
  }

  /** Changes the server has not acknowledged yet (they would be lost by leaving, U.02). */
  hasUnsaved(): boolean {
    const st = this.rpc.saveState;
    return st === "unsaved" || st === "saving" || this.leaving();
  }

  /** Another page is asked for: what is typed is saved first. False when it was refused; true too
   *  when no answer comes in `wait` milliseconds (see `hasUnsaved`). */
  async leave(wait = 1000): Promise<boolean> {
    if (this.disposed || this.rpc.isClosed) return true;
    return this.leaveTyped() && Promise.race([this.saved(), new Promise<boolean>((ok) => window.setTimeout(ok, wait, true))]);
  }

  /** An entry that was refused waits for a correction: whether to leave without it. */
  async givesUp(): Promise<boolean> {
    if (!this.disposed && this.grid.keeping && !await confirmDialog("Leave without this entry?",
      `${this.grid.keptText ? `“${this.grid.keptText}” is` : "The keys you pressed are"} not entered yet: rows or columns are still being moved. It is lost when you leave.`, "Leave anyway")) return false;
    const e = this.disposed || this.rpc.isClosed ? undefined : this.refusedEntries[0] ?? this.asking()?.about;
    return !e || confirmDialog("Leave without this entry?", `“${e.shown}” in ${this.addressOf(e)} was not saved. It is lost when you leave.`, "Leave anyway");
  }

  /** Whether something is typed that was not sent, or was refused and waits. */
  typed(): boolean { return this.grid.changed || this.grid.keeping || !!this.barEdit || !!this.refusedEntries.length || !!this.asking()?.about; }

  /** Changes are on their way to a server that answers. */
  saving(): boolean { return this.rpc.saveState === "saving" || (this.leaving() && this.rpc.saveState !== "unsaved"); }

  /** What was typed is checked before it is sent. */
  private leaving(): boolean { return !!this.entries.size && !this.rpc.isClosed; }

  /** Another page is on its way: the keys pressed in the meantime are for no cell here. Those that
   *  wait for rows already do so until the person stays, or are given up with the page. */
  goingAway(work: () => Promise<boolean>): Promise<boolean> {
    return this.grid.holdKeys(async () => {
      const went = await this.whileAway({ label: "Saving…", why: "you stayed on this page", page: true }, work);
      if (went) this.grid.stopWaiting();
      return went;
    });
  }

  /** Leave the screen: close the socket, drop pending replies, stop timers and listeners. */
  dispose(): void {
    this.disposed = true;
    for (const type of PRESSES) this.root.ownerDocument.removeEventListener(type, this.takeAim, true);
    this.root.ownerDocument.removeEventListener("menuruns", this.menuRuns);
    this.root.ownerDocument.removeEventListener("keydown", this.keyOnTab, true);
    this.root.ownerDocument.removeEventListener("keydown", this.keyOnTool, true);
    for (const type of ["mousedown", "click"] as const) this.root.ownerDocument.removeEventListener(type, this.pressWaits, true);
    this.root.ownerDocument.removeEventListener("click", this.toolClicked);
    this.root.ownerDocument.removeEventListener("carriedout", this.commandDone);
    this.look.keep(); this.look.dispose(); this.calculation.dispose();
    this.closeGetData?.();
    this.agents.dispose();
    void dropUnused(this.meta.id);
    this.functions?.close();
    this.closeFormulaHelp?.();
    this.disposeFunctionCompletion?.();
    this.sql?.close();
    this.analysis?.close();
    this.closePresentation?.();
    this.closeNames?.();
    this.closeDashboards?.();
    this.closeTools?.();
    closeMenu();
    closeFilterPopup();
    clearTimeout(this.functionsTimer);
    this.undoLog.stop();
    this.rpc.close();
    clearTimeout(this.statsTimer);
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    this.model.open(null);
    this.grid.dispose();
    this.toolbarFit?.dispose();
    this.imagesLayer?.dispose();
    this.shapesLayer?.dispose();
    this.looks.dispose();
    this.totals?.dispose();
    this.widthObserver?.disconnect();
    this.tabsObserver?.disconnect();
    this.notesObserver?.disconnect();
    document.documentElement.style.removeProperty("--over-notes");
    unwatch(this.tabsEl);
    this.forgetSession();
    document.removeEventListener("keydown", this.searchKey);
    this.forgetRegions();
    clearTimeout(this.saveTimer);
    this.printing.dispose();
    this.root.remove();
  }

  /** setTimeout that is cancelled by dispose(). */
  private later(fn: () => void, ms: number): void {
    const t = window.setTimeout(() => {
      this.timers.delete(t);
      if (!this.disposed) fn();
    }, ms);
    this.timers.add(t);
  }

  // ---------------------------------------------------------------- formula auditing

  /** Where a cell is in the window, or null when it is out of view. */
  private screenBox(r: number, c: number): { left: number; top: number; right: number; bottom: number } | null {
    const wrap = this.gridWrap.getBoundingClientRect(), host = (this.gridWrap.querySelector(".grid-host") ?? this.gridWrap).getBoundingClientRect(), b = this.grid.cellBox(r, c);
    const box = { left: host.left + b.x, top: host.top + b.y, right: host.left + b.x + b.w, bottom: host.top + b.y + b.h };
    return box.bottom < wrap.top + 24 || box.top > wrap.bottom || box.right < wrap.left || box.left > wrap.right ? null : box;
  }

  private async goToArea(sheet: number, a: CellArea): Promise<void> {
    if (this.active?.index !== sheet && !await this.chooseSheet(sheet)) return;
    this.grid.select({ r: a.row, c: a.column }, { r: a.row + a.rows - 1, c: a.column + a.columns - 1 });
    this.grid.focus();
  }

  private addAuditTools(): void {
    const { rpc, right } = this, focus = () => this.grid.focus();
    const go = (sheet: number, a: CellArea) => this.goToArea(sheet, a);
    this.evaluatePanel = new EvaluatePanel({
      rpc, right, focus, sheets: () => this.sheets,
      here: () => { const s = this.activeSheet(); return s ? { sheet: s, row: this.grid.active.r, column: this.grid.active.c } : null; },
    });
    this.watchPanel = new WatchPanel({
      rpc, right, focus, go, workbook: this.meta.id, sheets: () => this.sheets,
      selected: () => {
        const sheet = this.activeSheet(), s = this.grid.selection();
        if (!sheet) return "Open a sheet first.";
        return this.model.over(s.c0, s.c1) ? "Only ordinary cells can be watched, not the records of a Table." : { sheet, area: areaOf(s) };
      },
    });
    this.specialPanel = new SpecialPanel({
      rpc, right, focus,
      sheet: () => this.activeSheet() ?? null,
      active: () => this.grid.active,
      selected: () => areaOf(this.grid.selection()),
      select: (a) => this.grid.select({ r: a.row, c: a.column }, { r: a.row + a.rows - 1, c: a.column + a.columns - 1 }),
      mark: (areas) => this.grid.setFound(areas.map(rangeOf)),
      canEdit: () => !readOnly(this.role),
      most: () => this.maxEditCells,
      write: (edits) => this.commitEdits(edits),
    });
    this.checks = new FormulaChecks({
      rpc, right, focus, go, workbook: this.meta.id,
      sheet: () => this.activeSheet() ?? null,
      at: () => this.grid.active,
      box: (r, c) => (this.grid.editField() ? null : this.screenBox(r, c)),
      canEdit: () => !readOnly(this.role),
      write: (r, c, value) => this.commitEdits([{ r, c, value }]),
      evaluate: () => this.evaluatePanel.open(),
      trace: () => this.tracePanel.open(),
      repaint: () => this.grid.invalidate(),
    });
    this.gridWrap.append(this.checks.button, this.checks.card);
  }

  /** Cells changed: what the auditing tools show may be old. */
  private auditAgain(): void {
    void this.tracePanel?.refresh();
    this.evaluatePanel?.refresh();
    void this.watchPanel?.refresh();
    this.specialPanel?.drop();
    this.checks?.soon();
    this.flash.drop();
    this.checkDataTables();
  }

  private audit(what: "evaluate" | "checks" | "marks" | "watch" | "special"): void {
    if (what === "evaluate") this.evaluatePanel.open();
    else if (what === "checks") this.checks.openList();
    else if (what === "marks") this.checks.toggle();
    else if (what === "watch") this.watchPanel.open();
    else this.specialPanel.open();
  }

  // ---------------------------------------------------------------- layout

  private render(): HTMLElement {
    this.titleEl.addEventListener("click", () => this.renameWorkbook());
    this.tabsEl.addEventListener("keydown", (e) => {
      if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey) || e.key === "ArrowDown") {
        const at = [...this.tabsEl.querySelectorAll('[role="tab"]')].indexOf(document.activeElement!);
        if (at < 0) return;
        e.preventDefault();
        this.openTabMenu(this.sheets[at], this.tabsEl.querySelectorAll<HTMLElement>('[role="tab"]')[at]);
        return;
      }
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight" && e.key !== "Home" && e.key !== "End") return;
      const tabs = [...this.tabsEl.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
      const i = tabs.indexOf(document.activeElement as HTMLButtonElement);
      if (i < 0 || !tabs.length) return;
      e.preventDefault();
      const next = e.key === "Home" ? 0 : e.key === "End" ? tabs.length - 1
        : (i + (e.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
      tabs[next].focus();
      // The arrows go from tab to tab: the focus stays in the row. Enter opens one and leaves it.
      this.pressSheet(this.sheets[next], false);
    });
    const disposers = [this.formulaInput, this.grid.cellInput].map((input) => functionCompletion(input, this.rpc, () => this.formulaCell() ? "formula" : "sql", {
      all: () => this.sheets.flatMap((s) => s.tables ?? []),
      elsewhere: () => !!this.formulaOrigin && this.formulaOrigin.index !== this.active?.index,
      own: () => {
        const { r, c } = this.formulaOrigin ?? this.grid.active;
        if (this.formulaOrigin && this.formulaOrigin.index !== this.active?.index) return null;
        const area = this.model.at(c) ?? (this.model.computes(r, c) ? this.model.at(c - 1) : undefined);
        return this.sheets.flatMap((s) => s.tables ?? []).find((t) => t.name === area?.name) ?? null;
      },
    }));
    this.disposeFunctionCompletion = () => { for (const f of disposers) f(); };
    this.formulaInput.addEventListener("mousedown", () => this.point.edit());
    this.formulaInput.addEventListener("keydown", (e) => {
      if (this.takesReferences() && this.point.key(e, this.formulaInput)) return;
      if (e.key === "F4" && this.formulaCell() && !e.isComposing) { e.preventDefault(); applyReferenceLock(this.formulaInput); }
      if (isLineBreak(e)) { e.preventDefault(); insertLineBreak(this.formulaInput); return; }
      // While a word is composed, its keys are for the word.
      if (e.isComposing) return;
      if (e.key === "Enter") { e.preventDefault(); this.commitFormulaBar(e.shiftKey ? -1 : 1, 0); }
      if (e.key === "Escape") { this.cancelFormulaBar(); }
      // As in the cell: Tab saves and goes on. With nothing typed it leaves the bar as any field.
      if (e.key === "Tab" && this.barEdit) { e.preventDefault(); this.commitFormulaBar(0, e.shiftKey ? -1 : 1); }
    });
    for (const input of [this.formulaInput, this.grid.cellInput]) input.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "u") { e.preventDefault(); this.formulaBarEl?.toggle(); }
    });
    // An empty cell starts a new formula: its arrows pick cells.
    this.formulaInput.addEventListener("focus", () => {
      const { r, c } = this.grid.active;
      if (this.active && !this.formulaOrigin && !this.barEdit && !this.grid.editField() && !this.known(r, c)) { void this.openWhenKnown(true); return; }
      // The bar may not have heard yet that the cell was cleared or filled just now.
      if (this.active && !this.formulaOrigin && !this.barEdit && !this.grid.editField() && this.formulaInput.value !== this.barText(r, c)) this.refreshFormulaValue();
      this.markFormulaOrigin(); this.point.begin(!this.formulaInput.value); });
    this.formulaInput.addEventListener("input", () => { this.showProblem(null); this.hideCellNote(); this.markFormulaOrigin(); this.markBarEdit(); this.updateReferenceHints(); });
    this.formulaInput.addEventListener("focus", () => this.updateReferenceHints());
    this.formulaInput.addEventListener("blur", () => {
      // Another window came in front: the edit goes on when this one is back.
      if (document.activeElement === this.formulaInput || this.disposed) return;
      // So does one with a dialog over it: the bar has the focus again when that closes.
      if (this.barEdit && document.querySelector("[aria-modal=true]")) return;
      this.referencePickState = null;
      if (this.barEdit) { this.commitFormulaBar(); return; }
      // Leaving the formula bar while another sheet is shown for picking returns to the edit's sheet.
      const origin = this.formulaOrigin;
      this.formulaOrigin = null;
      this.updateReferenceHints();
      if (origin && this.active && this.active.index !== origin.index) this.returnToOrigin(origin);
    });
    const act = this.act;
    const anchor = (e: MouseEvent) => e.currentTarget as HTMLElement;

    this.tableButtons = [
      tool("filter", "Filter", act.filter, { title: "Filter rows by their values" }),
      tool("columnPlus", "Add column", act.addColumn, { text: "Add column", optional: true, title: "Add a column, or a formula column, to the table" }),
      tool("sigma", "Summarize", act.summarize, { text: "Summarize", optional: true, title: "Group the table's rows and add them up" }),
    ];
    this.tableGroup.append(this.tableChip, ...this.tableButtons.slice(1));
    this.undoButtons = [
      tool("undo", "Undo", () => this.undo(false), { title: "Undo (⌘Z)" }),
      tool("redo", "Redo", () => this.undo(true), { title: "Redo (⇧⌘Z)" }),
    ];

    // Disabled items say why (U.04a).
    const noSheet = () => !this.active && "Open a sheet first";
    const noTable = () => !this.table() && NO_TABLE;
    const viewer = () => readOnly(this.role) && VIEW_ONLY;
    const locked = (here = false) => { const area = here ? this.here() : this.table(); return area ? this.columns.locked(area) : !here && NO_TABLE; };
    const inTable = () => !!this.here() && "Not for table rows";
    // Whole rows and columns are inserted and deleted in a Table too, single cells are not.
    // The cells of a table's rows go with their rows.
    const tableCells = () => { const s = this.grid.selection(); return !this.grid.entire() && !!this.model.over(s.c0, s.c1); };
    const sqlOff = !this.allowSql && "SQL is off on this server";
    const menus: [string, () => MenuItem[]][] = [
      ["File", () => [
        { label: "New sheet", icon: "sheet", action: () => this.createSheet() },
        { label: "New from template…", action: () => this.newFromTemplate() },
        { label: "Get data…", icon: "upload", hint: "Files and databases", action: act.getData },
        "sep",
        { label: "Save a version…", action: () => void saveVersion(this.meta.id) },
        { label: "Versions", action: () => this.showVersions() },
        { label: "Save as template…", action: () => void saveTemplate(this.meta.id, this.meta.name) },
        "sep",
        submenu("Export", this.exportItems(), { icon: "export", disabled: noSheet() }),
        ...this.printing.fileItems(),
        "sep",
        { label: "Rename workbook…", icon: "pencil", action: () => this.renameWorkbook() },
        { label: "All workbooks", action: () => this.goHome() },
      ]],
      ["Edit", () => [
        { label: this.undoLog.name(false), icon: "undo", hint: "⌘Z", disabled: noSheet() || this.undoLog.empty(false), action: () => this.undo(false) },
        { label: this.undoLog.name(true), icon: "redo", hint: "⇧⌘Z", disabled: noSheet() || this.undoLog.empty(true), action: () => this.undo(true) },
        "sep",
        { label: "Cut", hint: "⌘X", disabled: noSheet() || inTable() || viewer(), action: () => void this.cut() },
        { label: "Copy", hint: "⌘C", disabled: noSheet(), action: () => this.copy(this.grid.selection()) },
        { ...this.pasteItem(this.grid.selection()), disabled: noSheet() || viewer() },
        { label: "Paste values", hint: "⇧⌘V", disabled: noSheet() || inTable() || viewer(), action: () => this.commands.run("edit.pasteValues") },
        { label: "Paste special…", hint: "⌥⌘V", disabled: noSheet() || inTable() || viewer(), action: () => this.pasteSpecialDialog() },
        "sep",
        { label: tableCells() ? "Insert table rows above" : "Insert cells…", hint: "⇧⌘=", disabled: noSheet() || viewer(), action: () => this.tools.shift("insert") },
        { label: tableCells() ? "Delete table rows" : "Delete cells…", hint: "⌘-", disabled: noSheet() || viewer(), action: () => this.tools.shift("delete") },
        { label: "Clear contents", hint: "Delete", disabled: noSheet() || viewer() || locked(true), action: () => this.grid.clearSelection() },
        "sep",
        { label: "Find…", icon: "search", hint: "⌘F", disabled: noSheet(), action: act.find },
        { label: "Find and replace…", hint: "⇧⌘H", disabled: noSheet() || viewer(), action: act.findReplace },
        { label: "Go to…", hint: "⌘G", disabled: noSheet(), action: act.goTo },
        { label: "Go to special…", hint: "Blanks, formulas, errors", disabled: noSheet(), action: () => this.audit("special") },
        { label: "Select all", hint: "⌘A", disabled: noSheet(), action: () => void this.grid.contextSelectAll() },
      ]],
      ["View", () => [
        submenu("Zoom", [
          { label: "Zoom in", hint: `${Math.round(this.grid.getZoom() * 100)}%`, disabled: this.grid.getZoom() >= 2 && "Already at 200%", action: () => this.setZoom(this.grid.getZoom() + 0.1) },
          { label: "Zoom out", disabled: this.grid.getZoom() <= 0.5 && "Already at 50%", action: () => this.setZoom(this.grid.getZoom() - 0.1) },
          { label: "Actual size (100%)", action: () => this.setZoom(1) },
          ...this.look.zoomItems(noSheet()),
        ], { hint: `${Math.round(this.grid.getZoom() * 100)}%` }),
        this.look.fullItem(),
        "sep",
        { label: "Show formulas", hint: "⌃`", toggle: true, checked: this.model.showsFormulas, disabled: noSheet(), action: () => this.toggleFormulas() },
        { label: "Gridlines", toggle: true, checked: this.shows.gridlines, disabled: noSheet() || viewer(), action: () => void this.toggleShows("gridlines") },
        { label: "Row and column headings", toggle: true, checked: this.shows.headings, disabled: noSheet() || viewer(), action: () => void this.toggleShows("headings") },
        this.printing.viewItem(),
        "sep",
        submenu("Freeze", this.freezeItems(), { disabled: noSheet() || viewer() }),
        submenu("Split", this.look.splitItems(noSheet())),
        ...this.look.windowItems(),
        "sep",
        { label: "Saved views", disabled: noTable(), action: () => { const area = this.table(); if (area) void this.views.menu(area, this.menuAnchor); } },
        { label: "Show comments", icon: "comment", disabled: noSheet(), action: () => this.openComments() },
        { label: "Explorer", toggle: true, checked: this.explorerOpen, action: () => this.toggleExplorer() },
        submenu("Theme", THEME_CHOICES.map((t): MenuItem => ({ label: t.label, checked: themePreference() === t.value, action: () => { setTheme(t.value); this.syncThemeButton(); } }))),
      ]],
      ["Insert", () => [
        { label: "Chart", icon: "chart", hint: "Of the selected cells", disabled: noSheet() || (!this.chartable() && CHART_NEEDS), action: act.chart },
        { label: "Pivot table…", icon: "pivot", disabled: noSheet() || viewer(), action: () => void this.pivots.create() },
        { label: "Sparklines…", hint: "Small charts in cells", disabled: noSheet() || inTable() || viewer(), action: () => void this.editSparkline() },
        { label: "Slicer…", hint: "Filter a table by clicking", disabled: noTable() || viewer(), action: () => void this.insertSlicer() },
        "sep",
        { label: "Link…", hint: "⌘K", disabled: noSheet() || inTable() || viewer(), action: () => void this.cellCard.editLink() },
        { label: "Comment…", icon: "comment", disabled: noSheet() || (!canComment(this.role) && VIEW_ONLY), action: () => void this.addComment(this.grid.active.r, this.grid.active.c) },
        { label: "Note…", hint: "Short text on a cell", disabled: noSheet() || viewer(), action: () => void this.cellCard.editNote() },
        { label: "Checkbox", disabled: noSheet() || inTable() || viewer(), action: () => void this.checkboxes(true) },
        ...(!inTable() && !noSheet() && this.ruleView.find(this.grid.active.r, this.grid.active.c, (v) => v.kind === "checkbox") ? [{ label: "Remove checkboxes", disabled: viewer(), action: () => void this.checkboxes(false) }] : []),
        "sep",
        submenu("Picture", [
          { label: "Picture over the cells…", disabled: noSheet() || viewer(), action: () => this.insertImage(false) },
          { label: "Picture in the cell…", disabled: noSheet() || inTable() || viewer(), action: () => this.insertImage(true) },
        ]),
        submenu("Shape", [...this.shapeItems(), "sep", { label: "Icon…", action: () => this.insertShape("icon") }], { disabled: noSheet() || viewer() }),
        { label: "Symbol…", hint: "€ → ± α é", disabled: noSheet() || viewer(), action: () => void this.insertSymbol() },
        "sep",
        submenu("Rows and columns", this.insertItems(), { disabled: noSheet() || viewer() || (!!this.here() && "Not for table rows") }),
        { label: "Column in the table…", icon: "columnPlus", disabled: locked(), action: act.addColumn },
        { label: "Table…", icon: "table", hint: "From the selected cells", disabled: noSheet() || inTable() || viewer(), action: () => void this.rangeToTable() },
        { label: "Table from SQL query…", icon: "database", disabled: sqlOff, action: act.sql },
        submenu("Page break", this.printing.breakItems("rows", "columns")),
        "sep",
        { label: "New sheet", icon: "sheet", action: () => this.createSheet() },
        { label: SAMPLE_LABEL, icon: "plane", hint: SAMPLE_ABOUT, action: () => this.createDemo() },
      ]],
      ["Format", () => [
        { label: "Format cells…", hint: "⌘1", disabled: noSheet() || viewer(), action: () => this.formatCells() },
        { label: "Cell styles…", disabled: noSheet() || inTable() || viewer(), action: () => this.cellStyles() },
        { label: "Conditional formatting…", disabled: noSheet() || viewer(), action: () => this.commands.run("format.rules") },
        "sep",
        { label: "Bold", icon: "bold", hint: "⌘B", action: () => this.commands.run("format.bold") },
        { label: "Italic", icon: "italic", hint: "⌘I", action: () => this.commands.run("format.italic") },
        { label: "Underline", icon: "underline", hint: "⌘U", action: () => this.commands.run("format.underline") },
        { label: "Strikethrough", icon: "strike", action: () => this.commands.run("format.strike") },
        "sep",
        submenu("Number", [
          { label: "Number: 1,234.56", action: () => void this.applyStyle({ num_fmt: "#,##0.00" }) },
          { label: "Percent: 12.35%", action: () => void this.applyStyle({ num_fmt: "0.00%" }) },
          { label: "Currency: $1,234.56", action: () => void this.applyStyle({ num_fmt: "$#,##0.00" }) },
          { label: "Date: 2026-11-01", action: () => void this.applyStyle({ num_fmt: "yyyy-mm-dd" }) },
          { label: "General number format", action: () => void this.applyStyle({ num_fmt: "" }) },
        ]),
        submenu("Merge", [
          { label: "Merge cells", icon: "merge", action: () => void this.mergeCells("merge") },
          { label: "Merge and center", action: () => void this.mergeCells("center") },
          { label: "Merge each row", action: () => void this.mergeCells("across") },
          { label: "Unmerge cells", action: () => void this.mergeCells("unmerge") },
        ], { disabled: inTable() }),
        submenu("Rows", this.lineItems("rows"), { disabled: noSheet() }),
        submenu("Columns", this.lineItems("columns"), { disabled: noSheet() }),
        "sep",
        { label: "Column formats…", hint: "Of a table", disabled: noTable() || viewer(), action: act.formatTable },
        { label: "Format as table…", icon: "table", hint: "The selected cells", disabled: noSheet() || inTable() || viewer(), action: () => void this.rangeToTable() },
        "sep",
        { label: "Format painter", icon: "brush", hint: "Copy a format", disabled: noSheet() || viewer(), action: () => this.painter.start() },
        { label: "Clear formatting", icon: "clearFormat", action: () => void this.applyStyle(null) },
      ]],
      ["Sheet", () => [
        { label: "New sheet", icon: "plus", action: () => this.createSheet() },
        ...(this.activeSheet() ? ["sep" as const, ...this.sheetItems(this.activeSheet()!)] : []),
        "sep",
        { label: "Protect workbook…", hint: "Its sheets", disabled: this.role !== "owner" && "Owners only", action: () => void protectWorkbook(this.protectHost) },
      ]],
      ["Formulas", () => [
        { label: "Function help", icon: "help", hint: "⇧F3", action: act.formulaHelp },
        submenu("AutoSum", this.tools.sumItems(), { icon: "sigma", disabled: noSheet() || inTable() || viewer() }),
        { label: "Named ranges…", icon: "tag", disabled: noSheet(), action: act.names },
        { label: "Custom functions", icon: "fx", action: act.functions },
        "sep",
        { label: "Trace cells", hint: "Cells it uses, cells that use it", disabled: noSheet(), action: () => this.tracePanel.open() },
        { label: "Evaluate formula", hint: "Step by step", disabled: noSheet(), action: () => this.audit("evaluate") },
        { label: "Watch cells", hint: "Keep values in view", disabled: noSheet(), action: () => this.audit("watch") },
        { label: "Possible mistakes", disabled: noSheet(), action: () => this.audit("checks") },
        { label: "Mark possible mistakes", toggle: true, checked: this.checks.marking, disabled: noSheet(), action: () => this.audit("marks") },
        "sep",
        ...this.calculation.menuItems(noSheet()),
        this.look.notationItem(),
      ]],
      ["Data", () => [
        { label: "Get data…", icon: "upload", hint: "Files and databases", action: act.getData },
        { label: "Connected tables", action: act.sources },
        { label: "Refresh all", hint: "Sources, results and pivots", disabled: viewer(), action: () => void this.tools.refreshAll() },
        "sep",
        { label: "Sort…", icon: "sort", hint: "By one or more columns", disabled: noSheet() || viewer(), action: () => void this.sortLevels() },
        { label: "Clear sort", disabled: noTable() || (!this.table()?.info.view.sort.length && "No sort is set") || viewer(),
          action: () => { const area = this.table(); if (area) void this.setView(area, { sort: [], filters: area.info.view.filters }); } },
        { label: "Filter…", icon: "filter", disabled: noSheet() || viewer(), action: act.filter },
        { label: "Advanced filter…", hint: "Conditions in cells", disabled: noSheet() || inTable() || viewer(), action: () => this.dataTool("filter") },
        { label: "Clear filter", disabled: noSheet() || (!this.isFiltered() && "No filter is set") || viewer(), action: () => void this.clearFilter() },
        "sep",
        { label: "Data validation…", hint: "Lists and limits", disabled: noSheet() || viewer(), action: () => this.commands.run("data.rules") },
        this.circles ? { label: "Clear circles", action: () => void this.circleInvalid(false) } : { label: "Circle values that are not allowed", disabled: noSheet(), action: () => void this.circleInvalid(true) },
        { label: "Remove duplicates…", disabled: noSheet() || viewer(), action: () => this.commands.run("data.repeats") },
        { label: "Split text to columns…", disabled: noSheet() || viewer(), action: () => this.commands.run("data.split") },
        { label: "Flash fill", hint: "⌃E", disabled: noSheet() || inTable() || viewer(), action: () => this.dataTool("flash") },
        "sep",
        { label: "Summarize…", icon: "sigma", hint: "Group and add up", disabled: noTable() || viewer(), action: act.summarize },
        { label: "Analyze…", hint: "Pivot, chart, join", action: act.analyze },
        { label: "Subtotals…", hint: "Totals under each group", disabled: noSheet() || inTable() || viewer(), action: () => this.dataTool("subtotals") },
        { label: "Consolidate…", hint: "Combine ranges", disabled: noSheet() || viewer(), action: () => this.dataTool("consolidate") },
        submenu("What-if analysis", this.whatIfItems(), { disabled: noSheet() || viewer() }),
        "sep",
        submenu("Table", [
          { label: "Add column…", icon: "columnPlus", disabled: locked(), action: act.addColumn },
          { label: "Rename table…", disabled: locked(), action: () => { const area = this.table(); if (area) void this.renameTable(area.name); } },
          { label: "Data tools…", hint: "Duplicates, splits, types", disabled: noTable(), action: act.dataTools },
          "sep",
          ...(this.table()?.info.source.kind === "connected" ? [{ label: "Make an editable copy", disabled: viewer(), action: () => void this.editableCopy() }] : []),
          { label: "Convert to range…", hint: "Table to ordinary cells", disabled: noTable() || viewer(), action: () => { const area = this.table(); if (area) void this.tableToRange(area); } },
          { label: "Copy table as ordinary cells…", disabled: noTable() || viewer(), action: () => { const area = this.table(); if (area) void this.copyTableToSheet(area); } },
          "sep",
          { label: "Delete table…", icon: "trash", danger: true, disabled: noTable() || viewer(), action: () => { const area = this.table(); if (area) void this.deleteTable(area); } },
        ]),
      ]],
      ["Tools", () => [
        { label: "SQL workspace", icon: "database", disabled: sqlOff, action: act.sql },
        { label: "Dashboards", action: act.dashboards },
        "sep",
        { label: "Change history", action: act.history },
        ...(features().governance ? [{ label: "Evidence pack…", hint: "Receipts and changesets", disabled: !canAudit(this.role) && "Owners and auditors",
          action: () => evidenceDialog({ kind: "workbook", id: this.meta.id, name: this.meta.name }) }] : []),
        { label: "Compute and size…", action: act.compute },
        "sep",
        { label: "Command palette", icon: "search", hint: "⇧⌘K", action: act.commands },
      ]],
      ["Help", () => [
        { label: "Function help", hint: "⇧F3", action: act.formulaHelp },
        { label: "Keyboard shortcuts", hint: "⌘/", action: act.shortcuts },
        { label: "Tips for this workbook", action: () => this.showTips() },
        "sep",
        { label: "Take the tour", action: () => startTour() },
      ]],
    ];
    // A menu bar of menu buttons: click or ArrowDown opens a menu; ArrowLeft/Right move between
    // the buttons, or between open menus (U.12).
    const menuButtons: HTMLButtonElement[] = [];
    // A narrow window has one button for all of them.
    const allMenus: HTMLButtonElement = el("button", { class: "menubar-item menubar-all", type: "button", "aria-haspopup": "menu", "aria-expanded": "false", onclick: () => {
      const r = allMenus.getBoundingClientRect();
      allMenus.setAttribute("aria-expanded", "true");
      showMenu(menus.map(([label], i) => ({ label, opens: true, action: () => openMenuAt(i) })), r.left, r.bottom + 2, { label: "Menu", hang: true, onClose: () => allMenus.setAttribute("aria-expanded", "false") });
    } }, "Menu");
    const openMenuAt = (i: number) => {
      const own = menuButtons[(i + menuButtons.length) % menuButtons.length], b = own.getClientRects().length ? own : allMenus;
      const [label, items] = menus[menuButtons.indexOf(own)];
      this.menuAnchor = b;
      b.focus({ preventScroll: true });
      const r = b.getBoundingClientRect();
      b.setAttribute("aria-expanded", "true");
      showMenu(readOnly(this.role) ? forViewer(label, items(), this.readerWords.reason) : items(), r.left, r.bottom + 2, { label, hang: true,
        // The other menus come after what waits for the rows (see `pressWaits`).
        onArrow: (d) => { if (!this.grid.holding) openMenuAt(menuButtons.indexOf(own) + d); },
        onClose: () => b.setAttribute("aria-expanded", "false") });
    };
    const menubar = el("nav", { class: "menubar", "aria-label": "Workbook menus" }, allMenus,
      ...menus.map(([label], i) => {
        const b = el("button", { class: "menubar-item", "aria-haspopup": "menu", "aria-expanded": "false" }, label);
        b.addEventListener("click", () => openMenuAt(i));
        b.addEventListener("keydown", (e) => {
          if (e.key === "ArrowDown") { e.preventDefault(); openMenuAt(i); }
          else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
            e.preventDefault();
            menuButtons[(i + (e.key === "ArrowRight" ? 1 : -1) + menuButtons.length) % menuButtons.length].focus();
          }
        });
        menuButtons.push(b);
        return b;
      }));
    this.themeBtn = themeButton();

    const root = el("div", { class: "workbook" },
      titlebar({
        home: () => this.goHome(), commands: act.commands, title: this.titleEl, menubar,
        status: [el("span", { class: "status" }, this.statusDot, this.statusText, this.saveSaid), this.roleBadge],
        actions: [
          this.agents.ask,
          this.agents.button,
          ...(features().sharing ? [el("button", { class: "btn btn-small share-btn", type: "button", title: "Who can open this workbook, its link, agents",
            onclick: () => void shareDialog({ id: this.meta.id, name: this.meta.name, space: this.meta.space }, () => historyDialog(this.rpc, () => void this.resync())) }, "Share")] : []),
          this.themeBtn,
          el("button", { class: "icon-btn appbar-more", type: "button", title: "More", "aria-label": "More", "aria-haspopup": "menu", "aria-expanded": "false", onclick: (e: MouseEvent) => this.moreMenu(e.currentTarget as HTMLElement) }, icon("more")),
        ],
      }),
      // Hidden (its height kept) until the first sheet opens.
      this.toolbarEl = el("div", { class: "toolbar toolbar-loading", role: "toolbar", "aria-label": "Workbook tools", "aria-busy": "true" },
        ...this.undoButtons,
        this.painterBtn = Object.assign(tool("brush", "Format painter", (e) => this.painter.press(e.detail), { title: "Format painter: copy this format to the next cells you select. Double-click to keep it on" }), { ariaPressed: "false" }),
        divider(),
        this.commentBtn = tool("comment", "Comment", () => void this.addComment(this.grid.active.r, this.grid.active.c), { text: "Comment", class: "tool-primary", title: "Comment on the selected cell" }),
        this.importBtn = tool("upload", "Get data", act.getData, { text: "Get data", class: "tool-primary", title: "Bring in a file or a database table" }),
        this.groupSep,
        this.formatBarEl,
        divider(),
        this.tableButtons[0],
        this.sortBtn = tool("sort", "Sort", (e) => this.sortMenu(anchor(e)), { title: "Sort by the selected column", menu: true }),
        divider(),
        this.sumBtn = tool("sigma", "AutoSum", (e) => { const a = anchor(e), b = a.getBoundingClientRect(); a.setAttribute("aria-expanded", "true"); showMenu(this.tools.sumItems(), b.left, b.bottom + 4, { label: "AutoSum", onClose: () => a.setAttribute("aria-expanded", "false") }); }, { title: `AutoSum: add up the cells above or to the left (${isMac() ? "⌥=" : "Alt+="})`, menu: true }),
        this.chartBtn = tool("chart", "Insert chart", act.chart, { title: "Chart the selected cells" }),
        this.pivotBtn = tool("pivot", "Pivot table", () => void this.pivots.create(), { title: "Pivot table: group and add up cells or a table" }),
        tool("fx", "Custom functions", act.functions, { title: "Custom functions: write your own in SQL, Python or as a formula" }),
        divider(),
        this.explorerBtn = extra(tool("sidebar", "Explorer", () => this.toggleExplorer(), { title: "Show or hide the workbook explorer" })),
        this.findBtn = extra(tool("search", "Find", act.find, { title: "Find in the table or sheet (⌘F)" })),
        extra(tool("tag", "Names", act.names, { title: "Named ranges" })),
        extra(this.needsSql(tool("database", "SQL", act.sql, { title: "SQL workspace" }))),
        this.exportBtn = extra(tool("export", "Export", (e) => this.exportMenu(anchor(e)), { menu: true, title: "Export the table or the workbook to a file" })),
        this.tableGroup,
      ),
      this.versionBar,
      this.formulaBarEl = formulaBar(nameBox(this.cellRef, { text: () => this.nameBoxText(), go: (text) => this.goToName(text), done: () => this.grid.focus() }),
        this.formulaInput, this.referenceLegend, () => this.act.formulaHelp(), this.cellNote, this.sourceChip.el, this.snapshotEl, this.pivots.chip),
      this.staleNote,
      el("div", { class: "workbook-body" },
        this.explorerEl,
        this.withChildren(this.mainEl, this.gridWrap),
        this.right.el,
        this.agents.live),
      statusbar({
        add: (e) => this.newItemMenu(e), list: (a) => this.openSheetList(a), tabs: this.tabsEl,
        status: [this.look.fullEl, this.calculation.el, this.calculatingEl, this.painter.hint, this.formulasEl, this.statsEl, this.problemsEl, this.draftLegend, this.agentLegend, this.rowsEl], zoom: this.zoomEl,
      }),
    );
    // Another width: the numbers that fit again, and the open sheet's tab in view.
    this.widthObserver = new ResizeObserver(() => { this.roomForTab(); this.fitStats(); this.showTab(); });
    this.widthObserver.observe(this.gridWrap);
    // The totals beside the tabs take room from them when they arrive.
    // Messages stand above the notes: neither hides the other.
    this.notesObserver = new ResizeObserver(() => {
      const { top, height } = this.overNotes!.getBoundingClientRect();
      document.documentElement.style.setProperty("--over-notes", `${height ? innerHeight - top + 8 : 0}px`);
    });
    this.notesObserver.observe(this.overNotes!);
    this.tabsObserver = new ResizeObserver(() => this.showTab());
    this.tabsObserver.observe(this.tabsEl);
    this.tabsEl.addEventListener("pointerdown", () => this.holdTabs());
    // Before all others: they carry commands out.
    for (const type of PRESSES) root.ownerDocument.addEventListener(type, this.takeAim, true);
    root.ownerDocument.addEventListener("menuruns", this.menuRuns);
    root.ownerDocument.addEventListener("keydown", this.keyOnTab, true);
    root.ownerDocument.addEventListener("keydown", this.keyOnTool, true);
    for (const type of ["mousedown", "click"] as const) root.ownerDocument.addEventListener(type, this.pressWaits, true);
    root.ownerDocument.addEventListener("click", this.toolClicked);
    root.ownerDocument.addEventListener("carriedout", this.commandDone);
    root.addEventListener("dragover", (e) => { e.preventDefault(); root.classList.add("dropping"); });
    root.addEventListener("dragleave", (e) => { if (e.target === root) root.classList.remove("dropping"); });
    root.addEventListener("drop", (e) => {
      e.preventDefault();
      root.classList.remove("dropping");
      const files = e.dataTransfer?.files;
      if (!files?.length) return;
      const sheet = this.activeSheet()?.index, all = [...files];
      if (sheet !== undefined && !readOnly(this.role) && all.every(isImage)) { void (async () => { for (const f of all) await this.imagesLayer.add(sheet, f); })(); return; }
      this.getData(all);
    });
    // A copied picture, when the clipboard holds no text that belongs in the cells.
    root.addEventListener("paste", (e) => {
      const file = [...(e.clipboardData?.files ?? [])].find(isImage), sheet = this.activeSheet()?.index;
      if (!file || sheet === undefined || readOnly(this.role) || e.clipboardData?.getData("text/plain") || !this.gridWrap.contains(e.target as Node)) return;
      e.preventDefault(); e.stopPropagation();
      void this.imagesLayer.add(sheet, file);
    }, { capture: true });
    this.zoomEl.sync();
    this.toolSeps = [...this.toolbarEl.querySelectorAll<HTMLElement>(":scope > .tool-sep")];
    this.toolbarFit = toolbarOverflow(this.toolbarEl, this.formatBarEl, this.tableGroup);
    this.updateToolbar();
    this.applyExplorer();
    this.commands.say = (reason) => (reason === VIEW_ONLY ? this.readerWords.reason : reason);
    void this.showVersionBar();
    // Whoever has only the link has nobody to share with; a signed-in person who used one does.
    const share = root.querySelector<HTMLElement>(".share-btn");
    if (share && byLink(this.meta.id)) { share.hidden = true; api.me().then(() => { share.hidden = false; }, () => {}); }
    return root;
  }

  private withChildren<T extends HTMLElement>(parent: T, ...children: HTMLElement[]): T {
    parent.append(...children);
    return parent;
  }

  private toggleExplorer(): void {
    this.explorerOpen = !this.explorerOpen;
    store("alephgrid-explorer", this.explorerOpen ? "open" : "closed");
    this.applyExplorer();
  }

  private applyExplorer(): void {
    this.explorerEl.hidden = !this.explorerOpen;
    this.explorerBtn?.setAttribute("aria-pressed", this.explorerOpen ? "true" : "false");
    this.explorerBtn?.setAttribute("aria-expanded", this.explorerOpen ? "true" : "false");
    if (this.explorerOpen) this.renderExplorer();
  }

  /** Refresh the explorer's function list a moment after changes (no event names functions). */
  private refreshFunctionsSoon(): void {
    clearTimeout(this.functionsTimer);
    this.functionsTimer = window.setTimeout(async () => {
      try { this.functionsList = await this.rpc.call("functions", {}); } catch { return; }
      if (!this.disposed) this.renderExplorer();
    }, 400);
  }

  private renderExplorer(): void {
    if (!this.explorerOpen) return;
    const item = (glyph: IconName, name: string, detail: string, current: boolean, open: () => void, title?: string, press?: (e: MouseEvent) => void) =>
      el("li", {}, el("button", { class: `explorer-item${current ? " current" : ""}`, "aria-current": current ? "true" : false, title: title ?? name, onclick: open, ...(press ? { onmousedown: press } : {}) },
        icon(glyph, 15), el("span", { class: "explorer-name" }, name), el("span", { class: "explorer-detail" }, detail)));
    const section = (title: string, items: HTMLElement[], empty: string, action?: [string, () => void]) => {
      const id = `explorer-${title.toLowerCase().replace(/\W+/g, "-")}`;
      return el("section", { class: "explorer-section", "aria-labelledby": id },
        el("h3", { id }, el("span", {}, title), el("span", { class: "explorer-count" }, String(items.length)),
          action ? el("button", { class: "icon-btn small", "aria-label": action[0], title: action[0], onclick: action[1] }, icon("plus", 13)) : null),
        items.length ? el("ul", {}, ...items) : el("p", { class: "explorer-empty" }, empty));
    };
    this.explorerEl.replaceChildren(...[
      section("Sheets", this.sheets.map((sh) => {
        const table = sh.tables?.[0];
        const linked = table && this.linked.get(table.name);
        // Drift: rows changed at the source outside the ledger since the last read.
        const detail = !table ? "" : linked ? `${formatCompact(table.total_rows)} · linked${linked.control.drift ? " · changed at source" : ""}` : `${formatCompact(table.total_rows)} rows`;
        return item("sheet", sh.name, detail, this.active?.id === sh.id, () => this.pressSheet(sh), this.sheetTitle(sh),
          // With the press, as its tab. A formula that takes cells of that sheet waits for the click.
          (e) => { if (e.button) return; e.preventDefault(); if (!this.pickingFormula() && !this.formulaHome(sh.index)) this.pressSheet(sh); });
      }), "No sheets yet.", ["Add a sheet", () => void this.createSheet()]),
      this.allowSql ? section("Queries", this.savedQueries.map((q) => item("query", q.name, `v${q.version}`, false, () => this.sqlPanel(q.id),
        `${q.name} · ${q.kind} query, version ${q.version}`)), "Saved SQL queries appear here.", ["Write a query", () => this.sqlPanel()]) : null,
      section("Custom functions", this.functionsList.map((f) => item("fx", f.name, `v${f.pinned}`, false, () => this.openFunctions(f.name),
        `${f.name} · version ${f.pinned} in use`)), "Functions you write appear here.", ["Open custom functions", () => this.openFunctions()]),
    ].filter((x): x is HTMLElement => !!x));
  }

  /** Tell the user how much of the data reached the sheet. */
  private reportCopy(copy: SheetCopy, what: string): void {
    const n = formatCount(copy.rows_copied);
    if (!copy.truncated) {
      toast(`Copied ${counted(copy.rows_copied, "row")} of ${what} into sheet ${copy.sheet.name}`, "success");
    } else {
      const of = copy.total_rows != null ? ` of ${formatCount(copy.total_rows)}` : "";
      toast(`Copied the first ${n}${of} rows of ${what} into sheet ${copy.sheet.name}. Plain cells take at most ${formatCount(copy.row_limit)} rows of this width; keep working with the full data in its table.`, "info", 10_000);
    }
  }

  private async copyTableToSheet(area: TableArea): Promise<void> {
    const { sort, filters } = area.info.view;
    const made: { copy?: SheetCopy } = {};
    const v = await formDialog(`Copy ${area.name} as ordinary cells`, [
      { name: "name", label: "Sheet name", value: `${area.name} copy`,
        hint: `Copies the first ${formatCount(Math.min(area.info.row_count, this.sheetCopyRows))} of ${formatCount(area.info.row_count)} rows${sort.length || filters.length ? " in the current sort and filter" : ""} to a new sheet. It is a separate copy: later edits of the table do not change it.` },
    ], "Copy", (x) => refusal(async () => { made.copy = await this.rpc.call("table_to_sheet", { view_id: area.info.view_id, name: x.name }); }));
    if (!v || !made.copy) return;
    await this.openMade(made.copy.sheet.index);
    this.reportCopy(made.copy, area.name);
  }

  /** Rename a Table; its sheet follows while both carry the same name. What the sheet could not be
   *  called is refused before anything is renamed. */
  private async renameTable(name: string): Promise<void> {
    const sheet = this.sheets.find((s) => s.tables?.some((t) => t.name === name)), follows = sheet?.name === name;
    await this.renameDialog("Rename table", name, async (typed) => {
      if (typed === name) return;
      const to = tableName(typed, this.tableNames().filter((n) => n !== name));
      if (follows) {
        const length = [...to].length;
        if (length > SHEET_NAME_MAX) throw new Error(`The table’s sheet takes the same name, and sheet names can have up to ${SHEET_NAME_MAX} characters. This one has ${length}.`);
        if (this.sheets.some((s) => s !== sheet && s.name.toLowerCase() === to.toLowerCase())) throw new Error(`There is already a sheet named “${to}”.`);
      }
      await this.rpc.call("rename_table", { table: name, new_name: to, sheet: follows });
    }, TABLE_NAME_HINT);
  }

  private async renameDialog(title: string, name: string, rename: (to: string) => Promise<unknown>, hint?: string): Promise<void> {
    const v = await formDialog(title, [{ name: "name", label: "Name", value: name, ...(hint ? { hint } : {}) }], "Rename", (x) => refusal(() => rename(x.name.trim())));
    // What is typed next is for the cells, also when the name stays.
    this.grid.focus();
    if (v) await this.loadItems();
  }

  private async deleteTable(area: TableArea): Promise<void> {
    const gone = await confirmTableDelete(this.rpc, [{ name: area.name, rows: area.info.total_rows }], () => this.rpc.call("drop_table", { table: area.name }), (at) => void this.goToName(at));
    if (gone) this.grid.focus();
  }

  // ---------------------------------------------------------------- the agent's marks

  /** Mark in the grid and on the sheet tabs what an agent changed, and outline what waits. */
  private showAgentMarks(): void {
    const { marks } = this.agents, here = this.active?.name;
    const marked = marks.filter((m) => m.sheet === here);
    this.grid.setAgent(marked, this.agentOutline());
    this.agentLegend.hidden = !marked.length;
    const tabs = [...new Set(marks.map((m) => m.sheet))].sort().join("\n");
    if (tabs !== this.agentTabs) { this.agentTabs = tabs; this.renderTabs(); }
  }
  private agentTabs = "";
  /** What the marks in the cells mean, and the way to be rid of them. */
  private agentLegend = el("span", { class: "agent-legend", hidden: true }, el("i", { "aria-hidden": "true" }), el("span", {}, "Blue corners: written by the assistant or an agent"),
    el("button", { type: "button", "aria-label": "Clear marks: the blue corners go, the values stay", onclick: () => this.agents.clearMarks() }, "Clear marks"));

  /** What the marks of changes that wait to be sent mean; hidden while nothing waits. */
  private draftLegend = el("span", { class: "agent-legend draft-legend", hidden: true }, el("i", { "aria-hidden": "true" }), el("span", {}));
  private showDraftLegend(): void {
    const text = draftKey(this.model.tables.flatMap((t) => (t.drafts ? [t.drafts.all] : [])));
    this.draftLegend.hidden = !text;
    this.draftLegend.lastElementChild!.textContent = text;
    (this.draftLegend.firstElementChild as HTMLElement).hidden = !text.startsWith("Amber bar");
  }

  /** The Tables of the open sheet that are sorted or filtered. */
  private arranged(): string[] { return this.model.tables.filter((t) => t.sorted || t.filtered).map((t) => t.name); }
  private arrangedAs = "";

  private agentOutline(): AgentOutline | null {
    const s = this.agentShown, ranges = s ? this.agentRanges(s, this.active?.name) : [];
    return s && ranges.length ? { ranges, name: s.name, danger: s.danger } : null;
  }

  /** The cells of `sheet` (the open one) that an agent's change names, no further than what is there. */
  private agentRanges(s: Shown, sheet: string | undefined): Range[] {
    const area = s.gone && this.model.named(s.gone.table);
    if (s.gone && area && s.gone.runs?.length) {
      // Every record, by its place now. Runs are in order, so a place in them is found quickly.
      const runs = s.gone.runs, found: Range[] = [];
      const going = (id: number) => { let lo = 0, hi = runs.length - 1; while (lo <= hi) { const m = (lo + hi) >> 1; if (id < runs[m][0]) hi = m - 1; else if (id > runs[m][1]) lo = m + 1; else return true; } return false; };
      for (let r = 1; r <= Math.min(area.lastRow, 100_000); r++) {
        const id = area.cache.record(r - 1), before = found[found.length - 1];
        if (id === undefined || !going(id)) continue;
        if (before?.r1 === r - 1) before.r1 = r; else found.push({ r0: r, r1: r, c0: area.c0, c1: area.c1 });
      }
      if (found.length || area.sorted || area.filtered) return found;
    } else if (s.gone && area) {
      // By record: a sort since then put other rows where these stood.
      const ids = new Set(s.gone.ids), found: Range[] = [];
      for (let r = 1; s.gone.all && r <= Math.min(area.lastRow, 20_000) && ids.size; r++) {
        const id = area.cache.record(r - 1), before = found[found.length - 1];
        if (id === undefined || !ids.delete(id)) continue;
        if (before?.r1 === r - 1) before.r1 = r; else found.push({ r0: r, r1: r, c0: area.c0, c1: area.c1 });
      }
      if (found.length || area.sorted || area.filtered) return found;
    }
    const rows = Math.max(this.model.info?.rows ?? 0, ...this.model.tables.map((t) => t.lastRow + 1), 1) - 1;
    const last = Math.max(0, (this.model.info?.columns ?? 1) - 1, ...this.model.tables.map((t) => t.c1));
    const end = (r0: number, r1: number) => (r1 === Infinity ? Math.max(r0, rows) : r1);
    const columns = s.columns.flatMap((x): Range[] => {
      const t = this.model.named(x.table), i = t?.info.columns.findIndex((c) => c.name === x.column) ?? -1;
      return t && i >= 0 ? [{ r0: 0, r1: t.lastRow, c0: t.c0 + i, c1: t.c0 + i }] : [];
    });
    const named = s.places.filter((p) => p.sheet === sheet);
    const ranges = named.flatMap((p) => (p.range ? spansOf(p.range) : [])).map((x): Range => {
      // Whole rows of a sheet with a Table: the Table's rows, not what stands beside it.
      const t = x.c1 === Infinity ? this.model.tables[0] : undefined;
      return { r0: x.r0, r1: end(x.r0, x.r1), c0: t ? t.c0 : x.c0, c1: t ? t.c1 : x.c1 === Infinity ? last : x.c1 };
    });
    if (columns.length || ranges.length) return [...columns, ...ranges];
    // A whole sheet.
    return named.length && s.danger ? [{ r0: 0, r1: rows, c0: 0, c1: last }] : [];
  }

  /** Open the first sheet a change names. */
  private async openAgentSheet(s: Shown): Promise<boolean> {
    const names = [...s.places.map((p) => p.sheet), ...s.columns.map((c) => this.sheets.find((x) => x.tables?.some((t) => t.name === c.table))?.name)];
    if (this.active && names.includes(this.active.name)) return true;
    const sheet = this.sheets.find((x) => names.includes(x.name));
    if (!sheet) { toast(`The sheet ${names[0] ?? ""} is not here any more`); return false; }
    return this.chooseSheet(sheet.index);
  }

  /** Questions for the assistant that this workbook can answer, from the names in it. */
  private askExamples(writes: boolean): string[] {
    const table = this.sheets.flatMap((s) => s.tables ?? [])[0], sheet = this.active?.name ?? this.sheets[0]?.name ?? "Sheet1";
    if (!table) return [`What is in ${sheet}?`, `Check the formulas in ${sheet} for mistakes`, writes ? "Make a monthly budget on a new sheet" : `Explain how ${sheet} works`];
    const id = (n: string) => /(^|[_ ])id$/i.test(n);
    const number = table.columns.find((c) => isNumericKind(c.kind) && !id(c.name))?.name, text = table.columns.find((c) => c.kind === "text" && !id(c.name))?.name;
    return [`What stands out in ${table.name}?`,
      number && text ? `Which ${text} has the highest total ${number}?` : `How many rows does ${table.name} have, and are any of them duplicates?`,
      writes && number && text ? `Add a sheet that sums ${number} by ${text}` : `Which values are missing in ${table.name}?`];
  }

  private async goToAgent(s: Shown): Promise<void> {
    if (!await this.openAgentSheet(s)) return;
    const [r] = this.agentRanges(s, this.active?.name);
    if (r) await this.goToTarget({ sheet: null, ...r });
    this.showAgentMarks();
  }

  /** Outline a waiting change; `move` goes to it, else it is outlined where it is. */
  private async outlineAgent(s: Shown | null, move: boolean): Promise<void> {
    this.agentShown = s;
    if (s && move && await this.openAgentSheet(s)) {
      const [r] = this.agentRanges(s, this.active?.name);
      // Its start, with a row above it for the name.
      if (!r && s.gone) toast("These rows are not in view: the table is sorted or filtered. Clear that to see them.");
      if (r) this.reveal({ r0: Math.max(0, r.r0 - 1), c0: r.c0, r1: Math.min(r.r1, r.r0 + 8), c1: r.c0 });
    }
    this.showAgentMarks();
  }

  /** What is being typed in this cell is checked against `write`, which this person entered there after it. */
  private goesOver(r: number, c: number, write: Write): void {
    this.grid.goesOver(r, c, write);
    const b = this.barEdit;
    if (b && b.index === this.active?.index && b.r === r && b.c === c && b.began) { b.base = undefined; b.began = { ...b.began, over: write, since: undefined }; }
  }

  /** A person changed cells of the open sheet. */
  private personEdited(cells: { r: number; c: number; entered?: number; write?: Write }[] | CellArea, sheet = this.active?.name): void {
    // What was refused there is out of date once something is saved in its cell that was entered later. So is the
    // question about it: Overwrite would put the older value over the newer one.
    if (Array.isArray(cells)) {
      const id = this.sheets.find((s) => s.name === sheet)?.id, q = this.asking();
      const old = (x: Refused) => !x.moved && x.sheet === id && cells.some((e) => e.r === x.r && e.c === x.c && (e.entered ?? Infinity) > x.entered);
      if (q?.about && old(q.about)) q.shown.remove();
      const left = this.refusedEntries.filter((x) => !old(x));
      if (left.length < this.refusedEntries.length) { this.refusedEntries = left; this.showRefused(); }
      // One that was refused can be back in its cell already. It goes on over what was saved there since.
      if (id !== undefined && id === this.active?.id) for (const { r, c, write } of cells) if (write) this.goesOver(r, c, write);
    }
    if (!sheet || !this.agents.marks.length) return;
    if (!Array.isArray(cells)) { this.agents.personEdited(sheet, rangeOf(cells)); return; }
    for (const { r, c } of cells.slice(0, 100)) this.agents.personEdited(sheet, { r0: r, r1: r, c0: c, c1: c });
  }

  private showChartable(): void {
    if (!this.chartBtn) return;
    disabledFor(this.chartBtn, (readOnly(this.role) && VIEW_ONLY) || (!this.active && "Open a sheet to add a chart"), this.chartBtn.dataset.title ?? "");
    // The keyboard reaches it: it says what it needs, and pressed it offers Summarize.
    const needs = !this.chartBtn.disabled && !this.chartable();
    if (needs) { this.chartBtn.title = `${CHART_NEEDS}.`; this.chartBtn.setAttribute("aria-disabled", "true"); } else this.chartBtn.removeAttribute("aria-disabled");
  }

  private updateToolbar(): void {
    if (this.active) this.showToolbar();
    const area = this.table();
    // What the page shows, for the guided tour and the tests.
    this.toolbarEl.toggleAttribute("data-open", !!this.active);
    if (area) this.toolbarEl.dataset.table = area.name; else delete this.toolbarEl.dataset.table;
    const viewer = readOnly(this.role) && VIEW_ONLY;
    this.formatBarEl.hidden = !this.active || !!viewer;
    this.groupSep.hidden = this.formatBarEl.hidden;
    if (this.active) this.formatBarEl.sync?.();
    // Controls that cannot run yet say why (U.04a, U.11a). For a viewer, what would change the
    // workbook says why it is not offered (the server refuses it too).
    const [filter, add, summarize] = this.tableButtons;
    disabledFor(filter, viewer || (!this.active && "Open a sheet first"), filter.dataset.title ?? "");
    disabledFor(add, area ? this.columns.locked(area) : NO_TABLE, add.dataset.title ?? "");
    disabledFor(summarize, viewer || (!area && NO_TABLE), summarize.dataset.title ?? "");
    this.showTableGroup();
    this.showUndo();
    if (this.exportBtn) disabledFor(this.exportBtn, !this.active && "Open a sheet to export it", this.exportBtn.dataset.title ?? "");
    // The bar of a saved version says it in full.
    this.roleBadge.hidden = !viewer || !!this.versionOf;
    if (viewer) { this.roleBadge.textContent = this.readerWords.badge; this.roleBadge.title = this.readerWords.about; }
    // Someone who cannot change the workbook gets the tools they can use, not a row of grey ones.
    this.toolbarEl.classList.toggle("toolbar-reader", !!viewer);
    for (const b of [...this.undoButtons, ...this.tableButtons, this.painterBtn, this.importBtn, this.sortBtn, this.sumBtn, this.chartBtn, this.pivotBtn,
      ...this.toolSeps]) if (b && b !== this.groupSep) b.hidden = !!viewer;
    if (this.commentBtn) this.commentBtn.hidden = !viewer || !canComment(this.role) || !!this.versionOf;
    // What they can use stands in the row, not behind its last button.
    for (const b of [this.explorerBtn, this.findBtn, this.exportBtn]) if (b) { if (viewer) delete b.dataset.extra; else b.dataset.extra = ""; }
    if (viewer) this.toolbarFit?.fit();
    if (this.painterBtn) disabledFor(this.painterBtn, viewer || (!this.active && "Open a sheet first"), this.painterBtn.dataset.title ?? "");
    if (this.painter.on && (!this.active || viewer)) this.painter.stop();
    this.showChartable();
    if (this.sumBtn) disabledFor(this.sumBtn, viewer || (!this.active && "Open a sheet first"), this.sumBtn.dataset.title ?? "");
    if (this.sortBtn) disabledFor(this.sortBtn, viewer || (!this.active && "Open a sheet first"), this.sortBtn.dataset.title ?? "");
    if (this.importBtn) disabledFor(this.importBtn, viewer, this.importBtn.dataset.title ?? "");
    this.toolbarFit?.fit();
  }

  /** Name the Table the active cell is in, or take its tools away beside one. */
  private showTableGroup(): void {
    const name = this.active ? this.here()?.name : undefined;
    const before = this.tableGroup.hidden ? undefined : this.tableChipName.textContent;
    const writes = !!this.here()?.writeBack, connected = writes || !!this.here()?.readOnly, state = writes ? "writes" : String(connected);
    if (name === before && state === this.tableChip.dataset.connected) return;
    this.tableChip.dataset.connected = state;
    this.tableChip.firstElementChild!.replaceWith(icon(writes ? "pencil" : connected ? "lock" : "table"));
    this.tableGroup.hidden = !name;
    if (name) {
      this.tableChipName.textContent = name;
      this.tableChip.setAttribute("aria-label", `Table ${name}`);
      this.tableChip.title = `Table ${name}${writes ? " (connected, changes can be sent back)" : connected ? " (connected, read-only)" : ""}: rename, formats, copy, export`;
      this.tableGroup.setAttribute("aria-label", `Table ${name}`);
    }
    this.toolbarFit?.fit();
  }

  /** The menu of the Table's name. */
  private tableMenu(): void {
    const area = this.here();
    if (!area) return;
    const viewer = readOnly(this.role) && VIEW_ONLY, anchor = this.tableChip;
    const r = anchor.getBoundingClientRect();
    anchor.setAttribute("aria-expanded", "true");
    showMenu([
      { label: "Rename table…", disabled: this.columns.locked(area), action: () => void this.renameTable(area.name) },
      { label: "Column formats…", disabled: viewer, action: this.act.formatTable },
      { label: "Conditional formatting…", disabled: viewer, action: () => this.openRules("colors") },
      { label: "Slicer…", icon: "filter", disabled: viewer, action: () => void this.insertSlicer() },
      "sep",
      { label: "Total row", toggle: true, checked: !!Object.keys(area.presentation.totals ?? {}).length, disabled: viewer, action: () => this.toggleLook(area, "totals") },
      { label: "Banded rows", toggle: true, checked: !!area.presentation.style?.endsWith("banded"), disabled: viewer, action: () => this.toggleLook(area, "banded") },
      { label: "Stronger header", toggle: true, checked: !!area.presentation.style?.startsWith("accent"), disabled: viewer, action: () => this.toggleLook(area, "accent") },
      { label: "Bold first column", toggle: true, checked: !!area.presentation.bold_first, disabled: viewer, action: () => this.toggleLook(area, "first") },
      "sep",
      area.info.source.kind === "connected"
        ? { label: "Make an editable copy", disabled: viewer, action: () => void this.editableCopy() }
        : { label: "Copy table as ordinary cells…", disabled: viewer, action: () => void this.copyTableToSheet(area) },
      { label: "Convert to range…", disabled: viewer, action: () => void this.tableToRange(area) },
      "sep",
      submenu("Export", this.exportItems(), { icon: "export" }),
    ], r.left, r.bottom + 4, { label: `Table ${area.name}`, onClose: () => anchor.setAttribute("aria-expanded", "false") });
  }

  /** Moves the toolbar's controls that do not fit into its "More" menu. */
  private toolbarFit: ToolbarOverflow | null = null;
  private widthObserver: ResizeObserver | null = null;
  private tabsObserver: ResizeObserver | null = null;
  private notesObserver: ResizeObserver | null = null;
  private overNotes: HTMLElement | null = null;

  private needsSql<T extends HTMLElement>(e: T): T {
    this.sqlOnly.push(e);
    e.hidden = !this.allowSql;
    return e;
  }

  /** The few keys worth knowing first (Help > Tips for this workbook). */
  private showTips(): void {
    const tip = (what: string, ...keys: string[]) => el("li", {}, el("span", {}, what), keys.length ? el("span", { class: "tips-keys" }, ...keys.map((k) => el("kbd", {}, k))) : null);
    const mac = isMac(), mod = mac ? "⌘" : "Ctrl";
    const box = el("section", { class: "dialog tips" },
      el("h2", {}, "Tips for this workbook"),
      el("ul", {},
        tip("Filter or sort a column", mac ? "⌥" : "Alt", "↓"),
        tip("Find in every row", mod, "F"),
        tip("Edit a cell", "F2"),
        tip("Search all commands", mod, "K")),
      el("div", { class: "dialog-actions" },
        el("button", { class: "btn", type: "button", onclick: () => { modal.close(); this.act.shortcuts(); } }, "All shortcuts"),
        el("button", { class: "btn btn-primary", type: "button", onclick: () => modal.close() }, "Close")));
    const modal = openModal(box, () => modal.close());
    box.querySelector<HTMLButtonElement>(".btn-primary")!.focus();
  }

  private renderEmpty(): void {
    this.active = null;
    this.model.open(null);
    this.grid.setColumns([]);
    this.renderTabs();
    this.renderTableState();
    const card = el("div", { class: "empty" },
      el("h2", {}, "This workbook is empty"),
      el("p", {}, "Drop a CSV, Parquet, JSON or Excel file anywhere on this page, or:"),
      el("div", { class: "empty-actions" },
        el("button", { class: "btn", onclick: () => this.getData() }, "Get data"),
        el("button", { class: "btn", onclick: () => this.createSheet() }, "New blank sheet"),
        el("button", { class: "btn", title: SAMPLE_ABOUT, onclick: () => this.createDemo() }, SAMPLE_LABEL),
        this.allowSql ? el("button", { class: "btn btn-ghost", onclick: () => this.sqlPanel() }, "Start with SQL") : null,
      ),
      el("p", { class: "empty-hint" }, "Press ", el("kbd", {}, "⇧⌘K"), " to search every command, or ", el("kbd", {}, "⌘/"), " for keyboard shortcuts."),
    );
    this.gridWrap.querySelector(".empty")?.remove();
    this.gridWrap.append(card);
  }

  private busy(message: string | null): void {
    this.busyEl.hidden = message === null;
    this.busyEl.textContent = message ?? "";
  }

  // ------------------------------------------------------------ tabs/items

  private async loadItems(): Promise<void> {
    this.takeSheets(await this.readSheets());
    this.follow();
    this.renderTabs();
    if (this.allowSql) this.loadMaterialized();
    this.refreshFunctionsSoon();
    void this.loadLinked();
    void this.loadLocks();
  }

  private async readSheets(): Promise<SheetInfo[]> {
    const at = this.heardTo, sheets = await this.rpc.call("sheets");
    // Every connection greets with its revision before it answers anything.
    this.listedAt = Math.max(at, this.rpc.greeting);
    this.heardTo = Math.max(this.heardTo, this.rpc.greeting);
    return sheets;
  }
  /** `sheets` has at least the changes up to this revision. */
  private listedAt = 0;

  /** The changes of sheets that were announced, and whether they are ours: others may have moved cells. */
  private heard: { revision: number; ours: boolean }[] = [];
  private heardTo = 0;
  /** Until when an announcement without an author is ours. */
  private ourTurn = 0;
  private hear(e: ServerEvent): void {
    if (!("revision" in e) || typeof e.revision !== "number") return;
    const { revision } = e, missed = revision > this.heardTo + 1;
    if ((e.event === "table_changed" || e.event === "table_view_changed") && e.origin !== this.rpc.session && this.model.named(e.table)) this.othersMoved++;
    const ours = e.event === "resync" ? Date.now() < this.ourTurn && revision > this.heardTo
      : ["sheet_changed", "table_changed", "tables_changed"].includes(e.event) && "origin" in e ? e.origin === this.rpc.session : null;
    if (missed || ours !== null) this.heard = [...this.heard.slice(-500), { revision, ours: !!ours && !missed }];
    this.theirs(e, revision, missed || ((e.event === "resync" || e.event === "hello") && !ours && revision > this.heardTo));
    this.heardTo = Math.max(this.heardTo, revision);
  }
  /** What somebody else changed is read again: until then the screen shows what was there before (see `Aim.past`). */
  private theirs(e: ServerEvent, revision: number, all: boolean): void {
    if (all) { this.model.changed(revision, "all"); return; }
    if (!("origin" in e) || e.origin === this.rpc.session) return;
    if (e.event === "tables_changed") this.model.changed(revision, "all");
    if (e.event === "cells_changed" || e.event === "table_changed" || e.event === "table_view_changed") this.model.changed(revision, { table: e.table });
    if (e.event === "table_changed" || (e.event === "sheet_changed" && (e.sheet === null || e.sheet === this.active?.index))) this.model.changed(revision, "cells");
  }

  /** The latest lists of sheets, the newest first, each with its `listedAt`. */
  private lists: { at: number; sheets: SheetInfo[] }[] = [];

  /** What the command is for that the person gives now: what the page showed at the last press, or when the open
   *  menu or dialog was opened. Every command that names cells or records asks it (see aim.ts). One that waits, for
   *  an answer or in a queue, takes it along. */
  private get aim(): Aim { return this.taken ??= new Aim(this.rpc, this.model, () => ({ sheets: this.sheets, at: this.listedAt })); }
  private taken: Aim | null = null;
  private aimNow(): void { this.taken = null; this.rpc.outdated = false; void this.aim; }
  /** A press, or a menu that opens. In a menu, a dialog and any other box over the page the person goes on with what
   *  was there when it opened, also while they pick cells for a field of it, unless they were told that this is not
   *  there any more. */
  private readonly takeAim = (e: Event): void => {
    // The click at the end of a press with the pointer is for what was there when that began.
    if (e.type === "click" && (e as MouseEvent).detail) return;
    const on = e.target instanceof Element ? e.target : document.body;
    const here = on === document.body || on === document.documentElement || this.root.contains(on) || !!on.closest(".toasts");
    if (this.rpc.outdated || (here && !document.querySelector(".backdrop"))) this.aimNow();
  };
  /** A command of a menu can look up the column that it is for when it is chosen. So nothing in the menu is done once
   *  another sheet is open, or the columns of a Table have other places. */
  private readonly menuRuns = (e: Event): void => {
    const { aim } = this, columns = (m: SheetModel) => JSON.stringify(m.tables.map((a) => [a.name, a.c0, a.info.columns.map((c) => c.name)]));
    if (!aim.past || (this.active?.id === aim.sheet && columns(this.model) === columns(aim.model))) return;
    e.preventDefault();
    this.moved(SHEET_MOVED);
  };

  /** Asked before a change goes (`Rpc.before`). One that names a sheet or its cells by their place, and has no layout
   *  for the server to compare, is stopped here when others are there by now: nobody else would notice. */
  private stillThere(params: { sheet?: unknown }): Promise<void> | null {
    const { aim } = this, now = this.sheets.find((s) => s.index === params.sheet);
    if (!now || "layout" in params || !aim.past) return null;
    const there = aim.sheets.find((s) => s.index === now.index)?.id === now.id;
    if (there && !PLACES.some((k) => k in params)) return null;
    // The sheet that is open can be another one than the person saw.
    const lay = there && (now.id !== this.active?.id || now.id === aim.sheet) ? this.lay(now.id, 0, aim) : undefined;
    return (async () => {
      if (!lay || !await this.sameCells(now.id, { ...lay, own: true })) throw Object.assign(new RpcError(TAKEN, "conflict"), { moved: true });
    })();
  }

  /** How the sheets lay when an entry was typed in row `r` of sheet `id`. */
  private lay(id: number, r: number, aim: Pick<Aim, "model" | "sheets" | "listedAt"> = this.aim): Lay | undefined {
    const info = aim.sheets.find((s) => s.id === id);
    if (!info) return undefined;
    // The cells on the screen can be older than the list.
    const layout = aim.model.info?.id === id ? Math.min(info.layout, ...aim.model.cells.layoutsIn(r, r)) : info.layout;
    const was = layout === info.layout ? undefined : this.lists.find((l) => l.sheets.some((s) => s.id === id && s.layout <= layout));
    return { layout, at: was?.at ?? (layout === info.layout ? aim.listedAt : layout) };
  }

  /** Whether the cells of sheet `id` have the same addresses now as when they lay so (`was`), as
   *  far as others are concerned, and with `was.own` this person too: the server counts a new place of the
   *  sheet itself as a change too. */
  private async sameCells(id: number, was: Lay): Promise<boolean> {
    const now = this.sheets.find((s) => s.id === id)?.layout;
    if (now === undefined || now === was.layout) return true;
    // The list can be here before the word of the change.
    for (let i = 0; i < 100 && this.heardTo < now && !this.disposed; i++) await new Promise((ok) => setTimeout(ok, 10));
    const since = this.heard.filter((x) => x.revision > was.at && x.revision <= now), others = since.filter((x) => was.own || !x.ours);
    // Something changed that was not announced as a change of sheets.
    if (this.heardTo < now || !since.length) return false;
    if (!others.length) return true;
    // Whether each of these left the cells in their places, the history tells: a restored version is
    // announced as a sheet that was moved is.
    try {
      const done = (await this.rpc.call("history", { after: was.at, limit: 1000 })).filter((h) => h.revision <= now);
      return done.length < 1000 && others.every((x) => done.some((h) => h.revision === x.revision))
        && done.every((h) => (!was.own && (this.rpc.ours.has(h.revision) || since.some((x) => x.ours && x.revision === h.revision))) || ["sheet_reorder", "sheet_duplicate", "sheet_set", "edit"].includes(h.op));
    } catch { return false; }
  }

  /** The names of all sheets there were: what is said about an entry names its sheet, also when
   *  that is gone. */
  private sheetNames = new Map<number, string>();

  private indexOf(id: number): number | undefined { return this.sheets.find((s) => s.id === id)?.index; }
  private idOf(index: number): number { return this.sheets.find((s) => s.index === index)?.id ?? -1; }

  /** The sheets as they are now. What is typed in the bar stays with its sheet, wherever that went. */
  private takeSheets(sheets: SheetInfo[]): void {
    const held = [...new Set([this.formulaOrigin, this.barEdit])].filter((x) => !!x).map((at) => [at, this.idOf(at.index)] as const);
    this.sheets = sheets;
    this.lists = [{ at: this.listedAt, sheets }, ...this.lists.slice(0, 19)];
    for (const s of sheets) this.sheetNames.set(s.id, s.name);
    for (const [at, id] of held) at.index = this.indexOf(id) ?? -1;
    if (this.formulaOrigin?.index !== -1 && this.barEdit?.index !== -1) return;
    const text = this.barEdit?.text ?? "", name = this.sheetNames.get(held[0][1]) ?? "";
    this.barEdit = this.formulaOrigin = null;
    this.updateReferenceHints();
    if (text) this.typedForGone(name, text);
  }

  /** Show the open sheet as `this.sheets` has it now (it may have moved, or got another name), or
   *  the one nearest to it when it is hidden or gone. */
  private follow(): void {
    if (!this.active) return;
    const info = this.activeSheet();
    if (info) {
      this.active = { id: info.id, index: info.index, name: info.name };
      this.applySheet(info, false);
      return;
    }
    const { name } = this.active, text = this.grid.takeDraft()?.text, home = this.sheets.find((s) => s.index === this.formulaOrigin?.index);
    // Cells of it were being picked for a formula of another sheet, which goes on.
    if (home) void this.showSheetForPicking(home.index);
    // What the person is about to do is still for the one that is gone.
    else if (this.sheets.length) this.showSheet(this.sheets[Math.min(this.tabAt, this.sheets.length - 1)].index, false);
    else this.renderEmpty();
    if (Date.now() < this.ourTurn) return;
    toast(`The sheet ${name} is gone: it was deleted or hidden elsewhere.${this.active ? ` This is ${this.active.name}.` : ""}`, "info", 15_000);
    // Who was working there goes on for a moment before that is read.
    this.typedForGone(name, text ?? "");
  }
  /** The place of the open sheet's tab. */
  private tabAt = 0;

  /** The sheet was taken away under what is typed: the rest of it is not for the sheet shown now. */
  private typedForGone(name: string, text: string): void {
    void this.whileAway({ label: `The sheet ${name} is gone`, why: `the sheet ${name} is gone`, text }, () => new Promise((ok) => {
      // One that is typing goes on for a moment, as after any such wait.
      window.setTimeout(ok, 600, true);
    }));
  }

  /** The workbook's linked tables, for freshness in the explorer and the footer. */
  private async loadLinked(): Promise<void> {
    try {
      const all = await sourcesApi.list(this.meta.id);
      this.linked = new Map(all.map((t) => [t.link.table, t]));
    } catch { this.linked = new Map(); }
    if (!this.disposed) { this.renderExplorer(); this.showSource(); }
  }

  private showSource(): void {
    const area = this.table();
    this.sourceChip.show(area?.info ?? null, area && this.linked.get(area.name), area?.drafts?.all);
    this.showDraftLegend();
  }

  /** Read a connected Table's source again: all of it, since a read of the changed rows alone
   *  does not notice deleted ones. False when it failed; `quiet`: the caller says why. */
  private async refreshSource(t: LinkedTable, quiet: boolean): Promise<boolean> {
    try {
      const { outcome: o } = await sourcesApi.refresh(this.meta.id, t.link.id, true);
      const changed = o.inserted + o.updated + o.deleted;
      // Without a key every row is replaced: that is a table read again, not rows added and removed.
      const replaced = !o.updated && !!o.inserted && o.inserted === o.deleted;
      toast(replaced ? `${o.table} refreshed: ${formatCount(o.inserted)} rows` : changed ? `${o.table} refreshed: ${[[o.updated, "changed"], [o.inserted, "added"], [o.deleted, "removed"]].filter(([n]) => n).map(([n, w], i) => `${formatCount(n as number)} ${i ? "" : n === 1 ? "row " : "rows "}${w}`).join(", ")}` : `${o.table} is up to date`, "success");
      await this.resync();
      this.grid.focus();
      return true;
    } catch (e) {
      await this.loadLinked();
      if (/was cancelled/.test((e as Error).message)) { toast(`Refresh stopped. ${t.link.table} is as it was`); return true; }
      // The chip says that it failed; the popover, which opens when it asked for this, says why.
      if (!quiet) toast(`${t.link.table} was not refreshed`, "error");
      return false;
    }
  }

  /** Turn write-back of a connected Table on (with what it needs first) or off. */
  private async writeBack(t: LinkedTable, on: boolean): Promise<void> {
    const waiting = this.model.named(t.link.table)?.drafts?.all;
    if (!on && waiting) {
      const pick = await choiceDialog("Send or discard your changes first", `${unsentText(waiting)} to ${t.link.table}. Write-back can be turned off when none are left.`,
        [{ value: "discard", label: "Discard…" }, { value: "review", label: "Review and send", primary: true }]);
      if (pick === "review") this.reviewSource(t); else if (pick) await this.discardDrafts(t);
      return;
    }
    const done = on ? await turnOnWriteBack(this.meta.id, this.meta.space, t) : await turnOffWriteBack(this.meta.id, t);
    if (!done) return;
    await this.loadItems();
    await this.refreshSheet(true);
    this.grid.focus();
  }

  private reviewSource(t: LinkedTable): void {
    void reviewDrafts(this.meta.id, t, this.rpc, async () => { await this.loadItems(); await this.refreshSheet(true); });
  }

  private async discardDrafts(t: LinkedTable): Promise<void> {
    const waiting = this.model.named(t.link.table)?.drafts?.all;
    if (!waiting || !(await confirmDialog(`Discard ${changeCount(waiting)}?`, `${dropText(waiting, KIND_LABEL[t.link.kind] ?? "the source")} ${KIND_LABEL[t.link.kind] ?? "The source"} is not touched. You can undo this.`, "Discard"))) return;
    try {
      await this.rpc.call("source_drafts_resolve", { table: t.link.table, keep_mine: false });
      await this.refreshSheet(true);
    } catch (e) { toastError(e); }
    this.grid.focus();
  }

  /** An ordinary Table with the rows a connected one shows. */
  private async editableCopy(): Promise<void> {
    const area = this.table();
    if (!area) return;
    // Every record, unless the person asks for the filtered ones.
    let all = area.filtered;
    if (all) {
      const pick = await choiceDialog("Make an editable copy", `A filter is on: ${formatCount(area.info.row_count)} of ${formatCount(area.info.total_rows)} rows of ${area.name} are showing. Which rows should the copy have?`,
        [{ value: "shown", label: "Copy filtered rows" }, { value: "all", label: "Copy all rows", primary: true }]);
      if (!pick) return;
      all = pick === "all";
    }
    this.busy(`Copying ${formatCount(all ? area.info.total_rows : area.info.row_count)} rows…`);
    let view: number | null = null;
    try {
      if (all) view = (await this.rpc.call("open_view", { spec: { ...area.info.view, filters: [] } })).view_id;
      const made = await this.rpc.call("table_from_view", { view_id: view ?? area.info.view_id, name: `${area.name}_copy` });
      await this.openTable(made.name);
      toast(`Copied ${formatCount(all ? area.info.total_rows : area.info.row_count)} rows to the new sheet ${made.name}. You can edit it.`, "success");
    } catch (e) { toastError(e); } finally {
      if (view !== null) void this.rpc.call("close_view", { view_id: view }).catch(() => { /* it goes with the connection */ });
      this.busy(null);
    }
    this.grid.focus();
  }

  /** Let go of a source: the rows stay and can be edited. */
  private async disconnectSource(t: LinkedTable): Promise<void> {
    const waiting = this.model.named(t.link.table)?.drafts?.all;
    if (!(await disconnectDialog(t, waiting ? `${unsentText(waiting)}. ${dropText(waiting, KIND_LABEL[t.link.kind] ?? "the source")}` : ""))) return;
    try {
      await sourcesApi.unlink(this.meta.id, t.link.id);
      await this.loadItems();
      toast(`${t.link.table} is disconnected. You can edit it now`, "success");
    } catch (e) { toastError(e); }
  }

  /** A tab is held down: the row is made again once it is let go, or the press would be lost. */
  private tabHeld = false;
  private tabsOld = false;
  private tabFree = 0;
  private holdTabs(): void {
    // The second press of a double click can come before the first one is over: it holds on.
    clearTimeout(this.tabFree);
    this.tabHeld = true;
    for (const end of TAB_ENDS) window.addEventListener(end, this.freeTabs, true);
  }
  private freeTabs = (e: Event): void => {
    // The pointer is given to the drag: the tab stays until that is over.
    if (this.tabDragged && e.type !== "dragend") return;
    this.tabDragged = false;
    for (const end of TAB_ENDS) window.removeEventListener(end, this.freeTabs, true);
    if (this.tabOpened >= 0 && this.tabsEl.contains(document.activeElement)) this.toCells();
    // The click comes right after the pointer goes up.
    clearTimeout(this.tabFree);
    this.tabFree = window.setTimeout(() => {
      this.tabHeld = false;
      if (this.tabsOld) this.renderTabs();
      this.keepKeyboard();
      if (!this.tabsEl.contains(document.activeElement)) this.tabKeys = false;
    });
  };
  private tabDragged = false;

  private renderTabs(): void {
    const at = this.sheets.findIndex((s) => s.id === this.active?.id);
    if (at >= 0) this.tabAt = at;
    this.tabsOld = this.tabHeld;
    if (this.tabHeld) {
      for (const t of this.tabsEl.querySelectorAll<HTMLElement>('[role="tab"]')) {
        const on = t.dataset.sheet === String(this.active?.id);
        t.classList.toggle("active", on);
        t.setAttribute("aria-selected", String(on));
      }
      return;
    }
    const tabs = this.sheets.map((s) => {
      const on = this.active?.id === s.id;
      return el("button", {
        class: `tab${on ? " active" : ""}`, role: "tab", "aria-selected": on ? "true" : "false", "aria-haspopup": "menu", "aria-controls": this.gridWrap.id, title: this.sheetTitle(s), "data-sheet": String(s.id),
        onmousedown: (e: MouseEvent) => this.tabDown(s, e),
        onclick: (e: MouseEvent) => this.pressTab(s, e),
        oncontextmenu: (e: MouseEvent) => { e.preventDefault(); this.sheetTabMenu(s, e.clientX, e.clientY); },
        // S.07: drag a sheet tab onto another to move it there.
        draggable: "true",
        ondragstart: (e: DragEvent) => { this.holdTabs(); this.tabDragged = true; e.dataTransfer?.setData("application/x-alephgrid-sheet", String(s.index)); },
        ondragover: (e: DragEvent) => { if (e.dataTransfer?.types.includes("application/x-alephgrid-sheet")) e.preventDefault(); },
        ondrop: async (e: DragEvent) => {
          const from = Number(e.dataTransfer?.getData("application/x-alephgrid-sheet"));
          if (!Number.isInteger(from) || from === s.index) return;
          e.preventDefault();
          await this.moveSheet(from, s.index);
        },
      }, this.agents.marks.some((m) => m.sheet === s.name) && !on && !this.locks.get(s.index)?.sheet ? el("span", { class: "tab-agent", "aria-hidden": "true" }) : null, el("span", { class: "tab-name" }, s.name),
        this.locks.get(s.index)?.sheet ? el("span", { class: "tab-lock", title: "Protected" }, icon("lock", 12), el("span", { class: "sr-only" }, ", protected")) : null,
        this.agents.marks.some((m) => m.sheet === s.name) ? el("span", { class: "sr-only" }, ", changed by an agent") : null,
        s.tables?.some((t) => this.materialized.some((m) => m.table === t.name && m.stale)) ? el("span", { class: "tab-stale" }, el("span", { "aria-hidden": "true" }, " •"), el("span", { class: "sr-only" }, ", out of date")) : null,
        s.color ? el("span", { class: "tab-color", "aria-hidden": "true", style: `background:${s.color}` }) : null,
        on ? el("span", { class: "tab-menu", role: "presentation", title: "Rename, move, color, hide or delete",
          onclick: (e: MouseEvent) => { e.stopPropagation(); this.openTabMenu(s, (e.currentTarget as HTMLElement).parentElement!); } }, icon("chevron", 12)) : null);
    });
    const open = this.sheets.find((s) => s.id === this.active?.id);
    if (open) this.grid.setLabel(`Sheet ${open.name}`);
    const tabsHadFocus = this.tabsEl.contains(document.activeElement);
    this.tabsEl.replaceChildren(...tabs);
    // Whole tabs: the open one is in view, and a side with more tabs fades out.
    edges(this.tabsEl);
    // ARIA tabs: only the active tab is in the Tab order; arrow keys move between tabs.
    const current = tabs.find((t) => t.classList.contains("active")) ?? tabs[0];
    this.roomForTab();
    if (current && this.active && this.active.id !== this.tabShown) { this.tabShown = this.active.id; this.showTab(); }
    for (const t of tabs) t.tabIndex = t === current ? 0 : -1;
    if (tabsHadFocus) tabs.find((t) => t.tabIndex === 0)?.focus();
    this.renderExplorer();
  }

  /** The row of tabs is never narrower than the open one, so that its name is not cut. */
  private roomForTab(): void {
    const open = this.tabsEl.querySelector<HTMLElement>(".tab.active");
    if (open?.offsetWidth) this.tabsEl.style.setProperty("--tab-open", `${open.offsetWidth}px`);
  }

  /** Bring the open sheet's tab into view. */
  private showTab(): void {
    const box = this.tabsEl.getBoundingClientRect(), tab = this.tabsEl.querySelector(".tab.active")?.getBoundingClientRect();
    if (tab && (tab.left < box.left || tab.right > box.right)) this.tabsEl.scrollLeft += tab.left - box.left;
  }

  /** The sheet whose tab was last brought into view. */
  private tabShown = -1;

  /** What a sheet holds, for its tab's tooltip. */
  private sheetTitle(s: SheetInfo): string {
    if (!s.tables?.length) return s.name;
    return [s.name, ...s.tables.map((t) => {
      const linked = this.linked.get(t.name);
      return `${formatCount(t.total_rows)} rows · ${t.columns.length} columns${linked ? ` · linked to ${linked.link.schema}.${linked.link.source_table}, ${freshness(linked)}` : ""}${this.snapshotNote(t.name)}`;
    })].join(" · ");
  }

  /** The pointer goes down on a sheet's tab: the sheet opens with the press, so that a key pressed
   *  before the pointer is up again is for that sheet, and not for the cell just left. */
  private tabDown(s: SheetInfo, e: MouseEvent): void {
    // After a drag a browser may send the next press without a pointerdown. The one before it may not be
    // over yet: the row of tabs is not drawn again under this one.
    this.holdTabs();
    this.tabPresses = e.detail;
    this.tabOpened = -1;
    this.tabKeys = false;
    // While a formula is being written, a click on a tab shows that sheet for picking references;
    // the field keeps the focus (the edit still belongs to its own cell).
    if (this.pickingFormula() || this.formulaHome(s.index)) { e.preventDefault(); return; }
    if (e.button || e.ctrlKey) return;
    this.tabOpened = s.id;
    this.tabKeys = true;
    this.pressSheet(s);
    // Refused text keeps the keyboard. Else the tab has it until the pointer is up, or it could not
    // be dragged; a key gives it to the cells before that (see `keyOnTab`).
    if (this.typing()) e.preventDefault();
  }

  /** A key on a tab that a press opened, and that has the focus from that press: it is for the cells. */
  private keyOnTab = (e: KeyboardEvent): void => {
    const on = document.activeElement;
    if (!this.tabKeys || ["Shift", "Control", "Meta", "Alt"].includes(e.key)) return;
    if (on && on !== document.body && !this.tabsEl.contains(on)) { if (!this.tabHeld) this.tabKeys = false; return; }
    e.stopPropagation();
    this.grid.focus();
    this.grid.onKey(e);
  };

  /** The toolbar button that the pointer pressed last. A key on the toolbar walks along it, and stays. */
  private toolPressed: Element | null = null;
  private keyOnTool = (e: KeyboardEvent): void => { if ((e.target as Element).closest?.(".toolbar")) this.toolPressed = null; };
  /** A toolbar button was pressed with the pointer and is done: what is typed next is for the cells,
   *  unless something opened that has the keyboard. The panel of "More tools" stays as it is. */
  private toolClicked = (e: MouseEvent): void => {
    const tool = (e.target as Element).closest?.(".toolbar button");
    if (!tool) return;
    this.toolPressed = e.detail > 0 ? tool : null;
    const on = document.activeElement;
    // A button with a menu keeps the keyboard until something is chosen, though its menu may come a
    // moment later: Escape goes back to it.
    if (this.toolPressed && !tool.hasAttribute("aria-haspopup") && (on === tool || !on || on === document.body) && !this.barEdit) this.toCells();
  };
  /** So it is after a command of the menu bar, or of a menu that a pressed toolbar button opened. */
  private commandDone = (e: Event): void => {
    const opener = e.target as Element;
    if ((opener === this.toolPressed || opener.closest(".menubar")) && !this.barEdit) this.toCells();
  };

  /** A click on a sheet's tab, or a key on it; the second click of a double click renames the sheet.
   *  The tabs are drawn again when a sheet opens, so the event of a double click may never come:
   *  presses are counted. */
  private pressTab(s: SheetInfo, e: MouseEvent): void {
    // Some browsers count the click from one again when the tab under the pointer is a new one; the
    // press itself is counted by the system. A key has no count.
    const again = this.tabPressed === s.id && e.detail > 0 && Math.max(e.detail, this.tabPresses) > 1;
    const opened = this.tabOpened === s.id && e.detail > 0;
    this.tabPressed = again ? -1 : s.id;
    // Text that was refused holds the person there: no question about a name over it.
    if (again && !readOnly(this.role) && !this.pickingFormula() && !this.typing()) this.renameSheet(s);
    else if (!opened) this.pressSheet(s);
  }
  private tabPressed = -1;
  private tabPresses = 0;
  /** The sheet that the press under way opened. */
  private tabOpened = -1;
  /** Until the cells have the keyboard after that. */
  private tabKeys = false;

  /** A sheet that carries its Table's name is renamed with it. */
  private renameSheet(s: SheetInfo): void {
    if (s.tables?.[0]?.name === s.name) void this.renameTable(s.name);
    else void this.renameDialog("Rename sheet", s.name, (name) => this.rpc.call("sheet_rename", { sheet: s.index, name, layout: this.aim.layout(s.id) ?? undefined }));
    // Typing replaces the old name.
    const field = document.activeElement;
    if (field instanceof HTMLInputElement) field.select();
  }

  /** A tab, or a name in the explorer, was pressed. What is typed next is for the cells, unless
   *  the arrows only passed by (`enter` false). */
  private pressSheet(s: SheetInfo, enter = true): void {
    this.choose();
    if (this.pickingFormula() || this.formulaHome(s.index)) { void this.showSheetForPicking(s.index); return; }
    if (this.openSheet(s.index) && enter) this.grid.focus();
  }

  /** Whether the bar holds a formula of sheet `index` while another one is shown for picking cells:
   *  its own tab leads back to it, and the formula goes on. */
  private formulaHome(index: number): boolean {
    return !!this.formulaOrigin && this.formulaOrigin.index === index && !!this.active && this.active.index !== index
      && document.activeElement === this.formulaInput && this.formulaInput.value.startsWith("=");
  }

  /** What had the focus is gone (a tab that was drawn again, a menu, the button of a question): the cells have it now,
   *  when no dialog is open over them. */
  private keepKeyboard(): void {
    if ((!document.activeElement || document.activeElement === document.body) && !document.querySelector("[aria-modal=true]")) this.grid.focus();
  }

  /** U.04a: every sheet in a searchable list (the tab bar may not show them all). */
  private openSheetList(anchor: HTMLElement): void {
    sheetList(anchor, this.sheets.map((s) => ({ name: s.name, active: this.active?.id === s.id, open: () => void this.chooseSheet(s.index).then((went) => { if (went) this.toCells(); }),
      ...(s.tables?.length ? { detail: `${formatCount(s.tables[0].total_rows)} rows` } : {}) })));
  }

  private snapshotNote(table: string): string {
    const m = this.materialized.find((x) => x.table === table);
    if (!m) return "";
    return ` · Snapshot of a query, ${ago(m.refreshed_at)}${m.stale ? " (out of date: a source changed)" : ""}`;
  }

  /** How often the person chose a sheet. A sheet that opens by itself, once the server made it,
   *  gives way to one chosen in the meantime. */
  private chosen = 0;
  private choose(): void {
    this.chosen++;
    this.gap?.end();
  }

  /** Open a sheet because the person asked for it (on its Table `table`). */
  private async chooseSheet(index: number, table?: string): Promise<boolean> {
    this.choose();
    return table === undefined ? this.openSheet(index) : this.openTable(table);
  }

  /** Read the sheets again, to open a new one: false when the person chose another one `since`
   *  then, which stays open (unless it is gone). */
  private async loadNew(since = this.chosen): Promise<boolean> {
    await this.loadItems();
    return since === this.chosen || !this.activeSheet();
  }

  /** Open what was just made: a sheet by its index, a Table by its name. */
  private async openMade(made: number | string, since = this.chosen): Promise<boolean> {
    if (!this.leaveTyped()) { await this.loadItems(); return false; }
    return this.whileAway(MADE, async () => await this.loadNew(since) && (typeof made === "number" ? this.openSheet(made) : this.openTable(made)));
  }

  /** Open the sheet that holds table `name`, on its first record. */
  private async openTable(name: string): Promise<boolean> {
    const find = () => this.sheets.find((s) => s.tables?.some((t) => t.name === name));
    if (!find() && !await this.loadNew()) return false;
    const sheet = find();
    if (!sheet) { toast(`The sheet of ${name} is hidden or gone. “Unhide sheet…” in a tab's menu shows it again.`, "error"); return false; }
    if (this.active?.id !== sheet.id && !await this.openSheet(sheet.index)) return false;
    const area = this.model.named(name);
    if (area && this.here() !== area) this.grid.select({ r: Math.min(1, area.lastRow), c: area.c0 });
    return true;
  }

  /** Column labels, for the headers; a failure leaves the headers without them. */
  private async loadLabels(): Promise<void> {
    if (!features().governance) return;
    try {
      this.labels = await labelApi.list(this.meta.id);
      // Columns not sized by hand widen for their label tag, so name and tag both show.
      this.showWidths();
      this.grid.invalidate();
    } catch { /* the labels are chrome; the grid works without them */ }
  }

  /** How each Table of the open sheet formats its columns, and the values they allow. */
  private async loadTableSettings(): Promise<void> {
    await Promise.all(this.model.tables.map(async (area) => {
      try {
        const [presentation, rules] = await Promise.all([this.rpc.call("presentation", { table: area.name }), this.rpc.call("validations", { table: area.name })]);
        area.presentation = presentation;
        area.rules = rules;
      } catch { /* shown unformatted */ }
    }));
    this.showWidths();
    this.formatBarEl.sync?.();
    this.totals.refresh();
    this.rulesPanel?.refresh();
    this.grid.invalidate();
  }

  /** Whether something is being typed in a cell or in the bar. */
  private typing(): boolean { return !!this.grid.editField() || !!this.barEdit; }

  /** Entries that were typed and are not answered yet. */
  private entries = new Set<Promise<boolean>>();
  private entry(work: Promise<boolean>): Promise<boolean> {
    const over = work.catch(() => false).finally(() => this.entries.delete(over));
    this.entries.add(over);
    return work;
  }

  /** Every entry on its way is answered: false when one of them was refused. */
  private async saved(): Promise<boolean> { return (await Promise.all(this.entries)).every(Boolean); }

  /** End what is typed in a cell or in the bar, in the cell it was typed in, as with Enter: at once,
   *  and the answer comes later. False when it is refused without asking the server: the person
   *  stays there, with the text to be corrected. */
  private leaveTyped(): boolean {
    const open = () => this.grid.editField() ?? (this.barEdit ? this.formulaInput : null);
    // Refused already, and as it was: it is not asked again.
    if (!open() || this.formulaProblem.hidden) {
      this.grid.leaveEditor();
      if (this.barEdit) this.commitFormulaBar();
    }
    open()?.focus();
    return !open();
  }

  /** The cells have the keyboard, unless something is typed in one already. */
  private toCells(): void { if (!this.grid.editField()) this.grid.focus(); }

  /** The keyboard while no cell can have it (see `whileAway`). `page`: the workbook is being left. */
  private gap: { field: HTMLTextAreaElement; page: boolean; end: () => void } | null = null;

  /** Do `work` while the place that keys are for does not exist: a sheet that is being made, another
   *  page, a sheet that somebody took away. What is typed then goes into a field of its own; `label`
   *  says what is going on. With `keep` the plain text typed there is the start of an entry: it is
   *  given to `keep` when the work is done, unless another key (Enter, an arrow, a command) came too.
   *  Else it is entered nowhere, and the person is told what was not entered, and `why`; that waits
   *  for the end of the word. `text` was typed before. `here`: the cells are there, and a press on
   *  one ends the wait; Enter or Tab ends the entry then, and only what follows it is not entered. */
  private async whileAway({ label, why, page = false, text = "", keep, here = false }: { label: string; why: string; page?: boolean; text?: string; keep?: (text: string) => boolean; here?: boolean }, work: () => Promise<boolean>): Promise<boolean> {
    let failed = "";
    const run = () => work().catch((e) => { failed = sentence((e as Error).message); toastError(e); return false; });
    // After any other message, which this one replaces.
    const tell = (typed: string) => window.setTimeout(() => { if (!this.disposed) toast(`${failed ? `${failed} ` : ""}${typed ? `“${typed}” was` : "The keys you pressed were"} not entered: ${why}.`, "error", 15_000); });
    const on = document.activeElement;
    // Who writes in a question or in a panel goes on there.
    if (this.gap || this.disposed || on?.closest("[aria-modal=true], .right-panel, .dock, .find-bar")) {
      if (text) tell(text);
      return run();
    }
    const field = el("textarea", { class: "sr-only", "aria-label": label, autocomplete: "off", spellcheck: false });
    field.value = text;
    let pressed = !!text, plain = !!keep, last = 0, closed = null as { key: string; shiftKey: boolean; text: string; more: boolean } | null;
    // Not for a moment that nobody notices.
    const shown = window.setTimeout(() => this.busy(label), 150);
    const cells = [this.grid.host, this.formulaBarEl!];
    const end = (went = false) => {
      if (this.gap?.field !== field) return;
      const had = document.activeElement === field;
      this.gap = null;
      clearTimeout(shown);
      if (this.busyEl.textContent === label) this.busy(null);
      for (const e of cells) e.inert = false;
      field.remove();
      if (this.disposed) return;
      if (had) this.toCells();
      let rest = field.value;
      if (went && plain && had && keep!(closed ? closed.text : rest)) {
        if (!closed) return;
        const { key, shiftKey } = closed;
        document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
        if (!closed.more) return;
        rest = rest.slice(closed.text.length);
      }
      if (pressed) tell(rest.trim().replace(/\s+/g, " "));
    };
    this.gap = { field, page, end };
    for (const type of ["paste", "copy", "cut", "drop"]) field.addEventListener(type, (e) => { e.stopPropagation(); if (type === "paste" || type === "drop") { plain = false; pressed = true; } });
    field.addEventListener("input", () => { pressed = true; last = Date.now(); });
    field.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (["Shift", "Control", "Meta", "Alt", "AltGraph", "CapsLock"].includes(e.key)) return;
      last = Date.now();
      // While a word is composed, its keys are for the word.
      if (e.isComposing || e.key === "Dead" || e.key === "Process") return;
      // The person does not want to wait for it.
      if (e.key === "Escape") { e.preventDefault(); this.choose(); return; }
      const mod = (e.ctrlKey || e.metaKey) && !e.getModifierState("AltGraph");
      if (closed) {
        closed.more = true;
        if (e.key === "Backspace" && field.value.length <= closed.text.length) e.preventDefault();
      }
      else if (plain && !mod && !e.altKey && (e.key === "Enter" || e.key === "Tab")) {
        e.preventDefault();
        closed = { key: e.key, shiftKey: e.shiftKey, text: field.value, more: false };
        return;
      }
      // The caret is at the end already.
      if (plain && e.key === "End" && !mod && !e.shiftKey) { e.preventDefault(); return; }
      if (!closed && (mod || (e.key.length > 1 && !(e.key === "Backspace" && !e.altKey && field.value)))) plain = false;
      pressed = true;
      if (e.key === "Tab" || /^F\d/.test(e.key) || (mod && !/^[acvxyz]$/i.test(e.key))) e.preventDefault();
    });
    field.addEventListener("blur", (e) => {
      const to = e.relatedTarget as Element | null;
      if (this.gap?.field === field && (!to || cells.some((x) => x.contains(to)))) field.focus({ preventScroll: true });
    });
    this.root.append(field);
    field.focus({ preventScroll: true });
    for (const e of cells) e.inert = !(here && e === this.grid.host);
    let went = false;
    try {
      went = await run();
      // The end of a word that is not entered is not entered either.
      while (this.gap?.field === field && !page && pressed && !(went && plain && !closed?.more) && Date.now() - last < 600) await new Promise((ok) => setTimeout(ok, 50));
      return went;
    } finally { end(went); }
  }

  /** An entry in the selected cell began before its sheet was there: it goes on in the cell. */
  private startWith = (text: string): boolean => {
    if (text) this.grid.startEdit(text);
    return !text || !!this.grid.editField();
  };

  /** What the selected cell holds is still being read: it is opened to be changed when that is here,
   *  in the bar or in place, and never empty before. */
  private async openWhenKnown(bar: boolean): Promise<void> {
    const { r, c } = this.grid.active, id = this.active!.id;
    const here = () => !this.disposed && this.active?.id === id && this.grid.active.r === r && this.grid.active.c === c;
    this.grid.show({ r, c });
    const elsewhere = () => this.gap?.end();
    let began = this.began(r, c);
    this.grid.host.addEventListener("pointerdown", elsewhere, true);
    await this.whileAway({ here: true, label: "Loading the cell…", why: "the cell was still being loaded", keep: (text) => {
      if (!bar) { this.grid.startEdit(); this.grid.typeOn(text); return !!this.grid.editField(); }
      this.refreshFormulaValue();
      const field = this.formulaInput;
      field.focus();
      field.setSelectionRange(field.value.length, field.value.length);
      if (text) { field.setRangeText(text, field.value.length, field.value.length, "end"); field.dispatchEvent(new Event("input", { bubbles: true })); }
      return true;
    } }, async () => {
      // The bar is for the cell that is selected when the person's own command is done.
      if (bar) { await this.rearranged; if (here()) began = this.began(r, c); }
      const end = Date.now() + 30_000;
      while (here() && !this.known(r, c) && Date.now() < end) await new Promise((ok) => setTimeout(ok, 10));
      if (!here() || !this.known(r, c)) return false;
      const now = this.whereNow({ r, c, began });
      if (now?.r !== r || now.c !== c || (!began.table && began.lay && !await this.sameCells(id, began.lay))) throw new Error("Rows or columns were added, deleted or moved.");
      return true;
    });
    this.grid.host.removeEventListener("pointerdown", elsewhere, true);
  }

  /** Open a sheet that is there: at once. What is typed is ended first, and saved in its own cell;
   *  false when that was refused, or the sheet is gone. */
  private openSheet(index: number): boolean {
    const info = this.sheets.find((s) => s.index === index);
    // The open sheet stays as it is.
    return !!info && this.leaveTyped() && (this.active?.id === info.id || this.showSheet(info.index));
  }

  /** Where the person was in each sheet, by its id, while the workbook is open. */
  private sheetPlaces = new Map<number, GridPlace>();

  private showSheet(index: number, chosen = true): boolean {
    const info = this.sheets.find((s) => s.index === index);
    if (!info) return false;
    // Keys that wait for a cell of this sheet (after Mod+arrow) are not for the next one.
    const late = this.grid.stopWaiting();
    if (late) toast(`“${late}” was not entered: another sheet was opened before its cell was found.`, "error", 15_000);
    if (this.active) this.sheetPlaces.set(this.active.id, this.grid.place());
    this.gridWrap.querySelector(".empty")?.remove();
    closeFilterPopup();
    this.look.leave();
    this.active = { id: info.id, index, name: info.name };
    this.grid.setLabel(`Sheet ${info.name}`);
    this.cellCard?.clear();
    this.sparklines.clear();
    this.imagesLayer?.clear();
    this.shapesLayer?.clear();
    this.circles = false;
    this.slicersLayer?.clear();
    this.specialPanel?.drop();
    this.checks?.clear();
    this.checks?.soon(0);
    this.commentCells.clear();
    this.applySheet(info, true);
    if (chosen) this.aimNow();
    this.renderTabs();
    this.showAgentMarks();
    if (this.painter.on) this.painter.show();
    const place = this.sheetPlaces.get(info.id);
    if (place) {
      // The person was past the end of a short sheet: it is that long again.
      const r = Math.max(place.active.r, place.anchor.r), c = Math.max(place.active.c, place.anchor.c);
      this.model.grow(r >= this.model.rowCount() ? r + 200 : 0, c >= this.model.columns().length ? c + 6 : 0);
      this.showWidths(true);
      this.grid.setPlace(place);
    } else {
      this.grid.scrollToTop();
      // Start on the first record, not on its header.
      const first = this.model.tables[0];
      this.grid.select(first ? { r: Math.min(1, first.lastRow), c: first.c0 } : { r: 0, c: 0 });
    }
    this.look.enter();
    void this.loadComments();
    return true;
  }

  /** Show `info`: from scratch (`reset`), or as a newer state of the open sheet. */
  private applySheet(info: SheetInfo, reset: boolean): void {
    const tables = () => this.model.tables.map((a) => a.info.columns.map((c) => c.name).join("\n")).join("\n\n");
    const before = reset ? null : tables();
    if (reset) {
      this.model.open(info);
      for (const x of this.rowEntries) { const area = this.model.named(x.table); if (area) this.patchRecords(area, x.edits); }
      this.sheetLayout = null;
      this.grid.setMerges([]);
      this.chartsLayer.clear();
      void this.loadSheetCharts();
      void this.pivots.load();
      if (info.tables?.length) void this.loadLabels();
    } else {
      this.model.update(info);
    }
    this.showWidths(reset);
    this.showRowSizes();
    void this.loadSheetLayout();
    if (tables() !== before) void this.loadTableSettings();
    this.totals.refresh();
    this.slicersLayer.refresh();
    this.renderTableState();
    this.grid.invalidate();
  }

  /** Everything around the grid that says something about the current Table. */
  private renderTableState(): void {
    this.updateToolbar();
    this.renderRows();
    this.renderStale();
    this.renderSnapshot();
    this.showSource();
    // The SQL workspace says when the grid shows less than the whole table (U.05).
    this.sql?.gridChanged();
  }

  private hintEl = el("p", { class: "sheet-hint", hidden: true }, "Paste data, drop a file, or ", el("button", { type: "button", onclick: () => this.getData() }, "connect a database"), ".");

  /** An empty sheet says how to fill it, until something is in it. */
  private showHint(): void {
    const empty = !!this.active && !this.model.tables.length && !this.model.info?.rows && !this.chartsLayer.list().length && !readOnly(this.role) && !this.holdsText();
    this.hintEl.hidden = !empty;
    if (empty && !this.hintEl.isConnected) this.gridWrap.append(this.hintEl);
  }

  /** Whether a cell near the start shows something: the sheet's own count of rows can be older. */
  private holdsText(): boolean {
    for (let r = 0; r < 60; r++) for (let c = 0; c < 26; c++) if (this.model.cells.cell(r, c)?.[0]) return true;
    return false;
  }

  /** The status bar's row count: all rows, or how many of them the filter keeps. */
  private renderRows(): void {
    this.showHint();
    const area = this.table();
    this.rowsEl.classList.toggle("filtered", !!area?.filtered);
    if (!area) { this.rowsEl.replaceChildren(); this.rowsEl.title = ""; return; }
    const { row_count, total_rows, view } = area.info;
    const rows = (n: number) => `${formatCount(n)} row${n === 1 ? "" : "s"}`;
    this.rowsEl.replaceChildren(el("span", { class: "row-count-text" }, area.filtered ? `${formatCount(row_count)} of ${rows(total_rows)}` : rows(total_rows)),
      ...(area.filtered && !readOnly(this.role) ? [el("button", { type: "button", onclick: () => void this.clearFilter() }, "Clear filter")] : []));
    this.rowsEl.title = [area.name, ...view.filters.map(describeFilter), ...view.sort.map((k) => `Sorted by ${k.column}, ${sortPhrase(area.info.columns.find((x) => x.name === k.column)?.kind ?? "text", k.desc)}`)].join("\n");
  }

  private async clearFilter(): Promise<void> {
    const area = this.table();
    // The button that was used goes away with the filter: back to the cells.
    this.grid.focus();
    if (!area) await this.clearRangeFilter();
    else await this.setView(area, { sort: area.info.view.sort, filters: [] });
  }

  /** Another reply about the open sheet's ordinary cells: take it over. */
  private sheetReplied(info: SheetInfo): void {
    this.sheets = this.sheets.map((s) => (s.id === info.id ? { ...info, tables: s.tables } : s));
    if (this.active?.id === info.id) this.applySheet(info, false);
    this.model.cells.refresh();
    this.grid.invalidate();
    this.selectionStats();
  }

  private refreshRun: Promise<void> = Promise.resolve();
  private refreshWaiting: Promise<void> | null = null;
  private refreshRecords = false;

  /** Read the sheets again and redraw the open one; its Tables' records too with `records`.
   *  Calls made while one waits its turn share it (a burst of events is one refresh). */
  private refreshSheet(records = false): Promise<void> {
    this.refreshRecords ||= records;
    return this.refreshWaiting ??= this.refreshRun = this.refreshRun.then(async () => {
      this.refreshWaiting = null;
      const all = this.refreshRecords;
      this.refreshRecords = false;
      if (!this.active || this.disposed) return;
      // Cell values may have changed: look the active cell's error up again when data arrives.
      this.cellNoteKey = "";
      try {
        const sheets = await this.readSheets();
        if (this.disposed) return;
        this.takeSheets(sheets);
        this.follow();
        this.model.cells.refresh();
        if (all) for (const a of this.model.tables) a.cache.refresh();
        this.renderTabs();
        this.grid.invalidate();
        this.selectionStats();
      } catch (e) {
        if (!this.disposed) toastError(e);
      }
    });
  }

  /** Cells that still show an earlier result, as the server last counted them. */
  private waitingCells = 0;

  /** Say in words that formula results are being worked out, unless they arrive almost at once. */
  private showCalculating(waiting: number): void {
    const had = this.waitingCells;
    this.waitingCells = waiting;
    if (!waiting) {
      window.clearTimeout(this.calculatingTimer);
      this.calculatingTimer = 0;
      this.calculatingEl.textContent = "";
      this.calculatingEl.title = "";
      // Nothing waits any more: no cell may stay marked as if it did.
      if (had) this.redrawCells();
      return;
    }
    const say = () => {
      const n = this.waitingCells;
      this.calculatingEl.textContent = `Calculating ${formatCount(n)} formula${n === 1 ? "" : "s"}…`;
      this.calculatingEl.title = n === 1 ? "It still shows its last result" : "They still show their last results";
    };
    if (this.calculatingEl.textContent) { say(); return; }
    if (this.calculatingTimer) return;
    // The cells that wait are marked when they are read again: with the note, not before it, so
    // that results which arrive at once do not flicker.
    this.calculatingTimer = window.setTimeout(() => {
      this.calculatingTimer = 0;
      if (!this.waitingCells) return;
      say();
      this.redrawCells();
    }, 250);
  }

  private redrawCells(): void {
    if (!this.active) return;
    this.model.cells.refresh();
    this.cellNoteKey = "";
    this.grid.invalidate();
    this.selectionStats();
  }

  /** Say when a Table's order or filter rests on out-of-date formula results, or could not be
   *  applied, with a way out. */
  private renderStale(): void {
    const area = this.model.tables.find((a) => a.info.filter_failed || a.stale);
    this.gridWrap.classList.toggle("stale-results", !!area?.stale);
    this.staleNote.hidden = !area;
    if (!area) { this.staleNote.replaceChildren(); return; }
    const table = area.name;
    const button = (text: string, run: () => Promise<unknown>) => el("button", { class: "btn btn-small", onclick: () => { run().catch(toastError); } }, text);
    this.staleNote.replaceChildren(...(area.info.filter_failed
      ? [`The filter of ${table} could not be applied, so every row counts. `, button("Clear filter", () => this.setView(area, { sort: area.info.view.sort, filters: [] }))]
      : [`${table} is sorted or filtered by a formula column whose results are out of date${area.stale === "recalculating" ? "; they are being worked out" : ""}. `, area.stale === "recalculating"
        ? button("Cancel", () => this.rpc.call("cancel_recalculation", { table }))
        : button("Recalculate", async () => { await this.rpc.call("recalculate", { table }); await this.refreshSheet(true); })]));
  }

  /** Refresh the sheets, their settings and everything shown. */
  private async resync(): Promise<void> {
    try {
      await this.refreshSheet(true);
      await this.loadTableSettings();
      await this.loadItems();
      // What lies over the cells may be other than it was too (a version was restored).
      await Promise.all([this.loadSheetCharts(), this.pivots.load(), this.loadComments()]);
      this.auditAgain();
    } catch (e) {
      toastError(e);
    }
  }

  /** Change a Table's sort and filters, for everyone (plan B2). */
  private async setView(area: TableArea, view: Pick<ViewSpec, "sort" | "filters">): Promise<void> {
    if (readOnly(this.role)) { this.refuse("Only an editor can sort or filter: everyone sees the same view."); return; }
    const old = area.info.view;
    const label = JSON.stringify(old.sort) !== JSON.stringify(view.sort) ? "Sorting…" : "Filtering…";
    // Asked for at a column's name: the cells below it are what comes next. A word typed before the
    // answer is not a new name for the column.
    if (this.grid.active.r === 0 && this.here() === area) this.grid.select({ r: 1, c: this.grid.active.c });
    const before = this.grid.selection();
    this.busy(label);
    await this.rearranging(async () => { try {
      await this.rpc.request("table_view_set", { table: area.name, sort: view.sort, filters: view.filters, base_view_rev: area.info.view_rev },
        { onProgress: (pct) => this.busy(`${label} ${Math.round(pct)}%`) });
      await this.refreshSheet();
      // The new order starts at its first record, unless the user selected something or began to
      // type while it was worked out: the reply then must not pull the selection back.
      if (this.model.named(area.name) && sameRange(before, this.grid.selection()) && !this.grid.editField()) {
        this.grid.scrollToTop();
        this.grid.select({ r: 1, c: this.model.at(this.grid.active.c)?.name === area.name ? this.grid.active.c : area.c0 });
      }
    } catch (e) {
      if ((e as RpcError).code === "conflict") {
        await this.refreshSheet(true);
        toast("Someone else changed the sort or filter first. This is their view; make your change again if you still want it.", "error");
      } else toastError(e);
    } finally {
      this.busy(null);
    } });
  }

  // -------------------------------------------------------------- selection

  /** A chart is selected: the name box and the formula bar speak of it, not of a cell. */
  private chartSelected(chart: PlacedChart | null): void {
    this.grid.setQuiet(!!chart);
    if (chart) {
      // On a narrow window the Chart panel is under the grid: it leaves the chart this much height
      // (the column letters, the chart, and the part of a row above and below it).
      this.right.el.parentElement?.style.setProperty("--chart-room", `${Math.ceil(chart.height * this.grid.getZoom()) + 76}px`);
      clearTimeout(this.statsTimer);
      this.statsSeq++;
      this.statsEl.textContent = "";
      this.cellRef.textContent = "Chart";
      const title = chart.title || this.chartsLayer.data?.title;
      this.formulaInput.value = title && title !== chartName(chart) || chart.title ? `${title} · ${readsText(chart)}` : readsText(chart);
      this.showProblem(null);
      this.showCellNote(false);
      this.grid.setReferences([]);
    } else this.onSelection(this.grid.selection(), this.grid.active);
    this.chartPanel?.sync();
    this.rulesPanel?.sync();
  }

  private onSelection(range: Range, active: Cell): void {
    this.formatBarEl.sync?.();
    this.tracePanel?.moved();
    this.checks?.moved();
    this.pivots?.selected(active.r, active.c);
    if (this.findBar.isOpen && !this.findBar.moving) {
      // Once, at the end of a drag.
      clearTimeout(this.findTimer);
      this.findTimer = window.setTimeout(() => { if (this.active) this.findBar.follow(this.findTarget(this.active)); }, 120);
    }
    if (this.chartsLayer?.selected) return;
    clearTimeout(this.statsTimer);
    this.statsSeq++;
    this.statsEl.textContent = "";
    this.cellRef.textContent = !this.active ? ""
      : range.r0 === range.r1 && range.c0 === range.c1
        ? this.look.range({ r0: active.r, c0: active.c, r1: active.r, c1: active.c }, `${columnLetter(active.c)}${active.r + 1}`)
        : this.look.range(range, `${columnLetter(range.c0)}${range.r0 + 1}:${columnLetter(range.c1)}${range.r1 + 1}`);
    if (!(this.formulaOrigin || this.barEdit) || document.activeElement !== this.formulaInput) {
      this.refreshFormulaValue();
      this.showProblem(null);
    }
    const area = this.here();
    this.formulaInput.title = area?.column(active.c)?.formula && active.r > 0 ? "Computed column: editing this changes every row" : "";
    // The current Table may be another one now.
    const table = this.table()?.name;
    if (table !== this.shownTable) { this.shownTable = table; this.renderTableState(); }
    else this.showTableGroup();
    this.showChartable();
    this.showCellNote();
    this.cellCard?.show(true);
    this.selectionStats();
    // The rules panel speaks of these cells now; once, at the end of a drag.
    clearTimeout(this.rulesTimer);
    this.rulesTimer = window.setTimeout(() => this.rulesPanel?.sync(), 120);
  }

  /** The totals of the selection, for the status bar; asked again when cells change. */
  private selectionStats(): void {
    const range = this.grid.selection(), area = this.model.at(range.c0);
    if (area && range.c0 === range.c1) this.tableSelectionStats(area, range, range.c0);
    else this.areaSelectionStats(range);
  }

  private shownTable: string | undefined;
  private rulesTimer = 0;
  private findTimer = 0;

  /** Sum and count of the selected records in the active column, computed on the server. */
  private tableSelectionStats(area: TableArea, range: Range, c: number): void {
    const col = area.column(c)!;
    const start = Math.max(range.r0, 1) - 1, end = Math.min(range.r1, area.lastRow);
    clearTimeout(this.statsTimer);
    const seq = ++this.statsSeq;
    if (end - start < 2) { this.statsEl.textContent = ""; return; }
    this.statsTimer = window.setTimeout(async () => {
      try {
        const s = await this.rpc.call("stats", { view_id: area.info.view_id, column: col.name, start, end });
        if (seq !== this.statsSeq) return;
        this.showStats(s, isNumericKind(col.kind) && !!s.count ? "numbers" : col.kind === "date" || col.kind === "datetime" ? "dates" : "count", `${col.name}: `);
      } catch { /* selection moved on */ }
    }, 250);
  }

  /** The totals, short in the row and in full in its tooltip. */
  private showStats(s: Partial<Record<"sum" | "avg" | "min" | "max", CellValue>> & { count: number }, what: "numbers" | "dates" | "count", name = ""): void {
    // A sum or an average of dates says nothing: they have a first and a last one.
    const parts = (write: (v: CellValue | undefined) => string) => [
      ...(what === "numbers" ? [`Sum ${write(s.sum)}`, `Avg ${write(s.avg)}`] : []),
      ...(s.count ? [`Count ${formatCount(s.count)}`] : name ? ["Count 0"] : []),
      ...(what === "numbers" ? [`Min ${write(s.min)}`, `Max ${write(s.max)}`] : what === "dates" && s.count ? [`Earliest ${dayText(s.min)}`, `Latest ${dayText(s.max)}`] : []),
    ];
    this.statsEl.replaceChildren(name, ...parts(shortStat).map((t, i) => el("span", { "data-stat": t.split(" ")[0].toLowerCase() }, `${i ? "  ·  " : ""}${t}`)));
    this.statsEl.title = name + parts(formatStat).join("\n");
    this.statsEl.setAttribute("aria-label", this.statsEl.title.replace(/\n/g, ", "));
    this.fitStats();
  }

  /** Whole items only: what has no room goes, the least needed first. All are in the tooltip. */
  private fitStats(): void {
    const items = [...this.statsEl.querySelectorAll<HTMLElement>("[data-stat]")];
    for (const i of items) i.hidden = false;
    for (const name of ["max", "min", "latest", "earliest", "avg", "count"]) {
      if (this.statsEl.scrollWidth <= this.statsEl.clientWidth) return;
      const item = items.find((i) => i.dataset.stat === name);
      if (item) item.hidden = true;
    }
  }

  /** Totals of any other selection: several columns, whole ones, a Table's and the cells beside
   *  it. The server adds them up, from the cells' values and not their display, so a percent, a
   *  currency or a date counts as the number it holds. */
  private areaSelectionStats(range: Range): void {
    clearTimeout(this.statsTimer);
    const seq = ++this.statsSeq;
    if (!this.active || (range.r0 === range.r1 && range.c0 === range.c1)) { this.statsEl.textContent = ""; return; }
    const sheet = this.active.index;
    this.statsTimer = window.setTimeout(async () => {
      try {
        const ask = (c0: number, c1: number) => this.rpc.call("area_stats", { sheet, range: gridRange({ ...range, c0, c1 }) });
        const s = await ask(range.c0, range.c1);
        if (seq !== this.statsSeq) return;
        // Dates are counted and not added up; alone, they have a first and a last one.
        this.showStats(s.dates && !s.numbers ? { count: s.count, min: serialDay(s.earliest ?? null), max: serialDay(s.latest ?? null) } : s, s.numbers ? "numbers" : s.dates ? "dates" : "count");
      } catch { /* the selection moved on */ }
    }, 200);
  }

  /** Where Ctrl/Cmd and an arrow goes from a cell: the edge of the filled cells, with a Table
   *  read as plain data; past the last of them, the edge of the grid. */
  private async jump(from: Cell, dr: number, dc: number): Promise<Cell | null> {
    if (!this.active) return null;
    const direction = dr > 0 ? "down" : dr < 0 ? "up" : dc > 0 ? "right" : "left";
    const e = await this.rpc.call("area_edge", { sheet: this.active.index, row: from.r, column: from.c, direction });
    if (e.end) {
      return { r: dr > 0 ? this.model.rowCount() - 1 : dr < 0 ? 0 : from.r, c: dc > 0 ? this.model.columns().length - 1 : dc < 0 ? 0 : from.c };
    }
    if (this.model.grow(e.row >= this.model.rowCount() ? e.row + 200 : 0, e.column >= this.model.columns().length ? e.column + 6 : 0)) this.showWidths(true);
    return { r: e.row, c: e.column };
  }

  private refreshFormulaValue(): void {
    if (this.chartsLayer?.selected) return;
    // What is typed in the cell stays in the bar too, whatever is read meanwhile.
    const typed = this.grid.editField();
    if (typed) { this.formulaInput.value = typed.value; return; }
    const { r, c } = this.grid.active;
    this.formulaInput.value = !this.active ? "" : this.barText(r, c);
  }

  /** What the bar shows for a cell of the open sheet. */
  private barText(r: number, c: number): string {
    const area = this.model.at(c), formula = r > 0 ? area?.column(c)?.formula : undefined;
    if (formula) return formula.startsWith("=") ? formula : `=${formula}`;
    return area ? this.model.editText(r, c) : this.look.shown(this.model.cells.draft(r, c) ?? this.model.editText(r, c), r, c);
  }

  // ------------------------------------------------------------------ edits

  /** Whether typing in `cell` edits it in place; otherwise say why not, or open what does. */
  private beforeEdit(cell: Cell, typed?: string): boolean {
    if (!this.active) return false;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return false; }
    const { r, c } = cell;
    const locked = this.lockAt(r, c);
    if (locked) { this.explainLock(locked, cell); return false; }
    if (this.pivots.readOnly(r, c)) {
      this.explainLock({ title: "This cell belongs to a pivot table", text: "Change its fields, or the data it reads.", actions: [{ label: "Pivot table fields", run: () => this.pivots.fields(r, c) }] }, cell);
      return false;
    }
    const area = this.model.at(c);
    if (!area) {
      const beside = r === 0 ? this.model.addsColumnTo(c) : undefined;
      // A formula is meant for the cell; a word names the new column.
      if (beside && typed !== "=") { void this.columns.addDialog(beside, { name: typed }); return false; }
      if (r < MAX_SHEET_ROWS) return true;
      this.refuse(`Ordinary cells stop at row ${formatCount(MAX_SHEET_ROWS)}. Add a column to the Table to put a value on every row.`);
      return false;
    }
    if (area.readOnly) { this.refuse(this.connectedNote(area)); return false; }
    if (r === 0) return true;
    const col = area.column(c)!;
    if (area.isRecord(r)) {
      if (!col.formula) return true;
      // An SQL formula has its own dialog; a spreadsheet one is edited in any of its cells.
      if (!this.model.computes(r, c)) { void this.columns.formulaDialog(area, col); return false; }
      if (typed === undefined || typed.startsWith("=")) return true;
      this.refuseValue(area, col);
      return false;
    }
    if (r <= this.rowsEnd(area) + 1 && area.canAppend && !col.formula) return true;
    this.refuse(this.pastEndNote(area));
    return false;
  }

  /** A calculated column takes no typed value: say so, with the way to have one. */
  private refuseValue(area: TableArea, col: Column): void {
    toast(`${col.name} is a formula column: it is worked out for every row. Change its formula, or turn it into values.`, "error", 6000,
      { label: "Convert to values", run: () => void this.columns.convert(area, col) });
  }

  private connectedNote(area: TableArea): string {
    const link = this.linked.get(area.name), name = sourceName(area.info, link);
    if (link && !writable(link)) return `This table is connected to ${name}, and nothing is written back to this source. Make an editable copy.`;
    return `This table is connected to ${name} and is read-only. Make an editable copy, or turn on write-back.`;
  }

  /** Why nothing can be typed below a Table's records here. */
  private pastEndNote(area: TableArea): string {
    return area.canAppend ? `These rows belong to ${area.name}. Type in row ${formatCount(area.lastRow + 2)} to add a row.`
      : `These rows belong to ${area.name}. Clear its sort and filter to add rows under the last one.`;
  }

  private toggleCheck(cell: Cell): void {
    const { model } = this.aim, area = model.at(cell.c);
    const value = area?.value(cell.r, cell.c);
    if (!area) {
      const own = model.cell(cell.r, cell.c), text = model.editText(cell.r, cell.c);
      if (own?.kind !== "check" || !this.beforeEdit(cell)) return;
      if (text.startsWith("=")) { this.refuse("This checkbox follows a formula. Change the formula, or the cells it reads."); return; }
      void this.commitEdits([{ ...cell, value: own.on ? "FALSE" : "TRUE", base: model.base(cell.r, cell.c) }]);
      return;
    }
    if (typeof value !== "boolean" || !this.beforeEdit(cell)) return;
    void this.commitEdits([{ ...cell, value: value ? "false" : "true", base: value }]);
  }

  /** The rows that a command is for are not there as they were shown: nothing was sent. */
  private moved(why: string, records = false): null {
    toast(why, "error");
    this.turnedDown++;
    this.rpc.outdated = true;
    void this.refreshSheet(records);
    return null;
  }

  /** The same for a dialog, which shows it. */
  private gone(why: string, records = false): Error {
    this.rpc.outdated = true;
    void this.refreshSheet(records);
    return new Error(why);
  }

  /** The row that the record has now that was in row `r` of a Table, and the arrangement it is in; null when that
   *  cannot be told any more. */
  private rowNow(area: TableArea, r: number, aim: Aim): { r: number; generation: Seen<number> | undefined } | null {
    const record = aim.past ? aim.table(area)?.record(r - 1) : undefined;
    const now = !aim.past ? r : record === undefined ? undefined : this.rowOf(area, record, r);
    const shown = now === undefined ? undefined : area.cache.generations(now - 1, now - 1);
    if (now === undefined || (shown!.size && !(shown!.size === 1 && shown!.has(area.generation ?? NaN)))) return null;
    return { r: now, generation: area.generation === undefined ? undefined : sure(area.generation, "the record is in it") };
  }

  /** Put `count` empty rows into a Table, before the record that the person saw in row `r`, or after it. */
  private async insertRecords(area: TableArea, r: number, count: number, after: boolean, made: number, aim: Aim): Promise<boolean> {
    // What somebody else changed is read first: that record can be in another row now.
    if (aim.past) { await this.refreshRun; await this.rowsRead(); }
    area = this.model.named(area.name) ?? area;
    const now = this.rowNow(area, r, aim);
    if (!now) { this.moved(ROWS_MOVED, true); return false; }
    const at = now.r + (after ? 1 : 0), { view_id, view_rev } = area.info;
    if (this.made) this.made = { ...this.made, r0: at, r1: at + count - 1 };
    await this.rpc.request("insert_rows", { view_id, view_rev, generation: now.generation, at: at - 1, count }, { made });
    return true;
  }

  /** The ids of the records in sheet rows [r0, r1] as the user saw them, so a change lands on those
   *  records wherever they are by then. Rows never loaded are looked up, in the arrangement that was
   *  on screen; null (said to the user) when that one is gone. */
  private async recordIds(area: TableArea, r0: number, r1: number, aim: Aim): Promise<Seen<number[]> | null> {
    const count = r1 - r0 + 1;
    if (count > MAX_COPY_CELLS) {
      this.refuse(`Nothing was changed: that is ${formatCount(count)} rows, and at most ${formatCount(MAX_COPY_CELLS)} are changed at once.`);
      return null;
    }
    try { return await aim.records(area, r0, r1) ?? this.moved(ROWS_MOVED, true); }
    catch (e) { toastError(e); return null; }
  }

  /** [`shownLayout`] for a paste, which waits instead of giving up: when the shown rows come
   *  from two layouts (an undo or a change by someone else is still arriving), the sheet is
   *  refreshed first and the layout looked up again. */
  private async pasteLayout(index: number, r0: number, r1: number, aim: Aim): Promise<Seen<number> | null> {
    if (this.active?.index === index && aim.layout(this.active.id, r0, r1) === null) { await this.refreshSheet(); await this.cellsRead(); }
    return this.shownLayout(index, r0, r1, aim);
  }

  /** Sheet `index`'s layout for rows [r0, r1] as shown (see `SheetInfo.layout`), or null (said to the user)
   *  while a refresh mixes layouts, or when the sheet is not the one that was there. */
  private shownLayout(index: number, r0: number, r1: number, aim = this.aim): Seen<number> | null {
    return this.layoutSeen(this.idOf(index), r0, r1, aim) ?? this.moved(SHEET_MOVED);
  }
  private layoutSeen(id: number, r0: number, r1: number, aim: Aim): Seen<number> | null | undefined {
    return id === this.active?.id && id !== aim.sheet ? undefined : aim.layout(id, r0, r1);
  }
  /** The same for a dialog or a panel, which has its sheet by the id and shows itself why nothing was sent. */
  private stamp(id: number, { row, rows = 1 }: { row: number; rows?: number }): Seen<number> {
    const layout = this.layoutSeen(id, row, row + rows - 1, this.aim);
    if (layout !== null && layout !== undefined) return layout;
    throw this.gone(SHEET_MOVED);
  }

  /** Report a refused change. A conflict over values offers to overwrite them (`retry`
   *  resends without the values the edit was based on); one over moved rows or cells only
   *  refreshes, since the positions it named are out of date. `about`: see `askOverwrite`. */
  private reportConflict(e: unknown, retry?: () => void, whole = "", about?: () => Refused | undefined): void {
    const err = e as RpcError;
    if (err.code === "conflict" && !err.moved && retry) {
      this.askOverwrite(`${err.message}. Refreshed to show ${err.message.startsWith("someone else") ? "their change" : "what is there"}.`, retry, about?.());
    } else if (whole) {
      this.refuse(`${whole} ${err.message}.`);
    } else {
      toast(err.message, "error");
    }
  }

  /** Ask whether to go over what is there; `again` does it. The button had the keyboard, and it is gone by then.
   *  `about`: the typed value that it is about. That is not lost with the question: when nobody answers, because another
   *  message takes its place or its time is over, the value goes to the note. */
  private askOverwrite(text: string, again: () => void, about?: Refused): void {
    const shown = toast(text, "error", 4000, { label: "Overwrite", run: () => { this.keepKeyboard(); again(); } }, about && (() => this.toNote(about)));
    this.question = { shown, about };
  }
  private question?: { shown: HTMLElement; about?: Refused };
  /** The question that waits for an answer. A typed value that is refused meanwhile does not take its place: it goes to
   *  the note (`keepTyped` with `note`). */
  private asking(): WorkbookScreen["question"] { return this.question?.shown.isConnected ? this.question : undefined; }
  /** The typed value that a question is about; nothing for a paste and other changes of many cells. The question tells the
   *  person what its cell has now, so it goes on from that (see `fromNow`), which is `read` meanwhile. */
  private typedValue(sheet: number, edits: GridEdit[], why: string, read: (e: GridEdit) => Promise<CellValue | undefined>): Refused | undefined {
    const [e] = edits;
    if (edits.length !== 1 || !e.typed || e.value === null) return undefined;
    const x = this.refusedEntry(placeOf(sheet, e), e.value, e.value.length, why);
    void this.fromNow(sheet, e, read(e)).then((now) => Object.assign(x, placeOf(sheet, now)));
    return x;
  }

  /** Save edits: of a Table's records, of a column's name (its header cell), and of ordinary
   *  cells; records and ordinary cells together are one step. What cannot be edited is left out
   *  and said; with `whole` (what the message starts with) nothing is saved then. */
  private async commitEdits(edits: GridEdit[], force = false, whole = "", aim = this.aim): Promise<boolean> {
    if (!this.active || !edits.length) return true;
    const { id } = this.active, entered = nextTurn();
    edits = edits.map((e) => ({ ...e, entered: e.entered ?? entered }));
    if (!force && aim.past && !edits.some((e) => e.began)) {
      const now = aim.sheet === id ? this.nowAt(aim, id, edits) : null;
      if (!now) { this.moved(whole ? `${whole} ${SHEET_MOVED}` : SHEET_MOVED, true); return false; }
      edits = now;
    } else if (edits.length === 1 && edits[0].began && !force) {
      const now = this.whereNow(edits[0]);
      if (!now) return this.strayed(id, edits[0]);
      edits = [now];
    }
    const [one] = edits;
    if (one.typed && unfinished(one.value)) { this.keepDraft(placeOf(id, one), one.value!, one.value!.length, UNFINISHED); return false; }
    if (edits.length === 1 && !whole && one.value?.trimStart().startsWith("=") && this.model.computes(one.r, one.c)) {
      return this.commitCalculated(id, one, force);
    }
    if (edits.length === 1 && !whole && one.value !== null && this.model.computes(one.r, one.c) && this.model.at(one.c)) {
      this.refuseValue(this.model.at(one.c)!, this.model.at(one.c)!.column(one.c)!);
      return false;
    }
    const plain: GridEdit[] = [], headers: GridEdit[] = [];
    const records = new Map<TableArea, GridEdit[]>();
    let refused = "";
    for (const e of edits) {
      const area = this.model.at(e.c);
      if (!area) {
        if (e.r < MAX_SHEET_ROWS) plain.push(e);
        else if (e.value !== null) refused = `Ordinary cells stop at row ${formatCount(MAX_SHEET_ROWS)}.`;
      } else if (area.readOnly) refused = this.connectedNote(area);
      else if (e.r === 0) headers.push(e);
      else if (area.column(e.c)!.formula) { if (e.value !== null || whole) refused = `${area.column(e.c)!.name} is a formula column. Change its formula, or choose Convert to values in its menu.`; }
      else if (!area.isRecord(e.r) && !area.canAppend) { if (e.value !== null) refused = this.pastEndNote(area); }
      else if (area.isRecord(e.r) || e.value !== null) {
        const list = records.get(area);
        if (list) list.push(e); else records.set(area, [e]);
      }
    }
    if (headers.length > 1 || (headers.length && edits.length > 1)) refused ||= "The header row was left as it is: rename one column at a time.";
    else if (headers.length) return this.renameHeader(headers[0]);
    // Checked before anything is sent, so no part of the change is saved without the rest.
    const [[area, list] = []] = records;
    let stop = records.size > 1 ? "One change covers the cells of one table at a time." : whole && refused;
    if (area && list) {
      if (list.length === 1 && list[0].value?.startsWith("=") && !force) stop ||= "Rows of a table hold values. Use Add column to work out one for every row.";
      // Added records follow the last one without a gap.
      // Those that are being added now count.
      const end = this.rowsEnd(area);
      const added = [...new Set(list.filter((e) => e.r > end).map((e) => e.r))].sort((a, b) => a - b);
      if (added.some((r, i) => r !== end + 1 + i)) stop ||= this.pastEndNote(area);
    }
    if (stop) { if (whole || !this.keepTyped(id, edits, stop)) this.refuse(whole ? `${whole} ${stop}` : stop); return false; }
    let ok = true;
    if (area && list && plain.length) {
      const over = (list: GridEdit[]) => list.map((e): GridEdit => { const over = this.overWhat(e.r, e.c); return over && over !== "undo" ? { ...e, over, base: undefined } : !area.isRecord(e.r) && this.model.at(e.c) === area ? { ...e, added: {} } : e; });
      const [records, cells] = [over(list), over(plain)];
      ok = await this.inTableOrder((made) => this.inSheetOrder(() => this.entering(made, () => this.commitAcross(id, area, records, cells, force, whole, made, aim))));
    } else if (area && list) {
      const held = this.showRows(area, list);
      ok = await this.inTableOrder((made) => this.entering(made, () => this.commitTableEdits(area, held, force, whole, made, aim)));
    } else if (plain.length) {
      // Shown at once, though an earlier entry is still being saved: the next edit starts from it.
      const held = this.showCells(plain), lay = plain[0].began?.lay ?? this.lay(id, plain.reduce((r, e) => Math.min(r, e.r), Infinity), aim);
      const [only] = plain, formula = plain.length === 1 && only.value?.trimStart().startsWith("=") ? only.value : null;
      // In the order in which they were typed, with an Undo among them.
      ok = await this.inSheetOrder((made) => this.entering(made, async () => {
        const value = edits.length === 1 && !force && !await this.ruleAllows(id, held[0]) ? null
          : formula === null ? only.value ?? "" : await this.formulaParses(placeOf(id, held[0]), formula, made);
        if (value === null) { this.cellsSettled(id, held, false, false); this.grid.invalidate(); return false; }
        if (formula !== null) held[0] = { ...held[0], value };
        return this.commitSheetEdits(id, held, force, lay, made);
      }));
    }
    if (refused) this.refuse(refused);
    return ok && !(refused && !records.size && !plain.length);
  }

  /** What an edit of the cell that begins now is checked against; undefined while that is not known
   *  (see `GridEdit.over`): then it is settled when the edit is sent. */
  private baseOf(r: number, c: number, { model } = this.aim): CellValue | undefined {
    if (this.overWhat(r, c, model)) return undefined;
    const base = model.base(r, c);
    return base === undefined ? this.guess(r, c, model)?.base : base;
  }
  /** What the person saw last in a cell that is not read now, when that was, and in which record (see known.ts). A cell
   *  that was never read counts as empty, if they see that it is not there yet (`seen`, see `sees`): when it is not
   *  empty, the server refuses, and they are asked. Null for one that is not compared, or is read, and for a new row. */
  private guess(r: number, c: number, model: SheetModel, seen = true): Pick<GridEdit, "base" | "since" | "record"> | null {
    const area = model.at(c);
    if ((area && !area.isRecord(r)) || model.base(r, c) !== undefined) return null;
    const was = model.was(r, c);
    if (was?.value === undefined && !seen) return null;
    return { base: was?.value ?? (area ? null : ""), since: was?.since ?? NEVER, ...(was?.record === undefined ? {} : { record: was.record }) };
  }
  /** Tells of each cell of `area` whether the person sees that it is not read yet: when it is the only one, when it is on
   *  the screen, or around the cell they are at, which is what the screen shows next. Of a selection that is larger than a
   *  screen they see none: they mean all of it, whatever it holds. */
  private sees(area: CellArea, model: SheetModel): (r: number, c: number) => boolean {
    const { row, column, rows, columns } = area, { active } = this.grid, selected = areaOf(this.grid.selection());
    if (rows * columns === 1) return () => true;
    if ((rows > ROW_BLOCK || columns > COL_BLOCK) && areaContains(selected, row, column) && areaContains(selected, row + rows - 1, column + columns - 1)) return () => false;
    return (r, c) => model.inView(r, c) || (Math.abs(r - active.r) < ROW_BLOCK && Math.abs(c - active.c) < COL_BLOCK);
  }
  /** Cells that a person changes as they see them: what they clear, paste or pick goes into cells that are not read yet
   *  too. A tool that writes what it worked out knows the cells from somewhere else. */
  private claimed(edits: GridEdit[], { model } = this.aim): GridEdit[] {
    const seen = this.sees(boxOf(edits), model);
    return edits.map((e) => (e.base !== undefined || e.began ? e : { ...e, ...this.guess(e.r, e.c, model, seen(e.r, e.c)) }));
  }
  /** The latest change of ours in the cell that is still on its way. Formats alone are none for a cell that is not read:
   *  what it holds is as unknown after them. */
  private overWhat(r: number, c: number, model = this.model): GridEdit["over"] {
    const read = model.base(r, c) !== undefined;
    const last = [model.last(r, c), ...[...this.filling].filter((p) => p.id === this.active?.id && p.area && areaContains(p.area, r, c) && (read || !p.formats)).map((p) => p.write)]
      .reduce((a, b) => (b && (!a || b.turn > a.turn) ? b : a), undefined);
    return this.flipped && !model.at(c) && read && !(last && last.turn > this.flippedAt) ? "undo" : last ?? this.untold(r, c, model);
  }
  /** An entry of ours in an ordinary cell that is saved, but the server wrote it in another way and that
   *  was not read yet. What a record is checked against is read as its column's kind. */
  private untold(r: number, c: number, model: SheetModel): Write | undefined {
    const w = model.at(c) ? undefined : model.cells.unread(r, c);
    return w && told(w.text) === undefined ? w : undefined;
  }
  /** Whether what an edit of the cell starts from is known: it was read, or typed here, and no other
   *  change of ours that can cover it is on its way. */
  private known(r: number, c: number): boolean {
    return !this.flipped && ![...this.filling].some((p) => p.id === this.active?.id && (!p.area || areaContains(p.area, r, c))) && this.model.known(r, c);
  }

  /** Edits made over changes of ours that are answered now, with what each is checked against: never
   *  against nothing. A text says why they cannot be sent. `read`: what the server has in the cell of
   *  one; `records`: they are cells of a Table. */
  private async checked(edits: GridEdit[], read: (e: GridEdit) => Promise<CellValue | undefined>, records = false): Promise<GridEdit[] | string> {
    const lost = "the cell may have been changed elsewhere while the entry made in it just before was being saved.";
    const blind = "an earlier change was lost with the connection, and the cell may have been changed elsewhere since.";
    const unsure: { e: GridEdit; since: Since }[] = [], out: GridEdit[] = [];
    for (const e of edits) {
      let w = e.over;
      if (!w || w === "undo") {
        // What the cell had is not known, so the server could not compare it: as a fill, it does not go on alone.
        if (!compared([e]) && e.write && this.rpc.behindLost(e.write.turn)) return blind;
        out.push(e);
        continue;
      }
      const clears = e.value === null;
      // What was never sent left the cell as it was. So did what was refused with the one under it.
      while (w.over && (w.state === "unsent" || (clears && w.state === "refused" && w.over.state === "refused"))) w = w.over;
      const base = w.state === "saved" ? told(w.text) : w.base, now: GridEdit = { ...e, over: undefined, base };
      if (w.state === "refused") {
        if (w.text === undefined) return "the paste or fill made over this cell just before was refused.";
        if (!clears || !w.asked) return "the entry made in this cell just before was refused.";
        // It was refused for what the cell holds. Delete was pressed before the person saw that, so it is asked about in
        // its turn.
        out.push({ ...now, base: null, since: NEVER });
        continue;
      }
      if (!w.state || (w.state === "unsent" && base === undefined)) return lost;
      if (w.state === "saved" && base === undefined) unsure.push({ e: now, since: { at: w.at ?? 0 } });
      out.push(now);
    }
    if (!unsure.length) return out;
    // An amount or a date is written in another way there. It is read, and that is our own result
    // when nobody else changed the cell since.
    if (unsure.length > 50) return lost;
    try {
      for (const { e } of unsure) if ((e.base = await read(e)) === undefined) return lost;
      const [changed, unclear] = await this.byOthers(unsure, records);
      return changed.length || unclear.some(({ e }) => String(e.base ?? "") !== "") ? lost : out;
    } catch { return lost; }
  }
  /** Those of these cells that somebody else can have changed since (but not after `upTo`), as far as the history tells,
   *  and those of which it tells nothing: that is too long ago, or an address is another cell now. `layout`: how the
   *  cells lie now. If that was another way then, and something moved cells since, it can be any, whoever did that. */
  private async byOthers<T extends { e: GridEdit; since: Since }>(cells: T[], records: boolean, layout?: number, upTo = Infinity, opts: CallOptions = {}): Promise<[T[], T[]]> {
    const done = await this.rpc.request("history", { after: cells.reduce((n, x) => Math.min(n, x.since.at), Infinity), limit: 1000 }, opts);
    if (done.length >= 1000) return [[], cells];
    const now = done.filter((h) => h.revision <= upTo), moves = now.filter((h) => !STILL.includes(h.op)), ours = now.filter((h) => this.rpc.ours.has(h.revision));
    const theirs = now.filter((h) => !this.rpc.ours.has(h.revision) && !HARMLESS.includes(h.op) && h.op !== (records ? "sheet_set" : "edit"))
      .map((h) => ({ at: h.revision, cell: h.op === "sheet_set" ? /^Changed cell ([A-Z]+\d+)$/.exec(h.summary)?.[1] : undefined }));
    const moved = ({ since }: T) => !records && layout !== undefined && since.layout !== layout && moves.some((h) => h.revision > since.at);
    // What this page itself put into a cell is known, but not what its sort or its Undo brought there.
    const brought = ({ e, since }: T) => ours.some((h) => h.revision > since.at && ((!records && SORTS.includes(h.step?.label ?? h.op))
      || bringsBack(h, since.at, !!h.step && this.rpc.ours.has(h.step.step), (sinceOf(e)?.at ?? 0) >= 0)));
    const unclear = (x: T) => moved(x) || brought(x);
    return [cells.filter((x) => !unclear(x) && theirs.some((h) => h.at > x.since.at && (!h.cell || h.cell === `${columnLetter(x.e.c)}${x.e.r + 1}`))), cells.filter(unclear)];
  }
  /** What the server has now in the cells that edits replace, and those of them that hold something else than the person
   *  knew: somebody else changed it since, or the person never saw it (`NEVER`). What this page changed itself is known. */
  private async foreign(id: number, { edits, area, records = [] }: Replacing, opts: CallOptions = {}): Promise<{ now: (CellValue | undefined)[]; asks: { e: GridEdit; has?: CellValue }[] }> {
    const sheet = this.indexOf(id), known = edits.filter((e) => e.base !== undefined), unknown = { now: [], asks: known.map((e) => ({ e })) };
    if (!known.length) return { now: [], asks: [] };
    const range = boxOf(edits);
    if (sheet === undefined || range.rows * range.columns > MAX_COPY_CELLS) return unknown;
    try {
      const { cells, tables, revision } = await this.rpc.request("area_read", { sheet, range }, opts), t = area && tables.find((x) => x.table === area.name);
      // What waits to be sent to a source is not in its rows.
      const drafts = area?.writeBack ? new Drafts(await this.rpc.request("source_drafts", { table: area.name }, opts)) : undefined;
      const rows = new Map(t?.records.ids.map((id, i) => [id, t.records.rows[i]])), asks: { e: GridEdit; has?: CellValue }[] = [], other: { e: GridEdit; has: CellValue; since: Since }[] = [];
      const now = edits.map((e, i): CellValue | undefined => {
        if (e.base === undefined) return undefined;
        const cell = cells.rows[e.r - cells.row_start]?.[e.c - (cells.column_start ?? 0)], record = records[i] ?? NaN, column = area?.column(e.c)?.name ?? "", draft = drafts?.cell(record, column);
        const has = draft ? draft.value : area ? rows.get(record)?.[e.c - t!.column_start] : cell ? cell[2] ?? cell[0] : "";
        if (has !== undefined && String(has ?? "") === String(e.base ?? "")) return has;
        const read = sinceOf(e), mine = area ? this.mine.inRecord(area.name, record, column) : this.mine.inCell(id, e.r, e.c);
        const since = read && (mine.at > read.at ? mine : read);
        if (has === undefined || !since || since.at < 0) asks.push({ e, has }); else other.push({ e, has, since });
        return has;
      });
      const [changed, unclear] = other.length ? await this.byOthers(other, !!area, cells.layout, revision, opts) : [[], []];
      // One that is empty now has nothing to lose.
      asks.push(...changed, ...unclear.filter(({ has }) => String(has ?? "") !== "").map(({ e, has }) => ({ e: { ...e, since: NEVER }, has })));
      return { now, asks: asks.sort((a, b) => a.e.r - b.e.r || a.e.c - b.e.c) };
    } catch (e) { if ((e as RpcError).code === "unavailable") throw e; return unknown; }
  }
  /** The cells that this page changed last (see `Mine`). */
  private mine = new Mine();
  /** For `CallOptions.mend`, when what some of the cells have was only a guess. `again`: the same change, with what
   *  they have now. */
  private mender(id: number, parts: Replacing[], again: (...now: (CellValue | undefined)[][]) => object): CallOptions["mend"] {
    if (!parts.some((p) => p.edits.some(sinceOf))) return undefined;
    return async () => {
      const got = await Promise.all(parts.map((p) => this.foreign(id, p))), asks = got.flatMap((x) => x.asks);
      if (!asks.length) return again(...got.map((x) => x.now));
      return asks.every(({ e }) => (sinceOf(e)?.at ?? 0) < 0) ? `${unseen(asks.map((x) => x.e))}; nothing was changed` : null;
    };
  }
  /** The cells of a paste, a fill or a move that were on the screen when it was made and not read yet: the person did not
   *  see what it replaces there. Further down it goes over whatever there is, as always. `from`: the cells it takes its
   *  values from. */
  private blind({ then }: Aim, area: CellArea, from?: CellArea): GridEdit[] {
    const out: GridEdit[] = [], seen = this.sees(area, then);
    for (let r = area.row; r < area.row + area.rows; r++) for (let c = area.column; c < area.column + area.columns; c++) {
      const saw = seen(r, c) && !(from && areaContains(from, r, c)) ? this.guess(r, c, then) : null;
      if (saw) out.push({ r, c, value: null, ...saw });
    }
    return out;
  }
  /** The server does not compare what a paste, a fill or a move replaces. So the page looks first at the cells that the
   *  person did not see (see `blind`). True when something is there: then it asks, and nothing is sent. */
  private async covers(id: number, cells: Replacing, { did, name, again }: Asking, made: number): Promise<boolean> {
    if (!cells.edits.length) return false;
    const looked = this.rpc.hold();
    try {
      const { asks } = await this.foreign(id, cells, { keep: true, made, name }), there = asks.filter((x) => x.has === undefined || String(x.has ?? "") !== "");
      if (!there.length) return false;
      this.turnedDown++;
      this.askOverwrite(`Nothing was ${did}. ${unseen(there.map((x) => x.e), there.some((x) => x.has !== undefined))}.`, again);
      return true;
    } finally { looked(); }
  }
  /** What the server has now in an ordinary cell of sheet `id`, or in a record. */
  private async cellNow(id: number, e: GridEdit): Promise<CellValue | undefined> {
    const sheet = this.indexOf(id);
    if (sheet === undefined) return undefined;
    const cell = (await this.rpc.call("sheet_fetch", { sheet, row_start: e.r, row_count: 1, column_start: e.c, column_count: 1 })).rows[0]?.[0];
    return cell ? cell[2] ?? cell[0] : "";
  }
  private async recordNow(area: TableArea, e: GridEdit): Promise<CellValue | undefined> {
    const record = e.record ?? area.record(e.r - 1);
    const got = await this.rpc.call("fetch", { view_id: area.info.view_id, row_start: e.r - 1, row_count: 1, column_start: e.c - area.c0, column_count: 1 });
    return got.rows.length && (record === undefined || got.ids[0] === record) ? got.rows[0][0] : undefined;
  }
  private readonly checkedCells = (id: number, edits: GridEdit[]) => this.checked(edits, (e) => this.cellNow(id, e));
  private readonly checkedRows = (area: TableArea, edits: GridEdit[]) => this.checked(edits, (e) => this.recordNow(area, e), true);
  /** The answer to changes of ours: the ones made over them are checked by it. */
  private wrote(writes: (Write | undefined)[], state: Write["state"]): void {
    for (const w of writes) if (w && !w.state) { w.state = state; if (state === "saved") { w.at = this.rpc.savedAt; w.over = undefined; } }
  }

  /** Show edits of ordinary cells of the open sheet before the server confirms them. */
  private showCells(edits: GridEdit[]): GridEdit[] {
    const { cells } = this.model;
    const held = edits.map((e): GridEdit => {
      const over = this.overWhat(e.r, e.c) ?? (e.base === undefined ? e.began?.over : undefined), base = over ? undefined : e.base !== undefined ? e.base : this.model.base(e.r, e.c);
      const write: Write = { turn: nextTurn(), text: e.value ?? "", base, ...(over && over !== "undo" ? { over } : {}) };
      cells.patch(e.r, e.c, e.value ?? "", base === undefined ? undefined : String(base ?? ""), write);
      return { ...e, base, over, write };
    });
    this.grid.invalidate();
    return held;
  }
  private cellsSettled(id: number, edits: GridEdit[], ok: boolean, sent = true): void {
    this.wrote(edits.map((e) => e.write), ok ? "saved" : sent ? "refused" : "unsent");
    this.model.cells.settled(id, edits.map((e) => cellKey(e.r, e.c)), ok);
    if (!ok || !edits.length) return;
    const since: Since = { at: edits[0].write?.at ?? this.rpc.savedAt, layout: this.sheets.find((s) => s.id === id)?.layout }, box = boxOf(edits);
    for (const area of box.rows * box.columns === edits.length ? [box] : edits.slice(0, 200).map((e) => boxOf([e]))) this.mine.cells(id, area, since);
  }

  /** The same for records of a Table. Its sheet can be left and opened again meanwhile. */
  private showRows(area: TableArea, edits: GridEdit[]): GridEdit[] {
    const mine = this.newRows(area), rows = new Map(mine.map((e) => [e.r, e.added!]));
    let after = mine.at(-1)?.added;
    const held = edits.map((e): GridEdit => {
      const record = e.record ?? (area.isRecord(e.r) ? area.record(e.r - 1) : undefined);
      const added = record === undefined && e.r > area.lastRow ? rows.get(e.r) ?? e.added ?? {} : undefined;
      if (added && !rows.has(e.r)) { if (added !== after) added.after = after; rows.set(e.r, after = added); }
      const over = area.cache.last(e.r - 1, e.c - area.c0) ?? (e.base === undefined ? e.began?.over : undefined);
      const base = over ? undefined : e.base !== undefined ? e.base : (area.isRecord(e.r) ? area.value(e.r, e.c) : undefined);
      return { ...e, over, base, record, added, write: { turn: nextTurn(), text: e.value, base, ...(over ? { over } : {}) } };
    });
    this.patchRecords(area, held);
    this.rowEntries.add({ table: area.name, edits: held });
    this.grid.invalidate();
    return held;
  }
  /** Entries of ours in rows that are still being added to a Table, in the order they were made. */
  private newRows(area: TableArea): GridEdit[] {
    return [...this.rowEntries].filter((x) => x.table === area.name).flatMap((x) => x.edits.filter((e) => e.added && !e.added.refused));
  }
  /** The last row of a Table, with the ones that are being added. */
  private rowsEnd(area: TableArea): number { return this.newRows(area).reduce((n, e) => Math.max(n, e.r), area.lastRow); }
  /** The row of a record: `r`, or one near it when rows were added or deleted above. */
  private rowOf(area: TableArea, record: number, r: number): number | undefined {
    for (let d = 0; d <= 1000; d++) for (const x of [r - d, r + d]) if (x > 0 && area.record(x - 1) === record) return x;
    return undefined;
  }
  /** New rows of ours follow the last one there is now, which can be a row that somebody else added. */
  private placeNew(area: TableArea): void {
    const mine = this.newRows(area), rows = new Map<NewRow, number>();
    let next = area.lastRow;
    for (const { added, r } of mine) if (!rows.has(added!)) rows.set(added!, added!.record === undefined ? ++next : this.rowOf(area, added!.record, r) ?? r);
    if (mine.every((e) => rows.get(e.added!) === e.r)) return;
    const keys = new Map<string, string>();
    for (const e of mine) {
      const to = rows.get(e.added!)!;
      keys.set(cellKey(e.r - 1, e.c - area.c0), cellKey(to - 1, e.c - area.c0));
      e.r = to;
    }
    area.cache.moveOwn([...keys]);
    this.grid.invalidate();
  }

  /** Where an edit that begins in a cell stands. */
  private began(r: number, c: number, aim = this.aim, lay = this.lay(this.active!.id, r, aim)): Began {
    const { model } = aim, area = model.at(c), over = this.overWhat(r, c, model), since = over ? undefined : this.guess(r, c, model)?.since;
    if (!area) return { lay, over: this.untold(r, c, model), since };
    const record = area.isRecord(r) ? area.record(r - 1) ?? (over ? undefined : model.was(r, c)?.record) : undefined;
    const added = r > area.lastRow ? this.newRows(area).find((e) => e.r === r)?.added ?? {} : undefined;
    return { lay, table: area.name, column: area.column(c)?.name, record, generation: area.generation, order: area.order, added, since };
  }
  /** An edit, in the place its cell has now; null when that cannot be told. For ordinary cells the
   *  layout tells later whether they moved. */
  private whereNow<T extends { r: number; c: number; began?: Began; record?: number; added?: NewRow }>(e: T): T | null {
    const { began } = e;
    if (!began) return e;
    if (!began.table) return this.model.at(e.c) ? null : e;
    const area = this.model.named(began.table), j = area ? area.info.columns.findIndex((x) => x.name === began.column) : -1;
    if (!area || j < 0) return null;
    const c = area.c0 + j, { added } = began, record = began.record ?? added?.record;
    if (e.r === 0) return { ...e, c };
    if (record !== undefined) {
      const r = this.rowOf(area, record, e.r);
      if (r !== undefined) return { ...e, r, c, record };
      // The row was shown before, and is still not read: the record is named by its id.
      const same = began.generation === undefined || area.generation === undefined ? began.order === area.order : began.generation === area.generation;
      return same && area.record(e.r - 1) === undefined ? { ...e, c, record } : null;
    }
    if (!added) return (began.generation === undefined ? began.order === area.order : began.generation === area.generation) ? { ...e, c } : null;
    if (added.refused || !area.canAppend) return null;
    return { ...e, c, added, r: this.newRows(area).find((x) => x.added === added)?.r ?? this.rowsEnd(area) + 1 };
  }

  /** The edits of a command that was given before somebody else changed the sheet: each where its cell is now, with what
   *  the person saw in it. Null when that cannot be told of one: then none is made. */
  private nowAt(aim: Aim, id: number, edits: GridEdit[]): GridEdit[] | null {
    const lay = this.lay(id, edits.reduce((r, e) => Math.min(r, e.r), Infinity), aim), out: GridEdit[] = [];
    for (const e of edits) {
      const was = aim.model.at(e.c), over = this.overWhat(e.r, e.c, aim.model);
      // Rows after the last one: they come after the last one there is now.
      let last = was?.lastRow ?? 0;
      while (was && e.r > last && was.info.columns.some((_, j) => was.cache.pending(last, j))) last++;
      const after = was && e.r > last ? e.r - last : 0, began = this.began(e.r, e.c, aim, lay);
      const now = this.whereNow({ ...e, ...(after ? { r: 0 } : {}), base: e.base !== undefined || over ? e.base : aim.model.base(e.r, e.c), began: over && over !== "undo" ? { ...began, over } : began });
      if (!now) return null;
      out.push(after ? { ...now, r: this.rowsEnd(this.model.at(now.c)!) + after, base: undefined, began: undefined } : now);
    }
    return out;
  }

  /** Edits of Tables' records that are still being saved. */
  private rowEntries = new Set<{ table: string; edits: GridEdit[] }>();
  private rowsSettled(area: TableArea, edits: GridEdit[], ok: boolean): void {
    for (const x of this.rowEntries) if (x.edits === edits) this.rowEntries.delete(x);
    this.wrote(edits.map((e) => e.write), ok ? "saved" : "refused");
    if (!ok) for (const { added } of edits) if (added && added.record === undefined) added.refused = true;
    if (ok) for (const e of edits) { const record = e.record ?? e.added?.record, column = area.column(e.c)?.name; if (record !== undefined && column && e.write?.at !== undefined) this.mine.record(area.name, record, column, { at: e.write.at }); }
    const keys = edits.map((e) => cellKey(e.r - 1, e.c - area.c0)), shown = this.model.named(area.name);
    area.cache.settled(keys, ok);
    if (!shown || shown === area) return;
    if (ok) shown.cache.refresh();
    shown.cache.settled(keys, ok);
  }

  /** Typing over a column's header renames the column. */
  private async renameHeader(e: GridEdit): Promise<boolean> {
    const area = this.model.at(e.c)!;
    const name = area.column(e.c)!.name, to = e.value?.trim() ?? "";
    if (to === name) return true;
    const sheet = this.active!.id;
    if (!to) { this.refuse("A column needs a name. To remove the column, use Delete column in its menu."); return false; }
    try {
      await this.rpc.call("rename_column", { table: area.name, name, new_name: to });
      await this.refreshSheet();
      return true;
    } catch (err) { if (!this.keepTyped(sheet, [e], (err as Error).message)) toastError(err); return false; }
  }

  /** A value typed into one cell was refused: it is there again to be corrected, with the reason
   *  at the cell, and Escape brings the old value back. False for a paste and other changes of
   *  many cells, which say it themselves. `note`: it is not put back by itself. */
  private keepTyped(sheet: number, edits: GridEdit[], why: string, note = false): boolean {
    const [e] = edits;
    if (edits.length !== 1 || !e.typed || e.value === null) return false;
    this.keepDraft(placeOf(sheet, e), e.value, e.value.length, notSaved(why), false, note);
    return true;
  }

  /** An entry that was refused because somebody else had changed its cell. The person is told that, so it goes
   *  on from what the cell has now: the same question is not asked twice. A value of somebody else that comes after
   *  this one is a conflict again. One of this page is not: Overwrite enters there what was typed before this. */
  private async fromNow(id: number, e: GridEdit, read: Promise<CellValue | undefined>): Promise<GridEdit> {
    const since: Since = { at: this.rpc.revisions.last, layout: this.sheets.find((s) => s.id === id)?.layout };
    const base = await read.catch(() => undefined), now = afresh(e, base);
    return base === undefined ? e : { ...now, began: { ...now.began, since } };
  }

  /** What an entry is called when it is lost with the connection. */
  private entryName(edits: Pick<GridEdit, "r" | "c" | "value">[], whole = ""): string {
    const [{ r, c, value }] = edits, at = `${columnLetter(c)}${r + 1}`;
    if (edits.length > 1) return `${formatCount(edits.length)} cells ${whole ? "pasted" : edits.every((e) => e.value === null) ? "cleared" : "changed"} at ${at}`;
    const text = value?.trimStart().startsWith("=") ? this.look.shown(value, r, c) : value;
    return text ? `“${text.length > 40 ? `${text.slice(0, 40)}…` : text}” in ${at}` : `${at} cleared`;
  }

  /** The same for one whose cell may have another address now, or whose sheet is gone: it is said in
   *  a note, with its place, and not put back into a cell. `moved`: the cell at that address may be
   *  another one now. */
  private lost(sheet: number, edits: GridEdit[], why: string, moved = true): boolean {
    const [e] = edits;
    if (edits.length !== 1 || !e.typed || e.value === null) return false;
    this.keepDraft(moved ? { sheet, r: e.r, c: e.c } : placeOf(sheet, without(e)), e.value, e.value.length, `Not saved: ${why}`, false, moved ? "moved" : true);
    return true;
  }

  /** An entry whose cell is not known any more is not saved. */
  private strayed(sheet: number, e: GridEdit): false {
    const why = e.began?.added?.refused ? ROW_SAME : SHIFTED;
    if (!this.lost(sheet, [e], why)) this.refuse(`Not saved: ${why}`);
    this.grid.invalidate();
    return false;
  }

  /** Edits of a Table's records as they are sent. Existing records are named by id, so an edit
   *  lands on the right one even if rows moved meanwhile; rows after the end append by position.
   *  Each cell carries the value the user saw, so a collaborator's change to it is not silently
   *  overwritten. Null (said to the user) when the records can no longer be told. */
  private async tableEdits(area: TableArea, edits: GridEdit[], force: boolean, aim: Aim): Promise<{ cellEdits: (CellEdit & { base: CellEdit["base"] })[]; generation: Seen<number> | undefined } | null> {
    const last = area.lastRow;
    const ids = new Map<number, number>();
    const unknown: number[] = [];
    for (const r of new Set(edits.map((e) => e.r))) {
      if (r > last) continue;
      const id = edits.find((e) => e.r === r && e.record !== undefined)?.record ?? area.record(r - 1);
      if (id === undefined) unknown.push(r); else ids.set(r, id);
    }
    const seen = edits.map((e) => (force || e.r > last ? undefined : e.base));
    const names = edits.map((e) => area.column(e.c)!.name);
    const generation = area.generation !== undefined && edits.some((e) => e.r > last) ? sure(area.generation, "new rows come after the last one there is now") : undefined;
    if (unknown.length) {
      const first = unknown.reduce((a, r) => Math.min(a, r)), end = unknown.reduce((a, r) => Math.max(a, r));
      const found = await this.recordIds(area, first, end, aim);
      if (!found) return null;
      for (const r of unknown) ids.set(r, found[r - first]);
    }
    const cellEdits = edits.map((e, i) => ({ row: e.r - 1, column: names[i], value: e.value, record: ids.get(e.r), base: seen[i] }));
    return { cellEdits, generation };
  }

  /** Show edits of a Table's records before the server confirms them. */
  private patchRecords(area: TableArea, edits: GridEdit[]): void {
    for (const e of edits) {
      const kind = area.column(e.c)!.kind;
      const num = e.value !== null && isNumericKind(kind) ? Number(e.value) : NaN;
      const shown = kind === "bool" && /^(true|false)$/i.test(e.value ?? "") ? e.value!.toLowerCase() === "true" : Number.isFinite(num) ? num : e.value;
      area.cache.patch(e.r - 1, e.c - area.c0, shown, e.base, e.write);
    }
  }

  /** The server saved `out` into the Table, whose last record was in row `last`. */
  private async recordsSaved(area: TableArea, last: number, out: EditOutcome): Promise<void> {
    if (area.writeBack) await area.loadDrafts();
    else if (out.rows_appended > 0) {
      const info = await this.rpc.call("view_info", { view_id: area.info.view_id });
      area.appended(last, info.row_count, out.first_appended, out.rows_appended, info.generation);
      this.renderRows();
    }
    area.cache.refresh();
  }

  /** Send refused edits of a Table's sheet again, over what is there now. Another sheet may be
   *  open by the time the person asks: the Table's own is opened first. */
  private async overwrite(table: string, edits: GridEdit[], whole: string): Promise<void> {
    if (!this.model.named(table)) await this.openTable(table);
    if (this.model.named(table)) await this.commitEdits(edits, true, whole);
  }

  /** Records and the ordinary cells beside them, as one step: all of it is saved, or nothing. */
  private async commitAcross(id: number, area: TableArea, edits: GridEdit[], cells: GridEdit[], force: boolean, whole: string, made: number, aim: Aim): Promise<boolean> {
    const last = area.lastRow;
    const { view_id, view_rev } = area.info, sheet = this.indexOf(id);
    if (sheet === undefined) { this.refuse(`${whole || "Not saved."} The sheet is gone.`); return false; }
    if (edits.some((e) => e.added && e.r <= last)) { this.refuse(`${whole || "Not saved:"} ${MOVED}`); return false; }
    const [records, plain] = force ? [edits, cells] : [await this.checkedRows(area, edits), await this.checkedCells(id, cells)];
    if (typeof records === "string" || typeof plain === "string") { this.refuse(`${whole || "Not saved:"} ${typeof records === "string" ? records : plain as string}`); return false; }
    const beside = this.sheetInputs(sheet, plain, force, this.shownLayout(sheet, cells.reduce((a, e) => Math.min(a, e.r), Infinity), cells.reduce((a, e) => Math.max(a, e.r), 0), aim));
    const own = beside && await this.tableEdits(area, records, force, aim);
    if (!beside || !own) return false;
    const reads = [...new Set(cells.flatMap((e) => e.from ?? []))], copied = copiedInto(area, edits);
    const params = { sheet, view_id, edits: own.cellEdits, cells: beside.inputs, view_rev, ...(reads.length ? { reads } : {}), ...(copied ? { copied } : {}),
      layout: beside.layout, generation: own.generation };
    const mend = force ? undefined : this.mender(id, [{ edits: records, area, records: own.cellEdits.map((x) => x.record) }, { edits: plain }],
      (rows, cells) => ({ edits: own.cellEdits.map((x, i) => (rows[i] === undefined ? x : { ...x, base: rows[i] })), cells: beside.inputs.map((x, i) => (cells[i] === undefined ? x : { ...x, base: String(cells[i] ?? "") })) }));
    if (!this.fits(edits.length + cells.length, { op: "area_write", ...params })) return false;
    own.cellEdits.forEach((x, i) => { edits[i].record ??= x.record; });
    const rows = this.showRows(area, edits);
    const shown = this.active?.id === id ? this.showCells(cells) : [];
    try {
      // Not checked: most of what the cells had is read only now.
      const out = await this.rpc.request("area_write", params, { label: editLabel([...edits, ...cells], whole), name: this.entryName([...edits, ...cells], whole), made, mend });
      this.wrote([...rows, ...shown].map((e) => e.write), "saved");
      await this.recordsSaved(area, last, out.edit);
      this.rowsSettled(area, rows, true);
      this.sheetReplied(out.sheet);
      this.personEdited([...edits, ...cells], this.sheetNames.get(id));
      this.cellsSettled(id, shown, true);
      return true;
    } catch (e) {
      this.rowsSettled(area, rows, false);
      this.cellsSettled(id, shown, false);
      await this.refreshSheet(true);
      this.reportConflict(e, () => void this.overwrite(area.name, [...edits, ...cells], whole), whole);
      return false;
    }
  }

  private async commitTableEdits(area: TableArea, edits: GridEdit[], force: boolean, whole: string, made: number, aim: Aim, rebased = false): Promise<boolean> {
    // The rows typed before these are answered: these come after them, or are not saved without them.
    const rows = [...new Set(edits.flatMap((e) => e.added ?? []))], bad = rows.some((x) => x.refused || x.after?.refused);
    if (!bad) this.placeNew(area);
    for (const e of edits) if (e.added?.record !== undefined) { e.record = e.added.record; if (!e.over && e.base === undefined) e.base = null; }
    const last = area.lastRow, home = this.sheets.find((s) => s.tables?.some((t) => t.name === area.name)), sheet = home?.id;
    const { view_id, view_rev } = area.info;
    const away = () => sheet !== undefined && this.active?.id !== sheet;
    const now = bad ? rows.some((x) => x.refused) ? ROW_SAME : ROW_LOST : force ? edits : await this.checkedRows(area, edits);
    if (typeof now === "string") {
      this.rowsSettled(area, edits, false);
      this.grid.invalidate();
      if (whole || sheet === undefined || !this.lost(sheet, edits, now, bad)) this.refuse(`${whole || "Not saved:"} ${now}`);
      return false;
    }
    const own = await this.tableEdits(area, now, force, aim);
    if (!own) { this.rowsSettled(area, edits, false); if (sheet !== undefined) this.lost(sheet, edits, "the rows of the table changed meanwhile."); return false; }
    const { cellEdits, generation } = own;
    cellEdits.forEach((x, i) => { edits[i].record ??= x.record; });
    const copied = copiedInto(area, edits);
    const params = { view_id, edits: cellEdits, view_rev, ...(copied ? { copied } : {}), generation };
    if (!this.fits(cellEdits.length, { op: "edit", ...params })) { this.rowsSettled(area, edits, false); return false; }
    try {
      const mend = force || sheet === undefined ? undefined : this.mender(sheet, [{ edits: now, area, records: cellEdits.map((x) => x.record) }], (has) => ({ edits: cellEdits.map((x, i) => (has[i] === undefined ? x : { ...x, base: has[i] })) }));
      const saved = await this.rpc.request("edit", params, { label: editLabel(edits, whole), name: this.entryName(edits, whole), made, checked: !force && compared(now), mend });
      this.wrote(edits.map((e) => e.write), "saved");
      await this.recordsSaved(area, last, saved);
      for (const { added, r } of edits) if (added && added.record === undefined) added.record = saved.first_appended === undefined ? area.record(r - 1) : saved.first_appended + r - last - 1;
      this.rowsSettled(area, edits, true);
      const shown = this.model.named(area.name);
      if (shown && shown !== area && area.lastRow > last) await this.refreshSheet(true);
      this.personEdited(edits, home?.name);
      this.grid.invalidate();
      this.selectionStats();
      return true;
    } catch (e) {
      const err = e as RpcError;
      // Someone else added records first: new ones go after theirs (once).
      if (err.code === "conflict" && err.moved && !rebased && rows.length && edits.every((x) => x.added && x.record === undefined)) {
        await this.refreshSheet(true);
        // The number of rows can be here before the word of which ones they are.
        for (let i = 0; i < 300 && area.generation === generation && !this.disposed; i++) await new Promise((ok) => setTimeout(ok, 10));
        if (area.canAppend && area.lastRow > last) return this.commitTableEdits(area, edits, force, whole, made, aim, true);
      }
      if (err.code === "conflict") asked(edits);
      this.rowsSettled(area, edits, false);
      await this.refreshSheet(true);
      if (err.moved && !whole && sheet !== undefined && this.lost(sheet, edits, "rows of the table were added, deleted or moved before it was saved.")) return false;
      // Lost with the connection, or changed by somebody else: said as before.
      const note = err.code === "conflict" && !!this.asking();
      if ((note || away() || (err.code !== "conflict" && err.code !== "unavailable")) && !whole && sheet !== undefined) {
        if (err.code === "conflict" && edits.length === 1) edits = [await this.fromNow(sheet, edits[0], this.recordNow(area, edits[0]))];
        if (this.keepTyped(sheet, edits, err.message, note)) return false;
      }
      this.reportConflict(e, () => void this.overwrite(area.name, edits, whole), whole,
        whole || sheet === undefined ? undefined : () => this.typedValue(sheet, edits, notSaved(err.message), (x) => this.recordNow(area, x)));
      return false;
    }
  }

  /** Paste guard: refuse an edit the server would reject as too large, before sending it. */
  private fits(cells: number, frame: unknown): boolean {
    const tooMany = cells > this.maxEditCells;
    // The sent frame also carries its id and mutation id.
    const bytes = tooMany ? 0 : new TextEncoder().encode(JSON.stringify(frame)).length + 100;
    if (!tooMany && bytes <= this.maxMessageBytes) return true;
    const limit = tooMany ? this.maxEditCells : Math.max(1, Math.floor((cells * this.maxMessageBytes) / bytes));
    toast(`That paste is too large (${formatCount(cells)} cells; the limit is ${formatCount(limit)})`, "error");
    return false;
  }

  /** Edits of ordinary cells as they are sent. Each cell carries what it showed when editing
   *  began, and the request the sheet layout its addresses were read at, so a collaborator's
   *  edit or inserted row is not overwritten. Null while the layout is not known. */
  private sheetInputs(sheet: number, edits: GridEdit[], force: boolean, layout: Seen<number> | null): { inputs: (SheetInput & { base: string | undefined })[]; layout: Seen<number> } | null {
    // Only the open sheet's values are known: a formula can be saved while another one shows.
    const { cells } = this.model, open = this.active?.index === sheet;
    const inputs = edits.map((e) => {
      const base = force ? undefined : e.base !== undefined ? e.base : (open ? cells.loaded(e.r, e.c) : undefined);
      return { row: e.r, column: e.c, value: e.value ?? "", base: base === undefined ? undefined : String(base ?? "") };
    });
    return layout === null ? null : { inputs, layout };
  }
  /** The layout of sheet `id` now, whose cells were looked for (`sameCells`): they are where they were. */
  private layoutNow(id: number): Seen<number> | null {
    const info = this.sheets.find((s) => s.id === id);
    return info ? sure(info.layout, "its cells are where they were") : null;
  }
  /** Why a change of ordinary cells was not saved: at the cell where something was typed, else in a message, as
   *  the cells of a command are not always in view. */
  private unsaved(edits: GridEdit[], why: string): void { if (edits.some((e) => e.typed)) this.refuse(why); else toast(why, "error"); }

  /** Save edits of ordinary cells of sheet `id`, whichever is shown; they are on the screen already
   *  (see `showCells`). `lay`: how the sheets lay when they were typed, `made`: when that was. */
  private async commitSheetEdits(id: number, edits: GridEdit[], force: boolean, lay: Lay | undefined, made: number): Promise<boolean> {
    const settle = (ok: boolean) => this.cellsSettled(id, edits, ok);
    const reads = [...new Set(edits.flatMap((e) => e.from ?? []))];
    await this.afterUndo();
    const now = force ? edits : await this.checkedCells(id, edits);
    if (typeof now === "string") {
      settle(false);
      this.grid.invalidate();
      if (!this.lost(id, edits, now, false)) this.refuse(`Not saved: ${now}`);
      return false;
    }
    for (let turn = 0; ; turn++) {
      // Its place now: sheets may have moved since it was typed.
      const sheet = this.indexOf(id), same = !lay || await this.sameCells(id, lay);
      const own = sheet === undefined || !same ? null : this.sheetInputs(sheet, now, force, this.layoutNow(id));
      if (sheet === undefined || !own) {
        settle(false);
        this.grid.invalidate();
        if (!this.lost(id, edits, MOVED)) this.unsaved(edits, sheet === undefined ? "Not saved: the sheet is hidden or gone." : `Not saved: ${MOVED}`);
        return false;
      }
      const { inputs, layout } = own;
      if (!this.fits(inputs.length, { op: "sheet_set", sheet, inputs, layout })) { settle(false); return false; }
      // Text of several lines wraps: its row grows with it, in the same step.
      const tall = this.active?.id === id ? edits.filter((e) => e.value?.includes("\n") && !e.value.trimStart().startsWith("=")).slice(0, 1000) : [];
      const heights = [...new Map(tall.flatMap((e) => this.grownRows({ row: e.r, column: e.c, rows: 1, columns: 1 }, { wrap: true })).sort((a, b) => a.size - b.size).map((h) => [h.start, h])).values()];
      try {
        const info = await this.rpc.request("sheet_set", { sheet, inputs, ...(reads.length ? { reads } : {}), ...(heights.length ? { heights } : {}), layout },
          { label: editLabel(edits), name: this.entryName(edits), made, checked: !force && compared(now),
            mend: force ? undefined : this.mender(id, [{ edits: now }], (has) => ({ inputs: inputs.map((x, i) => (has[i] === undefined ? x : { ...x, base: String(has[i] ?? "") })) })) });
        this.sheetReplied(info);
        settle(true);
        this.personEdited(edits, this.sheetNames.get(id));
        return true;
      } catch (e) {
        const { code, moved } = e as RpcError;
        if (moved && lay && !turn) {
          await this.refreshSheet();
          const lies = this.sheets.find((s) => s.id === id)?.layout;
          // Only the sheets have other places: once more, to its new one.
          if (lies !== undefined && lies !== layout && await this.sameCells(id, lay)) continue;
        }
        if (code === "conflict") asked(edits);
        settle(false);
        await this.refreshSheet();
        if (this.active?.id === id && this.explainDataTable(e, edits[0])) return false;
        // Another cell is at that address now, so what it holds is no change that somebody made to it.
        const elsewhere = moved || (code === "conflict" && lay && this.sheets.find((s) => s.id === id)?.layout !== lay.layout);
        if (elsewhere && this.lost(id, edits, MOVED)) return false;
        const note = code === "conflict" && !!this.asking();
        if (note || this.active?.id !== id || (code !== "conflict" && code !== "unavailable")) {
          if (code === "conflict" && edits.length === 1) edits = [await this.fromNow(id, edits[0], this.cellNow(id, edits[0]))];
          if (this.keepTyped(id, edits, (e as Error).message, note)) return false;
        }
        this.reportConflict(e, () => {
          const again = this.active?.id === id ? this.showCells(edits) : edits;
          void this.inSheetOrder((made) => this.entering(made, () => this.commitSheetEdits(id, again, true, lay && { ...lay, own: true }, made)));
        }, "", () => this.typedValue(id, edits, notSaved((e as Error).message), (x) => this.cellNow(id, x)));
        return false;
      }
    }
  }

  /** A formula typed beside a Table, or in one of its calculated columns: the server makes it
   *  the formula of the whole column, or says it was an ordinary cell's (null). */
  private async commitCalculated(id: number, e: GridEdit, force: boolean): Promise<boolean> {
    const beside = !this.model.at(e.c), typed = e.value!, to = beside ? this.model.computes(e.r, e.c) : undefined;
    const lay = e.began?.lay ?? this.lay(id, e.r), made = nextTurn(), settle = (ok: boolean) => { if (beside) this.cellsSettled(id, [e], ok); };
    if (beside) [e] = this.showCells([e]);
    // `[@column]` has a meaning only for a column; anything else is checked as in any cell.
    const input = beside && !typed.includes("[") ? await this.formulaParses(placeOf(id, e), typed, made) : closeBrackets(typed);
    if (input === null) { if (beside) this.cellsSettled(id, [e], false, false); this.grid.invalidate(); return false; }
    e = { ...e, value: input };
    return this.inTableOrder(() => this.inSheetOrder(() => this.entering(made, async () => {
      const now = force || !beside ? [e] : await this.checkedCells(id, [e]);
      if (typeof now === "string") { settle(false); this.lost(id, [{ ...e, value: typed }], now, false); return false; }
      const sheet = this.indexOf(id), same = !lay || await this.sameCells(id, lay);
      const own = sheet === undefined || !same ? null : this.sheetInputs(sheet, now, force || !beside, this.layoutNow(id));
      if (sheet === undefined || !own) { settle(false); this.lost(id, [{ ...e, value: typed }], MOVED); return false; }
      try {
        if (to && this.active?.id === id) await this.makeRoom(to, 1);
        // In a calculated column it replaces the formula of all rows, whatever that is by then.
        const column = await this.rpc.request("calculated_column", { sheet, input: own.inputs[0], layout: own.layout },
          { name: this.entryName([{ ...e, value: typed }]), made, checked: beside && !force && compared(now),
            mend: force || !beside ? undefined : this.mender(id, [{ edits: now }], ([has]) => ({ input: { ...own.inputs[0], base: String(has ?? "") } })) });
        settle(true);
        await this.refreshSheet(true);
        if (column) {
          const back = this.back();
          toast(column.added ? `${column.column} added to ${formatCount(column.rows)} rows` : `${column.column} updated in all ${formatCount(column.rows)} rows`, "success", column.added ? 8000 : 5000,
            column.added ? [back, { label: "Rename", run: () => this.renameInHeader(column.table, column.column) }] : back);
        }
        return true;
      } catch (err) {
        settle(false);
        await this.refreshSheet(true);
        if ((err as RpcError).moved && this.lost(id, [{ ...e, value: typed }], MOVED)) return false;
        // A formula that was refused stays where it was typed, as in any cell.
        const conflict = (err as RpcError).code === "conflict", note = conflict && !!this.asking();
        const why = `Formula not saved: ${(err as Error).message.replace(/\.$/, "")}. Correct it, or press Escape to discard it.`;
        if (note || !conflict || this.active?.id !== id) {
          if (beside && conflict) e = await this.fromNow(id, e, this.cellNow(id, e));
          this.keepDraft(placeOf(id, e), typed, typed.length, why, false, note);
        } else this.reportConflict(err, beside ? () => void this.commitCalculated(id, e, true) : undefined, "", () => this.typedValue(id, [{ ...e, value: typed }], why, (x) => this.cellNow(id, x)));
        return false;
      }
    })));
  }

  /** Undo the last change of the person or of their agent, whatever it was (or redo it). The
   *  server keeps the log. */
  private async undo(redo: boolean): Promise<void> { await this.flip(redo); }

  /** The Undo of a message: it takes back the change the message is about (the latest `steps` this
   *  page made), never one made after it. */
  private back(steps = 1): ToastAction {
    const at = this.rpc.made;
    return { label: "Undo", at, run: () => void (async () => {
      try {
        const { undo, steps: all } = await this.rpc.call("steps", { limit: 100 });
        const mine = undo ? all.filter((s) => s.actor === undo.actor && s.step <= at).sort((a, b) => b.step - a.step).slice(0, steps) : [];
        if (!mine.length) { toast(undo ? "This change can no longer be undone here. Look in Change history." : "Nothing of yours to undo"); return; }
        for (const s of mine) {
          const why = await this.flip(false, s.step);
          if (why) { toast(why, "error"); return; }
        }
      } catch (e) { toastError(e); }
    })() };
  }

  /** Do the `work` of an entry, a paste or a fill made at `made`. When it saves nothing (false, null, or it fails), an
   *  Undo that was pressed meanwhile was meant for it, and takes back nothing else (see acts.ts). */
  private async entering<T>(made: number, work: () => Promise<T>): Promise<T> {
    let out: unknown = null;
    try { const done = await work(); out = done; return done; } finally { if (out === null || out === false) this.rpc.acts.note("refused", made, nextTurn()); }
  }

  /** The Undo (or Redo) whose result is not on screen yet, counted from 1; 0 when there is none. */
  private flipped = 0;
  private flips = 0;
  /** The latest one that was answered. */
  private flippedTo = 0;
  /** The turn of the latest one, see `Write`. */
  private flippedAt = 0;
  /** The cells on screen are read again after an Undo: an edit based on the ones before it would be
   *  refused as if somebody else had changed them. */
  private async afterUndo(): Promise<void> {
    const which = this.flipped;
    // One that is still to be sent comes after whoever asks.
    if (!which || which > this.flippedTo) return;
    const end = Date.now() + 10_000, current = () => this.model.cells.current && this.model.tables.every((a) => a.cache.current);
    while (this.active && !this.disposed && !current() && Date.now() < end) await new Promise((r) => setTimeout(r, 10));
    if (this.flipped === which) this.flipped = 0;
  }

  /** The same for one `step`: why the server refused it, or null. */
  private async flip(redo: boolean, step?: number): Promise<string | null> {
    let refused: string | null = null;
    const which = this.flipped = ++this.flips;
    const made = this.flippedAt = nextTurn(), { acts } = this.rpc;
    if (step === undefined) acts.note(redo ? "redo" : "undo", made);
    this.ourTurn = Infinity;
    // After any edit still being sent, whichever kind it is. It can bring back or take away rows.
    await this.rearranging(async (stays) => { await this.inTableOrder(() => this.inSheetOrder(async () => {
      try {
        // What was lost with the connection takes this one along, and names it (see `CallOptions`).
        if (step === undefined && acts.missed(made) && !this.rpc.behindLost(made)) {
          stays();
          toast(`Nothing was ${redo ? "redone" : "undone"}: the change that this was meant for was not saved.`);
          return;
        }
        const out = await this.rpc.request(redo ? "step_redo" : "step_undo", step === undefined ? {} : { step }, { made });
        if (!out || STAYS.test(out.label)) this.grid.stayed();
        if (!out) { toast(redo ? "Nothing to redo" : "Nothing of yours to undo"); return; }
        // An agent's change is never taken back in silence: the message says whose it was.
        const back = out.agent ? { label: redo ? "Undo" : "Redo", run: () => void this.flip(!redo, out.step) } : undefined;
        const said = this.agents.words(out.step);
        toast(undoneText(said?.label ?? out.label, redo, out.agent && (said?.agent ?? agentName(out.agent))), "success", 4000, back);
        await this.refreshSheet(true);
      } catch (e) {
        refused = (e as Error).message;
        acts.drop(made);
        if (step === undefined) this.reportConflict(e);
        if ((e as RpcError).code === "conflict") await this.refreshSheet(true);
      } finally { this.flippedTo = which; }
    })); await this.afterUndo(); });
    this.ourTurn = Date.now() + 2000;
    this.agents.refresh();
    return refused;
  }

  /** The undo buttons name what they would take back. */
  private showUndo(): void {
    const viewer = readOnly(this.role) && VIEW_ONLY;
    this.undoButtons.forEach((b, i) => {
      const redo = i === 1;
      disabledFor(b, viewer || (!this.active && "Nothing to undo") || this.undoLog.empty(redo), `${this.undoLog.name(redo)} (${redo ? "⇧⌘Z" : "⌘Z"})`);
    });
  }

  /** The formula bar holds (or would hold) an ordinary cell's content, where a formula can refer
   *  to other cells. A Table's columns are computed as a whole instead. */
  private formulaCell(): boolean {
    return !!this.active && (!!this.formulaOrigin || !this.here());
  }

  /** A click on a cell can add its address to the formula being written. */
  private takesReferences(): boolean {
    return this.formulaCell() || !!this.active && !!this.model.computes(this.grid.active.r, this.grid.active.c);
  }

  /** Where a formula is being typed: the cell itself, or the formula bar. */
  private formulaField(): HTMLTextAreaElement {
    return this.grid.editField() ?? this.formulaInput;
  }

  private updateReferenceHints(): void {
    const field = this.formulaField();
    const at = this.formulaOrigin ?? this.grid.active;
    const writing = this.takesReferences() && document.activeElement === field, draft = writing ? this.look.draft(field.value, at.r, at.c) : "";
    const tokens = writing ? placedReferences(draft, { home: this.formulaOrigin?.index ?? this.active!.index, shown: this.active!.index, sheets: this.sheets }) : [];
    // The names are those the formula has; each place is outlined once.
    const seen = new Set<string>(), here = tokens.filter((t) => t.range && !seen.has(rangeAddress(t.range)) && seen.add(rangeAddress(t.range)));
    const name = (t: ReferenceToken) => (t.text.includes("[") ? t.text : this.look.range(t.range!, rangeAddress(t.range!)));
    this.grid.setReferences(here.map((t) => t.range!), here.map(name), here.map((t) => t.hue));
    this.referenceLegend.hidden = !here.length;
    this.referenceLegend.replaceChildren(...here.map((t) => el("span", { class: `reference-color-${t.hue}` }, name(t))));
    // Row-and-column addresses stand elsewhere in what is typed than in what is read.
    const typed = draft === field.value ? tokens : [];
    for (const f of [this.formulaInput, this.grid.cellInput]) inkReferences(f, f.value === draft && (f === field || this.grid.editField() === f || field === this.grid.cellInput) ? typed : []);
    this.showElsewhere();
  }

  /** Say which cell is being written while another sheet is on the screen. The line lies over the
   *  grid's last rows: the column that is about to be clicked stays where it is. */
  private showElsewhere(): void {
    const o = this.formulaOrigin, home = o && this.active && o.index !== this.active.index ? this.sheets.find((s) => s.index === o.index) : undefined;
    const key = home ? `${home.name}!${o!.r}:${o!.c}` : "";
    if (this.elsewhere.dataset.for === key) return;
    this.elsewhere.dataset.for = key;
    this.elsewhere.hidden = !home;
    if (home) this.elsewhere.replaceChildren(el("span", {}, "Editing ", el("strong", {}, `${quoteSheet(home.name)}!${columnLetter(o!.c)}${o!.r + 1}`), ". Click cells to put them in the formula. Enter saves, Escape cancels."),
      el("button", { class: "btn btn-small", type: "button", onclick: () => void this.showSheetForPicking(home.index) }, `Go back to ${home.name}`));
  }

  /** A click on a cell inserts its address; a click on a Table column's name or letter inserts
   *  the column itself (`flights[fare]`), which no sort or filter changes. */
  private pickReference(range: Range, phase: "start" | "move" | "end"): boolean {
    const field = this.formulaField();
    if (!this.takesReferences() || document.activeElement !== field) return false;
    // The arrow keys may go on from here: the state stays until the next start.
    if (phase === "end") return true;
    // Another pick right after one takes its place.
    if (phase === "start" && !(this.referencePickState && this.point.live(field))) {
      const selection = this.look.insertion(field.value, field.selectionStart ?? 0, field.selectionEnd ?? 0, referenceInsertion);
      if (!selection) return false;
      this.referencePickState = { base: field.value, ...selection };
    }
    const state = this.referencePickState;
    if (!state) return false;
    const area = range.c0 === range.c1 && range.r0 === 0 && (range.r1 === 0 || range.r1 === MAX_SHEET_ROWS - 1) ? this.model.at(range.c0) : undefined;
    const column = area && columnReference(area.name, area.column(range.c0)!.name);
    const other = this.active && this.formulaOrigin && this.active.index !== this.formulaOrigin.index;
    const text = column ?? this.look.picked(`${other ? `${quoteSheet(this.active!.name)}!` : ""}${rangeAddress(range)}`, this.formulaOrigin ?? this.grid.active);
    field.value = state.base.slice(0, state.start) + text + state.base.slice(state.end);
    field.setSelectionRange(state.start + text.length, state.start + text.length);
    // What was just put in stays in view in a narrow editor.
    if (state.start + text.length >= field.value.length) requestAnimationFrame(() => { field.scrollLeft = field.scrollWidth; });
    field.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  }

  /** End what is typed in the bar: its text and its cell are taken here and now, the bar goes on
   *  with the cell gone to, and only then is it sent. Enter and Tab go on by `dr` and `dc`; without
   *  them the focus went elsewhere, and stays there. */
  private commitFormulaBar(dr = 0, dc = 0): void {
    if (!this.active) return;
    const edit = this.barEdit, { index, r, c } = edit ?? { index: this.active.index, ...this.grid.active, ...this.formulaOrigin };
    const at: Place = { sheet: this.idOf(index), r, c, base: edit?.base, began: edit?.began }, changed = !!edit && edit.text !== edit.was;
    this.barEdit = this.formulaOrigin = this.referencePickState = null;
    this.updateReferenceHints();
    // The formula was finished while another sheet was shown for picking.
    if (this.active.index !== index) this.returnToOrigin({ index, r, c });
    if (changed && unfinished(edit.text)) { this.keepDraft(at, edit.text, edit.text.length, UNFINISHED, true); return; }
    if (document.activeElement === this.formulaInput) this.grid.focus();
    if (dr || dc) this.grid.moveOn({ r, c }, dr, dc, changed);
    // The bar speaks of the cell gone to at once. Where the person stays, it keeps the new text.
    if (!changed || this.grid.active.r !== r || this.grid.active.c !== c) this.showBar();
    if (!changed) return;
    this.barSaving.add(at);
    void this.grid.sends(this.entry(this.saveBar(at, edit).finally(() => { this.barSaving.delete(at); this.showBar(); })));
  }

  /** Begin a formula with a function, or put it into the one that is being typed in the bar. */
  private insertFunction(name: string): void {
    if (!this.barEdit) { this.grid.focus(); this.grid.startEdit(`=${name}(`); return; }
    const bar = this.formulaInput;
    bar.focus();
    if (bar.value.startsWith("=")) bar.setRangeText(`${name}(`, bar.selectionStart ?? bar.value.length, bar.selectionEnd ?? bar.value.length, "end");
    else { bar.value = `=${name}(`; bar.setSelectionRange(bar.value.length, bar.value.length); }
    bar.dispatchEvent(new Event("input", { bubbles: true }));
  }

  /** The bar speaks of the selected cell again, unless something is typed in it. */
  private showBar(): void {
    if (document.activeElement === this.formulaInput || this.barEdit || this.grid.editField()) return;
    this.refreshFormulaValue();
    this.showCellNote(false);
  }

  /** Save what was typed in the bar for the cell `at` of the open sheet; false when it was refused,
   *  and said. */
  private async saveBar(at: Place, { text, base, began }: BarEdit): Promise<boolean> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return true; }
    const now = this.whereNow({ r: at.r, c: at.c, began });
    if (!now) return this.strayed(at.sheet, { r: at.r, c: at.c, value: text || null, typed: true, began });
    const { r, c } = now;
    const area = this.model.at(c), col = area?.column(c);
    const refused = (value: string, e: unknown) => { this.keepDraft(at, value, value.length, `Formula not saved: ${clause((e as Error).message)} Correct it, or press Escape to discard it.`); return false; };
    let value = text;
    if (!area) try { value = this.look.typed(text, r, c); } catch (e) { return refused(text, e); }
    const edit: GridEdit = { r, c, value: value === "" ? null : value, typed: true, began, ...(base !== undefined ? { base } : {}) };
    // In a Table's calculated column, or beside a Table, a formula of its row computes the column.
    if (this.model.computes(r, c) && (area || value.trimStart().startsWith("="))) return this.commitEdits([{ ...edit, value }]);
    if (area && col!.formula && r > 0) {
      const locked = this.columns.locked(area);
      if (locked) { this.refuse(locked); return true; }
      try {
        await this.rpc.call("update_formula", { table: area.name, name: col!.name, formula: closeBrackets(value) });
        toast(`Updated formula for ${col!.name}`, "success");
        return true;
      } catch (e) { return refused(value, e); }
    }
    // Why nothing can be typed there is said at the cell: there is nothing to correct.
    if ((area || r >= MAX_SHEET_ROWS) && !this.beforeEdit({ r, c })) return true;
    return this.commitEdits([edit]);
  }

  /** Why the formula in the bar was not saved, tied to the bar until it changes; null: nothing. */
  private showProblem(why: string | null): void {
    if (why === null && this.formulaProblem.hidden) return;
    this.formulaProblem.hidden = why === null;
    this.formulaProblem.textContent = why ?? "";
    const cell = this.grid.cellInput, field = why === null ? null : this.grid.editField() ?? this.formulaInput;
    for (const f of [cell, this.formulaInput]) markInvalid(f, f === field ? this.formulaProblem : false);
    if (!field) return;
    // Under the field it was typed in: the cell, or the bar. A grid may hold only rows, so for a
    // cell it stands beside the grid.
    const room = cell.closest<HTMLElement>("[role=grid]")!;
    (field === cell ? room : field).after(this.formulaProblem);
    const { style } = this.formulaProblem;
    style.left = style.top = "";
    if (field !== cell) return;
    const below = cell.offsetTop + cell.offsetHeight + 4, { offsetWidth: w, offsetHeight: h } = this.formulaProblem;
    style.left = `${room.offsetLeft + Math.max(8, Math.min(cell.offsetLeft, room.clientWidth - w - 8))}px`;
    style.top = `${room.offsetTop + (below + h > room.clientHeight ? Math.max(8, cell.offsetTop - h - 4) : below)}px`;
  }

  /** The formula to save: what was typed, with closing brackets added when only they are missing.
   *  Null when it does not parse: the draft stays where it was typed, with the caret where parsing
   *  stopped. Null too when nobody could check it. Text starting with an apostrophe is saved as text.
   *  `made`: when it was typed. */
  private async formulaParses(origin: Place, value: string, made: number): Promise<string | null> {
    if (!value.trimStart().startsWith("=")) { this.showProblem(null); return value; }
    const whole = closeBrackets(value);
    let problem;
    // From here on the cell waits for its result, and nothing says "Saved".
    const sheet = this.indexOf(origin.sheet);
    if (sheet === undefined) { this.keepDraft(origin, value, value.length, "Formula not saved: the sheet is hidden or gone."); return null; }
    const sent = this.rpc.hold();
    try {
      // Asked again after a lost connection: a formula that was not checked could replace a good value
      // by an error.
      problem = await this.rpc.request("sheet_check_formula", { sheet, row: origin.r, column: origin.c, formula: whole }, { keep: true, made, name: this.entryName([{ ...origin, value }]) });
    } catch (e) {
      const lost = (e as RpcError).code === "unavailable";
      if (this.active?.id === origin.sheet && !lost) toastError(e);
      else this.keepDraft(origin, value, value.length, `Formula not saved: ${lost ? "the connection was lost. Press Enter to try again" : `${clause((e as Error).message)} Correct it`}, or press Escape to discard it.`);
      return null;
    } finally {
      // The change itself is sent before this runs.
      window.setTimeout(sent);
    }
    if (!problem) { this.showProblem(null); return whole; }
    this.keepDraft(origin, value, problem.position, refusedFormula(value, problem.position, problem.message));
    return null;
  }

  /** What was refused goes on being typed, with the caret at `position` of its characters and `why`
   *  beside it: back in its cell, or in the formula bar if it was typed there. It is still checked
   *  against what `origin` tells of when it was typed. */
  private keepDraft(origin: Place, value: string, position: number, why: string, inBar = false, note: boolean | "moved" = false): void {
    const x = this.refusedEntry(origin, value, position, why, inBar, note === "moved");
    // Something else is being typed by now, a list or a question is open, or the person went to another sheet
    // (which is not one shown to pick cells for this formula): nothing of that is taken away.
    const away = this.active?.id !== origin.sheet && !(this.formulaOrigin && this.idOf(this.formulaOrigin.index) === origin.sheet && this.formulaOrigin.r === origin.r && this.formulaOrigin.c === origin.c);
    const on = document.activeElement;
    const busy = on !== this.formulaInput && on !== this.grid.cellInput && !this.gap && !!on?.closest("[role=dialog], [role=menu], input, textarea, select, [contenteditable]");
    if (note || away || busy || this.typing() || (this.gap && !this.gap.page) || document.querySelector("[aria-modal=true]")) this.toNote(x);
    else this.takeUp(x, x.shown, x.at, x.why, x.inBar);
  }

  /** What is kept of a refused text that was typed for the cell `origin`, in the cell or in the bar. */
  private refusedEntry(origin: Place, value: string, position: number, why: string, inBar = false, moved = false): Refused {
    const formula = value.trimStart().startsWith("="), shown = formula ? this.look.shown(value, origin.r, origin.c) : value;
    return { ...origin, shown, moved, at: formula ? this.look.shown([...value].slice(0, position).join(""), origin.r, origin.c).length : shown.length,
      why: this.indexOf(origin.sheet) === undefined ? "Not saved: the sheet is hidden or gone." : why, entered: origin.entered ?? nextTurn(),
      inBar: inBar || [...this.barSaving].some((b) => b.sheet === origin.sheet && b.r === origin.r && b.c === origin.c) };
  }

  /** Entries that were refused once the person was elsewhere. Each is said, with its place and its
   *  text, until it is corrected or given up. Of a cell it is the one that was entered last. */
  private refusedEntries: Refused[] = [];
  private toNote(x: Refused): void {
    const same = (y: Refused) => y.sheet === x.sheet && y.r === x.r && y.c === x.c && (y.shown === x.shown || !(x.moved || y.moved));
    if (this.disposed || this.refusedEntries.some((y) => same(y) && y.entered > x.entered)) return;
    this.refusedEntries = [...this.refusedEntries.filter((y) => !same(y)), x];
    this.showRefused();
  }
  private refusedNote = el("div", { class: "over-note entry-refused", role: "alert", hidden: true });

  private addressOf(e: Place): string {
    const name = this.sheetNames.get(e.sheet);
    return `${name ? `${quoteSheet(name)}!` : ""}${columnLetter(e.c)}${e.r + 1}`;
  }

  private showRefused(): void {
    const [e] = this.refusedEntries, more = this.refusedEntries.length - 1;
    this.refusedNote.hidden = !e;
    if (!e) { this.refusedNote.replaceChildren(); return; }
    const place = this.addressOf(e), drop = () => { this.refusedEntries = this.refusedEntries.filter((x) => x !== e); this.showRefused(); };
    this.refusedNote.replaceChildren(icon("warning"),
      el("span", {}, el("strong", {}, place), `, “${e.shown.length > 80 ? `${e.shown.slice(0, 80)}…` : e.shown}”. ${e.why.replace(/ (Correct it|Press Enter to try again), or press Escape to discard it\.$/, "")}${e.seen ? ` ${columnLetter(e.c)}${e.r + 1} may be another cell now. Select the right one.` : ""}${more ? ` And ${more} more.` : ""}`),
      el("button", { class: "btn btn-small", type: "button", onclick: () => {
        if (!e.seen && this.indexOf(e.sheet) === undefined) { this.refuse("The sheet of this entry is hidden or gone."); return; }
        if (!this.leaveTyped()) return;
        this.choose();
        if (e.moved && !e.seen) {
          e.seen = true;
          if (this.active?.id !== e.sheet) this.showSheet(this.indexOf(e.sheet)!);
          this.grid.select({ r: e.r, c: e.c });
          this.showRefused();
          this.toCells();
          return;
        }
        const to = e.seen ? { sheet: this.active!.id, r: this.grid.active.r, c: this.grid.active.c } : e;
        if (e.seen && !this.known(to.r, to.c)) { this.refuse("The selected cell is still being loaded. Try again in a moment."); return; }
        if (e.seen && !this.beforeEdit(to)) return;
        drop();
        this.takeUp(to, e.shown, e.at, e.why, e.inBar);
      } }, e.seen ? "Put it in the selected cell" : `Correct ${place}`),
      el("button", { class: "btn btn-small", type: "button", onclick: () => { drop(); this.toCells(); } }, "Discard"),
      el("span", { class: "entry-key" }, el("kbd", {}, "F6"), " goes here"));
  }

  /** Put a refused text back where it was typed. */
  private takeUp(place: Place, shown: string, at: number, why: string, inBar: boolean): void {
    const origin = { index: this.indexOf(place.sheet)!, r: place.r, c: place.c };
    this.gap?.end();
    if (this.active?.id !== place.sheet) this.showSheet(origin.index);
    if (!inBar && document.activeElement !== this.formulaInput && this.grid.resumeEdit({ r: origin.r, c: origin.c }, shown, at, place)) { this.showProblem(why); return; }
    this.formulaOrigin = this.model.at(origin.c) ? null : origin;
    this.barEdit = { ...origin, text: shown, base: place.base !== undefined || place.began?.over ? place.base : this.baseOf(origin.r, origin.c), began: place.began ? goesOn(place.began) : this.began(origin.r, origin.c) };
    this.formulaInput.focus();
    if (this.grid.active.r !== origin.r || this.grid.active.c !== origin.c) this.grid.select({ r: origin.r, c: origin.c });
    this.formulaInput.value = shown;
    this.formulaInput.setSelectionRange(at, at);
    this.updateReferenceHints();
    this.showProblem(why);
  }

  /** Remember what is typed in the bar, and for which cell. */
  private markBarEdit(): void {
    if (!this.active) return;
    const { index, r, c } = this.formulaOrigin ?? this.barEdit ?? { index: this.active.index, ...this.grid.active }, text = this.formulaInput.value;
    if (this.barEdit?.index === index && this.barEdit.r === r && this.barEdit.c === c) { this.barEdit.text = text; return; }
    // What stands there now, also when another sheet is shown by the time it is saved.
    this.barEdit = { index, r, c, text, ...(this.active.index === index ? { base: this.baseOf(r, c), was: this.barText(r, c), began: this.began(r, c) } : {}) };
  }

  private cancelFormulaBar(): void {
    const origin = this.formulaOrigin;
    this.formulaOrigin = this.barEdit = null;
    this.showProblem(null);
    if (origin && this.active && this.active.index !== origin.index) this.returnToOrigin(origin);
    else this.onSelection(this.grid.selection(), this.grid.active);
    this.grid.focus();
  }

  /** True while the formula bar or the cell editor holds a sheet formula that a reference could be inserted into. */
  private pickingFormula(): boolean {
    const field = this.formulaField();
    return this.formulaCell() && document.activeElement === field && field.value.startsWith("=")
      && !!referenceInsertion(field.value, field.selectionStart ?? 0, field.selectionEnd ?? 0);
  }

  /** Remember which cell a formula-bar edit belongs to (the input may already have focus). */
  private markFormulaOrigin(): void {
    if (this.active && !this.formulaOrigin && !this.here()) this.formulaOrigin = { index: this.active.index, r: this.grid.active.r, c: this.grid.active.c };
  }

  /** Show another sheet's cells for picking without leaving the formula edit. A formula typed in
   *  its cell goes on in the formula bar: its cell is out of view. */
  private async showSheetForPicking(index: number): Promise<void> {
    const { pointing } = this.point, typed = this.active && this.grid.takeDraft();
    if (typed) {
      this.formulaOrigin = { index: this.active!.index, ...typed.cell };
      this.formulaInput.value = typed.text;
      this.formulaInput.focus();
      this.formulaInput.setSelectionRange(typed.start, typed.end);
      this.markBarEdit();
      Object.assign(this.barEdit!, typed.from);
    }
    this.markFormulaOrigin();
    const draft = this.formulaInput.value;
    const caret = [this.formulaInput.selectionStart ?? draft.length, this.formulaInput.selectionEnd ?? draft.length] as const;
    this.showSheet(index);
    this.formulaInput.value = draft;
    this.formulaInput.focus();
    this.formulaInput.setSelectionRange(caret[0], caret[1]);
    this.point.begin(pointing);
    this.updateReferenceHints();
  }

  private returnToOrigin(origin: { index: number; r: number; c: number }): void {
    this.showSheet(origin.index);
    this.grid.select({ r: origin.r, c: origin.c });
  }

  /** What the cell's error said is about the old content: it goes when a new one is typed. */
  private hideCellNote(): void {
    ++this.cellNoteSeq;
    this.cellNoteKey = "";
    this.cellNote.hidden = true;
  }

  /** Errors show their origin and message under the formula bar (one bounded request per selection). */
  private showCellNote(selectionChanged = true): void {
    if (!this.active || this.here()) { this.cellNoteKey = ""; ++this.cellNoteSeq; this.cellNote.hidden = true; return; }
    const { r, c } = this.grid.active;
    const sheet = this.active.index;
    const cell = this.model.cells.cell(r, c);
    // With what the cell shows: the result of a formula can come after the cell was selected.
    const key = `${sheet}:${r}:${c}:${cell?.[0]}`;
    if (!selectionChanged && key === this.cellNoteKey) return;
    if (selectionChanged || cell !== undefined) {
      this.cellNoteKey = cell === undefined ? "" : key;
      ++this.cellNoteSeq;
      this.cellNote.hidden = true;
    }
    if (!cell || !/^#[A-Z0-9/!?]+[!?]?$/.test(cell[0]) || cell[1] !== "center") return;
    const seq = this.cellNoteSeq;
    void this.rpc.call("sheet_cell_detail", { sheet, row: r, column: c }).then((d) => {
      if (seq !== this.cellNoteSeq || !d.error) return;
      const e = d.error;
      const words = `${e.code}: ${errorWords(e.code, e.message)}`;
      this.cellNote.title = words;
      this.cellNote.replaceChildren(words);
      if (e.origin && e.origin.replace(/^.*!/, "") !== `${columnLetter(c)}${r + 1}`) {
        // A hidden sheet is named, and cannot be gone to.
        const on = parseAddress(e.origin, this.maxRows())?.sheet;
        const there = !on || this.sheets.some((s) => s.name.toLowerCase() === on.toLowerCase());
        this.cellNote.append(` · comes from ${e.origin} `, ...(there ? [el("button", { class: "btn btn-small", onclick: () => void this.goToAddress(e.origin) }, "Go to source")] : []));
      }
      this.cellNote.hidden = false;
    }).catch(() => { /* selection moved on or the cell changed */ });
  }

  private namesContext(): NamesContext {
    return {
      rpc: this.rpc,
      sheets: () => this.sheets,
      current: () => this.active ? { index: this.active.index, name: this.active.name, selection: this.grid.selection() } : null,
      goTo: (t) => this.goToTarget(t),
      maxRows: () => this.maxRows(),
    };
  }

  /** Rows of the longest sheet: a Table's records go past the limit of ordinary cells. */
  private maxRows(): number {
    return this.sheets.reduce((n, s) => Math.max(n, ...(s.tables ?? []).map((t) => t.total_rows + 1)), MAX_SHEET_ROWS);
  }

  private async goTo(): Promise<void> {
    try { await goToDialog(this.namesContext()); } catch (e) { toastError(e); }
  }

  /** What the name box starts editing from. */
  private nameBoxText(): string {
    return this.cellRef.textContent ?? "";
  }

  /** Go where the name box says (a cell, range, row number, name or Table): null when done, or
   *  why not. */
  private async goToName(text: string): Promise<string | null> {
    if (!this.active) return "Open a sheet first";
    text = this.look.draft(`=${text}`, this.grid.active.r, this.grid.active.c).slice(1);
    const row = /^\d[\d\s,]*$/.test(text) ? Number(text.replace(/[\s,]/g, "")) : 0;
    if (row > this.maxRows()) return `This workbook's longest sheet has ${formatCount(this.maxRows())} rows`;
    if (row) { await this.goToTarget({ sheet: null, r0: row - 1, r1: row - 1, c0: this.grid.active.c, c1: this.grid.active.c }); return null; }
    try {
      // An address needs no answer from the server, so what is typed next goes to its cell.
      const at = parseAddress(text, this.maxRows()) ?? resolveTarget(text, await this.rpc.call("sheet_names"), this.active.index, this.maxRows());
      if (at) { await this.goToTarget(at); return null; }
      const table = this.tableNames().find((n) => n.toLowerCase() === text.trim().toLowerCase());
      if (!table) return `There is no cell, range or name “${text}”`;
      if (await this.openTable(table)) this.grid.focus();
      return null;
    } catch (e) { return (e as Error).message; }
  }

  private async goToAddress(text: string): Promise<void> {
    const t = parseAddress(text, this.maxRows());
    if (t) await this.goToTarget(t);
  }

  private async goToTarget(t: Address): Promise<void> {
    if (t.sheet !== null) {
      const s = this.sheets.find((x) => x.name.toLowerCase() === t.sheet!.toLowerCase());
      if (!s) { toast(`There is no sheet named ${t.sheet}`, "error"); return; }
      if (this.active?.id !== s.id && !await this.chooseSheet(s.index)) return;
    } else if (!this.active) return;
    // Going past the shown grid grows it, as typing there would.
    if (this.model.grow(t.r1 >= this.model.rowCount() ? t.r1 + 200 : 0, t.c1 >= this.model.columns().length ? t.c1 + 6 : 0)) this.showWidths(true);
    this.grid.invalidate();
    const last = this.model.rowCount() - 1;
    if (t.r0 > last) toast(`This sheet ends at row ${formatCount(last + 1)}.`);
    this.grid.select({ r: Math.min(t.r0, last), c: t.c0 }, { r: Math.min(t.r1, last), c: t.c1 });
    this.grid.focus();
  }

  /** The copy or cut in progress; a paste waits for it, so it sees what was just copied. */
  private clipboardWork: Promise<void> = Promise.resolve();

  private copy(range: Range): Promise<void> {
    return this.copied(this.copyNow(range));
  }

  /** The hidden rows and columns of the open sheet, read now (a filter may have just run). */
  private async hiddenLines(): Promise<{ rows: Set<number>; columns: Set<number> }> {
    if (!this.active) return { rows: new Set(), columns: new Set() };
    const l = await this.rpc.call("sheet_layout", { sheet: this.active.index });
    return { rows: new Set(l.rows.filter((x) => x.hidden).map((x) => x.index)), columns: new Set([...l.columns.filter((x) => x.hidden).map((x) => x.index), ...this.grid.columnWidths().flatMap((w, i) => (w ? [] : [i]))]) };
  }

  private async copyNow(range: Range): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index, { aim } = this;
    // Down to the last row with something in these columns; whole rows end at the last used column.
    const tables = this.model.tables.filter((a) => a.c0 <= range.c1 && a.c1 >= range.c0);
    // Taken now: another sheet may be open when the values are here.
    const kinds: Kinds = new Map(tables.flatMap((a) => a.info.columns.map((col, i) => [a.c0 + i, col.kind] as const)));
    const last = tables.reduce((n, a) => Math.max(n, a.lastRow), Math.max(0, (this.model.info?.rows ?? 1) - 1));
    const r1 = Math.max(range.r0, Math.min(range.r1, last));
    const c1 = range.c0 === 0 && range.c1 >= this.model.columns().length - 1 ? this.model.lastUsed().c : range.c1;
    range = { ...range, r1, c1 };
    const rows = r1 - range.r0 + 1, size = rows * (c1 - range.c0 + 1);
    if (size > MAX_COPY_CELLS) {
      toast(`Nothing was copied: that is ${formatCount(size)} cells, and at most ${formatCount(MAX_COPY_CELLS)} are copied at once. Export takes all of them.`, "error", 10_000,
        { label: "Export…", run: () => { const at = this.grid.host.getBoundingClientRect(); showMenu(this.exportItems(), at.left + 60, at.top + 40, { label: "Export" }); } });
      return;
    }
    try {
      // How the cells lie that are read now: a paste of them tells it.
      const layout = tables.length ? undefined : await this.pasteLayout(sheet, range.r0, r1, aim);
      if (layout === null) return;
      // Hidden rows and columns (a filter's included) are left out, as the paste does.
      const hidden = await this.hiddenLines();
      const shownRows = Array.from({ length: rows }, (_, i) => range.r0 + i).filter((r) => !hidden.rows.has(r));
      const columns = Array.from({ length: range.c1 - range.c0 + 1 }, (_, i) => range.c0 + i).filter((c) => !hidden.columns.has(c));
      if (!shownRows.length || !columns.length) { toast("Every selected cell is hidden: show the rows or columns first", "error"); return; }
      // The displayed values as text, and an HTML table with raw values and formats for other
      // spreadsheets.
      const out = await this.readOut(sheet, range, shownRows, columns, kinds, (got) => {
        // Others are in these rows by now than the ones that were selected.
        if (!aim.past || (got.cells.layout === (layout ?? got.cells.layout) && got.tables.every((t) => { const a = tables.find((x) => x.name === t.table), was = a && aim.generation(a, range.r0, r1); return was === undefined || was === t.records.generation; }))) return;
        throw this.gone(SHEET_MOVED, true);
      });
      const cellCount = out.length * columns.length;
      const text = out.map((row) => row.map((c) => tsvCell(c.display)).join("\t")).join("\n");
      await writeClipboard(text, clipboardHtml(out));
      this.clip = tables.length ? null : { sheet, range, text, cut: false, layout };
      this.valueClip = { text, cells: out.map((row) => row.map(pastedValue)), sheet: this.active.id, rows: { row: range.r0, rows }, columns };
      this.grid.setCopied(range);
      const lines = [shownRows.length < rows ? "rows" : "", columns.length < range.c1 - range.c0 + 1 ? "columns" : ""].filter(Boolean).join(" and ");
      toast(`Copied ${formatCount(cellCount)} cell${cellCount === 1 ? "" : "s"}${lines ? ` (hidden ${lines} left out)` : ""}`);
    } catch (e) {
      toast(`Copy failed: ${(e as Error).message}`, "error");
    }
  }

  /** The shown rows and columns of `range` for the clipboard, a Table's records and ordinary
   *  cells alike, read as they were at one moment: displayed values, kinds, computed numbers
   *  (formulas included) and formats. `kinds`: what the Tables' columns hold. `check` fails when what was
   *  read is not what was meant. */
  private async readOut(sheet: number, range: Range, shownRows: number[], columns: number[], kinds: Kinds, check?: (got: AreaRead) => void): Promise<OutCell[][]> {
    const area = await this.rpc.call("area_read", { sheet, range: gridRange(range) });
    check?.(area);
    const { cells, numbers } = area;
    const styles = new Map((cells.styles ?? []).map((st) => [cellKey(st.row, st.column), st.style]));
    const ordinary = (r: number, c: number): OutCell => {
      const i = r - cells.row_start, j = c - (cells.column_start ?? 0);
      const cell = cells.rows[i]?.[j] ?? null, style = styles.get(cellKey(r, c));
      if (!cell) return { display: "", kind: "empty", ...(style ? { style } : {}) };
      const [display, align] = cell;
      const number = numbers[i]?.[j] ?? undefined;
      const kind: OutCell["kind"] = align === "right" && number !== undefined ? "number"
        : align === "center" ? (/^(TRUE|FALSE)$/i.test(display) ? "boolean" : "error")
        : align === "right" ? "error" : "text";
      return { display, kind, ...(kind === "number" ? { number } : {}), ...(style ? { style } : {}) };
    };
    const out = shownRows.map((r) => columns.map((c) => ordinary(r, c)));
    for (const t of area.tables) {
      const { rows, errors } = t.records;
      const codes = new Map((errors ?? []).map((e) => [cellKey(e.row, e.column), e.code]));
      const width = t.header?.length ?? rows[0]?.length ?? 0;
      columns.forEach((c, k) => {
        const j = c - t.column_start;
        if (j < 0 || j >= width) return;
        shownRows.forEach((r, i) => {
          if (r === 0) { if (t.header) out[i][k] = { display: t.header[j], kind: "text" }; return; }
          const code = codes.get(cellKey(r - t.row_start, j));
          out[i][k] = code ? { display: code, kind: "error" } : valueOut(rows[r - t.row_start]?.[j] ?? null, kinds.get(c));
        });
      });
    }
    return out;
  }

  /** U.11a: a paste or cut that did nothing says why, at the active cell. */
  private refuse(message: string): void {
    if (readOnly(this.role) && /^(Nothing was \w+: )?(you can only view this workbook\.?|view only)$/i.test(message)) {
      const why = this.whyReadOnly(), done = /^Nothing was \w+/.exec(message)?.[0];
      this.explainLock(done ? { ...why, text: `${done}. ${why.text}` } : why, this.grid.active);
      return;
    }
    const area = this.here();
    // Typing into connected data is no mistake: say what it is and offer the copy.
    if (area?.readOnly && message === this.connectedNote(area)) {
      const { r, c } = this.grid.active, host = this.grid.host.getBoundingClientRect();
      const at = this.grid.cellBox(r, c), next = this.grid.cellBox(r + 1, c + 1);
      this.grid.clearNote();
      this.sourceChip.explain(area.info, this.linked.get(area.name), { left: host.left + at.x, right: host.left + next.x, top: host.top + at.y, bottom: host.top + next.y }, () => this.grid.focus());
      return;
    }
    this.grid.showNote(message);
  }

  private get readerWords() { return readerWords(this.role, !!this.versionOf); }

  /** Why nothing here can be changed by this person, and what they can do instead. */
  private whyReadOnly(): LockReason {
    if (this.versionOf) return { title: "This is a saved version", text: this.mayRestore ? "It cannot be changed. Restore it, or open the workbook to edit." : "It cannot be changed. Open the workbook to see how it is now.",
      actions: [...(this.mayRestore ? [{ label: "Restore…", run: () => void this.restoreThis() }] : []), { label: "Open workbook", run: () => this.openOriginal() }] };
    if (this.role === "commenter") return { title: "You can comment, not edit", text: "Ask the workbook owner if you need to change cells.",
      actions: [{ label: "Add comment…", run: () => void this.addComment(this.grid.active.r, this.grid.active.c) }] };
    return { title: "You can only view this workbook", text: "Ask the workbook owner if you need to change it.", actions: [] };
  }

  private explainLock(why: LockReason, { r, c }: Cell): void {
    const host = this.grid.host.getBoundingClientRect(), at = this.grid.cellBox(r, c);
    this.grid.clearNote();
    lockPopover(why, { left: host.left + at.x, top: host.top + at.y, bottom: host.top + at.y + at.h }, () => this.grid.focus());
  }

  /** A result of a data table was typed over: say so at the cell, as for a locked one. */
  private explainDataTable(e: unknown, cell: Cell): boolean {
    const named = /^(\S+) holds the results of a\b.* table\b/.exec((e as Error).message), at = named && parseAddress(named[1]);
    if (!at) return false;
    this.explainLock({ title: "This cell is a result of a data table", text: `Its results change with the data table. To clear them, select all of ${named[1]} and press Delete.`,
      actions: [{ label: "Select all results", run: () => { this.grid.select({ r: at.r0, c: at.c0 }, { r: at.r1, c: at.c1 }); this.grid.focus(); } }] }, cell);
    return true;
  }

  /** The reason a refused paste gives, from a server error. */
  private refusedPaste(e: unknown, done = "pasted"): void {
    const err = e as RpcError;
    if (err.code === "forbidden") this.refuse(`Nothing was ${done}: you can only view this workbook.`);
    else this.refuse(`Nothing was ${done}: ${err.message}`);
  }

  /** The viewer check before a paste or cut changes anything (the server refuses it too). */
  private viewOnly(): boolean {
    if (!readOnly(this.role)) return false;
    this.refuse("Nothing was pasted: you can only view this workbook.");
    return true;
  }

  /** Paste special waiting for the clipboard (see `pasteSpecial`). */
  private pendingPaste: PasteSpecial | null = null;

  private async paste(aim: Aim, at: Cell, text: string, html?: string, special?: PasteSpecial): Promise<void> {
    // The clipboard had something older when these keys were pressed: a copy of ours was under way.
    const waits = this.copying > 0, had = this.valueClip;
    await this.clipboardWork;
    if (waits) {
      if (!this.valueClip || this.valueClip === had) { this.refuse("Nothing was pasted: the copy before it did not finish."); return; }
      text = this.valueClip.text;
      html = undefined;
    }
    // A paste special waiting for ⌘V takes this paste.
    if (!special && this.pendingPaste) { special = this.pendingPaste; this.pendingPaste = null; this.grid.clearNote(); }
    if (this.viewOnly()) return;
    const mode = special?.mode ?? "all", transpose = special?.transpose ?? false;
    const same = (a: string) => a.replace(/\r\n/g, "\n").replace(/\n$/, "");
    const ours = this.clip && same(text) === same(this.clip.text) ? this.clip : null;
    // Cells copied in another spreadsheet: their HTML holds raw values and formats.
    const parsed = !ours && html ? parseClipboardHtml(html, this.maxEditCells) : null;
    // Cells copied here, a Table's too: their values, not their formatted text.
    const copied = this.valueClip && same(text) === same(this.valueClip.text) ? this.valueClip.cells : null;
    const typed = ours ? null : copied, from = copied ? this.copiedFrom() : undefined;
    const tooMany = `Nothing was pasted: that is more than ${formatCount(this.maxEditCells)} cells.`;
    if (parsed?.tooMany) { this.refuse(tooMany); return; }
    const plain = (): PastedCell[][] => {
      const rows = parseTsv(text.replace(/\n$/, ""));
      const width = rows.reduce((n, r) => Math.max(n, r.length), 0);
      return rows.map((r) => Array.from({ length: width }, (_, j) => ({ value: r[j] ?? "" })));
    };
    const cells = ours ? null : typed ?? parsed?.cells ?? plain();
    const size = cells ? { rows: cells.length, columns: cells.reduce((n, r) => Math.max(n, r.length), 0) } : areaOf(ours!.range);
    if (size.rows * size.columns > this.maxEditCells) { this.refuse(tooMany); return; }
    if (aim.model.over(at.c, at.c + (transpose ? size.rows : size.columns) - 1)) {
      if (ours?.cut) { this.refuse("Nothing was moved: cut cells cannot move into a Table. Copy them instead."); return; }
      if (special && mode !== "values" && mode !== "all") { this.refuse("Nothing was pasted: a Table takes values only."); return; }
      // Plain text from outside may hold formulas for the ordinary cells beside the Table.
      const outside = !ours && !copied && !parsed && mode !== "values";
      if (outside && cells!.some((r) => r.some((c) => c.value.startsWith("=")))) { await this.pasteTyped(aim, at, cells!, transpose); return; }
      await this.pasteValues(aim, at, copied ?? cells ?? plain(), transpose, false, from);
      return;
    }
    if (ours) { await this.pasteCells(aim, at, mode, transpose, special?.widths); return; }
    if (typed) { await this.pasteForeign(aim, at, typed, false, mode, transpose, false, {}, from); return; }
    if (parsed) {
      // ⌘V takes their formulas when each reads only cells pasted with it; else they would read
      // other cells here than there, and their values paste. Paste special takes them all.
      const leaves = !special && parsed.cells.some((r, i) => r.some((c, j) => c.formula && !staysInside(c.formula, i, j, size.rows, size.columns)));
      const own = leaves ? parsed.cells.map((r) => r.map(({ formula: _, ...c }) => c)) : parsed.cells;
      await this.pasteForeign(aim, at, own, true, mode, transpose, leaves, { merged: parsed.merged, borders: parsed.borders, ...(special?.widths ? { widths: parsed.widths } : {}) });
      return;
    }
    // Text from other apps, one undo step. What starts with = is entered as if it was typed;
    // Paste special, Values keeps it as text.
    if (mode === "formats") { this.refuse("Nothing was pasted: the clipboard holds plain text, which has no formats."); return; }
    if (mode !== "values" && cells!.some((r) => r.some((c) => c.value.startsWith("=")))) { await this.pasteTyped(aim, at, cells!, transpose); return; }
    await this.pasteForeign(aim, at, cells!, false, "values", transpose);
  }

  /** Paste plain text with formulas in it, as if each cell was typed. What does not read as a
   *  formula stays text, and so does other text that typing would calculate (`+A1`, a phone
   *  number). */
  private async pasteTyped(aim: Aim, at: Cell, cells: PastedCell[][], transpose: boolean): Promise<void> {
    if (!this.active) return;
    const index = this.active.index;
    let kept = 0;
    const own = await Promise.all(cells.map((row, i) => Promise.all(row.map(async (cell, j): Promise<PastedCell> => {
      const r = at.r + (transpose ? j : i), c = at.c + (transpose ? i : j), { value } = cell;
      if (aim.model.at(c)) return cell;
      if (/^[+-]/.test(value) && !/^[+-]\s*[$€£¥₹]?\d[\d,]*(\.\d*)?(e[+-]?\d+)?%?$/i.test(value)) return { value: `'${value}` };
      if (!value.startsWith("=")) return cell;
      // A line of ==== in a pasted note is no formula.
      const reads = /[^=\s]/.test(value) && !await this.rpc.call("sheet_check_formula", { sheet: index, row: r, column: c, formula: value }).catch(() => true);
      if (reads) return cell;
      kept++;
      return { value: `'${value}` };
    }))));
    if (this.active?.index !== index) return;
    await this.pasteValues(aim, at, own, transpose, true);
    if (kept) toast(`${formatCount(kept)} pasted cell${kept === 1 ? " starts" : "s start"} with = but ${kept === 1 ? "is not a formula" : "are not formulas"} this app can read, so ${kept === 1 ? "it stays" : "they stay"} text.`, "info", 8000);
  }

  /** Where the cells copied here come from, column by column: their labels go along. */
  private copiedFrom(): SheetRange[] {
    const clip = this.valueClip, sheet = clip && this.sheets.find((s) => s.id === clip.sheet);
    // A sheet deleted since: the server knows what labels it had.
    return clip ? clip.columns.map((column) => ({ sheet: sheet?.index ?? 0, area: { ...clip.rows, column, columns: 1 }, ...(sheet ? {} : { gone: clip.sheet }) })) : [];
  }

  /** Paste where a Table is under some of the cells: raw values (1234.5, not $1,234.50), into
   *  its records and the cells beside them, as one step. One value that does not fit its
   *  column, or a computed column, and nothing is pasted. `typed`: formulas are taken. */
  private async pasteValues(aim: Aim, at: Cell, cells: PastedCell[][], transpose: boolean, typed = false, from: SheetRange[] = []): Promise<void> {
    const edits: GridEdit[] = [], { model } = aim;
    let r1 = at.r, c1 = at.c;
    cells.forEach((row, i) => row.forEach((cell, j) => {
      const r = at.r + (transpose ? j : i), c = at.c + (transpose ? i : j);
      r1 = Math.max(r1, r);
      c1 = Math.max(c1, c);
      let value = cell.value === "" ? null : cell.value;
      // Text stays text in an ordinary cell too: no formula, and no number made of "007".
      if (value !== null && !typed && !model.at(c) && (value.startsWith("=") || (cell.text && /^[\s+\-'(.$€£\d]|^(true|false)$/i.test(value)))) value = `'${value}`;
      edits.push({ r, c, value, ...(from.length && value !== null ? { from: transpose ? from : [from[j]] } : {}) });
    }));
    if (at.r === 0 && edits.length > 1 && edits.some((e) => model.at(e.c))) { this.refuse("Nothing was pasted: row 1 holds the column names. Paste from row 2 down."); return; }
    if (!edits.length || !this.active) return;
    const sheet = this.active.index, before = this.grid.selection();
    if (!await this.commitEdits(this.claimed(edits, aim), false, "Nothing was pasted.", aim)) return;
    // They can be in other rows by now than those that were selected.
    if (!aim.past) this.selectPasted(before, sheet, { row: at.r, column: at.c, rows: r1 - at.r + 1, columns: c1 - at.c + 1 });
    toast(`Pasted ${formatCount(edits.length)} cell${edits.length === 1 ? "" : "s"}`, "success");
  }

  /** Paste cells from another app (or a table of this workbook) into the sheet at `at` as
   *  `mode` says; one undo step. `transpose` swaps rows and columns (formulas from other
   *  apps are not transposed: their values are). `formulasLeft`: the clipboard had formulas
   *  this paste took as values. `shape`: its merged cells, borders and column widths. */
  private async pasteForeign(aim: Aim, at: Cell, cells: PastedCell[][], formats: boolean, mode: PasteMode = "all", transpose = false, formulasLeft = false, shape: PasteShape = {}, reads: SheetRange[] = []): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index;
    if (transpose) {
      const width = cells.reduce((n, r) => Math.max(n, r.length), 0);
      cells = Array.from({ length: width }, (_, j) => cells.map((r) => {
        const { formula: _, ...c } = r[j] ?? { value: "" };
        return c;
      }));
      shape = {
        merged: shape.merged?.map((a) => ({ row: a.column, column: a.row, rows: a.columns, columns: a.rows })),
        borders: shape.borders?.map((b) => ({ row: b.column, column: b.row, top: b.left, left: b.top, bottom: b.right, right: b.bottom })),
      };
    }
    const rows = cells.length, columns = cells.reduce((n, r) => Math.max(n, r.length), 0);
    if (!rows || !columns) return;
    if (rows * columns > this.maxEditCells) { this.refuse(`Nothing was pasted: that is more than ${formatCount(this.maxEditCells)} cells.`); return; }
    const before = this.grid.selection();
    const layout = await this.pasteLayout(sheet, at.r, at.r + rows - 1, aim);
    if (layout === null) return;
    const params = { sheet, row: at.r, column: at.c, cells, mode, layout, ...(reads.length ? { reads } : {}), ...(shape.merged?.length || shape.borders?.length || shape.widths?.some((w) => w) ? { shape } : {}) };
    if (!this.fitsMessage(rows * columns, { op: "sheet_paste_cells", ...params })) return;
    const send = async (ask: Ask): Promise<void> => {
      try {
        const area = await this.filled(sheet, { row: at.r, column: at.c, rows, columns }, (made) => this.rpc.request("sheet_paste_cells", params, { made }), { ask });
        if (!area) return;
        this.selectPasted(before, sheet, area);
        this.personEdited(area, this.sheets.find((s) => s.index === sheet)?.name);
        const styled = formats && (mode === "all" || mode === "formats") && cells.some((r) => r.some((c) => c.style));
        const what = mode === "formats" ? "the formats of" : mode === "values" && formats ? "the values of" : "";
        toast(`Pasted ${what ? `${what} ` : ""}${formatCount(area.rows * area.columns)} cells${styled && mode === "all" ? " with their formats" : ""}${formulasLeft ? ". Their formulas pasted as values; Paste special → Formulas takes them" : ""}`, "success", formulasLeft ? 8000 : 4000);
      } catch (e) {
        if ((e as RpcError).code === "conflict") await this.sheetConflict(e);
        else this.refusedPaste(e);
      }
    };
    await send(mode === "formats" ? "formats" : { aim, did: "pasted", name: "paste cells", again: () => void send("asked") });
  }

  /** Cells that a paste or a fill of ours is about to change: what is typed there meanwhile goes over
   *  it. Without an area it is not known yet which cells those are. `work` sends it, and the server does not
   *  check what those cells hold: so it says when it was made, and `ask` comes first (null: nothing was sent). */
  private filling = new Set<{ id: number; area?: CellArea; write: Write; formats?: boolean }>();
  private async filled<T>(sheet: number, area: CellArea, work: (made: number) => Promise<T>, { ask, from }: { ask: Ask; from?: CellArea }): Promise<T | null> {
    const first = typeof ask === "string" ? null : ask, formats = ask === "formats";
    const id = this.idOf(sheet), on = { id, area, write: { turn: nextTurn() } as Write, formats }, edits = first ? this.blind(first.aim, area, from) : [];
    this.filling.add(on);
    let read = Promise.resolve();
    try {
      const out = await this.inSheetOrder((made) => this.entering(made, async () => {
        if (first && await this.covers(id, { edits }, first, made)) return null;
        const out = await work(made);
        this.wrote([on.write], "saved");
        return out;
      }));
      if (out === null) return null;
      await this.refreshSheet();
      if (!formats && on.write.at !== undefined) this.mine.cells(id, area, { at: on.write.at, layout: this.sheets.find((s) => s.id === id)?.layout }, from);
      read = this.cellsRead();
      return out;
    } finally { this.wrote([on.write], "refused"); void read.then(() => this.filling.delete(on)); }
  }
  /** While `work` finds out which cells it changes, any of the sheet may be one. */
  private async somewhere<T>(work: () => Promise<T>): Promise<T> {
    const on = { id: this.active?.id ?? -1, write: { turn: nextTurn() } };
    this.filling.add(on);
    try { return await work(); } finally { this.filling.delete(on); }
  }

  private keepingTimer = 0;
  /** That keys wait, for who does not see the line: said once, not at every key. */
  private keepingSaid = el("div", { class: "sr-only", role: "status" });
  /** Keys wait for the rows, with this text in them; null: not any more. The line shows the text,
   *  which is in no cell yet. */
  private keepingKeys(text: string | null): void {
    const waits = () => this.busyEl.textContent!.startsWith(KEEPING) || this.busyEl.textContent!.startsWith(WAITING);
    const words = () => (this.grid.keptText && !this.grid.keepsPress ? KEEPING : WAITING);
    if (text === null) {
      clearTimeout(this.keepingTimer);
      this.keepingTimer = 0;
      this.keepingShown = false;
      this.keepingSaid.textContent = "";
      if (waits()) this.busy(null);
      return;
    }
    const line = () => {
      const all = this.grid.keptText, shown = all.length > 60 ? `…${all.slice(-60)}` : all;
      if (this.busyEl.hidden || waits()) this.busy(shown ? `${words()}: “${shown}”` : `${words()}…`);
    };
    // Not for a moment that nobody notices.
    if (!this.keepingTimer) this.keepingTimer = window.setTimeout(() => { this.keepingSaid.textContent = `${words()}.`; line(); this.keepingShown = true; }, 150);
    else if (this.keepingShown) line();
  }
  private keepingShown = false;

  /** A press on a tool, a menu or the Undo of a message while rows are being moved: it comes after
   *  the keys that wait, and is for the rows as they are then. The keyboard stays where it is. */
  private pressWaits = (e: MouseEvent): void => {
    if (e.button || !e.isTrusted || !this.grid.holding) return;
    const target = (e.target as Element).closest?.<HTMLElement>("button, input, textarea, select, a, [role=button]");
    // The person read the message.
    if (this.grid.givingUp && target?.closest(".toasts, .entry-refused")) { if (e.type === "click") this.grid.goOn(); return; }
    if (!target?.closest(".toolbar, .menubar, .formula-bar, .outline, .toast-action") || target.getAttribute("aria-disabled") === "true") return;
    // Nothing in these acts on the cells, and leaving is one of them.
    if (target.closest(".menubar") && /^(File|Help)$/.test(target.textContent!.trim())) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.type !== "click") return;
    if (!this.grid.host.contains(document.activeElement)) this.grid.focus();
    const { clientX, clientY, detail } = e;
    this.grid.holdCommand(() => {
      if (target instanceof HTMLTextAreaElement) {
        target.focus();
        target.setSelectionRange(target.value.length, target.value.length);
        this.grid.goInField(target);
        return;
      }
      // What opens or takes text has the keyboard, as after any press.
      if (target.matches("input, select, [aria-haspopup]")) target.focus();
      target.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, view: window, clientX, clientY, detail }));
      const field = document.activeElement;
      if (field instanceof HTMLInputElement && field.closest(".formula-bar")) this.grid.goInField(field);
    });
  };

  /** A command of the person that adds, removes, hides or orders rows or columns. What is typed before
   *  its answer and the rows as they are then is kept, and is for the cell that is selected then. `makes`:
   *  the empty cells that it puts in. `work` can call `stays` when it turns out to do nothing: what was refused until
   *  then was made before it, and moved nothing. */
  private rearranging<T>(work: (stays: () => void) => Promise<T>, makes?: Range): Promise<T> {
    // Not when another command moves rows too: where they are in the end is not known.
    this.made = this.grid.still && makes && this.active ? { sheet: this.active.id, ...makes } : null;
    const { active } = this, count = () => this.turnedDown + this.rpc.refused.count, others = this.othersMoved, { drops } = this.rpc;
    let refused = count();
    if (this.grid.still && !this.grid.keeping) this.movedSince = this.heardTo;
    // What waits is for what there is now, which can be later than the press.
    const lay = active && this.lay(active.id, this.grid.active.r, { model: this.model, sheets: this.sheets, listedAt: this.listedAt });
    /** Why what waits is for no cell that is known, if it is not. */
    const lost = async () => {
      if (count() !== refused) return this.rpc.refused.why || "The rows or columns were not moved";
      if (this.othersMoved !== others || (active && lay && !await this.sameCells(active.id, lay))) return this.rpc.drops === drops ? "Someone else moved rows or columns at the same time" : "The connection was lost while the rows or columns were being moved";
      return null;
    };
    const run = this.grid.holdKeys(() => this.somewhere(async () => {
      // Not into a text that was refused and is back in its cell or in the bar.
      const stays = () => { this.grid.stayed(); if (!this.grid.editField() && !this.barEdit) refused = count(); };
      try { return await work(stays); } finally {
        await this.rowsRead();
        const why = this.grid.keeping ? await lost() : null;
        if (why) this.grid.giveUp(why);
      }
    }));
    this.rearranged = run.then(() => {}, () => {});
    return run;
  }
  /** What is on the screen in `range`, to tell later whether it is the same there: the records of a table;
   *  in ordinary cells the values of the rows, or of the columns for a press on their letters. */
  private seenAt(range: Range, on: PressedOn): () => boolean {
    const id = this.active?.id;
    /** null: it cannot be told. */
    const look = (): string | null => {
      if (this.active?.id !== id || on === "all") return "";
      const { model } = this, out: unknown[] = [], c1 = Math.min(range.c1, range.c0 + 200);
      let beside = false;
      for (let c = range.c0; c <= c1; c++) {
        const area = model.at(c);
        if (area) { out.push([area.name, area.column(c)?.name]); continue; }
        beside = true;
        if (on !== "columns") continue;
        // Where they stand changes with the rows, and is no sign of another column.
        const values: string[] = [], rows = model.info?.rows ?? 0;
        if (rows > 5000) return null;
        for (let r = 0; r < rows; r++) { const v = model.base(r, c); if (v === undefined) return null; if (v !== "") values.push(String(v)); }
        out.push(values.sort());
      }
      if (on === "cells") for (let r = range.r0; r <= Math.min(range.r1, range.r0 + 500); r++) {
        for (const area of model.tables) if (r > 0 && area.c0 <= range.c1 && area.c1 >= range.c0) {
          const record = area.isRecord(r) ? area.record(r - 1) : r - area.lastRow;
          if (record === undefined) return null;
          out.push(record);
        }
        if (!beside) continue;
        for (let c = range.c0; c <= c1; c++) if (!model.known(r, c)) return null;
        // The whole row: a value can be there twice, and a command can be for the row.
        for (let c = 0; c < 64; c++) if (!model.at(c)) out.push(model.base(r, c) ?? "");
      }
      return JSON.stringify(out);
    };
    const was = look();
    return () => {
      // The person presses the row or column that they just put in: that is the place they mean.
      const { made } = this;
      if (made && on !== "all" && made.sheet === id && this.active?.id === id && range.r0 >= (on === "columns" ? 0 : made.r0) && range.r1 <= made.r1 && range.c0 >= made.c0 && range.c1 <= made.c1 && (on !== "columns" || made.r0 === 0)) return true;
      return was !== null && look() === was;
    };
  }
  private made: ({ sheet: number } & Range) | null = null;
  /** The message about what is being given up, while that goes on. */
  private given: { note?: WorkbookScreen["refusedEntries"][number]; toast?: HTMLElement | null } | null = null;

  /** The changes that were heard when rows began to move, for what waits since then. */
  private movedSince = 0;
  /** Whether somebody else changed one of these cells of the sheet since then. What waits was typed before
   *  the person could see that. A Table tells it by its records. */
  private changedByOthers(s: Range): Promise<string | null> | null {
    const after = this.movedSince;
    if (this.model.over(s.c0, s.c1) || !this.heard.some((x) => !x.ours && x.revision > after)) return null;
    return (async () => {
      const done = await this.rpc.call("history", { after, limit: 1000 }), own = Math.max(0, ...done.filter((h) => this.rpc.ours.has(h.revision) && h.op !== "sheet_set" && h.op !== "edit").map((h) => h.revision));
      const theirs = done.filter((h) => !this.rpc.ours.has(h.revision) && !["edit", "sheet_reorder", "sheet_duplicate"].includes(h.op));
      const spares = (h: HistoryEntry) => {
        const at = h.op === "sheet_set" && h.revision > own ? /^Changed cell ([A-Z]+)(\d+)$/.exec(h.summary) : null;
        if (!at) return false;
        for (let c = s.c0; c <= s.c1; c++) if (columnLetter(c) === at[1]) return +at[2] - 1 < s.r0 || +at[2] - 1 > s.r1;
        return true;
      };
      return done.length < 1000 && theirs.every(spares) ? null : "Someone else changed the cell at the same time";
    })();
  }
  /** Commands that the page itself did not carry out, as the rows had changed. */
  private turnedDown = 0;
  /** Changes by others to the rows, the columns or the order of a Table of the open sheet. */
  private othersMoved = 0;
  private rearranged = Promise.resolve();

  /** The cells on the screen, a table's too, are read as they are now; so is the selected cell when
   *  something typed waits for it. */
  private async rowsRead(): Promise<void> {
    const id = this.active?.id, end = Date.now() + 10_000, { model, grid } = this;
    const read = () => model.cells.current && model.cells.idle && model.tables.every((a) => a.cache.current && a.cache.idle);
    const drawn = () => { grid.invalidate(); return new Promise<void>((ok) => { const late = window.setTimeout(ok, 100); requestAnimationFrame(() => { clearTimeout(late); ok(); }); }); };
    // A table with new rows asks for them when it is drawn first.
    await drawn();
    for (let shown = false; !this.disposed && this.active?.id === id && Date.now() < end;) {
      if (read()) {
        const { r, c } = grid.active;
        if (shown || !grid.keeping || model.known(r, c)) return;
        shown = true;
        grid.show({ r, c });
        await drawn();
      } else await new Promise((ok) => setTimeout(ok, 10));
    }
  }

  /** The cells on the screen are as they were at the last refresh, or later. */
  private async cellsRead(): Promise<void> {
    const { cells } = this.model, id = this.active?.id, end = Date.now() + 10_000;
    this.grid.invalidate();
    while (!this.disposed && this.active?.id === id && !(cells.current && cells.idle) && Date.now() < end) await new Promise((r) => setTimeout(r, 10));
  }

  /** Select the cells a paste filled, unless the user moved on while it ran (another cell
   *  or sheet): the reply then must not pull the selection back. */
  private selectPasted(before: Range, sheet: number, area: { row: number; column: number; rows: number; columns: number }): void {
    if (this.active?.index !== sheet || !sameRange(before, this.grid.selection())) return;
    this.grid.select({ r: area.row, c: area.column }, { r: area.row + area.rows - 1, c: area.column + area.columns - 1 });
  }

  /** `fits` for pastes: a too-large paste says so at the cell instead of in a toast. */
  private fitsMessage(cells: number, frame: unknown): boolean {
    const bytes = new TextEncoder().encode(JSON.stringify(frame)).length + 100;
    if (cells <= this.maxEditCells && bytes <= this.maxMessageBytes) return true;
    const limit = cells > this.maxEditCells ? this.maxEditCells : Math.max(1, Math.floor((cells * this.maxMessageBytes) / bytes));
    this.refuse(`Nothing was pasted: ${formatCount(cells)} cells is too large (the limit is ${formatCount(limit)}).`);
    return false;
  }

  /** Paste the copied (or cut) cells at `at`: formulas are translated, cut cells move (to
   *  this or another sheet of the workbook). */
  private async pasteCells(aim: Aim, at: Cell, mode: PasteMode, transpose: boolean, widths = false): Promise<void> {
    const clip = this.clip;
    if (!clip || !this.active) return;
    const sheet = this.active.index, { cut } = clip, other = clip.sheet !== sheet;
    const source = areaOf(clip.range);
    if (source.rows * source.columns > this.maxEditCells) { this.refuse(`Nothing was pasted: that is more than ${formatCount(this.maxEditCells)} cells.`); return; }
    if (cut && (mode !== "all" || transpose)) { this.refuse("Nothing was pasted: paste special applies to copied cells. Cut cells move as they are."); return; }
    const before = this.grid.selection(), did = cut ? "moved" : "pasted";
    const target = { row: at.r, column: at.c, rows: transpose ? source.columns : source.rows, columns: transpose ? source.rows : source.columns };
    const refused = async (e: unknown) => {
      if ((e as RpcError).code !== "conflict") { this.refusedPaste(e, did); return; }
      await this.sheetConflict(e);
      this.refuse(`Nothing was ${did}: ${(e as RpcError).message}`);
    };
    const [r0, r1] = cut && !other ? [Math.min(source.row, at.r), Math.max(source.row, at.r) + source.rows - 1] : [at.r, at.r + target.rows - 1];
    const layout = await this.pasteLayout(sheet, r0, r1, aim);
    if (layout === null) return;
    // Within a sheet the server hears only how the cells lie now.
    if (cut && !other && clip.layout !== layout) { await refused(Object.assign(new RpcError("rows, columns or cells of the sheet were inserted, deleted or moved since you cut these; cut them again", "conflict"), { moved: true })); return; }
    const send = async (ask: Ask): Promise<void> => {
      try {
        const area = await this.filled(sheet, target, (made) => (cut
          ? this.rpc.request("sheet_move", { sheet, source, row: at.r, column: at.c, layout, ...(other ? { from_sheet: clip.sheet } : {}), source_layout: other ? clip.layout : undefined }, { made })
          : this.rpc.request("sheet_paste", { from_sheet: clip.sheet, source, sheet, row: at.r, column: at.c, mode, transpose, layout, source_layout: clip.layout, ...(widths ? { widths } : {}) }, { made })),
        { ask, from: other ? undefined : source });
        if (!area) return;
        // Something else can be copied by now.
        if (cut && this.clip === clip) { this.clip = null; this.grid.setCopied(null); }
        this.selectPasted(before, sheet, area);
        this.personEdited(area, this.sheets.find((s) => s.index === sheet)?.name);
        toast(`${cut ? "Moved" : "Pasted"} ${formatCount(area.rows * area.columns)} cells`, "success");
      } catch (e) { await refused(e); }
    };
    await send(mode === "formats" ? "formats" : { aim, did, name: cut ? "move cells" : "paste cells", again: () => void send("asked") });
  }

  private cut(): Promise<void> {
    const work = (async () => {
      if (readOnly(this.role)) { this.refuse("Nothing was cut: you can only view this workbook."); return; }
      if (this.overTable("Cut")) return;
      const had = this.clip;
      await this.copyNow(this.grid.selection());
      // Not the cells of an earlier copy, when these were not copied.
      if (this.clip && this.clip !== had) {
        this.clip.cut = true;
        toast("Cut. Paste to move these cells, on this or another sheet; formulas that refer to them follow.");
      }
    })();
    return this.copied(work);
  }
  /** Copies that have not reached the clipboard yet. */
  private copying = 0;
  private copied(work: Promise<void>): Promise<void> {
    this.copying++;
    this.clipboardWork = work.catch(() => undefined).finally(() => { this.copying--; });
    return work;
  }

  /** Paste special (⌥⌘V): a small menu at the active cell, not a dialog (F.04d). It applies
   *  to cells copied here and to what other apps put on the clipboard (HTML or text). */
  private pasteSpecialDialog(): void {
    if (this.clip?.cut) {
      this.refuse("Paste special applies to copied cells. Cut cells move as they are: paste with ⌘V.");
      return;
    }
    const at = this.grid.active;
    const paste = (mode: PasteMode, transpose: boolean, widths = false) => () => void this.pasteSpecial(at, { mode, transpose, widths });
    const box = this.grid.cellBox(at.r, at.c), host = this.grid.host.getBoundingClientRect();
    showMenu([
      { label: "All (values, formulas and formats)", action: paste("all", false) },
      { label: "All, keep column widths", action: paste("all", false, true) },
      { label: "Formulas (no formats)", action: paste("formulas", false) },
      { label: "Values only", action: paste("values", false) },
      { label: "Formats only", action: paste("formats", false) },
      "sep",
      { label: "All, transposed", action: paste("all", true) },
      { label: "Values only, transposed", action: paste("values", true) },
    ], host.left + box.x + 8, host.top + box.y + 28, { label: "Paste special" });
  }

  private static PASTE_LABELS: Record<PasteMode, string> = { all: "everything", formulas: "formulas", values: "values only", formats: "formats only" };

  /** Paste the clipboard at `at` as `mode` says. The page reads the clipboard when the
   *  browser lets it; otherwise cells copied here paste, and else the next ⌘V does. */
  private async pasteSpecial(at: Cell, special: PasteSpecial): Promise<void> {
    const { mode, transpose, widths } = special, { aim } = this;
    // Back to the grid from the menu (Safari does not focus a clicked menu item).
    this.grid.focus();
    if (this.copying) await this.clipboardWork;
    const read = await readClipboard();
    if (read && (read.text || read.html)) { await this.paste(aim, at, read.text, read.html, special); return; }
    if (this.clip && !this.clip.cut) { if (!this.viewOnly()) await this.pasteCells(aim, at, mode, transpose, widths); return; }
    this.pendingPaste = special;
    const key = navigator.platform.toLowerCase().includes("mac") ? "⌘V" : "Ctrl+V";
    this.grid.showNote(`Press ${key} to paste ${WorkbookScreen.PASTE_LABELS[mode]}${transpose ? ", transposed" : widths ? " and the column widths" : ""}: this browser lets the page read the clipboard only from a paste.`,
      () => { this.pendingPaste = null; });
  }

  /** Ctrl/Cmd+D and +R: copy the selection's first row (column) over the rest. With a single
   *  row (column) selected, copy the one above (to the left), as other spreadsheets do. */
  private async fill(direction: "down" | "right"): Promise<void> {
    if (!this.active) return;
    const s = this.grid.selection();
    if (this.model.over(s.c0, s.c1)) {
      const why = direction === "right" ? "In a Table, values fill down one column, not across." : this.noTableFill(s);
      if (why) { this.refuse(why); return; }
      const r0 = Math.max(1, s.r0), r1 = Math.min(s.r1, this.here()!.lastRow);
      if (r0 === r1 && r0 === 1) { toast("There is no row above to fill down from"); return; }
      const from = r0 === r1 ? r0 - 1 : r0;
      await this.fillColumn(this.aim, { ...s, r0: from, r1: from }, { ...s, r0: from, r1 }, false);
      return;
    }
    let area = areaOf(s);
    if (direction === "down" && area.rows === 1) {
      if (s.r0 === 0) { toast("There is no row above to fill down from"); return; }
      area = { ...area, row: s.r0 - 1, rows: 2 };
    }
    if (direction === "right" && area.columns === 1) {
      if (s.c0 === 0) { toast("There is no column to the left to fill right from"); return; }
      area = { ...area, column: s.c0 - 1, columns: 2 };
    }
    if (this.model.over(area.column, area.column + area.columns - 1)) { this.overTable("Fill", area.column); return; }
    if (area.rows * area.columns > this.maxEditCells) { toast(`That fill is too large (the limit is ${formatCount(this.maxEditCells)} cells)`, "error"); return; }
    const sheet = this.active.index, { cells } = this.model, from = direction === "down" ? { ...area, rows: 1 } : { ...area, columns: 1 };
    const layout = this.shownLayout(sheet, area.row, area.row + area.rows - 1);
    if (layout === null) return;
    const send = async (ask: Ask): Promise<void> => {
      // Until the results are here the cells say that something is coming.
      cells.expect({ r0: area.row, r1: area.row + area.rows - 1, c0: area.column, c1: area.column + area.columns - 1,
        from: (r, c) => !!(direction === "down" ? cells.cell(area.row, c) : cells.cell(r, area.column)) });
      this.grid.invalidate();
      const info = await this.filled(sheet, area, (made) => this.rpc.request("sheet_fill", { sheet, area, direction, layout }, { made }), { ask, from }).catch((e) => { toastError(e); return null; });
      if (!info) { cells.expect(null); this.grid.invalidate(); return; }
      this.sheetReplied(info);
      this.personEdited(area);
      cells.filled();
    };
    await send({ aim: this.aim, did: "filled", name: "fill", again: () => void send("asked") });
  }

  /** Why the cells of a Table in `s` cannot be filled, or null. */
  private noTableFill(s: Range): string | null {
    const area = this.model.at(s.c0), col = area?.column(s.c0);
    if (!area || !col || s.c0 !== s.c1) return "In a Table, one column is filled at a time.";
    if (readOnly(this.role)) return "You can only view this workbook.";
    if (area.readOnly) return this.connectedNote(area);
    if (col.formula) return `${col.name} is computed for every row already.`;
    return area.lastRow >= 1 && s.r0 <= area.lastRow && s.r1 >= 1 ? null : "Select rows of the table to fill.";
  }

  /** Fill records of one Table column: `target` holds `source` and the rows to fill above or
   *  below it. They are the records that the person saw there, and named by id. `over`: those ids, when the person
   *  agreed that what is in them is replaced (see `covers`). */
  private async fillColumn(aim: Aim, source: Range, target: Range, series: boolean, over?: Seen<number[]>): Promise<boolean> {
    const area = aim.model.at(source.c0);
    if (!area) { this.moved(SHEET_MOVED); return false; }
    const clip = (r: number) => Math.max(1, Math.min(area.lastRow, r));
    const s0 = clip(source.r0), s1 = clip(source.r1), t0 = clip(target.r0), t1 = clip(target.r1);
    const up = t0 < s0;
    if (!up && t1 <= s1) return false;
    const column = area.column(source.c0)!.name;
    const edits = over ? [] : this.blind(aim, { row: t0, column: source.c0, rows: t1 - t0 + 1, columns: 1 }, { row: s0, column: source.c0, rows: s1 - s0 + 1, columns: 1 });
    return this.inTableOrder((made) => this.entering(made, async () => {
      const now = this.model.named(area.name) ?? area, { view_id } = now.info;
      const ids = over ?? await this.recordIds(now, t0, t1, aim);
      if (!ids) return false;
      try {
        const ask = { aim, did: "filled", name: "fill", again: () => void this.fillColumn(aim, source, target, series, ids) };
        if (await this.covers(aim.sheet ?? -1, { edits, area: now, records: edits.map((e) => ids[e.r - t0]) }, ask, made)) return false;
        await this.rpc.request("table_fill", { view_id, column, source: among(ids, s0 - t0, s1 - t0 + 1), target: up ? among(ids, 0, s0 - t0) : among(ids, s1 - t0 + 1), up, series }, { made });
        ids.forEach((id, i) => { if (t0 + i < s0 || t0 + i > s1) this.mine.record(area.name, id, column, { at: this.rpc.savedAt }); });
        this.personEdited({ row: t0, column: source.c0, rows: t1 - t0 + 1, columns: 1 });
        await this.refreshSheet(true);
        return true;
      } catch (e) {
        await this.refreshSheet(true);
        this.reportConflict(e);
        return false;
      }
    }));
  }

  /** The fill handle was dragged: continue series, count on text, or repeat the pattern. */
  private async dragFill(source: Range, target: Range): Promise<void> {
    if (!this.active) return;
    const back = () => this.grid.select({ r: source.r1, c: source.c1 }, { r: source.r0, c: source.c0 }, false);
    if (this.model.over(target.c0, target.c1)) {
      const why = this.model.over(source.c0, source.c1) ? this.noTableFill(target) : "A fill stops at the edge of a Table.";
      if (why) this.refuse(why);
      if (why || !await this.fillColumn(this.aim, source, target, true)) back();
      return;
    }
    const t = areaOf(target);
    if (t.rows * t.columns > this.maxEditCells) { toast(`That fill is too large (the limit is ${formatCount(this.maxEditCells)} cells)`, "error"); back(); return; }
    const sheet = this.active.index, from = areaOf(source);
    const layout = this.shownLayout(sheet, target.r0, target.r1);
    if (layout === null) { back(); return; }
    const send = async (ask: Ask): Promise<void> => {
      try {
        const info = await this.filled(sheet, t, (made) => this.rpc.request("sheet_drag_fill", { sheet, source: from, target: t, layout }, { made }), { ask, from });
        if (info) this.sheetReplied(info); else back();
      } catch (e) {
        back();
        await this.sheetConflict(e);
      }
    };
    await send({ aim: this.aim, did: "filled", name: "fill", again: () => void send("asked") });
  }

  /** Ctrl/Cmd+A: the records of the Table, or the block of filled cells, around `at`. */
  /** The block around a cell, with what was typed last in it. */
  private async blockNow(at: Cell): Promise<Range | null> {
    await this.inSheetOrder(() => this.afterUndo());
    return this.sheetRegion(at);
  }

  private async sheetRegion(at: Cell): Promise<Range | null> {
    if (!this.active) return null;
    const area = this.model.at(at.c);
    if (area) return { r0: Math.min(1, area.lastRow), r1: area.lastRow, c0: area.c0, c1: area.c1 };
    try {
      return rangeOf(await this.rpc.call("sheet_region", { sheet: this.active.index, row: at.r, column: at.c }));
    } catch {
      return null;
    }
  }

  /** The sheets and tables the command palette goes to. */
  private palettePlaces(): PalettePlace[] {
    const tables = this.sheets.flatMap((s) => (s.tables ?? []).map((t) => ({ s, t })));
    return [
      ...this.sheets.map((s): PalettePlace => ({ group: "Sheets", icon: "sheet", name: s.name, detail: s.tables?.length ? `${formatCount(s.tables[0].total_rows)} rows` : "", run: async () => { await this.chooseSheet(s.index); } })),
      ...tables.map(({ s, t }): PalettePlace => ({ group: "Tables", icon: "table", name: t.name, detail: `${s.name} · ${formatCount(t.total_rows)} rows`, run: async () => { await this.chooseSheet(s.index, t.name); } })),
    ];
  }

  private registerCommands(): void {
    const view = () => (readOnly(this.role) ? "You can only view this workbook" : null);
    this.commands.register(
      { id: "data.summarize", label: "Summarize…", words: "group by, average, totals per, aggregate, pivot", group: "Data", shortcuts: [], contexts: ["grid"], run: () => this.act.summarize(), unavailable: () => view() ?? (this.model.tables.length ? null : NO_TABLE) },
      { id: "data.filter", label: "Filter this column…", words: "filter by value, show only, autofilter", group: "Data", shortcuts: [], contexts: ["grid"], run: () => this.act.filter(), unavailable: () => view() ?? (this.active ? null : "Open a sheet first") },
      { id: "data.addColumn", label: "Add column to the table…", words: "insert column, new column, calculated column", group: "Data", shortcuts: [], contexts: ["grid"], run: () => this.act.addColumn(), unavailable: () => { const area = this.table(); return area ? this.columns.locked(area) || null : NO_TABLE; } },
      { id: "format.painter", label: "Format painter", words: "copy format, paint, copy style", group: "Format", shortcuts: [], contexts: ["grid"], run: () => this.painter.start(), unavailable: () => view() ?? (this.active ? null : "Open a sheet first") },
      { id: "insert.pivot", label: "Pivot table…", words: "pivottable, cross tab, crosstab, summary table", group: "Insert", shortcuts: [], contexts: ["grid"], run: () => void this.pivots.create(), unavailable: () => view() ?? (this.active ? null : "Open a sheet first") },
      { id: "data.refreshPivots", label: "Refresh pivot tables", group: "Data", shortcuts: [], contexts: ["grid"], run: () => void this.pivots.refreshHere(), unavailable: view },
      { id: "insert.chart", label: "Insert chart", words: "graph, plot, bar chart, line chart, pie chart, diagram", group: "Insert", shortcuts: [], contexts: ["grid"], run: () => this.act.chart(), unavailable: view },
      { id: "select.chart", label: "Select the next chart", group: "Select", shortcuts: [], contexts: ["grid"], run: () => this.chartsLayer.focus(true), unavailable: () => (this.chartsLayer.list().length ? null : "This sheet has no charts") },
    );
    this.commands.register(...this.menuCommands());
    this.commands.register(...workbookCommands({
      rules: (tab) => this.openRules(tab),
      noFillDown: () => { const s = this.grid.selection(); return this.model.over(s.c0, s.c1) ? this.noTableFill(s) : null; },
      cellsOnly: (what) => { const s = this.grid.selection(); return this.model.over(s.c0, s.c1) ? `${what} needs ordinary cells: table rows cannot have it.` : null; },
      allowSql: () => this.allowSql,
      undo: () => this.undo(false),
      redo: () => this.undo(true),
      copy: () => this.copy(this.grid.selection()),
      cut: () => this.cut(),
      pasteSpecial: () => this.pasteSpecialDialog(),
      pasteValues: () => {
        if (this.clip?.cut) { this.refuse("Paste values applies to copied cells. Cut cells move as they are: paste with ⌘V."); return; }
        void this.pasteSpecial(this.grid.active, { mode: "values", transpose: false, widths: false });
      },
      sum: (total) => void this.tools.sum(total),
      shiftCells: (what) => this.tools.shift(what),
      now: (what) => this.tools.now(what),
      sort: () => void this.sortLevels(),
      toggleFilter: () => this.toggleFilter(),
      refreshAll: () => void this.tools.refreshAll(),
      formulaBar: () => this.formulaBarEl?.toggle(),
      fill: (d) => this.fill(d),
      selectAll: () => void this.grid.contextSelectAll(),
      selectEntire: (w) => this.grid.selectEntire(w),
      goTo: this.act.goTo,
      names: this.act.names,
      agent: () => (this.agents.connected || !this.agents.noChat ? this.agents.toggle() : this.agents.button.click()),
      connectAgent: () => this.agents.connect(),
      ask: () => this.agents.toggle("chat"),
      askSettings: () => this.agents.settings(),
      noAsk: () => this.agents.noChat,
      noConnect: () => (!this.role || this.role === "owner" ? null : "Only an owner can connect agents"),
      noAgent: () => (this.agents.connected || !this.agents.noChat || !this.role || this.role === "owner" ? null : "Only an owner can connect agents"),
      formulaHelp: this.act.formulaHelp,
      functions: () => this.openFunctions(),
      sql: this.act.sql,
      palette: this.act.commands,
      shortcuts: this.act.shortcuts,
      history: this.act.history,
      compute: this.act.compute,
      ...(features().governance ? { controls: this.act.controls } : {}),
      sources: this.act.sources,
      getData: this.act.getData,
      find: (replace) => this.openFind(replace),
      sheet: (what) => this.sheetCommand(what),
      hasSheets: (n) => this.sheets.length >= n,
      size: (what) => (what === "fit" ? this.fitColumns() : void this.sizeDialog(what)),
      lines: (axis, hidden) => this.hideSelected(axis, hidden),
      cleanUp: (what) => this.cleanUp(what),
      view: (what) => ({ zoom: () => this.look.zoomToSelection(), full: () => this.look.fullScreen(true), split: () => this.look.split("four"), unsplit: () => this.look.unsplit(), r1c1: () => this.look.toggleNotation(), window: () => this.look.newWindow(), beside: () => this.look.sideBySide() })[what](),
      calculate: (what) => void ({ now: () => this.calculation.now(), sheet: () => this.calculation.sheetNow(), options: () => this.calculation.options(), links: () => this.calculation.links() })[what](),
      noCalculate: () => (!this.active ? "Open a sheet first" : readOnly(this.role) ? VIEW_ONLY : null),
      trace: () => this.tracePanel.open(),
      audit: (what) => this.audit(what),
      link: () => void this.cellCard.editLink(),
      note: () => void this.cellCard.editNote(),
      sparkline: () => void this.editSparkline(),
      goalSeek: () => this.goalSeek(),
      dataTool: (what) => this.dataTool(what),
      picture: (inCell) => this.insertImage(inCell),
      shape: () => this.chooseShape(),
      textBox: () => this.insertShape("text"),
      insertIcon: () => this.insertShape("icon"),
      symbol: () => void this.insertSymbol(),
      checkboxes: (on) => void this.checkboxes(on),
      circles: (on) => void this.circleInvalid(on),
      formulas: () => this.toggleFormulas(),
      group: (on, axis) => this.groupLines(on, axis),
      fold: (collapsed) => this.foldHere(collapsed),
      protect: (what) => void (what === "sheet" ? protectDialog(this.protectHost) : what === "off" ? unprotectSheet(this.protectHost) : protectWorkbook(this.protectHost)),
      noUnprotect: () => this.noUnprotect(this.active?.index) || null,
      versions: (what) => { if (what === "list") this.showVersions(); else if (readOnly(this.role)) this.refuse("You can only view this workbook."); else void saveVersion(this.meta.id); },
      templates: (what) => { if (what === "new") this.newFromTemplate(); else if (readOnly(this.role)) this.refuse("You can only view this workbook."); else void saveTemplate(this.meta.id, this.meta.name); },
      tips: () => this.showTips(),
      formatCells: () => this.formatCells(),
      cellStyles: () => this.cellStyles(),
      shows: (what) => void this.toggleShows(what),
      toggleStyle: (key) => {
        const { r, c } = this.grid.active, area = this.here();
        const now = area ? area.presentation.styles?.[area.column(c)?.name ?? ""] : this.model.cells.style(r, c);
        void this.applyStyle({ [key]: !(now?.[key] ?? false) });
      },
      table: (what) => {
        if (what === "fromCells") { void this.rangeToTable(); return; }
        const area = this.table();
        if (!area) { this.refuse(NO_TABLE); return; }
        if (what === "toCells") void this.tableToRange(area); else if (what === "slicer") void this.insertSlicer(); else this.toggleLook(area, what);
      },
      noTable: () => (this.table() ? null : NO_TABLE),
      tour: () => startTour(),
    }));
  }

  /** Commands of the menus and the toolbar that have no key, for the command search. */
  private menuCommands(): Command[] {
    const open = () => (this.active ? null : "Open a sheet first"), edit = () => (readOnly(this.role) ? VIEW_ONLY : open());
    const table = () => (this.table() ? null : NO_TABLE);
    const plain = (id: string, label: string, group: string, words: string, run: () => void, unavailable: () => string | null = edit): Command => ({ id, label, group, words, shortcuts: [], contexts: ["grid"], run, unavailable });
    const cells = () => edit() ?? (this.here() ? "Not for table rows" : null);
    const merge = (mode: "merge" | "center" | "across" | "unmerge") => () => void this.mergeCells(mode);
    const line = (items: () => MenuItem[], at: number) => () => { const item = items()[at]; if (item === "sep") return; if (typeof item.disabled === "string") this.refuse(`${item.disabled}.`); else item.action(); };
    return [
      { id: "format.strike", label: "Strikethrough", group: "Format", words: "strike out, cross out, line through text", shortcuts: [], contexts: ["grid"], run: () => {
        const { r, c } = this.grid.active, area = this.here(), now = area ? area.presentation.styles?.[area.column(c)?.name ?? ""] : this.model.cells.style(r, c);
        void this.applyStyle({ s: !now?.s });
      }, unavailable: edit },
      plain("format.wrap", "Wrap text", "Format", "wrap, line break, several lines in a cell, multiline", () => {
        const { r, c } = this.grid.active, area = this.here(), now = area ? area.presentation.styles?.[area.column(c)?.name ?? ""] : this.model.cells.style(r, c);
        void this.applyStyle({ wrap: !now?.wrap });
      }),
      plain("format.left", "Align left", "Format", "alignment, justify left", () => void this.applyStyle({ h: "left" })),
      plain("format.center", "Align center", "Format", "alignment, centre, middle", () => void this.applyStyle({ h: "center" })),
      plain("format.right", "Align right", "Format", "alignment, justify right", () => void this.applyStyle({ h: "right" })),
      plain("format.merge", "Merge cells", "Format", "combine cells, join cells", merge("merge"), cells),
      plain("format.mergeCenter", "Merge and center", "Format", "combine cells, title across columns", merge("center"), cells),
      plain("format.mergeRows", "Merge each row", "Format", "merge across", merge("across"), cells),
      plain("format.unmerge", "Unmerge cells", "Format", "split cells, separate cells", merge("unmerge"), cells),
      plain("format.number", "Number: 1,234.56", "Format", "number format, thousands separator, decimals, comma", () => void this.applyStyle({ num_fmt: "#,##0.00" })),
      plain("format.percent", "Percent: 12.35%", "Format", "percentage, number format", () => void this.applyStyle({ num_fmt: "0.00%" })),
      plain("format.currency", "Currency: $1,234.56", "Format", "money, dollar, accounting, number format", () => void this.applyStyle({ num_fmt: "$#,##0.00" })),
      plain("format.date", "Date: 2026-11-01", "Format", "date format, number format", () => void this.applyStyle({ num_fmt: "yyyy-mm-dd" })),
      plain("format.general", "General number format", "Format", "plain number, reset number format", () => void this.applyStyle({ num_fmt: "" })),
      plain("format.allBorders", "All borders", "Format", "border, outline, grid around cells, box", () => void this.applyBorder("all", "thin", ""), cells),
      plain("format.noBorders", "No borders", "Format", "remove border, clear border", () => void this.applyBorder("none", "thin", ""), cells),
      plain("format.clear", "Clear formatting", "Format", "remove formatting, reset format, plain", () => void this.applyStyle(null)),
      plain("format.columns", "Column formats…", "Format", "number format of a table, table format, column display", () => this.act.formatTable(), () => edit() ?? table()),
      plain("format.fitRow", "Auto-fit row height", "Format", "autofit row, resize row to text", line(() => this.lineItems("rows"), 1)),
      plain("view.freezeRows", "Freeze rows to the active cell", "View", "freeze panes, freeze top rows, lock rows, sticky header, pin rows, keep header visible", line(() => this.freezeItems(), 0)),
      plain("view.freezeColumns", "Freeze columns to the active cell", "View", "freeze panes, freeze first column, lock columns, pin columns", line(() => this.freezeItems(), 1)),
      plain("view.freezeTop", "Freeze top row", "View", "freeze panes, lock header, sticky header, pin header", () => void this.freezeRows(1)),
      plain("view.unfreezeRows", "Unfreeze rows", "View", "unfreeze panes, unpin rows, unlock rows", () => void this.freezeRows(0)),
      plain("view.unfreezeColumns", "Unfreeze columns", "View", "unfreeze panes, unpin columns", () => void this.freezeColumns(0)),
      plain("view.zoomIn", "Zoom in", "View", "bigger, magnify, enlarge", () => this.setZoom(this.grid.getZoom() + 0.1), open),
      plain("view.zoomOut", "Zoom out", "View", "smaller, shrink", () => this.setZoom(this.grid.getZoom() - 0.1), open),
      plain("view.zoomReset", "Actual size (100%)", "View", "zoom 100, reset zoom, normal size", () => this.setZoom(1), open),
      plain("view.comments", "Show comments", "View", "comment list, discussion, threads, replies", () => this.openComments(), open),
      plain("view.explorer", "Explorer", "View", "sidebar, sheet list, navigation, tables list", () => this.toggleExplorer(), () => null),
      ...THEME_CHOICES.map((t) => plain(`view.theme.${t.value}`, t.label, "View", "dark mode, light mode, appearance, night", () => { setTheme(t.value); this.syncThemeButton(); }, () => null)),
      plain("view.saved", "Saved views", "View", "filter views, custom views, save filter", () => { const area = this.table(); if (area) void this.views.menu(area, this.menuAnchor); }, table),
      plain("insert.comment", "Comment…", "Insert", "add comment, discuss, reply, mention, feedback", () => void this.addComment(this.grid.active.r, this.grid.active.c), () => open() ?? (canComment(this.role) ? null : VIEW_ONLY)),
      plain("insert.rowAbove", "Insert row above", "Insert", "add row, new row", line(() => this.insertItems(), 0), cells),
      plain("insert.rowBelow", "Insert row below", "Insert", "add row, new row", line(() => this.insertItems(), 1), cells),
      plain("insert.columnLeft", "Insert column left", "Insert", "add column, new column", () => { const s = this.grid.selection(); void this.sheetOp("sheet_insert_columns", { at: s.c0, count: s.c1 - s.c0 + 1 }); }, () => cells() ?? (this.fixedColumns(this.grid.selection().c0) || null)),
      plain("insert.columnRight", "Insert column right", "Insert", "add column, new column", () => { const s = this.grid.selection(); void this.sheetOp("sheet_insert_columns", { at: s.c1 + 1, count: s.c1 - s.c0 + 1 }); }, () => cells() ?? (this.fixedColumns(this.grid.selection().c1 + 1) || null)),
      plain("edit.deleteRows", "Delete rows", "Edit", "remove row, delete row", line(() => this.deleteItems(), 0), cells),
      plain("edit.deleteColumns", "Delete columns", "Edit", "remove column, delete column", () => { const s = this.grid.selection(); void this.sheetOp("sheet_delete_columns", { at: s.c0, count: s.c1 - s.c0 + 1 }); }, () => { const s = this.grid.selection(); return cells() ?? (this.fixedColumns(s.c0, s.c1 - s.c0 + 1) || null); }),
      plain("sheet.new", "New sheet", "Sheet", "add sheet, new tab, insert sheet, worksheet", () => void this.createSheet(), () => (readOnly(this.role) ? VIEW_ONLY : null)),
      plain("sheet.toTable", "Turn sheet into a table", "Sheet", "convert to table, make table from sheet", () => this.sheetCommand("Turn sheet into a table"), () => edit() ?? (this.activeSheet()?.tables?.length ? "It holds a table already" : null)),
      plain("data.clearFilter", "Clear filter", "Data", "remove filter, show all rows, unfilter", () => void this.clearFilter(), () => edit() ?? (this.isFiltered() ? null : "No filter is set")),
      plain("data.clearSort", "Clear sort", "Data", "unsort, original order, remove sort", () => { const area = this.table(); if (area) void this.setView(area, { sort: [], filters: area.info.view.filters }); }, () => edit() ?? table() ?? (this.table()?.info.view.sort.length ? null : "No sort is set")),
      plain("data.analyze", "Analyze…", "Data", "pivot, chart, join, group by, regression, statistics", () => this.act.analyze(), () => null),
      plain("data.dashboards", "Dashboards", "Data", "report, charts page, overview", () => this.act.dashboards(), () => null),
      plain("table.rename", "Rename table…", "Table", "table name", () => { const area = this.table(); if (area) void this.renameTable(area.name); }, () => { const area = this.table(); return area ? this.columns.locked(area) || null : NO_TABLE; }),
      plain("app.rename", "Rename workbook…", "Workbook", "file name, title, rename file", () => this.renameWorkbook(), () => (readOnly(this.role) ? VIEW_ONLY : null)),
      plain("app.home", "All workbooks", "Workbook", "home, open workbook, recent files, close workbook", () => this.goHome(), () => null),
      ...(features().sharing ? [plain("app.share", "Share…", "Workbook", "invite people, permissions, link, send, collaborate, access", () => this.root.querySelector<HTMLElement>(".share-btn")?.click(), () => (this.root.querySelector<HTMLElement>(".share-btn")?.hidden ? "Only for people with an account here" : null))] : []),
      plain("file.xlsx", "Export Excel workbook (.xlsx)", "Workbook", "download, save as, xlsx, spreadsheet file", () => void this.downloadXlsx(), open),
      plain("file.ods", "Export OpenDocument (.ods)", "Workbook", "download, save as, ods", () => void this.downloadXlsx(true), open),
      plain("file.csv", "Export CSV", "Workbook", "download, save as, comma separated, text file", () => { const view = this.table()?.info.view; if (view) this.download(view, "csv"); }, table),
    ];
  }

  /** Custom functions in the right-hand slot; the panel keeps its drafts while closed. */
  private openFunctions(name?: string): void {
    this.functions ??= functionPanel({
      rpc: this.rpc,
      allowSql: this.allowSql,
      mount: (panel) => this.right.mount("functions", panel, () => this.functions?.close()),
      closed: () => this.right.release("functions"),
      changed: () => this.refreshFunctionsSoon(),
      addColumn: (call) => {
        const area = this.table();
        return area ? () => void this.columns.addDialog(area, { type: "formula", formula: `=${call(area.info.columns.map((c) => c.name))}` }) : null;
      },
    });
    this.functions.setViewOnly(readOnly(this.role));
    this.functions.setConnection(this.connection === "open" ? "open" : this.connection === "paused" ? "paused" : "closed");
    this.functions.open(name);
  }

  /** U.15: Analyze beside the grid; its result docks under the grid. */
  private openAnalyze(): void {
    if (this.analysis) { this.analysis.close(); this.analysis = null; return; }
    this.analysis = new AnalyzePane(this.rpc, {
      pane: (panel, onClose) => {
        this.right.mount("analyze", panel, () => this.analysis?.close());
        return { close: () => { this.right.release("analyze"); panel.remove(); if (this.analysis) { this.analysis = null; onClose(); } this.grid.focus(); } };
      },
      results: (panel, onClose) => dockPanel(this.mainEl, panel, "Analysis", onClose),
      table: () => this.table()?.name ?? null,
      openTable: async (name) => { await this.openMade(name); },
      openView: async (spec) => { const went = await this.openMade(spec.table), area = this.model.named(spec.table); if (went && area) await this.setView(area, spec); },
    });
  }

  /** U.17: the find bar over the Table (server-side, every record) or the sheet's cells. */
  private openFind(replace: boolean): void {
    if (!this.active) { toast("Open a sheet to find in it"); return; }
    this.findBar.open(this.findTarget(this.active), replace);
  }

  /** Where Find looks with the cells that are selected now. Every way of selecting several cells
   *  keeps it to them: rows or columns by their headers, or a range. */
  private findTarget(sheet: { index: number; name: string }): FindTarget {
    const host: FinderHost = {
      rpc: this.rpc, bar: this.findBar,
      table: (name) => this.model.named(name),
      sheets: () => this.sheets,
      sheet: () => this.active,
      active: () => ({ ...this.grid.active }),
      select: (r, c) => this.grid.select({ r, c }),
      openSheet: async (index) => { await this.chooseSheet(index); },
      refresh: () => this.refreshSheet(),
      editText: (r, c) => this.model.editText(r, c),
      write: (r, c, value) => this.commitEdits([{ r, c, value }]),
      refusal: (area) => readOnly(this.role) ? "You can only view this workbook, so nothing can be replaced." : area?.readOnly ? this.connectedNote(area) : null,
    };
    const sel = this.grid.selection(), kind = this.grid.entire(), all = this.grid.everything();
    const several = !all && (!!kind || sel.r0 !== sel.r1 || sel.c0 !== sel.c1);
    // Whole rows end in the last column, which is no Table's: the Table they cross is meant.
    const crossed = several ? this.model.tables.find((t) => t.c0 <= sel.c1 && t.c1 >= sel.c0 && sel.r1 >= 1 && sel.r0 <= t.lastRow) : undefined;
    // A sheet with nothing beside its Table has only the Table to search.
    const area = this.here() ?? crossed ?? (this.model.info?.rows ? undefined : this.table());
    return { provider: area ? tableFinder(host, area.name) : sheetFinder(host, sheet), scope: several ? scopeOf(sel, kind, area) : null };
  }

  // ------------------------------------------------------------------ menus

  private async sheetOp(
    op: "sheet_insert_rows" | "sheet_delete_rows" | "sheet_insert_columns" | "sheet_delete_columns",
    params: { at: number; count: number },
  ): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index;
    const sel = this.grid.selection();
    const rows = op.endsWith("_rows") ? [params.at, params.at + params.count - 1] : [sel.r0, sel.r1];
    const layout = this.shownLayout(sheet, rows[0], rows[1]);
    if (layout === null) return;
    await this.rearranging(async () => {
      try {
        // After the entries that still wait: they are for the rows and columns as they were.
        await this.inSheetOrder((made) => this.rpc.request(op, { sheet, ...params, layout }, { made }));
        await this.refreshSheet();
      } catch (e) {
        await this.sheetConflict(e);
      }
    }, op === "sheet_insert_rows" ? { r0: params.at, r1: params.at + params.count - 1, c0: 0, c1: Infinity }
      : op === "sheet_insert_columns" ? { r0: 0, r1: Infinity, c0: params.at, c1: params.at + params.count - 1 } : undefined);
  }

  /** Refuse, and say so, when a Table has a column among [c0, c1] (else the selected ones). */
  private overTable(what: string, c0 = this.grid.selection().c0, c1 = Math.max(c0, this.grid.selection().c1)): boolean {
    const area = this.model.over(c0, c1);
    if (area) this.refuse(`${what} works on ordinary cells; these belong to the Table ${area.name}.`);
    return !!area;
  }

  /** The open sheet, its selected ordinary cells and the layout they are shown in; null when no
   *  sheet is open, a Table is under the selection, or the layout is out of date. */
  private selectedSheetArea(what: string, range?: Range): { sheet: number; area: CellArea; layout: Seen<number> } | null {
    const sel = { ...range ?? this.grid.selection() };
    if (!this.active || this.overTable(what, sel.c0, sel.c1)) return null;
    const sheet = this.active.index;
    sel.r1 = Math.min(sel.r1, MAX_SHEET_ROWS - 1);
    const layout = this.shownLayout(sheet, sel.r0, sel.r1);
    if (layout === null) return null;
    return { sheet, area: areaOf(sel), layout };
  }

  /** A sheet change failed: say why, and show the sheet as it is now after a conflict. */
  private async sheetConflict(e: unknown): Promise<void> {
    this.reportConflict(e);
    if ((e as RpcError).code === "conflict") await this.refreshSheet();
  }

  /** S.01: format the selected cells of the current sheet (null clears their formats). */
  private async applyStyle(patch: StylePatch | null): Promise<void> {
    const sel = this.grid.selection();
    const area = this.model.over(sel.c0, sel.c1);
    if (area) { await this.formatColumns(area, patch, this.columnNames(area, sel)); return; }
    const at = this.selectedSheetArea("This format");
    if (!at) return;
    const { sheet, area: cells, layout } = at;
    try {
      const heights = patch && this.grownRows(cells, patch);
      if (patch && heights?.length) await this.rpc.call("sheet_format_cells", { sheet, area: cells, format: { style: patch, heights }, layout });
      else if (patch) await this.rpc.call("sheet_style", { sheet, area: cells, style: patch, layout });
      else await this.rpc.call("sheet_clear_format", { sheet, area: cells, layout });
      await this.refreshSheet();
      this.formatBarEl.sync?.();
    } catch (e) {
      await this.sheetConflict(e);
    }
  }

  /** The columns of a Table that the person saw in `sel`. */
  private columnNames(area: TableArea, sel: Range): string[] {
    const was = this.aim.table(area) ?? area;
    return was.info.columns.filter((_, i) => was.c0 + i >= sel.c0 && was.c0 + i <= sel.c1).map((c) => c.name);
  }

  /** Format these columns of a Table, each for every row; null clears their formats. */
  private async formatColumns(area: TableArea, patch: StylePatch | null, names: string[]): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const formats = { ...area.presentation.formats }, styles = { ...area.presentation.styles };
    const { num_fmt: code = patch ? undefined : "", ...text } = patch ?? {};
    for (const name of names) {
      const next = columnStyle({ ...styles[name], ...text } as CellStyle);
      if (patch && next) styles[name] = next; else delete styles[name];
    }
    for (const name of names) {
      if (code === undefined) break;
      const f = formatFromCode(code, formats[name]);
      if (f === undefined) { this.refuse(`Nothing changed: a Table's column takes formats such as #,##0.00, 0, 0.0%, $#,##0.00, [$€]#,##0.00 or yyyy-mm-dd, not ${code}.`); return; }
      if (f) formats[name] = f; else delete formats[name];
    }
    try { await this.saveLook(area, { formats, styles }); } catch (e) { toastError(e); }
  }

  /** The rows of an area that have to grow for a format to show: turned, wrapped or larger text. */
  private grownRows(a: CellArea, patch: StylePatch): RowHeights[] {
    if (patch.size === undefined && !patch.wrap && !patch.rotation && !["justify", "distributed"].includes(patch.h ?? "")) return [];
    const out: RowHeights[] = [];
    const inside = (c: number) => c >= a.column && c < a.column + a.columns;
    for (let r = a.row; r < Math.min(a.row + a.rows, this.model.rowCount(), a.row + 2000) && out.length < 1000; r++) {
      const now = this.grid.heightOf(r), size = now && Math.round(this.grid.fittingHeight(r, (c, st) => (inside(c) ? patched(st, patch) : st)));
      if (!now || size <= now) continue;
      const last = out[out.length - 1];
      if (last && last.size === size && last.start + last.count === r) last.count++;
      else out.push({ start: r, count: 1, size });
    }
    return out;
  }

  /** The Format cells dialog on the selected cells, or on the selected columns of a Table. */
  private formatCells(tab: FormatTab = "Number"): void {
    if (!this.active) return;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const { r, c } = this.grid.active, sel = this.grid.selection(), table = this.model.over(sel.c0, sel.c1);
    const at = table ? null : this.selectedSheetArea("This format");
    if (!table && !at) return;
    const cell = this.model.cell(r, c), name = table?.column(c)?.name ?? "";
    const style = table ? { ...table.presentation.styles?.[name], num_fmt: codeOfFormat(table.presentation.formats[name]) || undefined } as CellStyle : this.model.cells.style(r, c);
    const sheet = this.active.index, area = areaOf(sel), names = table ? this.columnNames(table, sel) : [];
    openFormatCells({
      rpc: this.rpc, sheet, row: r, column: c, text: cell?.text ?? "", align: cell?.align ?? "left", style, table: !!table,
      name: table ? (sel.c0 === sel.c1 ? `column ${name}` : `columns of ${table.name}`) : areaText(area),
      corners: [this.model.cells.style(sel.r0, sel.c0), this.model.cells.style(sel.r1, sel.c1)],
      rows: area.rows, columns: area.columns,
      merged: !!this.sheetLayout?.merged.some((m) => m.row <= r && r < m.row + m.rows && m.column <= c && c < m.column + m.columns),
      apply: async (format) => {
        if (this.active?.index !== sheet) return "Another sheet is open now. Nothing was changed.";
        if (table) { if (format.style) await this.formatColumns(table, format.style, names); this.formatBarEl.sync?.(); return null; }
        const heights = format.style ? this.grownRows(at!.area, format.style) : [];
        try {
          await this.rpc.call("sheet_format_cells", { sheet, area: at!.area, format: { ...format, ...(heights.length ? { heights } : {}) }, layout: at!.layout });
        } catch (e) {
          if ((e as RpcError).code !== "conflict") return (e as Error).message;
          await this.sheetConflict(e);
          return null;
        }
        await this.refreshSheet();
        if (format.merge) await this.loadSheetLayout();
        this.formatBarEl.sync?.();
        return null;
      },
      closed: () => this.grid.focus(),
    }, tab);
  }

  private cellStyles(): void {
    const at = this.selectedSheetArea("Cell styles");
    if (!at) return;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    void openCellStyles({
      rpc: this.rpc, sheet: at.sheet, row: this.grid.active.r, column: this.grid.active.c,
      apply: async (name) => {
        await this.rpc.call("sheet_cell_style", { sheet: at.sheet, area: at.area, name, layout: at.layout });
        await this.refreshSheet();
        this.formatBarEl.sync?.();
      },
      closed: () => this.grid.focus(),
    });
  }

  /** What the open sheet shows around its cells. */
  private shows: SheetShows = { gridlines: true, headings: true };

  private async loadShows(): Promise<void> {
    if (!this.active) return;
    const { index } = this.active;
    try {
      const s = await this.rpc.call("sheet_shows", { sheet: index });
      if (this.active?.index === index) this.showShows(s);
    } catch { /* as it was */ }
  }

  private showShows(s: SheetShows): void {
    this.shows = s;
    this.grid.setShows(s.gridlines, s.headings);
    this.outline?.place();
  }

  private async toggleShows(what: "gridlines" | "headings"): Promise<void> {
    if (!this.active) return;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const { index } = this.active;
    try {
      const s = await this.rpc.call("sheet_shows_set", { sheet: index, [what]: !this.shows[what] });
      if (this.active?.index === index) this.showShows(s);
    } catch (e) { toastError(e); }
  }

  /** Change how a Table looks: one undo step. */
  private async saveLook(area: TableArea, patch: Partial<TableArea["presentation"]>): Promise<void> {
    await this.rpc.call("save_presentation", { table: area.name, presentation: { ...area.presentation, ...patch } });
    await this.loadTableSettings();
  }

  /** Colour rules and text formats of Table columns, the row of totals, and slicers. */
  private looks!: TableLooks;
  private totals!: TotalRow;
  private slicersLayer!: SlicersLayer;

  private toggleLook(area: TableArea, what: "totals" | "banded" | "accent" | "first"): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const p = area.presentation, banded = !!p.style?.endsWith("banded") !== (what === "banded"), accent = !!p.style?.startsWith("accent") !== (what === "accent");
    const patch: Partial<TableArea["presentation"]> = what === "totals" ? { totals: Object.keys(p.totals ?? {}).length ? {} : firstTotals(area.info.columns, NAMES_SOMETHING) }
      : what === "first" ? { bold_first: !p.bold_first } : { style: accent ? (banded ? "accent_banded" : "accent") : banded ? "banded" : undefined };
    this.saveLook(area, patch).catch(toastError);
  }

  /** Set a Table's filter from a panel on the sheet: the place on the sheet stays. */
  private async filterInPlace(table: string, view: Pick<ViewSpec, "sort" | "filters">): Promise<void> {
    const now = this.sheets.flatMap((s) => s.tables ?? []).find((t) => t.name === table);
    if (!now) return;
    this.busy("Filtering…");
    try {
      await this.rpc.request("table_view_set", { table, sort: view.sort, filters: view.filters, base_view_rev: now.view_rev }, { onProgress: (pct) => this.busy(`Filtering… ${Math.round(pct)}%`) });
    } finally { this.busy(null); await this.refreshSheet(); }
  }

  /** Put a slicer for a column of the current Table to the right of it. */
  private async insertSlicer(): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const area = this.table(), sheet = this.activeSheet()?.index;
    if (!area || sheet === undefined) { this.refuse(NO_TABLE); return; }
    const cols = area.info.columns;
    const v = await formDialog(`Slicer for ${area.name}`, [
      { name: "column", label: "Column", type: "select", value: (area.column(this.grid.active.c) ?? cols[0])?.name, options: cols.map((c) => ({ value: c.name, label: c.name })),
        hint: "A panel with the column's values. Click a value to show only its rows. The filter is the same for everyone." },
    ], "Insert slicer", undefined, { parts: [] });
    if (!v) return;
    // Beside the Table, in the rows on screen; the grid goes there.
    const at = { r: Math.max(1, this.grid.active.r), c: area.c1 + 2 };
    try {
      const to = await this.slicersLayer.add(sheet, area.name, v.column, at);
      this.grid.show({ r: to.r, c: to.c + 2 });
    } catch (e) { toastError(e); }
  }

  /** Make a Table of the selected cells, or of the filled cells around the active one. */
  private async rangeToTable(): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const sheet = this.activeSheet()?.index;
    if (sheet === undefined) return;
    const sel = this.grid.selection(), layout = this.shownLayout(sheet, sel.r0, sel.r1);
    if (layout === null) return;
    let area = this.ruleArea();
    try { if (area.rows === 1 && area.columns === 1) area = await this.rpc.call("sheet_region", { sheet, row: area.row, column: area.column }); } catch (e) { toastError(e); return; }
    const made: { it?: RangeTable } = {}, since = this.chosen, from = this.active!;
    // Why it cannot stay where it is, as far as the cells on screen say; the server decides.
    let formulas = 0, beside = area.row > 0 ? `a table begins in row 1, and these cells begin in row ${formatCount(area.row + 1)}` : "";
    try {
      const all = await this.rpc.call("sheet_special", { sheet, kind: "formulas", row: area.row, column: area.column, area });
      formulas = all.more ? 0 : all.cells;
      const used = await this.rpc.call("sheet_region", { sheet, row: area.row, column: area.column });
      if (!beside && used.rows > area.rows) beside = "a table owns its whole columns, and there are other cells in them";
    } catch { /* said without it */ }
    const looks = tableStyles("banded");
    const v = await formDialog("Format as table", [
      { name: "name", label: "Table name", value: this.active?.name ?? "Table" },
      { name: "header", label: "First row", type: "select", value: "yes", options: [{ value: "yes", label: "Has column names" }, { value: "no", label: "Is data" }],
        hint: [`Range ${areaText(area)}.`, beside ? `The table goes on a new sheet, because ${beside}. Your cells stay as they are.` : "The table takes the place of these cells.",
          formulas ? `${formatCount(formulas)} ${formulas === 1 ? "formula becomes a value" : "formulas become values"} in the table.` : "", undoSays(area.rows * area.columns)].filter(Boolean).join(" ") },
    ], "Create table", (x) => (x.name.trim() ? refusal(async () => { made.it = await this.rpc.call("range_to_table", { sheet, area, name: x.name.trim(), header: x.header === "yes", layout }); }) : wrong("name", "Give the table a name.")), { parts: [looks.el] });
    if (!v || !made.it) return;
    const { table, in_place } = made.it;
    // A new table has bands; another look is a step of its own.
    let steps = 1;
    if (looks.value() !== "banded") {
      const style = looks.value();
      try { const p = await this.rpc.call("presentation", { table: table.name }); await this.rpc.call("save_presentation", { table: table.name, presentation: { ...p, style: style === "plain" ? undefined : style } }); steps = 2; } catch (e) { toastError(e); }
    }
    await this.openMade(table.name, since);
    const back = { label: `Go back to ${from.name}`, run: () => { const s = this.sheets.find((x) => x.id === from.id); if (s) void this.openSheet(s.index); } };
    toast(in_place ? `Table “${table.name}” created` : `Table “${table.name}” created on a new sheet. The original cells are unchanged.`, "success", 8000,
      [this.back(steps), ...(in_place ? [] : [back])]);
  }

  private async tableToRange(area: TableArea): Promise<void> {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const { name, info } = area;
    const done = await confirmDialog(`Convert “${name}” to a range?`, `Its ${formatCount(info.total_rows)} rows become ordinary cells in the same place. Its filter, conditional formatting, total row and data validation are removed, and calculated columns become values. ${info.source.kind === "connected" ? "It loses its connection to the source, so undo does not take this back." : undoSays(info.total_rows * info.columns.length)}`, "Convert",
      () => this.rpc.call("table_to_range", { table: name }), "primary");
    // The button that opened this goes away with the Table: back to the cells, where Undo works.
    if (done) this.grid.focus();
  }

  /** S.01: borders on the selected cells. */
  private async applyBorder(kind: string, line: string, color: string): Promise<void> {
    const at = this.selectedSheetArea("Borders");
    if (!at) return;
    const { sheet, area, layout } = at;
    try { await this.rpc.call("sheet_border", { sheet, area, kind, weight: line, ...(color ? { color } : {}), layout }); await this.refreshSheet(); }
    catch (e) { toastError(e); }
  }

  /** S.09: a chart of the selected cells (the block around them when one cell is selected), or
   *  of `area`, placed in view beside its data and selected. A summary's chart has its name. */
  /** Whether a chart can be made of the selection: in a Table, of one to three columns of numbers. */
  private chartable(): boolean {
    const { c0, c1 } = this.grid.selection(), table = this.model.over(c0, c1);
    if (!table) return true;
    return c1 - c0 < 3 && Array.from({ length: c1 - c0 + 1 }, (_, i) => table.column(c0 + i)).every((c) => !!c && isNumericKind(c.kind));
  }

  private async insertChart(area?: CellArea, title = ""): Promise<void> {
    if (!this.active) return;
    const sel = area ? rangeOf(area) : this.grid.selection(), sheet = this.active.index;
    // What was typed last is part of the data.
    await this.inSheetOrder(async () => {});
    if (this.active?.index !== sheet) return;
    const table = this.model.over(sel.c0, sel.c1);
    const counted = table && sel.c0 === sel.c1 ? table.column(sel.c0) : undefined;
    if (table && counted && isNumericKind(counted.kind) && (await this.chartsLayer.ask()).single) {
      // One column of numbers of a Table: how they are spread, counted by the server.
      try { await this.insertTableChart(table, { table: table.name, groups: [counted.name], measures: [], filters: table.info.view.filters }, "", "histogram"); } catch (e) { toastError(e); }
      return;
    }
    // Two or three columns of numbers of a Table: its records as points.
    const picked = table ? Array.from({ length: sel.c1 - sel.c0 + 1 }, (_, i) => table.column(sel.c0 + i)) : [];
    if (table && (picked.length === 2 || picked.length === 3) && picked.every((c) => c && isNumericKind(c.kind)) && (await this.chartsLayer.ask()).kinds) {
      try { await this.insertTableChart(table, { table: table.name, groups: picked.map((c) => c!.name), measures: [], filters: table.info.view.filters }, "", picked.length === 2 ? "scatter" : "bubble"); } catch (e) { toastError(e); }
      return;
    }
    if (table) {
      toast(`${CHART_NEEDS}.`, "info", 8000, { label: "Summarize", run: this.act.summarize });
      return;
    }
    let of = sel;
    if (sel.r0 === sel.r1 && sel.c0 === sel.c1) of = await this.sheetRegion({ r: sel.r0, c: sel.c0 }) ?? sel;
    // Whole columns are selected: only their used rows count.
    of = { ...of, r1: Math.max(of.r0, Math.min(of.r1, (this.model.info?.rows ?? 1) - 1)) };
    // One column of numbers alone is counted, where the server keeps such a chart.
    const single = of.c0 === of.c1 && of.r1 - of.r0 > 0 && (await this.chartsLayer.ask()).single;
    if (this.active?.index !== sheet) return;
    if (of.r1 - of.r0 < 1 || (of.c1 - of.c0 < 1 && !single)) { this.refuse("Select cells with numbers to plot: names in the first column, numbers beside them, headings on top."); return; }
    if (of.r1 - of.r0 > 1000 || of.c1 - of.c0 > 20) { this.refuse("A chart reads at most 1,000 rows and 20 series: select a smaller range."); return; }
    const whole = sel.r0 === sel.r1 && sel.c0 === sel.c1;
    let data = areaOf(of);
    try {
      let values = await this.chartValues(data);
      if (this.active?.index !== sheet) return;
      // A name alone in the first cell, over a row of headings, is the block's title and not data.
      const alone = (r: string[] | undefined) => !!r?.[0] && r.slice(1).every((t) => !t);
      if (single) { /* Its first cell is the column's name, or a number like the others. */ }
      else if (!title && alone(values.text[0]) && values.text.length > 2 && !alone(values.text[1])) {
        title = values.text[0][0];
        // Nor is the Total row under a block with a title, when nobody selected it.
        const drop = whole && data.rows > 4 && values.text[values.text.length - 1][0] === "Total" ? 1 : 0;
        data = { ...data, row: data.row + 1, rows: data.rows - 1 - drop };
        values = { text: values.text.slice(1, data.rows + 1), numbers: values.numbers.slice(1, data.rows + 1) };
        of = rangeOf(data);
      } else if (!title && data.row > 0) {
        const above = Array.from({ length: data.columns }, (_, j) => this.model.cells.cell(data.row - 1, data.column + j)?.[0] ?? "");
        if (alone(above)) title = above[0];
      }
      if (!values.numbers.slice(1).some((r) => r.slice(single ? 0 : 1).some((v) => v !== null))) { this.refuse("Select cells with numbers to plot."); return; }
      const width = 512, height = chartHeight(of.c1 - of.c0);
      const o = this.grid.bodyOrigin(), top = this.grid.host.getBoundingClientRect();
      const shown = this.grid.cellAtPoint(top.left + o.x + 4, top.top + o.y + 4);
      // Beside the data, level with its first row, or with the first row in view.
      let row = Math.max(data.row, (shown?.r ?? 0) > of.r1 ? shown!.r : Math.min(shown?.r ?? 0, of.r1));
      // One column stays free after the whole block, also when only some of its columns are drawn.
      const block = await this.sheetRegion({ r: data.row, c: data.column });
      let column = Math.max(data.column + data.columns - 1, block?.c1 ?? 0) + 2;
      // Not over what is there already: under the data then, or further right.
      const below = { row: data.row + data.rows + 1, column: data.column };
      if (!await this.freeUnder(row, column, width, height)) {
        if (await this.freeUnder(below.row, below.column, width, height)) ({ row, column } = below);
        else for (let i = 0; i < 12 && !await this.freeUnder(row, column, width, height); i++) column += 2;
      }
      if (this.active?.index !== sheet) return;
      if (!this.chartsLayer.insert({ data, row, column, width, height, ...(single ? { kind: "histogram" as const } : chartHead(title, values)) }, values)) return;
      this.reveal({ r0: row, c0: column, ...this.chartsLayer.end({ row, column, width, height }) });
      this.chartsLayer.focus();
    } catch (e) { toastError(e); }
  }

  /** What this server keeps with a chart. Asked with a sheet that cannot exist: a server that
   *  knows the options goes on to look for the sheet, an older one stops at their names. */
  private async chartKeeps(): Promise<ChartKeeps> {
    const knows = async (columns: number, options: ChartOptions, kind = "histogram") => {
      const chart: PlacedChart = { chart: "probe", kind, title: "", data: { row: 0, column: 0, rows: 2, columns }, row: 0, column: 0, width: 400, height: 300, options };
      try { await this.rpc.call("set_sheet_charts", { sheet: NO_SHEET, charts: [chart] }); return false; }
      catch (e) { if ((e as RpcError).code === "unavailable") throw e; return /unknown sheet/i.test((e as Error).message); }
    };
    if (readOnly(this.role)) return { more: false, single: false, kinds: false };
    const more = await knows(2, { lines: [], right: [], right_min: 0, right_max: 1, right_unit: "", bins: 10, bin_size: 1 });
    return { more, single: more && await knows(1, {}), kinds: more && await knows(2, { smooth: true }, "gauge") };
  }

  /** Place a chart that reads a Table grouped by the server, beside the Table. */
  private async insertTableChart(area: TableArea, source: ChartSource, title: string, kind?: "histogram" | "scatter" | "bubble"): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index, values = await (kind ? recordValues(this.rpc, kind, source) : groupedValues(this.rpc, source));
    if (kind === "histogram" ? !values.buckets : !values.numbers.slice(1).some((r) => r.some((v) => v !== null))) throw new Error("There is nothing to plot.");
    const width = 512, height = chartHeight(Math.max(1, source.measures.length));
    const o = this.grid.bodyOrigin(), top = this.grid.host.getBoundingClientRect();
    const row = this.grid.cellAtPoint(top.left + o.x + 4, top.top + o.y + 4)?.r ?? 0;
    let column = area.c1 + 3;
    for (let i = 0; i < 20 && !await this.freeUnder(row, column, width, height); i++) column += 2;
    if (this.active?.index !== sheet) return;
    // It reads no cells; `data` names the ones it stands on.
    if (!this.chartsLayer.insert({ data: { row, column, rows: 2, columns: 2 }, source, row, column, width, height, ...(kind ? { kind } : chartHead(title, values)) }, values)) return;
    this.reveal({ r0: row, c0: column, ...this.chartsLayer.end({ row, column, width, height }) });
    this.chartsLayer.focus();
  }

  /** Before `count` columns are added to a Table: charts in their way move, to leave one column
   *  free beside them. Before, so that Undo takes the columns back first. */
  private async makeRoom(area: TableArea, count: number): Promise<void> {
    await this.chartsLayer.makeRoom({ row: 0, column: area.c1 + 1, rows: MAX_SHEET_ROWS, columns: count + 1 }, area.c1 + count + 2);
  }

  /** Whether a chart placed here would lie over empty cells only. */
  private async freeUnder(row: number, column: number, width: number, height: number): Promise<boolean> {
    if (!this.active) return true;
    const { r1, c1 } = this.chartsLayer.end({ row, column, width, height });
    const area = { row, column, rows: r1 - row + 1, columns: c1 - column + 1 };
    if (this.model.over(column, c1) || this.chartsLayer.rightOf(area) !== null) return false;
    const block = await this.rpc.call("sheet_fetch", { sheet: this.active.index, row_start: row, row_count: area.rows, column_count: c1 + 1 });
    return !block.rows.some((r) => r.slice(column).some((cell) => cell?.[0]));
  }

  /** Scroll as little as needed to see `range` (its start, when it does not fit), growing the
   *  shown grid to hold it; the selection stays. */
  private reveal(range: Range): void {
    if (this.model.grow(range.r1 >= this.model.rowCount() ? range.r1 + 200 : 0, range.c1 >= this.model.columns().length ? range.c1 + 6 : 0)) this.showWidths(true);
    const at = this.grid.active, all = this.grid.selection();
    const anchor = { r: at.r === all.r0 ? all.r1 : all.r0, c: at.c === all.c0 ? all.c1 : all.c0 };
    this.grid.select({ r: range.r1, c: range.c1 });
    this.grid.select({ r: range.r0, c: range.c0 });
    this.grid.select({ ...at }, anchor, false);
  }

  private async loadSheetCharts(): Promise<void> {
    if (!this.active) { this.chartsLayer.clear(); return; }
    const sheet = this.active.index;
    try {
      const charts = await this.rpc.call("sheet_charts", { sheet });
      if (this.active?.index !== sheet) return;
      this.chartsLayer.set(charts, sheet);
      // A chart right of the last shown column can be scrolled to.
      const end = Math.max(0, ...charts.map((c) => this.chartsLayer.end(c).c1));
      if (end >= this.model.columns().length && this.model.grow(0, end + 2)) this.showWidths(true);
    } catch { /* charts are optional to viewing */ }
  }

  /** A chart's data range from the server: shown labels and computed numbers (bounded by the chart). */
  private async chartValues(a: CellArea, sheet = this.active?.index): Promise<{ text: string[][]; numbers: (number | null)[][] }> {
    return sheet === undefined ? { text: [], numbers: [] } : cellValues(this.rpc, a, sheet);
  }

  /** S.08: zoom the grid; remembered per workbook in this browser. */
  private setZoom(z: number): void {
    this.grid.setZoom(z);
    this.zoomEl.sync();
    store(`alephgrid-zoom-${this.meta.id}`, String(this.grid.getZoom()));
    toast(`Zoom ${Math.round(this.grid.getZoom() * 100)}%`);
  }

  /** S.06: sort the selected rows of the sheet by the first selected column. */
  private async sortRange(desc: boolean, header: boolean, column = 0, range?: Range): Promise<void> {
    const at = this.selectedSheetArea("Sorting a range", range);
    if (!at) return;
    const { sheet, area, layout } = at;
    await this.rearranging(async () => {
      try {
        await this.rpc.call("sheet_sort", { sheet, area, by: [{ column, desc }], header, layout });
        await this.refreshSheet();
      } catch (e) { toastError(e); }
    });
  }

  /** AutoSum, insert and delete cells, the sort dialog, colours to filter by, Refresh all. */
  private tools: CellTools;

  private cellTools(): CellTools {
    return new CellTools({
      rpc: this.rpc, workbook: this.meta.id,
      sheet: () => this.active?.index ?? null, sheets: () => this.sheets,
      selection: () => this.grid.selection(), active: () => this.grid.active, entire: () => this.grid.entire(),
      select: (s) => this.grid.select({ r: s.r0, c: s.c0 }, { r: s.r1, c: s.c1 }), focus: () => this.grid.focus(),
      sums: {
        // A formula fills its cell before its result is here.
        filled: (r, c) => { const cell = this.model.at(c) ? null : this.model.cells.cell(r, c); return !!(cell?.[0] || cell?.[2]); },
        number: (r, c) => !this.model.at(c) && this.model.cells.number(r, c) !== null,
        edge: (from, dr, dc) => this.jump(from, dr, dc),
      },
      text: (r, c) => this.model.cells.cell(r, c)?.[0] ?? "",
      isText: (r, c) => !!this.model.cells.cell(r, c)?.[0] && this.model.cells.number(r, c) === null,
      edit: (text, from, to) => { this.grid.focus(); this.grid.startEdit(this.look.shown(text, this.grid.active.r, this.grid.active.c)); const field = this.grid.editField(); if (field && field.value === text) field.setSelectionRange(from, to); this.updateReferenceHints(); },
      settled: () => this.inSheetOrder(() => this.afterUndo()),
      aim: () => this.aim,
      commit: (edits, aim) => this.commitEdits(this.claimed(edits, aim), false, "", aim),
      layout: (sheet, r0, r1) => this.shownLayout(sheet, r0, r1),
      enter: async (sheet, area, work, again) => { await this.filled(sheet, area, work, { ask: again ? { aim: this.aim, did: "entered", name: "time", again } : "asked" }); },
      over: (c0, c1) => this.model.over(c0, c1), table: () => this.table(),
      setView: (area, view) => this.setView(area, view),
      lines: (what, axis, at, count) => this.sheetOp(`sheet_${what}_${axis}`, { at, count }),
      fixedColumns: (at, remove) => this.fixedColumns(at, remove), tableRows: (what, area) => this.tableRows(what, area),
      refuse: (m) => this.refuse(m), locked: () => (!this.active ? "Open a sheet first" : readOnly(this.role) && VIEW_ONLY),
      refresh: () => this.refreshSheet(), rearranging: (work) => this.rearranging(work), conflict: (e) => this.sheetConflict(e),
      kept: () => this.materialized, busy: (m) => this.busy(m),
      resync: async () => { await this.resync(); await this.loadMaterialized(); },
    });
  }

  private async sortLevels(): Promise<void> {
    if (readOnly(this.role)) { this.refuse(VIEW_ONLY); return; }
    await this.tools.sort(() => this.selectedSheetArea("Sorting a range"), () => this.blockNow(this.grid.active));
  }

  /** The filter that ordinary cells of the open sheet have. */
  private filterOfRange(): typeof this.rangeFilter { return this.active && this.rangeFilter?.sheet === this.active.index ? this.rangeFilter : null; }

  private isFiltered(): boolean { return !!this.table()?.filtered || (!this.table() && !!this.filterOfRange()); }

  private async clearRangeFilter(): Promise<void> {
    const on = this.filterOfRange();
    if (!on) return;
    await this.rearranging(async () => {
      try {
        await this.rpc.call("sheet_filter", { sheet: on.sheet, area: on.area, header: on.header, column: on.column });
        this.rangeFilter = null;
        toast("Filter cleared; every row is shown");
      } catch (e) { toastError(e); }
      await this.loadSheetLayout();
    });
  }

  /** Open the filter of the column here: of the table, or of the ordinary cells around the
   *  active one. The menu, the toolbar and the key all come here. */
  private async filterHere(): Promise<void> {
    const at = this.grid.active, area = this.here(), s = this.grid.selection(), host = this.grid.host.getBoundingClientRect();
    const box = this.grid.cellBox(at.r, at.c), x = host.left + box.x, y = host.top + box.y + 28;
    if (area) { this.columns.filterByValues(area, at.c, x, y); return; }
    // Beside a table the filter is the table's, from the key as from the menu.
    if (this.table()) { this.act.filter(); return; }
    // One cell stands for the block around it; it stays the one that is selected.
    let range = s;
    if (s.r0 === s.r1) {
      const block = await this.blockNow(at);
      if (!block || block.r1 <= block.r0) { this.refuse("Go to a cell of the rows to filter first."); return; }
      range = block;
    }
    this.rangeFilterPopup(true, x, y, at.c, range);
  }

  /** Ctrl+Shift+L: open the filter of the column here, or take the filter off. */
  private toggleFilter(): void {
    if (!this.active) return;
    this.tools.toggleFilter({ on: !!this.filterOfRange(), clear: () => this.clearRangeFilter(), open: () => void this.filterHere() });
  }

  /** S.11: the comments pane beside the grid. */
  private openComments(): void {
    if (this.commentsPane && !this.commentsPane.closed) { void this.commentsPane.reload(); return; }
    this.commentsPane = new CommentsPane(this.rpc, {
      canEdit: () => !readOnly(this.role),
      canComment: () => canComment(this.role),
      sheet: () => this.active?.index ?? null,
      go: (r, c) => { this.grid.select({ r, c }); this.grid.focus(); },
      pane: (panel) => { this.right.mount("comments", panel, () => this.commentsPane?.close()); return { close: () => { this.right.release("comments"); panel.remove(); this.grid.focus(); } }; },
      changed: (list) => this.setComments(list),
    });
  }

  /** A cell's style with the first matching colour rule's fill (S.10). */
  private ruleStyle(r: number, c: number) {
    const cells = this.model.cells;
    return this.ruleView.style(cells.style(r, c), r, c, () => cells.cell(r, c)?.[0] ?? "", () => cells.number(r, c));
  }

  /** The selection as the cells of a rule: whole columns stay whole. */
  private ruleArea(): CellArea {
    const area = areaOf(this.grid.selection());
    return this.grid.entire() === "columns" ? { ...area, row: 0, rows: MAX_SHEET_ROWS } : area;
  }

  private get protectHost(): ProtectHost { return {
    rpc: this.rpc,
    sheet: () => this.activeSheet() ?? null,
    area: () => areaOf(this.grid.selection()),
    owner: () => !this.role || this.role === "owner",
    shared: () => features().accounts,
    locks: (sheet) => this.locks.get(sheet),
    pick: (label) => this.pickText(label),
    changed: () => this.loadLocks(),
  }; }

  private showVersions(): void {
    if (this.versionOf) { versionsDialog(this.versionOf, this.mayRestore, (name) => this.openOriginal(name)); return; }
    versionsDialog(this.meta.id, !readOnly(this.role), (name) => { void this.resync(); this.toldRestored(name); });
  }

  private toldRestored(name: string): void {
    toast(`Restored “${name}”.`, "success", 8000, this.back());
  }

  private async restoreThis(): Promise<void> {
    if (this.versionOf && await restoreVersion(this.versionOf, this.meta.id, this.meta.name)) this.openOriginal(this.meta.name);
  }

  /** Go from a saved version to its workbook; `restored` is the version that was just restored there. */
  private openOriginal(restored?: string): void {
    const id = this.versionOf;
    if (!id) return;
    if (restored) try { sessionStorage.setItem(RESTORED, JSON.stringify([id, restored])); } catch { /* only the message is lost */ }
    location.assign(`/w/${encodeURIComponent(id)}`);
  }

  private versionBar = el("div", { class: "version-bar", role: "region", "aria-label": "Saved version", hidden: true });

  /** Say that this is a saved version, of which workbook and when, with the way on. */
  private async showVersionBar(): Promise<void> {
    const of = this.versionOf, note = this.meta.kept?.note;
    if (!of) return;
    const draw = (from?: string) => {
      const words = `Version “${this.meta.name}”${from ? ` of ${from}` : ""}`;
      this.versionBar.replaceChildren(icon("clock", 14),
        el("p", { title: note || false }, el("strong", {}, words), ` Saved ${shortStamp(this.meta.created_at * 1000)}. It cannot be changed.`),
        ...(this.mayRestore ? [el("button", { class: "btn btn-small", type: "button", onclick: () => void this.restoreThis() }, "Restore this version…")] : []),
        el("button", { class: "btn btn-small", type: "button", onclick: () => this.openOriginal() }, "Open workbook"));
      this.versionBar.hidden = false;
    };
    draw();
    try {
      const now = (await api.list()).find((w) => w.id === of);
      // Who may not restore is not offered it; the server refuses it too.
      this.mayRestore = !!now && !readOnly(now.role);
      draw(now?.name);
    } catch { /* the bar says what is known */ }
  }

  private newFromTemplate(): void {
    templatesDialog((id) => { location.assign(`/w/${encodeURIComponent(id)}`); });
  }

  /** This person's id, once a range is open to some people only. */
  private myId: string | null = null;

  /** What is locked, by sheet. */
  private locks = new Map<number, SheetLocks>();

  private async loadLocks(): Promise<void> {
    try {
      const list = await this.rpc.call("sheet_locks");
      const next = new Map(list.map((l) => [l.sheet, l.locks]));
      if (JSON.stringify([...next]) === JSON.stringify([...this.locks])) return;
      this.locks = next;
      if (this.myId === null && list.some((l) => l.locks.editable?.length)) this.myId = (await loadPeople(this.rpc)).find((p) => p.me)?.id.replace(/^user:/, "") ?? "";
      this.renderTabs();
      this.updateToolbar();
      this.rulesPanel?.refresh();
      this.grid.invalidate();
    } catch { /* the server refuses what is locked anyway */ }
  }

  /** Whether the protection of the open sheet lets a cell be selected. */
  private selectable(r: number, c: number): boolean {
    const l = this.active && this.locks.get(this.active.index);
    if (!l?.sheet || !l.allow || (l.allow.select_locked && l.allow.select_open)) return true;
    return this.lockAt(r, c) ? l.allow.select_locked : l.allow.select_open;
  }

  /** Why the protection of a sheet cannot be taken off by this person, if it cannot. */
  private noUnprotect(sheet: number | undefined): string | false {
    const l = sheet === undefined ? undefined : this.locks.get(sheet);
    if (!l?.sheet) return "This sheet is not protected";
    if (!this.role || this.role === "owner") return false;
    return readOnly(this.role) ? VIEW_ONLY : !l.has_password && "Only an owner can unprotect it";
  }

  /** Why a cell of the open sheet is locked, if it is. */
  private lockAt(r: number, c: number): LockReason | null {
    const l = this.active && this.locks.get(this.active.index);
    if (!l) return null;
    const owner = !this.role || this.role === "owner";
    const why = (what: string, note?: string): LockReason => ({ title: `${what} is locked${note ? `: ${note}` : ""}`,
      text: owner ? "Nobody can change it until it is unlocked, agents and you included." : "Ask the workbook owner to unlock it.", actions: owner ? [{ label: "Unlock…", run: () => this.openRules("locks") }] : [] });
    if (l.sheet) {
      const mine = l.editable?.some((e) => areaContains(e.area, r, c) && (e.roles?.includes(this.role) || (!!this.myId && e.people?.includes(this.myId))));
      if (mine || l.open?.some((a) => areaContains(a, r, c))) return null;
      const byPassword = !owner && l.has_password && !readOnly(this.role);
      // The selected cells, when this is one of them. A table's cells are locked with the sheet.
      const sel = areaOf(this.grid.selection()), area = areaContains(sel, r, c) ? sel : { row: r, column: c, rows: 1, columns: 1 };
      const opens = owner && !this.model.over(area.column, area.column + area.columns - 1);
      return { title: "This sheet is protected",
        text: byPassword ? "An owner, or you with its password, can unprotect it." : opens ? `${reserved(l, area) ? "Only some people can change these cells." : "Nobody can change its cells."} Allow editing ${areaText(area)} and keep the rest protected, or unprotect the whole sheet.` : owner ? "Nobody can change its cells until it is unprotected, agents and you included." : "Ask the workbook owner to unprotect it, or to leave this cell open.",
        actions: [...(opens ? [{ label: `Allow editing ${areaText(area)}`, run: () => void allowEditing(this.protectHost, area) }] : []),
          ...(owner || byPassword ? [{ label: owner ? "Unprotect sheet" : "Unprotect sheet…", run: () => void unprotectSheet(this.protectHost) }] : [])] };
    }
    const hit = l.ranges?.find((x) => areaContains(x.area, r, c));
    return hit ? why(areaText(hit.area), hit.note) : null;
  }

  /** What cells may hold, how they are coloured, or which are locked. */
  private openRules(tab: RuleTab): void {
    if (!this.active) { this.refuse("Open a sheet first."); return; }
    if (readOnly(this.role) && tab !== "locks") { this.refuse("You can only view this workbook."); return; }
    this.rulesPanel.open(tab);
  }

  /** Whether a rule gives a cell a list to choose from. */
  private picks(r: number, c: number): "always" | "active" | null {
    if (readOnly(this.role) || this.lockAt(r, c)) return null;
    const area = this.model.at(c);
    if (!area) return this.ruleView.list(r, c) ? "always" : null;
    if (area.readOnly || !area.isRecord(r)) return null;
    const col = area.column(c);
    return col && !col.formula && area.rules.some((v) => v.column === col.name && v.rule.kind === "one_of") ? "active" : null;
  }

  /** S.10: offer the values a rule allows in a cell, under it. */
  private async pickValue(cell: Cell, box: DOMRect): Promise<void> {
    const { r, c } = cell, area = this.model.at(c), sheet = this.active?.index;
    if (sheet === undefined) return;
    try {
      const list = area
        ? { values: area.rules.flatMap((v) => (v.column === area.column(c)?.name && v.rule.kind === "one_of" ? v.rule.values : [])), more: false }
        : await this.rpc.call("sheet_rule_list", { sheet, row: r, column: c });
      if (this.active?.index !== sheet) return;
      if (!list.values.length) { toast("The list for this cell is empty"); return; }
      const now = this.model.editText(r, c);
      const set = (value: string) => { this.grid.focus(); if (value !== now) void this.commitEdits(this.claimed([{ r, c, value }])); };
      const several = area ? undefined : this.ruleView.list(r, c);
      if (several?.several) {
        pickSeveral({ label: `Values for ${columnLetter(c)}${r + 1}`, values: list.values, now: valuesIn(several, now), left: box.left, top: box.bottom + 2, above: box.top - 2, done: (v) => set(v.join(", ")), focus: () => this.grid.focus() });
        return;
      }
      showMenu(list.values.map((v) => ({ label: v, checked: v === now, action: () => set(v) })), box.left, box.bottom + 2,
        { label: `Values for ${columnLetter(c)}${r + 1}`, above: box.top - 2, listbox: true, values: true, minWidth: Math.min(320, box.width), onClose: () => this.grid.focus() });
      if (list.more) toast("The first 500 values are shown. Type any other value of the list in the cell.");
    } catch (e) { toastError(e); }
  }

  /** What the server knows about the sheet's rules now: values that break them, and where the
   *  colour scales stand. */
  private async loadRuleState(): Promise<void> {
    const sheet = this.active;
    const { validations, colors } = this.ruleView.rules;
    const seq = ++this.ruleSeq;
    if (!sheet || (!validations.length && !this.ruleView.hasScales)) { this.ruleView.setProblems([]); this.ruleView.setScales([]); this.showProblems(0); return; }
    try {
      const [problems, scales] = await Promise.all([
        validations.length ? this.rpc.call("sheet_rule_problems", { sheet: sheet.index, area: { row: 0, column: 0, rows: MAX_SHEET_ROWS, columns: 16384 } }) : [],
        colors.some((x) => x.scale || x.bar) ? this.rpc.call("sheet_rule_scales", { sheet: sheet.index }) : [],
      ]);
      if (seq !== this.ruleSeq) return;
      this.ruleView.setProblems(problems);
      this.showProblems(problems.length);
      this.ruleView.setScales(scales);
      this.grid.invalidate();
    } catch { /* the cells stay as they are */ }
  }
  private ruleSeq = 0;

  private showProblems(n: number): void {
    this.problemsEl.hidden = !n;
    this.problemsEl.replaceChildren(el("i", { "aria-hidden": "true" }), el("span", {}, "Red corner: value not allowed ", el("b", {}, `(${formatCount(n)} ${n === 1 ? "cell" : "cells"})`)), el("span", { class: "status-short" }, `${formatCount(n)} not allowed`));
    this.fitStats();
  }

  /** S.10: remove the rules that touch the selection. */
  private async clearRules(): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index;
    const sel = this.grid.selection();
    const touches = (a: CellArea) =>
      a.row <= sel.r1 && a.row + a.rows - 1 >= sel.r0 && a.column <= sel.c1 && a.column + a.columns - 1 >= sel.c0;
    const rules = await this.rpc.call("sheet_rules", { sheet });
    const next: SheetRules = { colors: rules.colors.filter((r) => !touches(r.area)), validations: rules.validations.filter((r) => !touches(r.area)) };
    const removed = rules.colors.length + rules.validations.length - next.colors.length - next.validations.length;
    if (!removed) { toast("No rule covers these cells"); return; }
    try { await this.rpc.call("set_sheet_rules", { sheet, rules: next }); this.ruleView.set(next); this.grid.invalidate(); void this.loadRuleState(); this.rulesPanel.sync(); toast(`Removed ${removed} rule${removed === 1 ? "" : "s"}`, "success", 5000, this.back()); }
    catch (e) { toastError(e); }
  }

  private setComments(list: CellComment[]): void {
    this.commentCells = new Set(list.filter((c) => !c.resolved).map((c) => `${c.row}:${c.column}`));
    this.grid.invalidate();
  }

  /** Load the open sheet's comments (for the cell markers), and refresh the pane. */
  private async loadComments(): Promise<void> {
    void this.cellCard?.load();
    void this.loadSparklines();
    { const sheet = this.activeSheet()?.index; if (sheet === undefined) { this.imagesLayer?.clear(); this.shapesLayer?.clear(); this.slicersLayer?.clear(); } else { void this.imagesLayer?.load(sheet); void this.shapesLayer?.load(sheet); void this.slicersLayer?.load(sheet); } }
    if (!this.active) { this.commentCells.clear(); return; }
    const sheet = this.active.index;
    try {
      const rules = await this.rpc.call("sheet_rules", { sheet });
      if (this.active?.index !== sheet) return;
      const other = JSON.stringify(rules) !== JSON.stringify(this.ruleView.rules);
      this.ruleView.set(rules);
      this.cellCard?.show();
      this.grid.invalidate();
      void this.loadRuleState();
      if (other) this.rulesPanel?.refresh();
    } catch { /* colours only */ }
    if (this.commentsPane && !this.commentsPane.closed) { await this.commentsPane.reload(); return; }
    try {
      const list = await this.rpc.call("comments", { sheet });
      if (this.active?.index === sheet) this.setComments(list);
    } catch { /* markers only */ }
  }

  private async addComment(row: number, column: number): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index;
    const people = await loadPeople(this.rpc);
    const send = async (text: string, mentions: string[]) => {
      // On a Table it is for the record, which can be in another row by now.
      const area = this.model.at(column), now = area?.isRecord(row) ? this.rowNow(area, row, this.aim) : { r: row };
      if (!now) throw this.gone(ROWS_MOVED, true);
      return this.rpc.call("add_comment", { sheet, row: now.r, column, text, mentions });
    };
    if (!await commentDialog(`Comment on ${columnLetter(column)}${row + 1}`, people, send)) return;
    this.openComments();
    await this.loadComments();
  }

  /** S.05: the sheet's sizes, hidden lines and frozen panes, kept in the workbook. */
  private sheetLayout: SheetLayout | null = null;
  private layoutSeq = 0;
  /** S.06: the last range filter of this sheet, so its popup shows what is kept. */
  private rangeFilter: { sheet: number; area: CellArea; header: boolean; column: number; keep: string[] | null; color?: ColorFilter } | null = null;

  private sheetWidths(): number[] {
    const sized = new Map((this.sheetLayout?.columns ?? []).map((c) => [c.index, c.hidden ? 0 : c.size]));
    // A column a Table hides stays hidden whatever its size.
    return this.model.columns().map((_, i) => { const own = this.model.columnWidth(i); return own && (sized.get(i) ?? own); });
  }

  /** Give the grid its column widths, when they changed (or `force`). */
  private showWidths(force = false): void {
    const widths = this.sheetWidths();
    if (force || widths.join() !== this.grid.columnWidths().join()) this.grid.setColumns(widths);
  }

  private showRowSizes(): void {
    const sizes = (this.sheetLayout?.rows ?? []).map((x) => ({ index: x.index, size: x.hidden ? 0 : x.size }));
    // The header row of a Table is a little higher, and never hidden.
    if (this.model.tables.length && !sizes.some((x) => x.index === 0 && x.size > 0)) {
      this.grid.setRowSizes([{ index: 0, size: HEADER_ROW_HEIGHT }, ...sizes.filter((x) => x.index !== 0)]);
    } else this.grid.setRowSizes(sizes);
  }

  private layoutRead = Promise.resolve();
  /** Read the sizes of the open sheet's lines. Done when the grid has them, also when they are asked
   *  for once more meanwhile. */
  private async loadSheetLayout(): Promise<void> {
    let last = this.layoutRead = this.readLayout();
    await last;
    while (last !== this.layoutRead && !this.disposed) { last = this.layoutRead; await last; }
  }

  private async readLayout(): Promise<void> {
    if (!this.active) return;
    const sheet = this.active.index;
    const mine = ++this.layoutSeq;
    try {
      const l = await this.rpc.call("sheet_layout", { sheet });
      if (mine !== this.layoutSeq || this.active?.index !== sheet) return;
      // A drag in progress keeps its size; its own save reloads the layout after.
      if (this.grid.isResizing()) return;
      this.sheetLayout = l;
      this.showTrace();
      void this.loadOutline();
      void this.loadShows();
      this.showWidths();
      this.showRowSizes();
      this.grid.setMerges(l.merged.map((a) => rangeOf(a)));
      this.grid.settle();
    } catch { /* the grid keeps default sizes */ }
  }

  private columnResized(c: number, width: number): void {
    // Dragging the edge of a selected column sizes every selected column.
    const sel = this.grid.selection();
    const whole = sel.r0 === 0 && sel.r1 >= this.model.rowCount() - 1 && c >= sel.c0 && c <= sel.c1;
    void this.resizeLines("columns", whole ? sel.c0 : c, whole ? sel.c1 - sel.c0 + 1 : 1, width);
  }

  /** S.05: set the size of lines, kept with the sheet (one undo step). */
  private async resizeLines(axis: "rows" | "columns", start: number, count: number, size: number): Promise<void> {
    if (!this.active) return;
    try {
      await this.rpc.call("sheet_resize", { sheet: this.active.index, axis, start, count, size: Math.max(4, Math.min(2000, Math.round(size))) });
    } catch (e) { toastError(e); }
    await this.loadSheetLayout();
  }

  private outline?: OutlineStrips;

  private async loadOutline(): Promise<void> {
    if (!this.active) return;
    const { index } = this.active;
    try {
      const o = await this.rpc.call("sheet_outline", { sheet: index });
      if (this.active?.index === index) this.outline?.set(o);
    } catch { /* no strips */ }
  }

  private async changeOutline(change: () => Promise<SheetOutline>, then?: () => void): Promise<void> {
    if (!this.active) return;
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    await this.rearranging(async () => {
      let done = false;
      try { this.outline?.set(await change()); done = true; } catch (e) { toastError(e); }
      await this.loadSheetLayout();
      if (done) then?.();
    });
  }

  /** The selected lines: whole rows or columns as selected; a block of cells means its rows. */
  private linesOf(axis?: LineAxis): { axis: LineAxis; start: number; count: number } {
    const s = this.grid.selection(), entire = this.grid.entire();
    const by = axis ?? (entire === "columns" ? "columns" : "rows");
    return by === "rows" ? { axis: by, start: s.r0, count: s.r1 - s.r0 + 1 } : { axis: by, start: s.c0, count: s.c1 - s.c0 + 1 };
  }

  private groupLines(on: boolean, axis?: LineAxis): void {
    const l = this.linesOf(axis);
    void this.changeOutline(() => this.rpc.call("sheet_group", { sheet: this.active!.index, ...l, on }));
  }

  /** Fold or show the innermost group at the active cell. */
  private foldHere(collapsed: boolean): void {
    const { axis } = this.linesOf(), at = this.grid.active, before = this.grid.selection();
    const near = (a: LineAxis) => { const groups = (this.outline?.get(a) ?? []).filter((g) => g.collapsed !== collapsed); return groupAt(groups, a === "rows" ? at.r : at.c); };
    const by = near(axis) ? axis : axis === "rows" ? "columns" : "rows", g = near(by);
    if (!g) { toast(collapsed ? "No open group holds this cell." : "No folded group is next to this cell. Its button is on the line after the group."); return; }
    void this.changeOutline(() => this.rpc.call("sheet_fold", { sheet: this.active!.index, axis: by, start: g.start, count: g.count, collapsed }), () => {
      // Not when the person selected something else meanwhile.
      if (collapsed && sameRange(before, this.grid.selection())) this.grid.select(by === "rows" ? { r: g.start + g.count, c: at.c } : { r: at.r, c: g.start + g.count });
    });
  }

  private groupItems(axis: LineAxis): MenuItem[] {
    const entire = this.grid.entire(), viewer = readOnly(this.role) && VIEW_ONLY;
    return [
      { label: `Group ${axis}`, hint: entire === axis || (entire !== "columns" && axis === "rows") ? "⌥⇧→" : undefined, disabled: viewer, action: () => this.groupLines(true, axis) },
      { label: `Ungroup ${axis}`, disabled: viewer || (!this.outline?.get(axis).length && `No ${axis} are grouped`), action: () => this.groupLines(false, axis) },
    ];
  }

  /** What a clean-up works on: the Table under the active cell, or the selected cells. */
  private cleanTarget(oneColumn: boolean): CleanTarget | null {
    const { r, c } = this.grid.active, area = this.model.at(c);
    if (area) {
      const columns = area.info.columns.filter((x) => !x.formula).map((x) => x.name), here = area.info.columns[c - area.c0]?.name;
      return { kind: "table", table: area.name, columns, column: here && columns.includes(here) ? here : null };
    }
    if (!this.active) return null;
    const s = this.grid.selection();
    let { r0, r1, c0, c1 } = s;
    const empty = (row: number, column: number) => !this.model.cells.cell(row, column)?.[0];
    if (oneColumn) c1 = c0;
    if (r0 === r1 && (oneColumn || c0 === c1)) {
      // One cell stands for the block of filled cells around it.
      if (empty(r, c)) return null;
      while (r0 > 0 && !empty(r0 - 1, c)) r0--;
      while (!empty(r1 + 1, c)) r1++;
      if (!oneColumn) { while (c0 > 0 && !empty(r, c0 - 1) && !this.model.at(c0 - 1)) c0--; while (!empty(r, c1 + 1) && !this.model.at(c1 + 1)) c1++; }
    }
    const cellArea = { row: r0, column: c0, rows: r1 - r0 + 1, columns: c1 - c0 + 1 };
    const names = Array.from({ length: cellArea.columns }, (_, i) => columnLetter(c0 + i));
    const first = names.map((_, i) => this.model.cells.cell(r0, c0 + i)?.[0] ?? "");
    // Words above something else are taken for names; the box in the dialog says so. Under a filled
    // cell the selection starts among the values, below their name.
    const inside = r0 > 0 && !empty(r0 - 1, c0) && !empty(r0 - 1, c1);
    const headers = !inside && first.every((t) => t && !/^[\d.,%$€£¥-]+$/.test(t)) ? first : null;
    return { kind: "cells", sheet: this.active.index, area: cellArea, label: areaText(cellArea), names, headers };
  }

  private cleanUp(what: "repeats" | "split"): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    const target = this.cleanTarget(what === "split");
    if (!target || (target.kind === "table" && !target.columns.length)) { toast("Select the cells to clean up first."); return; }
    const area = target.kind === "table" ? this.here() : undefined;
    const done: CleanDone = {
      room: async (count, column) => {
        if (area) await this.makeRoom(area, count);
        else if (target.kind === "cells" && column !== undefined) await this.chartsLayer.makeRoom({ ...target.area, column, columns: count }, column + count + 1);
      },
      changed: async () => { await this.rearranging(async () => { await this.loadItems(); await this.refreshSheet(true); }); if (area) this.revealEnd(area.name, area.c1); },
      back: () => this.back(),
    };
    if (what === "repeats") removeRepeatsDialog(this.rpc, target, done);
    else splitColumnDialog(this.rpc, target, this.model.cell(this.grid.active.r, this.grid.active.c)?.text ?? "", done);
  }

  /** Columns were added to a Table after sheet column `after`: bring the last of them into view. */
  private revealEnd(name: string, after: number): void {
    const now = this.model.named(name);
    if (now && now.c1 > after) this.reveal({ r0: this.grid.active.r, r1: this.grid.active.r, c0: after + 1, c1: now.c1 });
  }

  /** S.05: hide or show lines; values and formulas stay. */
  private async hideLines(axis: "rows" | "columns", start: number, count: number, hidden: boolean): Promise<void> {
    if (!this.active) return;
    start = Math.max(0, start);
    const before = this.grid.selection();
    await this.rearranging(async () => { try {
      count = Math.max(1, count);
      await this.rpc.call("sheet_set_hidden", { sheet: this.active!.index, axis, start, count, hidden });
      if (axis === "columns" && !hidden) await this.showTableColumns(start, count);
      // The grid learns the new sizes first, then the selection moves past what was hidden:
      // moving it earlier left a moment in which the keyboard still saw the hidden lines.
      await this.loadSheetLayout();
      if (hidden && sameRange(before, this.grid.selection())) {
        const sel = this.grid.selection();
        if (axis === "rows") this.grid.select({ r: Math.min(this.model.rowCount() - 1, start + count), c: sel.c0 });
        else this.grid.select({ r: sel.r0, c: Math.min(this.model.columns().length - 1, start + count) });
      }
    } catch (e) {
      toastError(e);
      await this.loadSheetLayout();
    } });
  }

  /** Columns a Table's own settings hide show again too. */
  private async showTableColumns(start: number, count: number): Promise<void> {
    for (const area of this.model.tables) {
      const hidden = area.presentation.hidden.filter((name) => {
        const c = area.c0 + area.info.columns.findIndex((x) => x.name === name);
        return c < start || c >= start + count;
      });
      if (hidden.length === area.presentation.hidden.length) continue;
      const presentation = { ...area.presentation, hidden };
      await this.rpc.call("save_presentation", { table: area.name, presentation });
      area.presentation = presentation;
    }
  }

  private async sizeDialog(axis: "rows" | "columns"): Promise<void> {
    const sel = this.grid.selection();
    const [start, count] = axis === "rows" ? [sel.r0, sel.r1 - sel.r0 + 1] : [sel.c0, sel.c1 - sel.c0 + 1];
    const current = axis === "rows" ? this.grid.rowHeight(start) : this.grid.columnWidths()[start];
    const v = await formDialog(axis === "rows" ? "Row height" : "Column width", [{ name: "size", label: "Pixels (4–2000)", type: "number", value: String(current || (axis === "rows" ? 24 : COLUMN_WIDTH)) }], "Apply",
      (x) => {
        if (!(Number(x.size) >= 4 && Number(x.size) <= 2000)) return "Enter a size from 4 to 2000 pixels";
        if (!this.active) return null;
        const sheet = this.active.index;
        return refusal(() => this.rpc.call("sheet_resize", { sheet, axis, start, count, size: Math.round(Number(x.size)) }));
      });
    if (v) await this.loadSheetLayout();
  }

  /** S.05: fit a column to its longest shown value (read from all of its cells). A Table's
   *  column fits the rows on screen: false leaves it to the grid. */
  private autoFitSheetColumn(c: number): boolean {
    if (!this.active || this.model.at(c)) return false;
    const sheet = this.active.index;
    this.rpc.call("sheet_column_texts", { sheet, column: c })
      .then((texts) => { if (this.active?.index === sheet) this.grid.fitColumn(c, texts); })
      .catch((e) => toastError(e));
    return true;
  }

  /** S.05: merge the selection (or unmerge the merges in it), as one undo step. */
  private async mergeCells(mode: "merge" | "center" | "across" | "unmerge"): Promise<void> {
    if (!this.active || this.overTable("Merging")) return;
    const sel = this.grid.selection();
    try {
      await this.rpc.call("sheet_merge", { sheet: this.active.index, area: areaOf(sel), mode });
      this.model.cells.refresh();
    } catch (e) { toastError(e); }
    await this.loadSheetLayout();
  }

  private async freezeRows(rows: number): Promise<void> {
    if (!this.active) return;
    if (rows) this.look.unsplit();
    const columns = this.model.info?.frozen_columns ?? 0;
    try {
      await this.rpc.call("sheet_freeze", { sheet: this.active.index, columns, rows });
      await this.loadItems();
      this.grid.invalidate();
    } catch (e) { toastError(e); }
  }

  /** S.06: filter the selected range by the values of the active cell's column. */
  private rangeFilterPopup(header: boolean, x: number, y: number, clicked?: number, range?: Range): void {
    const sel = range ?? this.grid.selection();
    if (!this.active || this.overTable("Filtering a range", sel.c0, sel.c1)) return;
    // It hides whole rows, the records in them too.
    if (this.model.tables.length) { this.refuse("A range beside a Table cannot be filtered: it would hide the Table's rows too."); return; }
    const sheet = this.active.index;
    const prev = this.rangeFilter?.sheet === sheet ? this.rangeFilter : null;
    const area = prev && sel.r0 === sel.r1 && sel.c0 === sel.c1 ? prev.area : areaOf(sel);
    header = prev && area === prev.area ? prev.header : header;
    const column = Math.min(Math.max(clicked ?? this.grid.active.c, area.column), area.column + area.columns - 1);
    const col = this.model.columns()[column];
    const kept = prev && prev.column === column && prev.keep ? [{ column: col.name, op: "in" as const, value: prev.keep.map((k) => (k === "" ? null : k)) as unknown as string }] : [];
    const spec = { table: "", sort: [], filters: kept, hidden: [] } as unknown as ViewSpec;
    filterPopup(col, spec, x, y, {
      values: async (_s, _c, search) => {
        const all = await this.rpc.call("sheet_range_values", { sheet, area, header, column });
        const values = all.filter((v) => !search || (v.value ?? "").toLowerCase().includes(search.toLowerCase()));
        return { values, distinct: values.length, rows: all.reduce((n, v) => n + v.count, 0), truncated: false };
      },
      apply: async (next) => {
        const sort = next.sort[0];
        if (sort) {
          // The whole range by this column: its rows stay together.
          await this.sortRange(sort.desc, header, column - area.column, { r0: area.row, c0: area.column, r1: area.row + area.rows - 1, c1: area.column + area.columns - 1 });
          return;
        }
        const f = next.filters.find((x) => x.column === col.name && x.op === "in");
        const keep = f ? (f.value as unknown as (string | null)[]).map((v) => v ?? "") : null;
        await this.rearranging(async () => {
          try {
            const hidden = await this.rpc.call("sheet_filter", { sheet, area, header, column, ...(keep ? { keep } : {}) });
            this.rangeFilter = keep ? { sheet, area, header, column, keep } : null;
            toast(keep ? `${formatCount(hidden)} ${hidden === 1 ? "row" : "rows"} hidden by the filter` : "Filter cleared; every row is shown");
          } catch (e) { toastError(e); }
          await this.loadSheetLayout();
          this.onShownRow();
        });
      },
      ...this.columnWords(area, header, column),
      colored: !!prev?.color && prev.column === column,
      colors: () => this.tools.rangeColors({ sheet, area, header, column }, prev?.column === column ? prev.color ?? null : null, async (color, hidden) => {
        this.rangeFilter = { sheet, area, header, column, keep: null, color };
        toast(`${formatCount(hidden)} ${hidden === 1 ? "row" : "rows"} hidden by the filter`);
        await this.loadSheetLayout();
        this.onShownRow();
      }),
    }, this.grid);
  }

  /** The selected cell when a filter hid its row: the next one below that is shown, else above. */
  private onShownRow(): void {
    const { grid } = this, { r, c } = grid.active, s = grid.selection();
    if (s.r0 === s.r1 && grid.rowHeight(r) === 0) grid.select({ r: grid.next({ r: r - 1, c }, 1, 0).r, c });
  }

  /** A column of ordinary cells in words: its heading, or its letter, and what is under it. */
  private columnWords(area: CellArea, header: boolean, column: number): { title: string; kind: Column["kind"] } {
    const text = (r: number) => this.model.cells.cell(r, column)?.[0] ?? "", from = area.row + (header ? 1 : 0);
    const under = Array.from({ length: Math.min(40, area.row + area.rows - from) }, (_, i) => ({ text: text(from + i), words: !!text(from + i) && this.model.cells.number(from + i, column) === null }));
    return { title: (header && text(area.row)) || `column ${columnLetter(column)}`, kind: guessKind(under) };
  }

  /** S.05: keep the first `columns` columns of the sheet in view (0 unfreezes). */
  private async freezeColumns(columns: number): Promise<void> {
    if (!this.active) return;
    if (columns) this.look.unsplit();
    try {
      await this.rpc.call("sheet_freeze", { sheet: this.active.index, columns });
      await this.loadItems();
      this.grid.invalidate();
    } catch (e) { toastError(e); }
  }

  /** Why ordinary columns cannot be inserted before `at` (or `remove` of them deleted from it):
   *  a Table's own columns change with the Table. Tables further right move along. */
  private fixedColumns(at: number, remove = 0): string | false {
    const area = this.model.tables.find((a) => a.c0 < at + remove && a.c1 >= at);
    return area ? remove ? `These belong to ${area.name}` : `${area.name} is on both sides: add a column to it instead` : false;
  }

  private headerMenu(c: number, x: number, y: number): void {
    const sel = this.grid.selection();
    const count = Math.max(1, sel.c1 - sel.c0 + 1);
    const area = this.model.at(c);
    const lines: MenuItem[] = [
      { label: "Unhide columns", hint: "Next to the selection", action: () => this.hideSelected("columns", false) },
      { label: "Column width…", action: () => void this.sizeDialog("columns") },
    ];
    if (area) {
      const value = this.grid.active.c === c && this.grid.active.r > 0 ? area.value(this.grid.active.r, c) : undefined;
      if (c === area.c0 && !readOnly(this.role)) {
        lines.unshift({ label: "Insert ordinary column left", hint: `Moves ${area.name} right`, action: () => this.sheetOp("sheet_insert_columns", { at: c, count: 1 }) });
      }
      if (!readOnly(this.role) && !area.readOnly) lines.unshift({ label: "Data validation…", action: () => this.openRules("values") });
      showMenu([...this.columns.menu(area, c, x, y, value), "sep", ...lines], x, y, { label: `Column ${area.column(c)!.name}` });
      return;
    }
    showMenu([
      { label: "Insert column left", disabled: this.fixedColumns(c), action: () => this.sheetOp("sheet_insert_columns", { at: c, count: 1 }) },
      { label: "Insert column right", disabled: this.fixedColumns(c + 1), action: () => this.sheetOp("sheet_insert_columns", { at: c + 1, count: 1 }) },
      "sep",
      { label: count > 1 ? `Delete ${formatCount(count)} columns` : "Delete column", danger: true, disabled: this.fixedColumns(sel.c0, count),
        action: () => this.sheetOp("sheet_delete_columns", { at: sel.c0, count }) },
      "sep",
      { label: count > 1 ? `Hide ${formatCount(count)} columns` : "Hide column", action: () => void this.hideLines("columns", sel.c0, count, true) },
      ...lines,
      ...(readOnly(this.role) ? [] : [{ label: "Data validation…", action: () => this.openRules("values") }]),
      { label: "Auto-fit width", action: () => { this.autoFitSheetColumn(c); } },
      "sep",
      ...this.printing.breakItems("columns"),
    ], x, y);
  }

  /** Insert cells and Delete cells over a table: they are whole rows of it. */
  private async tableRows(what: "insert" | "delete", area: TableArea): Promise<void> {
    const { aim } = this, sel = this.grid.selection(), first = Math.max(1, sel.r0), last = Math.min(sel.r1, (aim.table(area) ?? area).lastRow), count = last - first + 1;
    if (sel.c0 < area.c0 || sel.c1 > area.c1) { this.refuse(`Some of these cells belong to the table “${area.name}”. Select cells inside the table, or cells outside it.`); return; }
    const locked = area.readOnly ? this.connectedNote(area) : count < 1 ? `Select rows of the table “${area.name}” first.` : what === "insert" && !area.canAppend ? `The table “${area.name}” is sorted or filtered. Clear that to insert rows.` : null;
    if (locked) { this.refuse(locked); return; }
    const n = `${formatCount(count)} ${count === 1 ? "row" : "rows"}`;
    await this.rearranging(() => this.inTableOrder(async (made) => {
      try {
        if (what === "insert") {
          if (!await this.insertRecords(area, first, count, false, made, aim)) return;
        } else {
          const records = await this.recordIds(area, first, last, aim);
          if (!records) return;
          await this.rpc.request("delete_rows", { view_id: area.info.view_id, start: first - 1, count, records, generation: undefined }, { made });
        }
        await this.refreshSheet(true);
        toast(`${n} ${what === "insert" ? "inserted in" : "deleted from"} the table “${area.name}”.`, "success", 5000, this.back());
      } catch (e) {
        this.reportConflict(e);
        if ((e as RpcError).code === "conflict") await this.refreshSheet(true);
      }
    }), what === "insert" ? { r0: first, r1: last, c0: area.c0, c1: area.c1 } : undefined);
  }

  /** The menu of a Table's records. */
  private recordMenu(area: TableArea, x: number, y: number): void {
    const sel = this.grid.selection();
    const first = Math.max(1, sel.r0), last = Math.min(sel.r1, area.lastRow), count = last - first + 1;
    const locked = readOnly(this.role) ? "You can only view this workbook" : area.readOnly && this.connectedNote(area);
    const place = locked || (!area.canAppend && "Clear the sort and filter to insert rows");
    const run = async (change: () => Promise<unknown>) => {
      try {
        await change();
        await this.refreshSheet(true);
      } catch (e) {
        this.reportConflict(e);
        if ((e as RpcError).code === "conflict") await this.refreshSheet(true);
      }
    };
    const added = (at: number, add: (made: number) => Promise<unknown>) => this.rearranging(() => this.inTableOrder((made) => run(() => add(made))), { r0: at, r1: at, c0: area.c0, c1: area.c1 });
    const insert = (row: number, after: boolean) => { const { aim } = this; return added(after ? row + 1 : row, (made) => this.insertRecords(area, row, 1, after, made, aim)); };
    // The records that were on screen when the menu opened, by id: never whatever is at their positions later.
    const remove = () => { const { aim } = this; return this.rearranging(() => this.inTableOrder(async (made) => {
      const records = await this.recordIds(area, first, last, aim);
      if (records) await run(() => this.rpc.request("delete_rows", { view_id: area.info.view_id, start: first - 1, count, records, generation: undefined }, { made }));
    })); };
    const none = count < 1 && "No row of the table is selected";
    showMenu([
      { label: "Copy", hint: "⌘C", action: () => this.copy(sel) },
      this.pasteItem(sel),
      "sep",
      // A connected Table takes new rows at its end, where they wait to be sent.
      ...(area.writeBack ? [{ label: "Add a row at the end", disabled: place, action: async () => {
        await added(last + 1, (made) => this.rpc.request("insert_rows", { view_id: area.info.view_id, view_rev: area.info.view_rev, generation: undefined, at: last, count: 1 }, { made }));
        // It waits after the last row: bring it into view.
        const now = this.model.named(area.name);
        await now?.loadDrafts();
        if (now) this.grid.select({ r: now.lastRow, c: now.c0 });
      } }] : [
        { label: "Insert row above", disabled: place || none, action: () => insert(first, false) },
        { label: "Insert row below", disabled: place || none, action: () => insert(last, true) },
      ]),
      { label: count > 1 ? `Delete ${formatCount(count)} rows` : "Delete row", danger: true, disabled: locked || none, action: remove },
      "sep",
      { label: "Row height…", action: () => void this.sizeDialog("rows") },
      { label: "Clear contents", hint: "Delete", disabled: locked, action: () => this.grid.clearSelection() },
    ], x, y, { label: "Row actions" });
  }

  private pasteItem(sel: Range): Exclude<MenuItem, "sep"> {
    return { label: "Paste", hint: "⌘V", action: async () => {
      const { aim } = this;
      if (this.copying) await this.clipboardWork;
      const read = await readClipboard();
      if (read) void this.paste(aim, { r: sel.r0, c: sel.c0 }, read.text, read.html);
      else this.refuse("Paste with ⌘V: this browser does not let the page read the clipboard from a menu.");
    } };
  }

  /** Rows and columns beside the selection, as many as are selected. */
  private insertItems(): MenuItem[] {
    const sel = this.grid.selection(), rows = Math.max(1, sel.r1 - sel.r0 + 1), cols = Math.max(1, sel.c1 - sel.c0 + 1);
    const items: MenuItem[] = [
      { label: rows > 1 ? `Insert ${formatCount(rows)} rows above` : "Insert row above", ...this.besideTable(), action: () => this.sheetOp("sheet_insert_rows", { at: sel.r0, count: rows }) },
      { label: rows > 1 ? `Insert ${formatCount(rows)} rows below` : "Insert row below", ...this.besideTable(), action: () => this.sheetOp("sheet_insert_rows", { at: sel.r1 + 1, count: rows }) },
    ];
    // Whole rows: only what is done to rows.
    return this.grid.entire() === "rows" ? items : [...items,
      { label: cols > 1 ? `Insert ${formatCount(cols)} columns left` : "Insert column left", disabled: this.fixedColumns(sel.c0), action: () => this.sheetOp("sheet_insert_columns", { at: sel.c0, count: cols }) },
      { label: cols > 1 ? `Insert ${formatCount(cols)} columns right` : "Insert column right", disabled: this.fixedColumns(sel.c1 + 1), action: () => this.sheetOp("sheet_insert_columns", { at: sel.c1 + 1, count: cols }) },
      "sep",
      { label: "Insert cells…", hint: "⇧⌘=", action: () => this.tools.shift("insert") },
    ];
  }

  private deleteItems(): MenuItem[] {
    const sel = this.grid.selection(), rows = Math.max(1, sel.r1 - sel.r0 + 1), cols = Math.max(1, sel.c1 - sel.c0 + 1);
    const row: MenuItem = { label: rows > 1 ? `Delete ${formatCount(rows)} rows` : "Delete row", danger: true, ...this.besideTable(), action: () => this.sheetOp("sheet_delete_rows", { at: sel.r0, count: rows }) };
    return this.grid.entire() === "rows" ? [row] : [row,
      { label: cols > 1 ? `Delete ${formatCount(cols)} columns` : "Delete column", danger: true, disabled: this.fixedColumns(sel.c0, cols), action: () => this.sheetOp("sheet_delete_columns", { at: sel.c0, count: cols }) },
      "sep",
      { label: "Delete cells…", hint: "⌘-", danger: true, action: () => this.tools.shift("delete") },
    ];
  }

  /** A Table's records keep their rows: only the ordinary cells beside it move. */
  private besideTable(): { hint?: string } { return this.model.tables.length ? { hint: "Ordinary cells only" } : {}; }

  /** The menu of ordinary cells; the same commands are in the menu bar and the command search. */
  private rowMenu(r: number, x: number, y: number): void {
    const sel = this.grid.selection();
    const area = this.here();
    if (area && r === 0) { this.headerMenu(this.grid.active.c, x, y); return; }
    if (area) { this.recordMenu(area, x, y); return; }
    const rows = Math.max(1, sel.r1 - sel.r0 + 1), cols = Math.max(1, sel.c1 - sel.c0 + 1), whole = this.grid.entire() === "rows";
    const view = readOnly(this.role), one = rows * cols === 1;
    const check: MenuItem[] = [
      { label: "Trace cells", action: () => this.tracePanel.open() },
      { label: "Evaluate formula", action: () => this.audit("evaluate") },
      { label: one ? "Watch this cell" : "Watch these cells", action: () => { this.audit("watch"); this.watchPanel.add(); } },
    ];
    const comment: MenuItem = { label: "Add comment…", icon: "comment", action: () => void this.addComment(sel.r0, sel.c0) };
    // Who only views is offered what they can do, not a list of what they cannot.
    if (view) {
      showMenu([
        { label: "Copy", icon: "copy", hint: "⌘C", action: () => this.copy(sel) }, "sep",
        ...(canComment(this.role) ? [comment] : []), { label: "Show comments", action: () => this.openComments() }, "sep", ...check,
      ], x, y, { label: "Cell actions" });
      return;
    }
    // A pivot table fills its cells itself: only what can be done to it is offered.
    const pivot = this.pivots.menu(this.grid.active.r, this.grid.active.c);
    if (pivot.length) {
      showMenu([
        ...pivot,
        { label: "Copy", icon: "copy", hint: "⌘C", action: () => this.copy(sel) }, "sep",
        comment, { label: "Show comments", action: () => this.openComments() }, "sep",
        { label: "Format cells…", hint: "⌘1", action: () => this.formatCells() },
        { label: "Conditional formatting…", action: () => this.openRules("colors") }, "sep", ...check,
      ], x, y, { label: "Cell actions" });
      return;
    }
    const by = columnLetter(sel.c0), at = this.grid.cellAtPoint(x, y)?.c ?? this.grid.active.c;
    showMenu([
      { label: "Cut", hint: "⌘X", action: () => void this.cut() },
      { label: "Copy", icon: "copy", hint: "⌘C", action: () => this.copy(sel) },
      this.pasteItem(sel),
      { label: "Paste special…", hint: "⌥⌘V", action: () => this.pasteSpecialDialog() },
      "sep",
      comment,
      { label: this.cellCard.note(sel.r0, sel.c0) ? "Edit note…" : "Add note…", action: () => void this.cellCard.editNote() },
      { label: this.cellCard.link(sel.r0, sel.c0) ? "Edit link…" : "Link…", hint: "⌘K", action: () => void this.cellCard.editLink() },
      "sep",
      ...(whole ? [...this.insertItems(), ...this.deleteItems()] : [submenu("Insert", this.insertItems()), submenu("Delete", this.deleteItems())]),
      { label: "Clear contents", hint: "Delete", action: () => this.grid.clearSelection() },
      "sep",
      ...(rows > 1 ? [submenu("Sort", [
        { label: `Sort rows by ${by}, A to Z`, action: () => void this.sortRange(false, false) },
        { label: `Sort rows by ${by}, Z to A`, action: () => void this.sortRange(true, false) },
        { label: `Sort below the header row by ${by}, A to Z`, action: () => void this.sortRange(false, true) },
        "sep",
        { label: "Sort…", action: () => void this.sortLevels() },
      ])] : []),
      ...(rows > 1 || (this.active && this.rangeFilter?.sheet === this.active.index) ? [
        { label: `Filter by column ${columnLetter(at)}…`, hint: "First row has column names", action: () => this.rangeFilterPopup(true, x, y, at) },
      ] : []),
      ...(rows > 1 && cols > 1 ? [{ label: "Insert chart", action: () => void this.insertChart() }] : []),
      { label: "Format cells…", hint: "⌘1", action: () => this.formatCells() },
      submenu("Rules", [
        { label: "Conditional formatting…", action: () => this.openRules("colors") },
        { label: "Data validation…", action: () => this.openRules("values") },
        { label: "Lock cells…", icon: "lock", action: () => this.openRules("locks") },
        "sep",
        { label: "Clear rules here", action: () => void this.clearRules() },
      ]),
      ...(whole ? this.hideItems("rows") : []),
      submenu(whole ? "Rows" : "Rows and columns", whole ? this.lineItems("rows", false) : [...this.lineItems("rows"), "sep", ...this.lineItems("columns")]),
      ...(whole ? this.printing.breakItems("rows") : []),
      submenu("More", [
        ...check, "sep",
        { label: "Remove duplicates…", action: () => this.cleanUp("repeats") },
        { label: "Split text to columns…", action: () => this.cleanUp("split") },
        { label: rows === 1 && this.sparklines.get(sel.r0, sel.c0) ? "Edit sparkline…" : "Sparklines…", action: () => void this.editSparkline() },
        ...(this.sparklines.within({ row: sel.r0, column: sel.c0, rows, columns: cols }) ? [{ label: "Delete sparklines", action: () => void this.deleteSparklines() }] : []),
        "sep",
        { label: "Show comments", action: () => this.openComments() },
        { label: "Clear formatting", action: () => void this.applyStyle(null) },
      ]),
    ], x, y, { label: "Cell actions" });
  }

  private sheetTabMenu(s: SheetInfo, x: number, y: number): void {
    showMenu(readOnly(this.role) ? forViewer("Sheet", this.sheetItems(s), this.readerWords.reason) : this.sheetItems(s), x, y, { label: `Sheet ${s.name}` });
  }

  /** The tab's menu, above the tab. */
  private openTabMenu(s: SheetInfo, tab: HTMLElement): void {
    const r = tab.getBoundingClientRect();
    showMenu(readOnly(this.role) ? forViewer("Sheet", this.sheetItems(s), this.readerWords.reason) : this.sheetItems(s), r.left, r.top - 4, { label: `Sheet ${s.name}`, above: r.top - 4 });
  }

  private activeSheet(): SheetInfo | undefined {
    return this.sheets.find((s) => s.id === this.active?.id);
  }

  /** What can be done to a sheet: its tab's menu, the Sheet menu and the command search. */
  private sheetItems(s: SheetInfo): MenuItem[] {
    const table = s.tables?.[0];
    return [
      { label: "Rename sheet…", icon: "pencil", action: () => this.renameSheet(s) },
      { label: "Duplicate sheet", icon: "copy", disabled: !!table && "Copy a table from the Data menu", action: () => {
        if (!this.leaveTyped()) return;
        const since = this.chosen;
        // The copy has what was just typed.
        void this.whileAway({ ...MADE, keep: this.startWith }, async () => {
          if (!await this.saved()) return false;
          const copy = await this.rearrange((made) => this.rpc.request("sheet_duplicate", { sheet: this.indexOf(s.id) ?? s.index }, { made }));
          // Its layout is the change that made it.
          this.mine.make(copy.id, { at: copy.layout, layout: copy.layout });
          return this.openMade(copy.index, since);
        });
      } },
      ...(() => {
        const pos = this.sheets.findIndex((x) => x.index === s.index);
        const move = (to: number) => this.moveSheet(s.index, to);
        return [
          { label: "Move sheet left", disabled: pos <= 0 && "Already first", action: () => void move(this.sheets[pos - 1].index) },
          { label: "Move sheet right", disabled: (pos < 0 || pos >= this.sheets.length - 1) && "Already last", action: () => void move(this.sheets[pos + 1].index) },
        ];
      })(),
      { label: "Hide sheet", disabled: this.sheets.length < 2 && "The only visible sheet stays visible", action: () => void this.hideSheet(s) },
      { label: "Unhide sheet…", action: async () => {
        const hidden = await this.rpc.call("hidden_sheets", {});
        if (!hidden.length) { toast("No sheet is hidden"); return; }
        const v = await formDialog("Unhide a sheet", [{ name: "name", label: "Sheet", type: "select", options: hidden.map((n) => ({ value: n, label: n })) }], "Unhide",
          (x) => refusal(() => this.rpc.call("sheet_unhide", { name: x.name })));
        if (v) await this.loadItems();
        this.keepKeyboard();
      } },
      { label: "Lock cells…", icon: "lock", action: async () => { if (this.active?.index !== s.index && !await this.openSheet(s.index)) return; this.openRules("locks"); } },
      { label: this.locks.get(s.index)?.sheet ? "Change protection…" : "Protect sheet…", icon: "lock", disabled: this.role !== "owner" && "Only an owner can protect a sheet", action: async () => { if (this.active?.index !== s.index && !await this.openSheet(s.index)) return; await protectDialog(this.protectHost); } },
      ...(this.locks.get(s.index)?.sheet ? [{ label: this.role === "owner" ? "Unprotect sheet" : "Unprotect sheet…", icon: "lockOpen" as const, disabled: this.noUnprotect(s.index), action: async () => { if (this.active?.index !== s.index && !await this.openSheet(s.index)) return; await unprotectSheet(this.protectHost); } }] : []),
      { label: "Tab color…", action: () => setTimeout(() => {
        const tab = this.tabsEl.querySelectorAll<HTMLButtonElement>('[role="tab"]')[this.sheets.findIndex((x) => x.id === s.id)];
        if (tab) swatchPopup(tab, { label: `Tab color of ${s.name}`, none: "No color", current: () => s.color, pick: (color) => {
          void this.rpc.call("sheet_color", { sheet: s.index, color }).then(() => this.loadItems(), toastError);
        } });
      }) },
      "sep",
      ...(table ? [] : [
        { label: "Turn sheet into a table", icon: "table" as const, hint: "First row has column names", action: async () => {
          if (!this.leaveTyped()) return;
          const since = this.chosen, { aim } = this;
          await this.whileAway({ ...MADE, why: "the table was still being made" }, async () => {
            if (!await this.saved()) return false;
            const info = await this.rpc.call("sheet_to_table", { sheet: s.index, name: s.name, layout: aim.layout(s.id) ?? undefined });
            this.mine.make(info.name, { at: this.rpc.savedAt });
            const went = await this.openMade(info.name, since);
            toast(`Created table ${info.name} (${formatCount(info.row_count)} rows)`, "success");
            return went;
          });
        } }, "sep" as const]),
      { label: "Delete sheet…", icon: "trash", danger: true, action: async () => {
        if (s.tables?.length) await confirmTableDelete(this.rpc, s.tables.map((t) => ({ name: t.name, rows: t.total_rows })), () => this.deleteSheet(s), (at) => void this.goToName(at), s.name);
        else if (await confirmDialog(`Delete sheet “${s.name}”?`, "This removes its cells and formulas. Formulas in other sheets that read it will show #REF!. You can undo this.", "Delete", () => this.deleteSheet(s))) this.grid.focus();
        this.keepKeyboard();
      } },
    ];
  }

  /** One of the open sheet's actions, from the command search. */
  private sheetCommand(label: string): void {
    const s = this.activeSheet();
    const item = s && this.sheetItems(s).find((i) => i !== "sep" && i.label === label);
    if (!item || item === "sep") return;
    if (item.disabled) this.refuse(typeof item.disabled === "string" ? `${item.disabled}.` : "That cannot be done here."); else item.action();
  }

  private hideSelected(axis: "rows" | "columns", hidden: boolean): void {
    const s = this.grid.selection(), [a, b] = axis === "rows" ? [s.r0, s.r1] : [s.c0, s.c1];
    if (hidden) void this.hideLines(axis, a, b - a + 1, true);
    // The lines beside the selection too: a hidden one cannot be selected itself.
    else void this.hideLines(axis, a - 1, b - a + 1 + (a > 0 ? 2 : 1), false);
  }

  private hideItems(axis: "rows" | "columns"): MenuItem[] {
    const s = this.grid.selection(), n = axis === "rows" ? s.r1 - s.r0 + 1 : s.c1 - s.c0 + 1, viewer = readOnly(this.role) && VIEW_ONLY;
    return [
      { label: n > 1 ? `Hide ${formatCount(n)} ${axis}` : `Hide ${axis === "rows" ? "row" : "column"}`, disabled: viewer, action: () => this.hideSelected(axis, true) },
      { label: `Unhide ${axis}`, hint: "Next to the selection", disabled: viewer, action: () => this.hideSelected(axis, false) },
    ];
  }

  /** The size of the selected rows or columns, hiding them and grouping them. */
  private lineItems(axis: "rows" | "columns", hiding = true): MenuItem[] {
    const viewer = readOnly(this.role) && VIEW_ONLY;
    return [
      ...(axis === "rows" ? [
        { label: "Row height…", disabled: viewer, action: () => void this.sizeDialog("rows") },
        { label: "Auto-fit row height", disabled: viewer, action: () => { const { r0, r1 } = this.grid.selection(); for (let r = r0; r <= Math.min(r1, r0 + 50); r++) this.grid.autoFitRow(r); } },
      ] : [
        { label: "Column width…", disabled: viewer, action: () => void this.sizeDialog("columns") },
        { label: "Fit column width", disabled: viewer, action: () => this.fitColumns() },
      ]),
      ...(hiding ? this.hideItems(axis) : []),
      ...this.groupItems(axis),
    ];
  }

  private freezeItems(): MenuItem[] {
    const { r, c } = this.grid.active;
    return [
      { label: `Freeze rows 1–${r + 1}`, action: () => void this.freezeRows(Math.min(100, r + 1)) },
      { label: `Freeze columns A–${columnLetter(c)}`, action: () => void this.freezeColumns(c + 1) },
      "sep",
      { label: "Unfreeze rows", action: () => void this.freezeRows(0) },
      { label: "Unfreeze columns", action: () => void this.freezeColumns(0) },
    ];
  }

  private fitColumns(): void {
    const s = this.grid.selection();
    for (let c = s.c0; c <= Math.min(s.c1, s.c0 + 50); c++) if (!this.autoFitSheetColumn(c)) this.grid.autoFit(c);
  }

  /** Sort by the selected column: a table for everyone, ordinary cells in place. */
  private async sortMenu(anchor: HTMLElement): Promise<void> {
    const area = this.here(), at = { ...this.grid.active }, c = at.c, sel = this.grid.selection();
    // One cell stands for the cells around it, as in the Sort dialog.
    const block = !area && sel.r0 === sel.r1 ? await this.blockNow(at).catch(() => null) : null;
    const r = anchor.getBoundingClientRect();
    const items: MenuItem[] = area ? (() => {
      const col = area.column(c)!, { sort, filters } = area.info.view;
      const by = (desc: boolean) => () => void this.setView(area, { sort: [{ column: col.name, desc }], filters });
      const now = sort.find((k) => k.column === col.name);
      return [
        { label: `${col.name}: ${sortPhrase(col.kind, false)}`, icon: "arrowUp" as const, checked: now && !now.desc, action: by(false) },
        { label: `${col.name}: ${sortPhrase(col.kind, true)}`, icon: "arrowDown" as const, checked: now?.desc, action: by(true) },
        "sep" as const,
        { label: "Sort…", action: () => void this.sortLevels() },
        { label: "Clear sort", disabled: !sort.length && "No sort is set", action: () => void this.setView(area, { sort: [], filters }) },
      ];
    })() : (() => {
      const none = sel.r1 === sel.r0 && !(block && block.r1 > block.r0) && "Go to a cell of the rows to sort first", by = columnLetter(block ? c : sel.c0);
      // The person's selection stays as it is.
      const run = (desc: boolean, header: boolean) => () => void this.sortRange(desc, header, block ? c - block.c0 : 0, block ?? undefined);
      const heads = block && !none && this.tools.headed(areaOf(block)) ? this.model.cells.cell(block.r0, c)?.[0] : "";
      if (heads) return [
        { label: `Sort by ${heads}, A to Z`, icon: "arrowUp" as const, action: run(false, true) },
        { label: `Sort by ${heads}, Z to A`, icon: "arrowDown" as const, action: run(true, true) },
        "sep" as const,
        { label: "Sort…", action: () => void this.sortLevels() },
      ];
      return [
        { label: `Sort rows by ${by}, A to Z`, disabled: none, action: run(false, false) },
        { label: `Sort rows by ${by}, Z to A`, disabled: none, action: run(true, false) },
        { label: `Sort below the header row by ${by}, A to Z`, disabled: none, action: run(false, true) },
        "sep" as const,
        { label: "Sort…", action: () => void this.sortLevels() },
      ];
    })();
    anchor.setAttribute("aria-expanded", "true");
    showMenu(items, r.left, r.bottom + 4, { label: "Sort", onClose: () => anchor.setAttribute("aria-expanded", "false") });
  }

  /** The title row's "…": the workbook's own actions, and the buttons a narrow window has no room for. */
  private moreMenu(anchor: HTMLElement): void {
    const r = anchor.getBoundingClientRect(), gone = (b: HTMLElement | null | undefined) => b && !b.hidden && !b.getClientRects().length;
    const share = this.root.querySelector<HTMLElement>(".share-btn"), theme = this.themeBtn;
    const narrow: MenuItem[] = [
      ...(gone(this.agents.ask) ? [{ label: "Ask the assistant", icon: "comment" as const, action: () => this.agents.ask.click() }] : []),
      ...(gone(this.agents.button) ? [{ label: this.agents.action, icon: "plug" as const, action: () => this.agents.button.click() }] : []),
      ...(gone(share) ? [{ label: "Share…", action: () => share!.click() }] : []),
      ...(gone(theme) ? THEME_CHOICES.map((t): MenuItem => ({ label: t.label, checked: themePreference() === t.value, action: () => { setTheme(t.value); this.syncThemeButton(); } })) : []),
    ];
    anchor.setAttribute("aria-expanded", "true");
    showMenu([
      ...narrow, ...(narrow.length ? ["sep" as const] : []),
      { label: "Rename workbook…", icon: "pencil", disabled: readOnly(this.role) && VIEW_ONLY, action: () => this.renameWorkbook() },
      { label: "Export…", icon: "export", disabled: !this.active && "Open a sheet to export it", action: () => this.exportMenu(anchor) },
      "sep",
      { label: "Tips for this workbook", icon: "help", action: () => this.showTips() },
      { label: "Keyboard shortcuts", hint: "⌘/", action: this.act.shortcuts },
      { label: "Take the tour", action: () => startTour() },
    ], r.right - 220, r.bottom + 4, { label: "More", minWidth: 220, onClose: () => anchor.setAttribute("aria-expanded", "false") });
  }

  /** Select a column's header cell and edit its name there. */
  private renameInHeader(table: string, column: string): void {
    const area = this.model.named(table), i = area?.info.columns.findIndex((x) => x.name === column) ?? -1;
    if (!area || i < 0) return;
    this.grid.focus();
    this.grid.select({ r: 0, c: area.c0 + i });
    this.grid.startEdit();
  }

  /** Rows above each record in its Table's own order, as the server said; null while asked. */
  private places: { key: string; at: Map<number, number | null> } = { key: "", at: new Map() };

  /** Where a row of a sorted or filtered Table stands in the Table's own order, numbered as the grid numbers rows. */
  private recordTitle(r: number): string {
    const area = this.model.tables.find((a) => a.isRecord(r) && (a.filtered || a.sorted));
    const id = area?.cache.record(r - 1);
    if (!area || id === undefined) return "";
    // Only the server knows the place once rows were added or deleted: it is asked for the
    // rows around, and the text shows from the next move of the pointer.
    const key = `${area.name}\n${area.cache.viewGeneration}`;
    if (this.places.key !== key) this.places = { key, at: new Map() };
    const places = this.places, known = places.at.get(id);
    if (known === undefined) {
      const near: number[] = [];
      for (let i = Math.max(0, r - 26); i < r + 25; i++) {
        const n = area.cache.record(i);
        if (n !== undefined && !places.at.has(n)) { near.push(n); places.at.set(n, null); }
      }
      this.rpc.call("record_places", { table: area.name, records: near })
        .then((found) => near.forEach((n, i) => places.at.set(n, found[i])), () => near.forEach((n) => places.at.delete(n)));
    }
    return typeof known === "number" ? `Row ${formatCount(known + 2)} in the original order` : "";
  }

  /** A sheet goes with its Tables; one that held nothing else is gone with the last of them. */
  private async deleteSheet(s: SheetInfo): Promise<void> {
    // The places of the sheets change: what is still being saved is saved first.
    this.leaveTyped();
    const made = nextTurn(), { aim } = this;
    await this.saved();
    this.ourTurn = Date.now() + 60_000;
    for (const t of s.tables ?? []) await this.rpc.request("drop_table", { table: t.name }, { made });
    const left = s.tables?.length ? (await this.rpc.call("sheets")).find((x) => x.id === s.id) : s;
    if (left) await this.rpc.request("sheet_delete", { sheet: left.index, layout: left === s ? aim.layout(s.id) ?? undefined : sure(left.layout, "its tables were just dropped") }, { made });
    // The one shown next is there when the question closes.
    await this.loadItems();
    this.ourTurn = Date.now() + 2000;
  }

  private newItemMenu(e: MouseEvent): void {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    showMenu([
      { label: "New sheet", icon: "sheet", action: () => this.createSheet() },
      { label: "Get data…", icon: "upload", hint: "Files and databases", action: () => this.getData() },
      { label: "From SQL query…", disabled: !this.allowSql && "SQL is off on this server", action: () => this.sqlPanel() },
      "sep",
      { label: SAMPLE_LABEL, icon: "plane", hint: SAMPLE_ABOUT, action: () => this.createDemo() },
    ], r.left, r.top - 4, { label: "Add", above: r.top - 4 });
  }

  private exportItems(): MenuItem[] {
    if (!this.active) return [];
    const xlsx: MenuItem = { label: "Excel workbook (.xlsx), all sheets", action: () => this.downloadXlsx() };
    const view = this.table()?.info.view;
    const ods: MenuItem = { label: "OpenDocument (.ods), all sheets", action: () => this.downloadXlsx(true) };
    if (!view) return [xlsx, ods];
    const shown = view.sort.length || view.filters.length ? " (sorted and filtered rows)" : "";
    return [
      { label: `CSV${shown}`, action: () => this.download(view, "csv") },
      // Text a spreadsheet would run as a formula gets a leading ' (SEC.13).
      { label: `CSV for Excel or Sheets${shown}`, action: () => this.download(view, "csv_excel") },
      { label: `Parquet${shown}`, action: () => this.download(view, "parquet") },
      { label: `Arrow${shown}`, action: () => this.download(view, "arrow") },
      { label: `JSON lines${shown}`, action: () => this.download(view, "json") },
      "sep", xlsx, ods,
    ];
  }

  private exportMenu(anchor: HTMLElement): void {
    const items = this.exportItems();
    if (!items.length) return;
    const r = anchor.getBoundingClientRect();
    showMenu(items.map((i): MenuItem => (i === "sep" ? i : { icon: "export", ...i })), Math.min(r.left, innerWidth - 300), r.bottom + 4, { label: "Export" });
  }

  private download(spec: ViewSpec, format: string): Promise<void> {
    return this.fetchMade(api.prepareExport(this.meta.id, spec, format));
  }

  /** Fetch a file that the server makes, and say how that ended. */
  private async fetchMade(making: Promise<SheetsExported>): Promise<void> {
    // It stays until the file is there, or is refused.
    toast("Preparing the file…", "info", Infinity);
    try {
      const file = await making;
      this.fetchFile(api.downloadUrl(this.meta.id, file.download));
      const said = exportSays(file);
      toast(said.text, said.cut ? "info" : "success", Infinity);
    } catch (e) { toastError(e); }
  }

  /** XLSX keeps the sheets' formulas and formats; tables can come along as sheets of their own
   *  (live formulas where a calculated column reads only its own row) and become tables again
   *  when the file is imported here. Say what does not round-trip before downloading (F.13). */
  private async downloadXlsx(ods = false): Promise<void> {
    let said: ExportNotes;
    try { said = await this.rpc.call("export_notes", { ods }); } catch (e) { toastError(e); return; }
    const parts = exportParts(said, ods);
    const v = await formDialog(ods ? "Export OpenDocument (.ods)" : "Export Excel workbook (.xlsx)", [
      { name: "what", label: "Include", type: "select", value: "tables", options: [
        { value: "tables", label: "Sheets and tables (each table as a sheet)" }, { value: "sheets", label: "Sheets only" }] },
    ], "Export", undefined, { parts: [parts.warning], after: [parts.status, parts.lists], described: parts.described, changed: (x) => parts.show(x.what === "tables") });
    if (!v) return;
    await this.fetchMade(api.prepareXlsx(this.meta.id, v.what === "tables", ods));
  }

  private fetchFile(href: string): void {
    const a = el("a", { href, download: "" });
    document.body.append(a);
    a.click();
    a.remove();
  }

  // ---------------------------------------------------------------- dialogs

  private async createSheet(): Promise<void> {
    if (!this.leaveTyped()) return;
    const since = this.chosen;
    await this.whileAway({ ...MADE, keep: this.startWith }, async () => this.openMade((await this.rpc.call("sheet_create", { name: newSheetName(this.sheets.map((s) => s.name)) })).index, since));
  }

  /** Do `work`, which gives sheets other places. Entries go on being typed; they are sent once the
   *  new places are known, and the cells on the screen were read there. */
  private rearrange<T>(work: (made: number) => Promise<T>): Promise<T> {
    return new Promise((ok, no) => void this.inSheetOrder(async (made) => {
      this.ourTurn = Infinity;
      try {
        const out = await work(made);
        await this.loadItems();
        ok(out);
      } catch (e) { no(e); return; } finally { this.ourTurn = Date.now() + 2000; }
      this.model.cells.refresh();
      await this.cellsRead();
    }));
  }

  /** Move the tab of a sheet to the place of another one. The open sheet stays open, and what is
   *  typed there goes on. */
  private async moveSheet(from: number, to: number): Promise<void> {
    if (!this.leaveTyped()) return;
    this.toCells();
    const [moved, over] = [from, to].map((index) => this.idOf(index));
    try {
      await this.rearrange((made) => this.rpc.request("sheet_reorder", { sheet: this.indexOf(moved) ?? from, to: this.indexOf(over) ?? to }, { made }));
    } catch (e) { toastError(e); }
  }

  /** Hide a sheet. The one beside it is shown at once in its place. */
  private async hideSheet(s: SheetInfo): Promise<void> {
    if (!this.leaveTyped()) return;
    if (this.active?.id === s.id) {
      const at = this.sheets.findIndex((x) => x.id === s.id), next = this.sheets[at + 1] ?? this.sheets[at - 1];
      if (next) { this.choose(); this.showSheet(next.index); }
    }
    this.toCells();
    const made = nextTurn();
    try {
      await this.saved();
      await this.rpc.request("sheet_hide", { sheet: this.indexOf(s.id) ?? s.index }, { made });
      await this.loadItems();
    } catch (e) { toastError(e); }
  }

  /** The signed-in person, asked once: what SQL keeps in this browser is kept for them. */
  private sqlUser?: string;

  private sqlPanel(queryId?: string): void {
    if (!this.allowSql) { toast("SQL is turned off on this server", "error"); return; }
    if (this.sqlUser === undefined) {
      if (features().accounts) {
        void api.me().then((me) => { this.sqlUser = me.user?.id ?? ""; this.sqlPanel(queryId); }).catch(toastError);
        return;
      }
      this.sqlUser = "";
    }
    if (this.sql) {
      this.sql.reveal();
      if (queryId) void this.sql.openQuery(queryId);
      return;
    }
    const area = this.table();
    const tableName = area?.name ?? this.tableNames()[0];
    const t = tableName ? quoteIdent(tableName) : "my_table";
    const firstCol = area?.info.columns.find((c) => c.kind === "text")?.name;
    const sampleSql = firstCol
      ? `SELECT ${quoteIdent(firstCol)}, count(*) AS rows\nFROM ${t}\nGROUP BY 1\nORDER BY rows DESC`
      : `SELECT *\nFROM ${t}\nLIMIT 100`;
    const ws = new SqlWorkspace({
      rpc: this.rpc,
      workbookId: this.meta.id,
      user: this.sqlUser,
      sheetCopyRows: this.sheetCopyRows,
      sampleSql,
      openTable: async (name) => { await this.openMade(name); },
      openSheet: async (copy) => {
        await this.openMade(copy.sheet.index);
        this.reportCopy(copy, "the query result");
      },
      download: (href) => {
        const a = el("a", { href, download: "" });
        document.body.append(a);
        a.click();
        a.remove();
      },
      closed: () => { if (this.sql === ws) this.sql = null; },
      dock: (panel, onClose) => dockPanel(this.mainEl, panel, "SQL", onClose, { collapsible: true }),
      gridView: () => {
        const area = this.table();
        if (!area) return null;
        const { view, row_count, total_rows } = area.info;
        const spec = { ...view, hidden: [...new Set([...view.hidden, ...area.presentation.hidden])] };
        return spec.filters.length || spec.sort.length || spec.hidden.length ? { spec, rows: row_count, total: total_rows } : null;
      },
    });
    this.sql = ws;
    ws.open();
    if (queryId) void ws.openQuery(queryId);
  }

  // ------------------------------------------------------ materialized tables

  /** Banner over a table that was made from a query: when, whether stale, Refresh. */
  private renderSnapshot(): void {
    const table = this.table()?.name;
    const m = table ? this.materialized.find((x) => x.table === table) : undefined;
    if (!m) {
      this.snapshotEl.hidden = true;
      this.snapshotEl.replaceChildren();
      return;
    }
    const changed = m.sources.filter((s) => s.current_rev === undefined || s.current_rev === null || s.current_rev !== s.data_rev);
    const describe = (s: { table: string; current_rev?: number }) => (s.current_rev === undefined || s.current_rev === null ? `${s.table} (gone)` : s.table);
    const origin = m.query ? this.queryName(m.query, m.query_version) : "a query";
    this.snapshotEl.hidden = false;
    this.snapshotEl.className = "source-chip snapshot-chip";
    const stale = m.stale ? `Out of date: ${changed.length ? changed.map(describe).join(", ") : "a source"} changed` : "";
    const facts = [ago(m.refreshed_at), stale, m.edited ? "Edited by hand" : ""].filter(Boolean);
    this.snapshotEl.replaceChildren(
      el("span", { class: "source-chip-main", title: [`Snapshot of ${origin}, ${facts.join(", ")}. The rows were worked out once and change only when you refresh.${m.edited ? " Refreshing replaces what was changed by hand." : ""}`, m.sql].join("\n\n") },
        icon(m.stale ? "warning" : "clock", 14), el("strong", {}, `Snapshot of ${origin}`), el("span", {}, ` · ${facts.join(" · ")}`)),
      el("button", { class: "source-chip-refresh", type: "button", "aria-label": "Refresh snapshot", disabled: readOnly(this.role), onclick: () => void this.refreshSnapshot(m) }, icon("refresh", 14), el("span", {}, "Refresh")),
    );
    this.snapshotEl.toggleAttribute("data-stale", m.stale);
  }

  private queryName(id: string, version?: number): string {
    const q = this.savedQueries.find((x) => x.id === id);
    return q ? `“${q.name}”${version ? ` v${version}` : ""}` : "a saved query";
  }

  /** Coalesce bursts of edit events into one reload. */
  private matPending = false;
  private reloadMaterializedSoon(): void {
    if (this.matPending) return;
    this.matPending = true;
    this.later(() => { this.matPending = false; this.loadMaterialized(); }, 150);
  }

  private async loadMaterialized(): Promise<void> {
    try {
      const [m, q] = await Promise.all([this.rpc.call("materialized"), this.rpc.call("saved_queries").catch(() => this.savedQueries)]);
      this.materialized = m;
      this.savedQueries = q;
    } catch {
      return;
    }
    if (this.disposed) return;
    this.renderSnapshot();
    this.renderTabs();
  }

  private async refreshSnapshot(m: MaterializedTable): Promise<void> {
    if (m.edited && !(await confirmDialog(`Refresh “${m.table}”?`,
      "This table was changed by hand since it was computed. Refreshing re-runs its query and replaces every row, including those changes.",
      "Refresh and replace"))) return;
    this.busy(`Refreshing ${m.table}…`);
    try {
      const out = await this.rpc.request("refresh_materialized", { table: m.table },
        { onProgress: (pct) => this.busy(`Refreshing ${m.table}… ${Math.round(pct)}%`) });
      toast(`${out.table} is up to date with its sources`, "success");
    } catch (e) {
      toast(`${m.table} was not refreshed: ${(e as Error).message}`, "error", 8000);
    } finally {
      this.busy(null);
      await this.loadMaterialized();
    }
  }

  private async renameWorkbook(): Promise<void> {
    const v = await formDialog("Rename workbook", [{ name: "name", label: "Name", value: this.meta.name }], "Rename",
      (x) => refusal(async () => { this.meta = await api.rename(this.meta.id, x.name); }));
    if (!v) return;
    this.titleEl.textContent = this.meta.name;
    document.title = `${this.meta.name} · Alephgrid`;
  }

  // ----------------------------------------------------------- import/demo

  /** The one door for data: files, databases, a query or pasted rows. `fresh`: the workbook was
   *  made for this, so without data there is nothing to stay for. */
  private getData(files?: File[], source?: string, fresh = false): void {
    if (readOnly(this.role)) { this.refuse("You can only view this workbook."); return; }
    let used = !fresh;
    const use = () => { used = true; keepWorkbook(this.meta.id); };
    this.closeGetData = getData({
      workbook: this.meta.id, space: this.meta.space, files, source,
      sql: this.allowSql ? () => { use(); this.sqlPanel(); } : undefined,
      added: (a) => { use(); return this.dataAdded(a); },
      // Opening SQL closes the dialog first: look when that is done.
      closed: () => { this.closeGetData = null; queueMicrotask(() => { if (!used && !this.disposed) this.goHome(); }); },
    });
  }

  private async dataAdded(a: Added): Promise<void> {
    if (this.disposed) return;
    try {
      if ("imported" in a && a.imported.kind === "sheets") {
        const { sheets } = a.imported;
        await (sheets.length ? this.openMade(sheets[0].index) : this.loadItems());
        toast(`${a.from} opened as ${formatCount(sheets.length)} sheet${sheets.length === 1 ? "" : "s"}`, "success");
        return;
      }
      const [name, rows] = "imported" in a ? (a.imported.kind === "table" ? [a.imported.table.name, a.imported.table.row_count] : ["", 0]) : [a.table, a.rows];
      await this.openMade(name);
      toast(`${name}: ${formatCount(rows)} row${rows === 1 ? "" : "s"} added`, "success");
      this.grid.focus();
    } catch (e) { toastError(e); }
  }

  /** Made-up flights as a Table; with `summary`, a small summary of them beside it. */
  private async createDemo(rows = SAMPLE_ROWS, summary = true): Promise<void> {
    if (!this.leaveTyped()) return;
    const making = `Making the sample: ${formatCount(rows)} flights…`, since = this.chosen;
    this.busy(making);
    const started = performance.now();
    try {
      let name = "";
      await this.whileAway({ label: making, why: "the sample was still being made" }, async () => {
        ({ name } = await this.rpc.request("create_demo_table", { rows },
          { onProgress: (pct) => this.busy(`${making} ${Math.round(pct)}%`) }));
        return this.openMade(name, since);
      });
      if (!name) return;
      if (summary) {
        const area = this.model.named(name);
        this.busy("Adding up…");
        if (area) await this.sampleSummary(area);
        toast(`${formatCount(rows)} made-up flights, on this computer. Drop a file anywhere to open your own.`, "info", 8000);
      } else toast(`Made ${formatCount(rows)} rows in ${((performance.now() - started) / 1000).toFixed(1)}s`, "success");
    } catch (e) {
      toastError(e);
    } finally {
      this.busy(null);
    }
  }

  /** What a new person sees first: the table, a small summary of formulas beside it, and a chart
   *  of the summary under that. */
  private async sampleSummary(area: TableArea): Promise<void> {
    // A narrow gap between the table and the summary, before it is written: it stands in its place,
    // in view, while its numbers are worked out.
    await this.resizeLines("columns", area.c1 + 2, 1, 8);
    const made = await this.summarizePanel.beside(area, ["carrier"], [{ aggregate: "count", column: "" }, { aggregate: "average", column: "dep_delay_min" }],
      { title: "Flights by carrier", headings: ["Carrier", "Flights", "Avg delay"] });
    if (!made.chart || this.active?.id !== made.sheet.id) return;
    const data: CellArea = { ...made.chart, columns: 2 };
    // The chart is as wide as the summary: both are in view on a laptop.
    const widths = this.grid.columnWidths();
    const across = widths.slice(made.block.column, made.block.column + made.block.columns).reduce((n, w) => n + w, 0);
    const values = await this.chartValues(data);
    if (this.active?.id !== made.sheet.id) return;
    this.chartsLayer.insert({ data, row: made.block.row + made.block.rows + 1, column: made.block.column, width: Math.max(200, across), height: 240, kind: "bar", title: "Flights by carrier" }, values);
    this.grid.focus();
    this.grid.select({ r: 1, c: area.c0 });
  }

  // ---------------------------------------------------------------- events

  private async onEvent(e: ServerEvent): Promise<void> {
    const a = this.active;
    this.sql?.onEvent(e);
    this.analysis?.onEvent(e);
    this.printing.onEvent(e);
    if (e.event !== "role_changed") this.agents.onEvent(e);
    this.hear(e);
    if ("revision" in e) this.undoLog.refresh();
    if (["cells_changed", "table_changed", "sheet_changed", "calculating"].includes(e.event)) { this.looks.changed(); this.totals.refresh(); this.slicersLayer.refresh(); }
    if (["cells_changed", "table_changed", "sheet_changed"].includes(e.event)) void this.pivots.load();
    switch (e.event) {
      case "cells_changed":
        // Charts of a Table that is on another sheet, or not on one.
        if (!this.model.named(e.table) && this.chartsLayer.list().some((c) => c.source?.table === e.table)) void this.chartsLayer.refresh();
        if (this.sparklines.any) void this.loadSparklines();
        this.auditAgain();
        // Own edits refresh what they touched; order and formulas elsewhere may follow them.
        if (this.model.named(e.table) && (e.origin !== this.rpc.session || !this.model.named(e.table)!.canAppend || this.model.named(e.table)!.writeBack)) await this.refreshSheet(true);
        // A snapshot or one of its sources was edited.
        if (this.materialized.length) this.reloadMaterializedSoon();
        break;
      case "queries_changed":
        // Snapshots and the explorer's saved queries.
        if (this.allowSql) this.loadMaterialized();
        break;
      case "table_changed":
        // Its rows or columns are others now, in any sheet's list.
        await this.refreshSheet(true);
        if (this.model.named(e.table)) await this.loadTableSettings();
        // A snapshot or one of its sources has other rows.
        if (this.materialized.length) this.reloadMaterializedSoon();
        break;
      case "table_view_changed":
        // Someone sorted or filtered: everyone sees the same view.
        if (e.origin !== this.rpc.session) await this.refreshSheet(true);
        break;
      case "sheet_changed":
        if (e.sheet === null) this.calculation.soon(); else this.calculation.changed();
        void this.loadComments();
        this.auditAgain();
        void this.loadLocks();
        if (a && (e.sheet === null || e.sheet === a.index)) void this.loadSheetCharts();
        // Charts that read the cells of another sheet.
        else if (a && this.chartsLayer.list().some((c) => c.data_sheet !== undefined)) void this.chartsLayer.refresh();
        if (a && e.origin !== this.rpc.session && (e.sheet === null || e.sheet === a.index)) {
          await this.refreshSheet();
        }
        break;
      case "calculating":
        this.showCalculating(e.waiting);
        // Late results: the cells shown stay until the new ones are here. Records read them
        // only through formula columns, which announce their own change.
        if (e.changed) this.redrawCells();
        if (e.changed && this.sparklines.any) void this.loadSparklines();
        if (e.changed) this.auditAgain();
        break;
      case "workbook_closed":
        // The server ends the connection next; the reconnect reopens views and refetches,
        // and changes not yet acknowledged are resent. An idle workbook waits for the person, unless
        // a change waits to be sent: that is known when the connection has ended (see `onStatus`).
        if (e.reason === "idle") { this.rpc.pause(); break; }
        this.setStatus("connecting");
        if (e.reason === "shutdown") toast("Alephgrid was stopped. This window reconnects when it runs again; what you see stays.", "info", 8000);
        if (e.reason === "restarting") {
          this.restarting = true;
          toast("This workbook is restarting with a new size; it reconnects by itself.");
        }
        break;
      case "resync":
        // Events were dropped: refresh everything shown.
        await this.resync();
        break;
      case "workbook_deleted":
        this.leaveDeleted();
        break;
      case "access_revoked":
        // Signed out or no longer allowed to see this workbook; the server closed the connection.
        location.assign(withBase(e.reason === "signed_out" ? `/login?next=${encodeURIComponent(appPath())}` : "/"));
        break;
      case "source_refresh":
        this.sourceChip.progress(e);
        // The chip and the list say how it went; new rows arrive with their own event.
        if (e.phase !== "started" && e.phase !== "reading") void this.loadLinked();
        break;
      case "source_changed":
        void this.loadLinked();
        break;
      case "agents_changed":
      case "agent_activity":
      case "changeset_changed":
      case "assistant":
        // The agent panel says it (E4.5).
        break;
      case "role_changed":
        this.role = e.role;
        this.agents.onEvent(e);
        this.updateToolbar();
        this.functions?.setViewOnly(readOnly(e.role));
        toast(readOnly(e.role) ? "You can now only view this workbook." : `Your role in this space is now ${e.role}.`);
        break;
      case "tables_changed":
        await this.loadItems();
        // An import, or changes of an agent that somebody accepted: cells and records can be others too.
        if (e.origin !== this.rpc.session) {
          this.model.cells.refresh();
          for (const t of this.model.tables) t.cache.refresh();
          this.grid.invalidate();
        }
        break;
    }
  }
}
