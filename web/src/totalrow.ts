// The row of totals of the Tables on the open sheet. It stands under the grid, so it stays in
// view at any scroll, with each total under its column. The server adds up the records the
// filter keeps.

import type { Rpc } from "./api";
import { formatCount, isNumericKind } from "./format";
import type { Column, ColumnTotal, Presentation, TotalKind } from "./protocol";
import type { TableArea } from "./sheetmodel";
import { el, showMenu, toastError } from "./ui";

export const TOTAL_NAMES: Record<TotalKind, string> = { sum: "Sum", average: "Average", count: "Count", min: "Min", max: "Max" };
const KINDS: TotalKind[] = ["sum", "average", "count", "min", "max"];

export interface TotalRowHost {
  rpc: Rpc;
  tables(): TableArea[];
  cellBox(r: number, c: number): { x: number; y: number; w: number; h: number };
  bodyOrigin(): { x: number; y: number };
  frozen(): number;
  /** Scroll a column into view. */
  show(c: number): void;
  locked(): boolean;
  save(area: TableArea, patch: Partial<Presentation>): Promise<void>;
  leave(): void;
}

/** What to show under a Table when its row of totals is switched on. */
export function firstTotals(columns: Column[], names: RegExp): Record<string, TotalKind> {
  const last = [...columns].reverse().find((c) => isNumericKind(c.kind) && !names.test(c.name.toLowerCase()));
  return last ? { [last.name]: "sum" } : columns.length ? { [columns[columns.length - 1].name]: "count" } : {};
}

/** A total as its column writes numbers. */
export function totalText(area: TableArea, col: Column, t: ColumnTotal): string {
  if (t.value === null) return "";
  if (t.kind === "count") return formatCount(Number(t.value));
  if (t.kind === "average" && !area.presentation.formats[col.name]) return Number(t.value).toLocaleString("en-US", { maximumFractionDigits: 2 });
  return area.shown(t.value, col);
}

export class TotalRow {
  readonly el = el("div", { class: "totals-row", role: "toolbar", "aria-label": "Totals of the table", hidden: true });
  private label = el("span", { class: "totals-label" }, "Total");
  private cells: { c: number; area: string; column: string; node: HTMLButtonElement; /** The room its word and number need. */ need?: number }[] = [];
  private values = new Map<string, ColumnTotal[]>();
  private shape = "";
  private timer = 0;
  private seq = 0;

  constructor(private host: TotalRowHost) {
    this.el.append(this.label);
    this.el.addEventListener("keydown", (e) => {
      const at = this.cells.findIndex((x) => x.node === document.activeElement), step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
      if (e.key === "Escape") { e.preventDefault(); this.host.leave(); }
      if (at < 0 || !step) return;
      e.preventDefault();
      this.cells[at + step]?.node.focus();
    });
  }

  dispose(): void { clearTimeout(this.timer); }

  private shown(): TableArea[] { return this.host.tables().filter((a) => Object.keys(a.presentation.totals ?? {}).length); }

