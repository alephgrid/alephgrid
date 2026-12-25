// The Watch panel: cells whose values stay in view while somebody works elsewhere. Which cells
// is kept in this browser, by sheet and address.
import type { Rpc } from "../api";
import { columnLetter } from "../format";
import { icon } from "../icons";
import type { CellArea, SheetInfo } from "../protocol";
import { store, stored } from "../storage";
import { el } from "../ui";
import type { RightPanel } from "./rightpanel";

const ID = "watch";
const MOST = 50;

interface Pin { sheet: number; row: number; column: number }

export interface WatchPanelHost {
  rpc: Rpc;
  right: RightPanel;
  workbook: string;
  /** The selected cells; a text says why they cannot be watched. */
  selected(): { sheet: SheetInfo; area: CellArea } | string;
  sheets(): SheetInfo[];
  go(sheet: number, area: CellArea): Promise<void>;
  focus(): void;
}

export class WatchPanel {
  private body: HTMLElement | null = null;
  private pins: Pin[];
  private last = new Map<string, string>();
  private seq = 0;
  private said = "";

  constructor(private host: WatchPanelHost) {
    try {
      const v: unknown = JSON.parse(stored(this.key) ?? "[]");
      this.pins = (Array.isArray(v) ? v : []).filter((p): p is Pin => [p?.sheet, p?.row, p?.column].every((n) => Number.isInteger(n) && n >= 0)).slice(0, MOST);
    } catch { this.pins = []; }
  }

  private get key(): string { return `alephgrid-watch-${this.host.workbook}`; }

  open(): void {
    const { right } = this.host;
    if (right.openId !== ID) {
      right.open(ID, { title: "Watch cells", onClose: (replaced) => { this.body = null; this.seq++; if (!replaced) this.host.focus(); } }, (body) => {
        this.body = el("div", { class: "side-form" });
        body.append(this.body);
      });
    }
    this.said = "";
    void this.refresh();
  }

  /** Add the selected cells. */
  add(): void {
    const at = this.host.selected();
    this.said = "";
    if (typeof at === "string") this.said = at;
    else {
      const { area, sheet } = at;
      if (area.rows * area.columns > MOST) this.said = `At most ${MOST} cells are watched.`;
      else {
        for (let r = area.row; r < area.row + area.rows; r++) for (let c = area.column; c < area.column + area.columns; c++) {
          if (this.pins.some((p) => p.sheet === sheet.id && p.row === r && p.column === c)) continue;
          if (this.pins.length >= MOST) { this.said = `At most ${MOST} cells are watched.`; continue; }
          this.pins.push({ sheet: sheet.id, row: r, column: c });
        }
      }
      this.save();
    }
    void this.refresh();
  }

  private save(): void { store(this.key, JSON.stringify(this.pins)); }

  /** Values may have changed: read them again. */
  async refresh(): Promise<void> {
    if (!this.body) return;
    const mine = ++this.seq, sheets = new Map(this.host.sheets().map((s) => [s.id, s]));
    const rows = await Promise.all(this.pins.map(async (pin) => {
      const sheet = sheets.get(pin.sheet);
      if (!sheet) return { pin, sheet, value: "", input: "" };
      try {
        const d = await this.host.rpc.call("sheet_cell_detail", { sheet: sheet.index, row: pin.row, column: pin.column });
        return { pin, sheet, value: d.display, input: d.input.startsWith("=") ? d.input : "" };
      } catch { return { pin, sheet, value: "", input: "could not be read" }; }
    }));
    const { body } = this;
    if (mine !== this.seq || !body) return;
    // The list is drawn anew: the focus stays on the same button.
    const held = body.contains(document.activeElement) ? [...body.querySelectorAll("button")].indexOf(document.activeElement as HTMLButtonElement) : -1;
    const list = rows.map(({ pin, sheet, value, input }) => {
      const name = `${sheet ? `${sheet.name}!` : ""}${columnLetter(pin.column)}${pin.row + 1}`, key = `${pin.sheet}:${pin.row}:${pin.column}`;
      const was = this.last.get(key), changed = was !== undefined && was !== value;
      this.last.set(key, value);
      return el("li", {},
        el("button", { class: "side-rule", type: "button", title: "Go to this cell", disabled: !sheet, onclick: () => sheet && void this.host.go(sheet.index, { row: pin.row, column: pin.column, rows: 1, columns: 1 }) },
          el("strong", { class: "watch-value" }, sheet ? value || "empty" : "The sheet is gone", changed ? el("small", {}, `was ${was || "empty"}`) : null), el("span", {}, name, input ? " · " : "", input ? el("span", { class: "mono-line" }, input) : null)),
        el("button", { class: "icon-btn", type: "button", title: "Stop watching", "aria-label": `Stop watching ${name}`, onclick: () => { this.pins = this.pins.filter((p) => p !== pin); this.last.delete(key); this.save(); void this.refresh(); } }, icon("x")));
    });
    body.replaceChildren(
      el("div", { class: "side-actions side-actions-start watch-head" }, el("button", { class: "btn", type: "button", onclick: () => this.add() }, icon("plus"), "Watch the selected cells")),
      ...(this.said ? [el("p", { class: "side-error", role: "alert" }, this.said)] : []),
      list.length ? el("ul", { class: "side-rules" }, ...list) : el("p", { class: "side-note" }, "No cells yet. Select cells and add them: their values stay here while you work on any sheet."),
      el("p", { class: "side-note" }, "Kept in this browser. A watched place stays where it is when rows or columns move."));
    if (held >= 0) { const all = body.querySelectorAll("button"); all[Math.min(held, all.length - 1)]?.focus(); }
  }
}
