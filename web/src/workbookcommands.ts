import { TOTALS, type Total } from "./autosum";
import { isMac, type Command } from "./commands";

export type DataTool = "table" | "scenarios" | "solver" | "forecast" | "subtotals" | "consolidate" | "filter" | "flash";

/** What the workbook commands act on; the workbook screen supplies these. */
export interface WorkbookActions {
  connectAgent(): void;
  /** Why no agent can be connected, or null. */
  noConnect(): string | null;
  /** Why a command for ordinary cells cannot run on the selection, or null. */
  cellsOnly(what: string): string | null;
  /** Why the selection cannot be filled down, or null. */
  noFillDown(): string | null;
  allowSql(): boolean;
  undo(): void; redo(): void;
  copy(): void; cut(): void; pasteSpecial(): void; pasteValues(): void;
  /** AutoSum of the selection. */
  sum(total: Total): void;
  /** Insert or delete cells, asking which way the others go. */
  shiftCells(what: "insert" | "delete"): void;
  /** Today's date or the time now in the active cell. */
  now(what: "date" | "time"): void;
  sort(): void; toggleFilter(): void; refreshAll(): void;
  /** One line or several in the formula bar. */
  formulaBar(): void;
  fill(direction: "down" | "right"): void;
  selectAll(): void; selectEntire(what: "rows" | "columns"): void;
  goTo(): void; names(): void | Promise<void>; formulaHelp(): void; functions(): void; sql(): void;
  /** The chat with the built-in assistant, and its key and model. */
  ask(): void;
  askSettings(): void;
  noAsk(): string | null;
  /** The agent panel, or the steps to connect an agent while there is none. */
  agent(): void;
  /** Why it cannot open, or null. */
  noAgent(): string | null;
  palette(): void; shortcuts(): void; history(): void; compute(): void;
  /** Tie-out checks and period locks of the workbook; left out when they are hidden. */
  controls?(): void;
  /** Bring in a file, a database table or pasted rows. */
  getData(): void;
  /** Linked tables: read from a database, warehouse, Salesforce or spreadsheet, refreshed, written back (track E). */
  sources(): void;
  find(replace: boolean): void;
  /** Toggle bold, italic or underline on the selected cells. */
  toggleStyle(key: "b" | "i" | "u"): void;
  /** The Format cells dialog, the gallery of cell styles, and what the sheet shows around its cells. */
  formatCells(): void;
  cellStyles(): void;
  shows(what: "gridlines" | "headings"): void;
  /** An action of the open sheet, by its menu's name. */
  sheet(what: string): void;
  /** Whether the workbook shows at least `n` sheets. */
  hasSheets(n: number): boolean;
  noUnprotect(): string | null;
  /** What cells may hold, or how they are coloured. */
  rules(tab: "values" | "colors" | "locks"): void;
  /** Something about the Table the selection is in, or making one of the selected cells. */
  table(what: "fromCells" | "toCells" | "totals" | "banded" | "slicer"): void;
  /** Why there is no Table to act on, or null. */
  noTable(): string | null;
  size(what: "rows" | "columns" | "fit"): void;
  lines(axis: "rows" | "columns", hidden: boolean): void;
  cleanUp(what: "repeats" | "split"): void;
  trace(): void;
  view(what: "zoom" | "full" | "split" | "unsplit" | "r1c1" | "window" | "beside"): void;
  calculate(what: "now" | "sheet" | "options" | "links"): void;
  /** Why the workbook cannot be calculated by hand, or null. */
  noCalculate(): string | null;
  audit(what: "evaluate" | "checks" | "marks" | "watch" | "special"): void;
  link(): void;
  goalSeek(): void;
  /** A tool of the Data menu for ordinary cells. */
  dataTool(what: DataTool): void;
  picture(inCell: boolean): void;
  shape(): void;
  textBox(): void;
  insertIcon(): void;
  symbol(): void;
  checkboxes(on: boolean): void;
  /** Ring the values that are not allowed, or take the rings off. */
  circles(on: boolean): void;
  sparkline(): void;
  note(): void;
  formulas(): void;
  /** Group or ungroup the selected lines. */
  group(on: boolean, axis?: "rows" | "columns"): void;
  /** Fold or show the group at the active cell. */
  fold(collapsed: boolean): void;
  /** Protection of the open sheet, or of the workbook's sheets. */
  protect(what: "sheet" | "off" | "workbook"): void;
  versions(what: "save" | "list"): void;
  templates(what: "new" | "save"): void;
  tips(): void;
  /** Start the guided tour from its first step. */
  tour?(): void;
}