  /** The data, the filter or the choice of totals changed. */
  refresh(): void {
    this.build();
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.load(), 80);
  }

  private async load(): Promise<void> {
    const turn = ++this.seq;
    for (const a of this.shown()) {
      try {
        const list = await this.host.rpc.call("table_totals", { table: a.name });
        if (turn !== this.seq) return;
        this.values.set(a.name, list);
      } catch { this.values.delete(a.name); }
    }
    if (turn === this.seq) this.fill();
  }

  private build(): void {
    const areas = this.shown(), shape = JSON.stringify(areas.map((a) => [a.name, a.c0, a.info.columns.map((c) => c.name)]));
    this.el.hidden = !areas.length;
    this.el.parentElement?.classList.toggle("has-totals", !!areas.length);
    if (shape !== this.shape) {
      this.shape = shape;
      for (const x of this.cells) x.node.remove();
      this.cells = areas.flatMap((a) => a.info.columns.map((col, i) => {
        const node = el("button", { class: "totals-cell", type: "button", tabindex: "-1", "aria-haspopup": "menu", onclick: () => this.menu(a.name, col.name, node), onfocus: () => { this.reach(node); this.host.show(a.c0 + i); } }) as HTMLButtonElement;
        this.el.append(node);
        return { c: a.c0 + i, area: a.name, column: col.name, node };
      }));
      if (this.cells[0]) this.cells[0].node.tabIndex = 0;
    }
    this.fill();
  }

  /** One stop for Tab; the arrow keys go on from there. */
  private reach(node: HTMLElement): void { for (const x of this.cells) x.node.tabIndex = x.node === node ? 0 : -1; }

  private fill(): void {
    for (const x of this.cells) {
      const area = this.host.tables().find((a) => a.name === x.area), col = area?.info.columns.find((c) => c.name === x.column);
      if (!area || !col) continue;
      const kind = area.presentation.totals?.[x.column], now = this.values.get(x.area)?.find((t) => t.column === x.column && t.kind === kind);
      const text = !kind ? "" : !now ? "…" : totalText(area, col, now);
      x.node.replaceChildren(...(kind ? [el("span", { class: "totals-kind" }, TOTAL_NAMES[kind]), el("span", { class: "totals-value" }, text)] : [el("span", { class: "totals-none", "aria-hidden": "true" }, "Total…")]));
      x.node.setAttribute("aria-label", kind ? `${TOTAL_NAMES[kind]} ${text || "nothing"}, total of ${x.column}` : `Choose a total for ${x.column}`);
      x.node.title = kind ? `${TOTAL_NAMES[kind]} of ${x.column}${area.filtered ? ", of the rows the filter keeps" : ""}: ${text}` : "";
      x.node.disabled = this.host.locked() && !kind;
    }
    for (const x of this.cells) {
      x.node.classList.remove("totals-tight");
      const [kind, value] = [".totals-kind", ".totals-value"].map((s) => x.node.querySelector<HTMLElement>(s)?.scrollWidth ?? 0);
      x.need = value ? kind + value + 24 : 0;
    }
    this.position();
  }

  private menu(table: string, column: string, node: HTMLElement): void {
    const area = this.host.tables().find((a) => a.name === table), col = area?.info.columns.find((c) => c.name === column);
    if (!area || !col || this.host.locked()) return;
    const now = area.presentation.totals?.[column], box = node.getBoundingClientRect();
    const set = (kind: TotalKind | null) => {
      const totals = { ...area.presentation.totals };
      if (kind) totals[column] = kind; else delete totals[column];
      this.host.save(area, { totals }).catch(toastError);
    };
    showMenu([
      { label: "None", checked: !now, action: () => set(null) },
      ...KINDS.map((k) => ({ label: TOTAL_NAMES[k], checked: now === k, disabled: (k === "sum" || k === "average") && !isNumericKind(col.kind) && "Numbers only", action: () => set(k) })),
    ], box.left, box.bottom, { label: `Total of ${column}`, above: box.top });
  }

  /** Follow the grid's scroll and zoom. */
  position(): void {
    if (this.el.hidden) return;
    const from = this.host.bodyOrigin().x, frozen = this.host.frozen(), width = this.el.clientWidth;
    this.label.style.width = `${from}px`;
    for (const x of this.cells) {
      const b = this.host.cellBox(0, x.c), fixed = x.c < frozen;
      const gone = !b.w || b.x > width || (!fixed && b.x + b.w <= from);
      // Off screen they keep their place for the keyboard; only hidden columns have none.
      x.node.style.display = b.w ? "" : "none";
      x.node.style.visibility = "";
      Object.assign(x.node.style, { left: `${b.x}px`, width: `${b.w}px`, zIndex: fixed ? "1" : "0", opacity: gone ? "0" : "" });
      // The word that does not fit goes to the cell before it, when that one has no total.
      const before = this.cells[this.cells.indexOf(x) - 1], room = before?.area === x.area && !before.need && before.node.style.display !== "none";
      const tight = !!x.need && x.need > b.w && room;
      x.node.classList.toggle("totals-tight", tight);
      if (tight) before.node.dataset.next = x.node.querySelector(".totals-kind")!.textContent!;
      else if (before && !before.need) delete before.node.dataset.next;
      if (x.need) delete x.node.dataset.next;
    }
  }
}
