import { isMac, type Command } from "./commands";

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
  copy(): void; cut(): void; pasteSpecial(): void;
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
  /** An action of the open sheet, by its menu's name. */
  sheet(what: string): void;
  /** Whether the workbook shows at least `n` sheets. */
  hasSheets(n: number): boolean;
  /** What cells may hold, or how they are coloured. */
  rules(tab: "values" | "colors" | "locks"): void;
  size(what: "rows" | "columns" | "fit"): void;
  lines(axis: "rows" | "columns", hidden: boolean): void;
  cleanUp(what: "repeats" | "split"): void;
  trace(): void;
  link(): void;
  goalSeek(): void;
  picture(inCell: boolean): void;
  sparkline(): void;
  note(): void;
  formulas(): void;
  /** Group or ungroup the selected lines. */
  group(on: boolean, axis?: "rows" | "columns"): void;
  /** Fold or show the group at the active cell. */
  fold(collapsed: boolean): void;
  tips(): void;
  /** Start the guided tour from its first step. */
  tour?(): void;
}

/** Every workbook command with its keys. Grid keys without `run` are handled by the grid;
 *  editor keys by the cell editor and formula bar. See docs/KEYBOARD.md. */
export function workbookCommands(a: WorkbookActions): Command[] {
  const cellsOnly = (what: string) => () => a.cellsOnly(what);
  const plain = (id: string, label: string, group: string, run: () => void, unavailable?: () => string | null): Command =>
    ({ id, label, group, shortcuts: [], contexts: ["grid"], run, ...(unavailable ? { unavailable } : {}) });
  const oneSheet = (n: number) => () => (a.hasSheets(n) ? null : n > 1 ? "The workbook has one sheet" : "Open a sheet first");
  return [
    { id: "edit.undo", label: "Undo", group: "Edit", shortcuts: [{ key: "z", mod: true }], contexts: ["grid"], run: () => a.undo() },
    { id: "edit.redo", label: "Redo", group: "Edit", shortcuts: [{ key: "z", mod: true, shift: true }, { key: "y", mod: true }], contexts: ["grid"], run: () => a.redo() },
    { id: "edit.copy", label: "Copy", group: "Edit", shortcuts: [{ key: "c", mod: true }], contexts: ["grid"], run: () => a.copy() },
    { id: "edit.cut", label: "Cut", group: "Edit", shortcuts: [{ key: "x", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Cut"), run: () => a.cut() },
    { id: "edit.paste", label: "Paste", group: "Edit", shortcuts: [{ key: "v", mod: true }], contexts: ["grid"],
      note: "Uses the system clipboard. Cells copied in this workbook keep their formulas and formats" },
    { id: "edit.pasteSpecial", label: "Paste special…", group: "Edit", shortcuts: [{ key: "v", mod: true, shift: true }], contexts: ["grid"], unavailable: cellsOnly("Paste special"), run: () => a.pasteSpecial() },
    { id: "edit.fillDown", label: "Fill down", group: "Edit", shortcuts: [{ key: "d", mod: true }], contexts: ["grid"], unavailable: () => a.noFillDown(), run: () => a.fill("down"),
      note: "Replaces the browser's bookmark shortcut while the grid has focus" },
    { id: "edit.fillRight", label: "Fill right", group: "Edit", shortcuts: [{ key: "r", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Fill right"), run: () => a.fill("right"),
      note: "Replaces the browser's reload shortcut while the grid has focus" },
    { id: "edit.start", label: "Edit cell", group: "Edit", shortcuts: [{ key: "F2" }, { key: "Enter" }], contexts: ["grid"] },
    { id: "edit.clear", label: "Clear cells", group: "Edit", shortcuts: [{ key: "Delete" }, { key: "Backspace" }], contexts: ["grid"] },
    { id: "select.all", label: "Select all", group: "Select", shortcuts: [{ key: "a", mod: true }], contexts: ["grid"], run: () => a.selectAll() },
    { id: "select.rows", label: "Select whole rows", group: "Select", shortcuts: [{ key: " ", shift: true }], contexts: ["grid"], run: () => a.selectEntire("rows") },
    { id: "select.columns", label: "Select whole columns", group: "Select", shortcuts: [{ key: " ", ctrl: true }], contexts: ["grid"], run: () => a.selectEntire("columns"),
      note: isMac() ? "macOS switches input sources with Ctrl+Space by default; use the command palette if the key does nothing" : undefined },
    { id: "format.bold", label: "Bold", group: "Format", shortcuts: [{ key: "b", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Bold, italic and underline"), run: () => a.toggleStyle("b") },
    { id: "format.italic", label: "Italic", group: "Format", shortcuts: [{ key: "i", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Bold, italic and underline"), run: () => a.toggleStyle("i") },
    { id: "format.underline", label: "Underline", group: "Format", shortcuts: [{ key: "u", mod: true }], contexts: ["grid"], unavailable: cellsOnly("Bold, italic and underline"), run: () => a.toggleStyle("u") },
    plain("format.rules", "Color rules…", "Format", () => a.rules("colors"), cellsOnly("A color rule")),
    plain("sheet.locks", "Lock cells…", "Sheet", () => a.rules("locks"), oneSheet(1)),
    { id: "view.formulas", label: "Show formulas", group: "View", shortcuts: [{ key: "`", ctrl: true }], contexts: ["grid"], run: () => a.formulas() },
    { id: "insert.link", label: "Link…", group: "Insert", shortcuts: [{ key: "k", mod: true, shift: true }], contexts: ["grid"], run: () => a.link() },
    plain("insert.sparkline", "Sparklines…", "Insert", () => a.sparkline()),
    plain("data.goal", "Goal seek…", "Data", () => a.goalSeek()),
    plain("insert.picture", "Picture over the cells…", "Insert", () => a.picture(false)),
    plain("insert.cellpicture", "Picture in the cell…", "Insert", () => a.picture(true)),
    plain("insert.note", "Note on the cell…", "Insert", () => a.note()),
    plain("view.trace", "Trace cells", "View", () => a.trace()),
    plain("data.repeats", "Remove duplicates…", "Data", () => a.cleanUp("repeats")),
    plain("data.split", "Split text to columns…", "Data", () => a.cleanUp("split")),
    plain("data.rules", "Allowed values…", "Data", () => a.rules("values")),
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
    { id: "functions.manage", label: "Custom functions…", group: "Formulas", shortcuts: [], contexts: ["grid"], run: () => a.functions() },
    { id: "help.formulas", label: "Formula help", group: "Formulas", shortcuts: [{ key: "F3", shift: true }], contexts: ["grid"], run: () => a.formulaHelp() },
    { id: "app.history", label: "Change history…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.history() },
    { id: "app.compute", label: "Compute and size…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.compute() },
    ...(a.controls ? [{ id: "app.controls", label: "Checks and locks…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.controls?.() } satisfies Command] : []),
    { id: "app.getData", label: "Get data…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.getData() },
    { id: "app.sources", label: "Connected tables…", group: "Workbook", shortcuts: [], contexts: ["grid"], run: () => a.sources() },
    plain("agent.connect", "Connect agent…", "Workbook", () => a.connectAgent(), () => a.noConnect()),
    plain("app.ask", "Ask the assistant", "Workbook", () => a.ask(), () => a.noAsk()),
    plain("app.askSettings", "Assistant key and model…", "Workbook", () => a.askSettings(), () => a.noAsk()),
    plain("app.agent", "Agent panel", "Workbook", () => a.agent(), () => a.noAgent()),
    { id: "app.sql", label: "Open SQL workspace", group: "Workbook", shortcuts: [], contexts: ["grid"], unavailable: () => a.allowSql() ? null : "SQL is turned off on this server", run: () => a.sql() },
    { id: "app.commands", label: "Command palette", group: "Help", shortcuts: [{ key: "k", mod: true }], contexts: ["grid"], run: () => a.palette() },
    plain("help.tips", "Tips for this workbook", "Help", () => a.tips()),
    { id: "help.shortcuts", label: "Keyboard shortcuts", group: "Help", shortcuts: [{ key: "/", mod: true }], contexts: ["grid"], run: () => a.shortcuts() },
    ...(a.tour ? [{ id: "help.tour", label: "Take the tour", group: "Help", shortcuts: [], contexts: ["grid"], run: () => a.tour?.() } satisfies Command] : []),
    { id: "editor.commit", label: "Save the edit and move down", group: "Editing", shortcuts: [{ key: "Enter" }], contexts: ["editor"] },
    { id: "editor.commitRight", label: "Save the edit and move right", group: "Editing", shortcuts: [{ key: "Tab" }], contexts: ["editor"], note: "Accepts a function suggestion first when one is shown" },
    { id: "editor.cancel", label: "Discard the edit", group: "Editing", shortcuts: [{ key: "Escape" }], contexts: ["editor"] },
    { id: "editor.anchor", label: "Cycle $ anchors of a reference", group: "Editing", shortcuts: [{ key: "F4" }], contexts: ["editor"] },
  ];
}