/** What people call these commands in other spreadsheets and in daily speech. Only search uses it;
 *  the names shown are the labels below. */
const WORDS: Record<string, string> = {
  "edit.undo": "take back, revert",
  "edit.redo": "repeat, do again",
  "edit.copy": "clipboard, duplicate cells",
  "edit.cut": "move cells, clipboard",
  "edit.pasteValues": "paste without formatting, paste text only, paste plain",
  "edit.pasteSpecial": "transpose, paste formulas, paste formats, swap rows and columns, paste column widths",
  "edit.fillDown": "copy down, autofill, drag down",
  "edit.fillRight": "copy right, autofill",
  "edit.insertCells": "add cells, shift cells right, shift cells down",
  "edit.deleteCells": "remove cells, shift cells left, shift cells up",
  "edit.date": "today, current date, timestamp",
  "edit.time": "now, current time, timestamp",
  "edit.find": "search, look for, locate",
  "edit.replace": "search and replace, substitute, change all",
  "select.rows": "entire row",
  "select.columns": "entire column",
  "format.bold": "strong, heavy, text style",
  "format.italic": "slanted, text style",
  "format.underline": "text style",
  "format.cells": "number format, alignment, font, border, fill, custom format, decimals, currency, date format, background color, text color, rotate text, shrink to fit",
  "format.styles": "heading style, good bad neutral, theme styles",
  "format.rules": "color rules, highlight cells, color scale, heat map, heatmap, data bars, icon sets, duplicate values, top values",
  "view.gridlines": "grid lines, hide lines, show lines",
  "view.headings": "headers, row numbers, column letters",
  "table.fromCells": "make table, create table, banded rows",
  "table.totals": "totals row, sum row",
  "table.banded": "striped rows, zebra stripes, alternating colors",
  "table.toCells": "remove table, unlink table, table to cells, normal range",
  "insert.slicer": "filter buttons, filter panel",
  "sheet.locks": "protect cells, protect range, unlock, read only, freeze cells against changes",
  "sheet.protect": "lock sheet, password, read only, hide formulas",
  "sheet.unprotect": "unlock sheet, remove password",
  "app.protect": "lock workbook, unprotect workbook, protect structure, password",
  "app.saveVersion": "snapshot, backup, checkpoint, save a copy, save",
  "app.versions": "version history, restore, go back, earlier copy, backup",
  "app.template": "templates, start from a template",
  "app.saveTemplate": "templates, reuse",
  "view.formulas": "display formulas, see formulas",
  "insert.link": "hyperlink, url, web address, link to sheet",
  "insert.sparkline": "mini chart, small chart, trend line in a cell, win loss",
  "formulas.sum": "total, add up, sum, sigma",
  "formulas.average": "mean",
  "formulas.count": "how many",
  "formulas.counta": "how many filled cells",
  "formulas.max": "largest, highest, maximum",
  "formulas.min": "smallest, lowest, minimum",
  "view.formulaBar": "formula bar, taller, several lines",
  "data.sort": "order, a to z, z to a, ascending, descending, sort range, custom sort, sort by color, sort by several columns, sort by several levels",
  "data.toggleFilter": "autofilter, turn filter on or off, remove filter",
  "data.refreshAll": "update, reload data, recalculate pivot",
  "data.goal": "what if, seek a result, back solve, break even",
  "data.table": "what if, sensitivity table, one variable, two variables",
  "data.scenarios": "what if, scenario manager, best case, worst case",
  "data.solver": "what if, optimize, optimise, maximize, minimize, constraints, linear programming",
  "data.forecast": "what if, predict, projection, trend, exponential smoothing",
  "data.subtotals": "group totals, outline",
  "data.consolidate": "combine sheets, merge data, roll up",
  "data.advancedFilter": "criteria range, unique records, extract",
  "data.flash": "pattern fill, extract text, autofill, fill by example",
  "insert.picture": "image, photo, logo, png, jpg",
  "insert.cellpicture": "image in cell, photo",
  "insert.shape": "arrow, line, rectangle, circle, callout, drawing",
  "insert.textbox": "label, caption, text field",
  "insert.icon": "pictogram, clip art",
  "insert.symbol": "special characters, greek letters, currency sign, accent, emoji, degree sign",
  "insert.checkbox": "tick box, check box, to do list, checkmark",
  "insert.nocheckbox": "delete tick boxes, check box",
  "data.circle": "circle invalid data, find wrong values, validation errors",
  "data.uncircle": "remove validation circles",
  "insert.note": "annotation, remark, cell note, old comment",
  "view.trace": "precedents, dependents, trace arrows, references, audit formula, where used",
  "view.zoomSelection": "fit selection",
  "view.full": "fullscreen, present, hide toolbars, maximize",
  "view.split": "split screen, split panes, divide window",
  "view.unsplit": "unsplit, remove panes",
  "view.r1c1": "reference style, column numbers",
  "view.window": "second window, open again, another tab",
  "view.beside": "compare sheets, two sheets, arrange windows",
  "calc.now": "recalculate, f9, refresh formulas",
  "calc.sheet": "recalculate sheet, f9",
  "calc.options": "manual calculation, automatic calculation, iterative calculation, circular reference, precision",
  "calc.links": "external links, linked workbooks, edit links, break links",
  "view.evaluate": "step through, debug formula, formula auditing",
  "view.checks": "error checking, find errors, inconsistent formula, formula auditing, wrong formulas",
  "view.marks": "error checking, green triangles, background checking",
  "view.watch": "watch window, monitor cells, keep in view",
  "nav.special": "select blanks, select formulas, find errors, constants, visible cells only, empty cells",
  "data.repeats": "dedupe, deduplicate, unique values, delete duplicates, repeated rows",
  "data.split": "delimiter, separate, split column, comma separated, text import",
  "data.rules": "dropdown, drop-down list, drop down, allowed values, restrict, limit entries, list, validate, pick list, input message",
  "format.rowHeight": "taller, resize row",
  "format.columnWidth": "wider, resize column",
  "format.fitColumn": "autofit, auto fit, resize column to text",
  "format.group": "outline, collapse, fold",
  "format.ungroup": "remove outline",
  "format.fold": "collapse group, hide details",
  "format.unfold": "expand group, show details",
  "format.unhideRows": "show hidden rows, unhide",
  "format.unhideColumns": "show hidden columns, unhide",
  "sheet.rename": "tab name, name sheet",
  "sheet.duplicate": "copy sheet, copy tab",
  "sheet.moveLeft": "reorder sheets, move tab",
  "sheet.moveRight": "reorder sheets, move tab",
  "sheet.color": "tab colour, color sheet",
  "sheet.hide": "hide tab",
  "sheet.unhide": "show sheet, hidden sheets, unhide tab",
  "sheet.delete": "remove sheet, delete tab",
  "nav.goTo": "jump to, go to cell, f5",
  "names.manage": "name manager, define name, names, defined names, name a range",
  "functions.manage": "user defined function, lambda, udf, python function, macro, script",
  "help.formulas": "insert function, function list, formula help, formulas, examples, syntax",
  "app.history": "audit log, who changed, activity, edits, track changes, log",
  "app.compute": "memory, performance, size, speed, cpu",
  "app.controls": "tie out, period lock, close the month",
  "app.getData": "import, upload, open file, csv, xlsx, parquet, database, connect, load",
  "app.sources": "data sources, connections, queries, refresh, database",
  "agent.connect": "ai, mcp, bot, robot, agent key",
  "app.ask": "ai, chat, help me, question",
  "app.askSettings": "ai, api key, model",
  "app.agent": "ai, mcp, bot, changes by agents",
  "app.sql": "query, database, select, duckdb",
  "app.commands": "search commands, actions",
  "help.tips": "hints, getting started",
  "help.shortcuts": "hotkeys, keys, keyboard",
  "help.tour": "tutorial, guide, getting started, onboarding",
};

