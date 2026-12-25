// What the workbook window offers for printing: the print view, the print area, page breaks and
// their preview. The window keeps one of these and asks it for menu items.

import { MAX_SHEET_ROWS } from "../cache";
import type { Command } from "../commands";
import { columnLetter } from "../format";
import type { Range } from "../grid";
import type { CellArea, PageSetup } from "../protocol";
import type { ServerEvent } from "../types";
import { VIEW_ONLY } from "../roles";
import { areaOf } from "../sheetarea";
import { areaText } from "../shell/rulespanel";
import { toast, toastError, type MenuItem, type ToastAction } from "../ui";
import { PageBreaks, type BreaksHost } from "./breaks";
import { defaultSetup } from "./pages";
import { PrintView } from "./view";

const MAX_COLUMNS = 16_384;

interface ToolsHost extends Omit<BreaksHost, "print"> {
  workbook(): string;
  viewer(): boolean;
  selection(): Range;
  entire(): "rows" | "columns" | null;
  /** The Undo of a message about the change just made. */
  back(): ToastAction;
}

export class PrintTools {
  readonly breaks: PageBreaks;
  private view: PrintView | null = null;
  /** The page setup of the open sheet, for the menus. */
  private setup: PageSetup = defaultSetup();
  private known: number | null = null;
  private wait = 0;

  constructor(private host: ToolsHost) {
    this.breaks = new PageBreaks({ ...host, print: () => this.open() }, () => { this.breaks.toggle(false); host.focus(); });
    document.addEventListener("keydown", this.key);
  }

  dispose(): void { document.removeEventListener("keydown", this.key); clearTimeout(this.wait); this.breaks.dispose(); this.view?.close(); }

  /** The browser's own Print would print this window: the key opens the print view wherever the focus is. */
  private readonly key = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.key.toLowerCase() !== "p" || !(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
    e.preventDefault();
    if (!document.querySelector("[aria-modal=true], .backdrop")) this.open();
  };

  open(): void {
    const sheet = this.host.sheet();
    if (!sheet) { toast("Open a sheet first"); return; }
    if (this.view) return;
    const s = this.host.selection();
    this.view = new PrintView({
      host: this.host, workbook: this.host.workbook(), sheet, viewer: this.host.viewer(),
      selection: s.r0 === s.r1 && s.c0 === s.c1 ? null : this.selected(),
      saved: (setup) => { this.setup = setup; this.breaks.stale(); },
      closed: () => { this.view = null; },
    });
    void this.view.open();
  }

  /** After each frame of the grid. */
  place(): void {
    const id = this.host.sheet()?.id ?? null;
    if (id !== this.known) { this.known = id; this.setup = defaultSetup(); void this.load(); }
    this.breaks.place();
  }

  onEvent(e: ServerEvent): void {
    if (!/^(sheet|cells|table|tables|resync|calculating)/.test(e.event)) return;
    this.breaks.stale();
    if (e.event !== "sheet_changed" && e.event !== "resync") return;
    clearTimeout(this.wait);
    this.wait = window.setTimeout(() => void this.load(), 200);
  }

  private async load(): Promise<void> {
    const sheet = this.host.sheet();
    if (!sheet) return;
    try { const setup = await this.host.rpc.call("sheet_page_setup", { sheet: sheet.index }); if (this.host.sheet()?.id === sheet.id) this.setup = setup; } catch { /* the menus offer what they knew */ }
  }

  /** The selection; whole rows and columns stay whole. */
  private selected(): CellArea {
    const a = areaOf(this.host.selection()), whole = this.host.entire();
    return whole === "columns" ? { ...a, row: 0, rows: MAX_SHEET_ROWS } : whole === "rows" ? { ...a, column: 0, columns: MAX_COLUMNS } : a;
  }

  /** Change the page setup of the open sheet, from what the server has now. */
  private async change(next: (s: PageSetup) => Partial<PageSetup>, said: string): Promise<void> {
    const sheet = this.host.sheet();
    if (!sheet || this.host.viewer()) return;
    try {
      const now = await this.host.rpc.call("sheet_page_setup", { sheet: sheet.index }), setup = { ...now, ...next(now) };
      await this.host.rpc.call("set_sheet_page_setup", { sheet: sheet.index, setup });
      if (this.host.sheet()?.id === sheet.id) this.setup = setup;
      this.breaks.stale();
      toast(said, "success", 5000, this.host.back());
    } catch (e) { toastError(e); }
  }

