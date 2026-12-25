// The Trace panel: what a cell reads and what reads it, on every sheet. The cells on the open
// sheet are also outlined in the grid, with arrows in the direction the values go.
import type { Rpc } from "../api";
import { columnLetter, formatCount } from "../format";
import { icon } from "../icons";
import type { CellArea, SheetInfo, SheetTrace, TracePlace } from "../protocol";
import { el } from "../ui";
import { section } from "./chartpanel";
import type { RightPanel } from "./rightpanel";
import { areaText } from "./rulespanel";

const ID = "trace";

export interface Traced { sheet: number; row: number; column: number; trace: SheetTrace }

export interface TracePanelHost {
  rpc: Rpc;
  right: RightPanel;
  /** The active cell. */
  here(): { sheet: SheetInfo; row: number; column: number } | null;
  sheets(): SheetInfo[];
  go(sheet: number, area: CellArea): Promise<void>;
  /** Outline what was found; null when the panel closes. */
  mark(traced: Traced | null): void;
  focus(): void;
}

export class TracePanel {
  private shown: { sheetId: number; row: number; column: number } | null = null;
  private body: HTMLElement | null = null;
  private seq = 0;
  private back: HTMLButtonElement | null = null;

  constructor(private host: TracePanelHost) {}

  /** Trace the active cell; the panel opens when it is not. */
  open(): void {
    const at = this.host.here();
    if (!at) return;
    this.shown = { sheetId: at.sheet.id, row: at.row, column: at.column };
    const { right } = this.host;
    if (right.openId !== ID) {
      right.open(ID, { title: "Trace cells", onClose: () => { this.body = null; this.shown = null; this.seq++; this.host.mark(null); this.host.focus(); } }, (body) => {
        this.body = el("div", { class: "side-form" });
        body.append(this.body);
      });
    }
    void this.refresh();
  }

  /** The active cell changed. */
  moved(): void {
    const at = this.shown, here = this.host.here();
    if (at && this.back) this.back.hidden = !!here && here.sheet.id === at.sheetId && here.row === at.row && here.column === at.column;
  }

  /** The sheet changed, or another one opened: read again. */
  async refresh(): Promise<void> {
    const at = this.shown, body = this.body;
    if (!at || !body) return;
    const sheet = this.host.sheets().find((s) => s.id === at.sheetId), mine = ++this.seq;
    if (!sheet) { body.replaceChildren(el("p", { class: "side-note" }, "The sheet of this cell is gone.")); this.host.mark(null); return; }
    try {
      const trace = await this.host.rpc.call("sheet_trace", { sheet: sheet.index, row: at.row, column: at.column });
      if (mine !== this.seq) return;
      this.host.mark({ sheet: sheet.index, row: at.row, column: at.column, trace });
      const name = `${columnLetter(at.column)}${at.row + 1}`;
      const list = (places: TracePlace[], tables: string[], none: string) => places.length || tables.length ? el("ul", { class: "side-rules" },
        ...places.map((p) => el("li", {}, el("button", { class: "side-rule", type: "button", title: "Go to these cells", onclick: () => void this.host.go(p.sheet, p.area) },
          el("strong", {}, `${p.sheet === sheet.index ? "" : `${this.host.sheets().find((s) => s.index === p.sheet)?.name ?? "Sheet"} · `}${areaText(p.area)}`), el("span", { class: p.text.startsWith("=") ? "mono-line" : "" }, p.text || "empty")))),
        ...tables.map((t) => el("li", {}, el("span", { class: "side-rule" }, el("strong", {}, t), el("span", {}, "Table"))))) : el("p", { class: "side-note" }, none);
      // The way back, once the person has left the traced cell.
      const back = this.back = el("button", { class: "btn", type: "button", onclick: () => void this.host.go(sheet.index, { row: at.row, column: at.column, rows: 1, columns: 1 }) }, icon("arrowLeft"), `Back to ${name}`);
      this.moved();
      const key = (dashed: boolean) => el("i", { class: `trace-key${dashed ? " trace-key-dashed" : ""}`, title: dashed ? "Dashed line in the sheet" : "Solid line in the sheet", role: "img", "aria-label": dashed ? "dashed line" : "solid line" });
      const part = (title: string, dashed: boolean, ...rest: (HTMLElement | null)[]) => { const s = section(title, ...rest); s.querySelector("h3")?.prepend(key(dashed)); return s; };
      body.replaceChildren(
        el("div", { class: "side-actions side-actions-start trace-head" }, back,
          el("button", { class: "btn", type: "button", onclick: () => this.open() }, "Trace the active cell")),
        part("Uses", false, list(trace.reads, trace.reads_tables, `Nothing. ${name} has no formula, or one that uses no cells.`)),
        part("Used by", true, list(trace.read_by, trace.read_by_tables, "No formula uses it."),
          trace.more ? el("p", { class: "side-note" }, `More formulas use it than the ${formatCount(trace.read_by.length)} entries here, or the workbook has too many to look through.`) : null),
        el("p", { class: "side-note" }, "Cells found while a formula runs, as with INDIRECT and OFFSET, are not listed."));
    } catch (e) { if (mine === this.seq) body.replaceChildren(el("p", { class: "side-error", role: "alert" }, (e as Error).message)); }
  }
}