/** Every workbook command with its keys. Grid keys without `run` are handled by the grid;
 *  editor keys by the cell editor and formula bar. See docs/KEYBOARD.md. */
export function workbookCommands(a: WorkbookActions): Command[] {
  const cellsOnly = (what: string) => () => a.cellsOnly(what);
  const plain = (id: string, label: string, group: string, run: () => void, unavailable?: () => string | null): Command =>
    ({ id, label, group, shortcuts: [], contexts: ["grid"], run, ...(unavailable ? { unavailable } : {}) });
  const oneSheet = (n: number) => () => (a.hasSheets(n) ? null : n > 1 ? "The workbook has one sheet" : "Open a sheet first");
  const list: Command[] = [
    { id: "edit.undo", label: "Undo", group: "Edit", shortcuts: [{ key: "z", mod: true }], contexts: ["grid"], run: () => a.undo() },
    { id: "edit.redo", label: "Redo", group: "Edit", shortcuts: [{ key: "z", mod: true, shift: true }, { key: "y", mod: true }], contexts: ["grid"], run: () => a.redo() },
    { id: "edit.copy", label: "Copy", group: "Edit", shortcuts: [{ key: "c", mod: true }], contexts: ["grid"], run: () => a.copy() },
    { id: "edit.cut", label: "Cut", group: "Edit", shortcuts: [{ key: "x", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Cut"), run: () => a.cut() },
    { id: "edit.paste", label: "Paste", group: "Edit", shortcuts: [{ key: "v", mod: true }], contexts: ["grid"],
      note: "Uses the system clipboard. Cells copied in this workbook keep their formulas and formats" },
    { id: "edit.pasteValues", label: "Paste values", group: "Edit", shortcuts: [{ key: "v", mod: true, shift: true }], contexts: ["grid"], unavailable: cellsOnly("Paste values"), run: () => a.pasteValues(),
      note: "No formulas and no formats" },
    { id: "edit.pasteSpecial", label: "Paste special…", group: "Edit", shortcuts: [{ key: "v", mod: true, alt: true }], contexts: ["grid"], unavailable: cellsOnly("Paste special"), run: () => a.pasteSpecial() },
    { id: "edit.fillDown", label: "Fill down", group: "Edit", shortcuts: [{ key: "d", mod: true }], contexts: ["grid"], unavailable: () => a.noFillDown(), run: () => a.fill("down"),
      note: "Replaces the browser's bookmark shortcut while the grid has focus" },
    { id: "edit.fillRight", label: "Fill right", group: "Edit", shortcuts: [{ key: "r", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Fill right"), run: () => a.fill("right"),
      note: "Replaces the browser's reload shortcut while the grid has focus" },
    { id: "edit.insertCells", label: "Insert cells…", group: "Edit", shortcuts: [{ key: "=", mod: true, shift: true }], contexts: ["grid"], run: () => a.shiftCells("insert"),
      note: "Replaces the browser's zoom shortcut while the grid has focus. Whole rows or columns are inserted at once" },
    { id: "edit.deleteCells", label: "Delete cells…", group: "Edit", shortcuts: [{ key: "-", mod: true }], contexts: ["grid"], run: () => a.shiftCells("delete"),
      note: "Replaces the browser's zoom shortcut while the grid has focus. Whole rows or columns are deleted at once" },
    { id: "edit.date", label: "Insert today's date", group: "Edit", shortcuts: [{ key: ";", mod: true }], contexts: ["grid"], run: () => void a.now("date") },
    { id: "edit.time", label: "Insert the time now", group: "Edit", shortcuts: [{ key: ";", mod: true, shift: true }], contexts: ["grid"], run: () => void a.now("time") },
    { id: "edit.start", label: "Edit cell", group: "Edit", shortcuts: [{ key: "F2" }, { key: "Enter" }], contexts: ["grid"] },
    { id: "edit.clear", label: "Clear contents", group: "Edit", shortcuts: [{ key: "Delete" }, { key: "Backspace" }], contexts: ["grid"] },
    { id: "select.all", label: "Select all", group: "Select", shortcuts: [{ key: "a", mod: true }], contexts: ["grid"], run: () => a.selectAll() },
    { id: "select.rows", label: "Select whole rows", group: "Select", shortcuts: [{ key: " ", shift: true }], contexts: ["grid"], run: () => a.selectEntire("rows") },
    { id: "select.columns", label: "Select whole columns", group: "Select", shortcuts: [{ key: " ", ctrl: true }], contexts: ["grid"], run: () => a.selectEntire("columns"),
      note: isMac() ? "macOS switches input sources with Ctrl+Space by default; use the command palette if the key does nothing" : undefined },
    { id: "format.bold", label: "Bold", group: "Format", shortcuts: [{ key: "b", mod: true }], contexts: ["grid"], run: () => a.toggleStyle("b") },
    { id: "format.italic", label: "Italic", group: "Format", shortcuts: [{ key: "i", mod: true }], contexts: ["grid"], run: () => a.toggleStyle("i") },
    { id: "format.underline", label: "Underline", group: "Format", shortcuts: [{ key: "u", mod: true }], contexts: ["grid"], run: () => a.toggleStyle("u") },
    { id: "format.cells", label: "Format cells…", group: "Format", shortcuts: [{ key: "1", mod: true }], contexts: ["grid"], run: () => a.formatCells() },
    plain("format.styles", "Cell styles…", "Format", () => a.cellStyles(), cellsOnly("Cell styles")),
    plain("view.gridlines", "Gridlines", "View", () => a.shows("gridlines"), oneSheet(1)),
    plain("view.headings", "Row and column headings", "View", () => a.shows("headings"), oneSheet(1)),
    plain("format.rules", "Conditional formatting…", "Format", () => a.rules("colors")),
    { id: "table.fromCells", label: "Format as table…", group: "Table", shortcuts: [{ key: "t", ctrl: true }, { key: "t", mod: true, alt: true }], contexts: ["grid"], run: () => a.table("fromCells"), unavailable: cellsOnly("Format as table"),
      note: isMac() ? "⌘T stays the browser's new tab" : "Browsers keep Ctrl+T for a new tab: use Ctrl+Alt+T there" },
    plain("table.totals", "Total row", "Table", () => a.table("totals"), () => a.noTable()),
    plain("table.banded", "Banded rows", "Table", () => a.table("banded"), () => a.noTable()),
    plain("table.toCells", "Convert to range…", "Table", () => a.table("toCells"), () => a.noTable()),
    plain("insert.slicer", "Slicer…", "Insert", () => a.table("slicer"), () => a.noTable()),
    plain("sheet.locks", "Lock cells…", "Sheet", () => a.rules("locks"), oneSheet(1)),
    plain("sheet.protect", "Protect sheet…", "Sheet", () => a.protect("sheet"), oneSheet(1)),
    plain("sheet.unprotect", "Unprotect sheet", "Sheet", () => a.protect("off"), () => oneSheet(1)() ?? a.noUnprotect()),
    plain("app.protect", "Protect workbook…", "Workbook", () => a.protect("workbook")),
    plain("app.saveVersion", "Save a version…", "Workbook", () => a.versions("save")),
    plain("app.versions", "Versions", "Workbook", () => a.versions("list")),
    plain("app.template", "New from template…", "Workbook", () => a.templates("new")),
    plain("app.saveTemplate", "Save as template…", "Workbook", () => a.templates("save")),
    { id: "view.formulas", label: "Show formulas", group: "View", shortcuts: [{ key: "`", ctrl: true }], contexts: ["grid"], run: () => a.formulas() },
    { id: "insert.link", label: "Link…", group: "Insert", shortcuts: [{ key: "k", mod: true }], contexts: ["grid"], run: () => a.link() },
    plain("insert.sparkline", "Sparklines…", "Insert", () => a.sparkline()),
    { id: "formulas.sum", label: "AutoSum", group: "Formulas", shortcuts: [{ key: "=", alt: true }], contexts: ["grid"], run: () => a.sum("SUM") },
    ...TOTALS.filter((t) => t.total !== "SUM").map((t) => plain(`formulas.${t.total.toLowerCase()}`, `AutoSum: ${t.label.toLowerCase()}`, "Formulas", () => a.sum(t.total))),
    { id: "view.formulaBar", label: "Expand the formula bar", group: "View", shortcuts: [{ key: "u", mod: true, shift: true }], contexts: ["grid"], run: () => a.formulaBar() },
    { id: "data.sort", label: "Sort…", group: "Data", shortcuts: [], contexts: ["grid"], run: () => a.sort() },
    { id: "data.toggleFilter", label: "Filter", group: "Data", shortcuts: [{ key: "l", mod: true, shift: true }], contexts: ["grid"], run: () => a.toggleFilter() },
    plain("data.refreshAll", "Refresh all", "Data", () => a.refreshAll()),
    plain("data.goal", "Goal seek…", "Data", () => a.goalSeek()),
    plain("data.table", "Data table…", "Data", () => a.dataTool("table"), oneSheet(1)),
    plain("data.scenarios", "Scenarios…", "Data", () => a.dataTool("scenarios"), oneSheet(1)),
    plain("data.solver", "Solver…", "Data", () => a.dataTool("solver"), oneSheet(1)),
    plain("data.forecast", "Forecast sheet…", "Data", () => a.dataTool("forecast"), oneSheet(1)),
    plain("data.subtotals", "Subtotals…", "Data", () => a.dataTool("subtotals"), cellsOnly("Subtotals")),
    plain("data.consolidate", "Consolidate…", "Data", () => a.dataTool("consolidate"), oneSheet(1)),
    plain("data.advancedFilter", "Advanced filter…", "Data", () => a.dataTool("filter"), cellsOnly("The advanced filter")),
    { id: "data.flash", label: "Flash fill", group: "Data", shortcuts: [{ key: "e", ctrl: true }], contexts: ["grid"], run: () => a.dataTool("flash"), unavailable: cellsOnly("Flash fill"),
      note: "Fills the column by the pattern of what is typed in it. Shows the result first" },
    plain("insert.picture", "Picture over the cells…", "Insert", () => a.picture(false)),
    plain("insert.cellpicture", "Picture in the cell…", "Insert", () => a.picture(true)),
    plain("insert.shape", "Shape…", "Insert", () => a.shape(), oneSheet(1)),
    plain("insert.textbox", "Text box", "Insert", () => a.textBox(), oneSheet(1)),
    plain("insert.icon", "Icon…", "Insert", () => a.insertIcon(), oneSheet(1)),
    plain("insert.symbol", "Symbol…", "Insert", () => a.symbol(), oneSheet(1)),
    plain("insert.checkbox", "Checkbox", "Insert", () => a.checkboxes(true), cellsOnly("A checkbox")),
    plain("insert.nocheckbox", "Remove checkboxes", "Insert", () => a.checkboxes(false), cellsOnly("A checkbox")),
    plain("data.circle", "Circle values that are not allowed", "Data", () => a.circles(true), oneSheet(1)),
    plain("data.uncircle", "Clear circles", "Data", () => a.circles(false), oneSheet(1)),
    plain("insert.note", "Note…", "Insert", () => a.note()),
    plain("view.trace", "Trace cells", "Formulas", () => a.trace()),
    plain("view.zoomSelection", "Zoom to selection", "View", () => a.view("zoom"), oneSheet(1)),
    plain("view.full", "Full screen", "View", () => a.view("full"), oneSheet(1)),
    plain("view.split", "Split into four panes", "View", () => a.view("split"), oneSheet(1)),
    plain("view.unsplit", "Remove split", "View", () => a.view("unsplit"), oneSheet(1)),
    plain("view.r1c1", "R1C1 references", "Formulas", () => a.view("r1c1"), oneSheet(1)),
    plain("view.window", "New window", "View", () => a.view("window")),
    plain("view.beside", "View side by side", "View", () => a.view("beside")),
    { id: "calc.now", label: "Calculate now", group: "Formulas", shortcuts: [{ key: "F9" }], contexts: ["grid"], run: () => a.calculate("now"), unavailable: () => a.noCalculate() },
    { id: "calc.sheet", label: "Calculate sheet", group: "Formulas", shortcuts: [{ key: "F9", shift: true }], contexts: ["grid"], run: () => a.calculate("sheet"), unavailable: () => a.noCalculate() },
    plain("calc.options", "Calculation options…", "Formulas", () => a.calculate("options"), oneSheet(1)),
    plain("calc.links", "Links to other workbooks…", "Formulas", () => a.calculate("links"), oneSheet(1)),
    plain("view.evaluate", "Evaluate formula", "Formulas", () => a.audit("evaluate"), oneSheet(1)),
    plain("view.checks", "Possible mistakes", "Formulas", () => a.audit("checks"), oneSheet(1)),
    plain("view.marks", "Mark possible mistakes", "Formulas", () => a.audit("marks"), oneSheet(1)),
    plain("view.watch", "Watch cells", "Formulas", () => a.audit("watch"), oneSheet(1)),
    plain("nav.special", "Go to special…", "Navigate", () => a.audit("special"), oneSheet(1)),
    plain("data.repeats", "Remove duplicates…", "Data", () => a.cleanUp("repeats")),
    plain("data.split", "Split text to columns…", "Data", () => a.cleanUp("split")),
    plain("data.rules", "Data validation…", "Data", () => a.rules("values")),
    plain("format.rowHeight", "Row height…", "Format", () => a.size("rows")),
    plain("format.columnWidth", "Column width…", "Format", () => a.size("columns")),
    plain("format.fitColumn", "Fit column width", "Format", () => a.size("fit")),
    { id: "format.group", label: "Group rows or columns", group: "Format", shortcuts: [{ key: "ArrowRight", alt: true, shift: true }], contexts: ["grid"], run: () => a.group(true) },
    { id: "format.ungroup", label: "Ungroup rows or columns", group: "Format", shortcuts: [{ key: "ArrowLeft", alt: true, shift: true }], contexts: ["grid"], run: () => a.group(false) },
    { id: "format.fold", label: "Fold group", group: "Format", shortcuts: [{ key: "ArrowUp", alt: true, shift: true }], contexts: ["grid"], run: () => a.fold(true) },
    { id: "format.unfold", label: "Show group", group: "Format", shortcuts: [{ key: "ArrowDown", alt: true, shift: true }], contexts: ["grid"], run: () => a.fold(false) },
    plain("format.hideRows", "Hide rows", "Format", () => a.lines("rows", true)),
    plain("format.unhideRows", "Unhide rows", "Format", () => a.lines("rows", false)),
    plain("format.hideColumns", "Hide columns", "Format", () => a.lines("columns", true)),
    plain("format.unhideColumns", "Unhide columns", "Format", () => a.lines("columns", false)),
    plain("sheet.rename", "Rename sheet…", "Sheet", () => a.sheet("Rename sheet…"), oneSheet(1)),
    plain("sheet.duplicate", "Duplicate sheet", "Sheet", () => a.sheet("Duplicate sheet"), oneSheet(1)),
    plain("sheet.moveLeft", "Move sheet left", "Sheet", () => a.sheet("Move sheet left"), oneSheet(2)),
    plain("sheet.moveRight", "Move sheet right", "Sheet", () => a.sheet("Move sheet right"), oneSheet(2)),
    plain("sheet.color", "Tab color…", "Sheet", () => a.sheet("Tab color…"), oneSheet(1)),
    plain("sheet.hide", "Hide sheet", "Sheet", () => a.sheet("Hide sheet"), oneSheet(2)),
    plain("sheet.unhide", "Unhide sheet…", "Sheet", () => a.sheet("Unhide sheet…"), oneSheet(1)),
    plain("sheet.delete", "Delete sheet…", "Sheet", () => a.sheet("Delete sheet…"), oneSheet(1)),
    { id: "edit.find", label: "Find…", group: "Edit", shortcuts: [{ key: "f", mod: true }], contexts: ["grid"], run: () => a.find(false),
      note: "Searches every row of a table on the server, not only what is on screen" },
    { id: "edit.replace", label: "Find and replace…", group: "Edit", shortcuts: [{ key: "h", mod: true }, { key: "h", mod: true, shift: true }], contexts: ["grid"], run: () => a.find(true),
      note: isMac() ? "macOS keeps ⌘H for hiding the browser; use ⇧⌘H" : undefined },
    { id: "nav.goTo", label: "Go to…", group: "Navigate", shortcuts: [{ key: "g", mod: true }], contexts: ["grid"], run: () => a.goTo() },
    { id: "names.manage", label: "Named ranges…", group: "Formulas", shortcuts: [], contexts: ["grid"], run: () => a.names() },
    { id: "functions.manage", label: "Custom functions", group: "Formulas", shortcuts: [], contexts: ["grid"], run: () => a.functions() },
    { id: "help.formulas", label: "Function help", group: "Formulas", shortcuts: [{ key: "F3", shift: true }], contexts: ["grid"], run: () => a.formulaHelp() },
    { id: "app.history", label: "Change history", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.history() },
    { id: "app.compute", label: "Compute and size…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.compute() },
    ...(a.controls ? [{ id: "app.controls", label: "Checks and locks…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.controls?.() } satisfies Command] : []),
    { id: "app.getData", label: "Get data…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.getData() },
    { id: "app.sources", label: "Connected tables", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.sources() },
    plain("agent.connect", "Connect agent…", "Workbook", () => a.connectAgent(), () => a.noConnect()),
    plain("app.ask", "Ask the assistant", "Workbook", () => a.ask(), () => a.noAsk()),
    plain("app.askSettings", "Assistant key and model…", "Workbook", () => a.askSettings(), () => a.noAsk()),
    plain("app.agent", "Agent panel", "Workbook", () => a.agent(), () => a.noAgent()),
    { id: "app.sql", label: "SQL workspace", group: "Workbook", shortcuts: [], contexts: ["grid"], unavailable: () => a.allowSql() ? null : "SQL is turned off on this server", run: () => a.sql() },
    { id: "app.commands", label: "Command palette", group: "Help", shortcuts: [{ key: "k", mod: true, shift: true }], contexts: ["grid"], run: () => a.palette() },
    plain("help.tips", "Tips for this workbook", "Help", () => a.tips()),
    { id: "help.shortcuts", label: "Keyboard shortcuts", group: "Help", shortcuts: [{ key: "/", mod: true }], contexts: ["grid"], run: () => a.shortcuts() },
    ...(a.tour ? [{ id: "help.tour", label: "Take the tour", group: "Help", shortcuts: [], contexts: ["grid"], run: () => a.tour?.() } satisfies Command] : []),
    { id: "editor.commit", label: "Save the edit and move down", group: "Editing", shortcuts: [{ key: "Enter" }], contexts: ["editor"] },
    { id: "editor.break", label: "Line break in the text", group: "Editing", shortcuts: [{ key: "Enter", alt: true }], contexts: ["editor"] },
    { id: "editor.commitRight", label: "Save the edit and move right", group: "Editing", shortcuts: [{ key: "Tab" }], contexts: ["editor"], note: "Accepts a function suggestion first when one is shown" },
    { id: "editor.cancel", label: "Discard the edit", group: "Editing", shortcuts: [{ key: "Escape" }], contexts: ["editor"] },
    { id: "editor.anchor", label: "Cycle $ anchors of a reference", group: "Editing", shortcuts: [{ key: "F4" }], contexts: ["editor"] },
    { id: "editor.point", label: "Arrows pick cells, or move the caret", group: "Editing", shortcuts: [{ key: "F2" }], contexts: ["editor"],
      note: "While arrows pick cells, Shift extends the range" },
  ];
  return list.map((c) => (WORDS[c.id] ? { ...c, words: WORDS[c.id] } : c));
}