  setArea(): Promise<void> { const area = this.selected(); return this.change(() => ({ area }), `Print area set to ${areaText(area)}`); }
  clearArea(): Promise<void> { return this.change(() => ({ area: null }), "Print area cleared"); }

  /** Add the page break before the selected line, or take it out when it is there. */
  private toggleBreak(axis: "rows" | "columns"): Promise<void> {
    const key = axis === "rows" ? "row_breaks" as const : "column_breaks" as const, s = this.host.selection(), line = axis === "rows" ? s.r0 : s.c0;
    const there = this.setup[key].includes(line), name = axis === "rows" ? `row ${line + 1}` : `column ${columnLetter(line)}`;
    return this.change((now) => ({ [key]: there ? now[key].filter((b) => b !== line) : [...new Set([...now[key], line])].sort((a, b) => a - b) }), there ? `Page break before ${name} removed` : `Page break added before ${name}`);
  }

  private get off(): string | false { return !this.host.sheet() && "Open a sheet first"; }
  private get fixed(): string | false { return this.off || (this.host.viewer() && VIEW_ONLY); }

  fileItems(): MenuItem[] {
    return [
      { label: "Print…", hint: "⌘P", disabled: this.off, action: () => this.open() },
      { label: this.host.sheet() ? `Set print area to ${areaText(this.selected())}` : "Set print area", disabled: this.fixed, action: () => void this.setArea() },
      { label: "Clear print area", hint: this.setup.area ? areaText(this.setup.area) : undefined, disabled: this.fixed || (!this.setup.area && "No print area is set"), action: () => void this.clearArea() },
    ];
  }

  /** The page break before the selected row or column, for one axis or both. */
  breakItems(...axes: ("rows" | "columns")[]): MenuItem[] {
    const s = this.host.sheet() ? this.host.selection() : { r0: 0, c0: 0 };
    return axes.map((axis) => {
      const line = axis === "rows" ? s.r0 : s.c0, there = this.setup[axis === "rows" ? "row_breaks" : "column_breaks"].includes(line);
      return { label: `${there ? "Remove page break" : "Page break"} ${axis === "rows" ? `above row ${line + 1}` : `left of column ${columnLetter(line)}`}`,
        disabled: this.fixed || (!line && (axis === "rows" ? "The first row starts a page" : "The first column starts a page")), action: () => void this.toggleBreak(axis) };
    });
  }

  viewItem(): MenuItem { return { label: "Page-break preview", toggle: true, checked: this.breaks.on, disabled: this.off, action: () => this.breaks.toggle() }; }

  commands(): Command[] {
    const need = (why: () => string | false) => () => why() || null;
    const plain = (id: string, label: string, group: string, run: () => void, why: () => string | false, words = ""): Command => ({ id, label, group, words, shortcuts: [], contexts: ["grid"], run, unavailable: need(why) });
    return [
      { id: "file.print", label: "Print…", group: "Workbook", words: "print preview, pdf, paper, page setup, margins, header, footer, landscape, portrait, orientation", shortcuts: [{ key: "p", mod: true }], contexts: ["grid"], run: () => this.open(), unavailable: need(() => this.off), note: "Opens the print view in place of the browser's own Print" },
      plain("print.setArea", "Set print area", "Sheet", () => void this.setArea(), () => this.fixed, "print range, print selection only"),
      plain("print.clearArea", "Clear print area", "Sheet", () => void this.clearArea(), () => this.fixed || (!this.setup.area && "No print area is set")),
      plain("print.breakRow", "Page break above the row", "Sheet", () => void this.toggleBreak("rows"), () => this.fixed || (!this.host.selection().r0 && "The first row starts a page"), "insert page break, remove page break, new page"),
      plain("print.breakColumn", "Page break left of the column", "Sheet", () => void this.toggleBreak("columns"), () => this.fixed || (!this.host.selection().c0 && "The first column starts a page"), "insert page break, remove page break, new page"),
      plain("print.breaks", "Page-break preview", "View", () => this.breaks.toggle(), () => this.off, "show pages, page layout, where pages end"),
    ];
  }
}
