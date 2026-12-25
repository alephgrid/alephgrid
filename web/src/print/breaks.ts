// The page-break preview: where pages fall, drawn over the open sheet. Dashed lines are where a
// page is full, solid ones are breaks somebody set. The same layout as the print view, so the
// two agree.

import type { LineAxis } from "../outline";
import type { SheetInfo } from "../protocol";
import { el } from "../ui";
import { PrintSheet, type PrintHost } from "./sheet";

export interface BreaksHost extends PrintHost {
  sheet(): SheetInfo | null;
  /** Where a run of lines is on the grid, in CSS pixels; null off screen. */
  span(axis: LineAxis, start: number, count: number): { from: number; to: number } | null;
  /** A cell's box, not cut to what shows. */
  box(r: number, c: number): { x: number; y: number; w: number; h: number };
  origin(): { x: number; y: number };
  /** Tint the selected cells, or only outline them. */
  tint(on: boolean): void;
  print(): void;
  /** Back to the grid: the preview's own buttons are gone. */
  focus(): void;
}

interface Mark { axis: LineAxis; /** The line at its start, or at its end for the last one. */ line: number; end: boolean; kind: "auto" | "set" | "edge" }

export class PageBreaks {
  readonly el = el("div", { class: "page-breaks", hidden: true });
  on = false;
  private marks: { mark: Mark; node: HTMLElement }[] = [];
  private names: { node: HTMLElement; rows: { from: number; to: number }; columns: { from: number; to: number } }[] = [];
  private paper = el("i", {});
  private shade = el("div", { class: "page-breaks-shade", hidden: true, "aria-hidden": "true" }, this.paper);
  private said = el("span", { role: "status" });
  private legend = el("div", { class: "page-breaks-legend" });
  private seq = 0;
  private wait = 0;
  private shown = -1;

  constructor(private host: BreaksHost, private off: () => void) {
    this.legend.append(this.said, el("span", { class: "page-breaks-key", "aria-hidden": "true" }, el("i", { class: "auto" }), "Automatic break", el("i", { class: "set" }), "Your break"),
      el("button", { class: "btn btn-small", type: "button", onclick: () => this.host.print() }, "Print…"), el("button", { class: "btn btn-small", type: "button", onclick: () => this.off() }, "Close"));
    this.el.append(this.shade, this.legend);
  }

  toggle(on = !this.on): void {
    this.on = on;
    this.el.hidden = !on;
    this.host.tint(!on);
    if (on) void this.refresh(); else { this.seq++; this.clear(); this.shown = -1; }
  }

  /** The sheet or its page setup changed: soon look again. */
  stale(): void {
    if (!this.on) return;
    clearTimeout(this.wait);
    this.wait = window.setTimeout(() => void this.refresh(), 400);
  }
  dispose(): void { clearTimeout(this.wait); this.seq++; this.on = false; }

  private clear(): void { this.shade.hidden = true; for (const x of [...this.marks, ...this.names]) x.node.remove(); this.marks = []; this.names = []; }

  async refresh(): Promise<void> {
    const info = this.host.sheet(), mine = ++this.seq;
    if (!this.on) return;
    if (this.shown !== info?.id) { this.clear(); this.said.textContent = "Reading the sheet…"; }
    this.shown = info?.id ?? -1;
    if (!info) return;
    try {
      const sheet = await PrintSheet.open(this.host, info), { setup } = sheet;
      const run = (r: { start: number; count: number } | null) => (r ? { from: r.start, to: r.start + r.count - 1 } : null);
      await sheet.prepare(setup.area, false, { rows: run(setup.repeat_rows), columns: run(setup.repeat_columns) });
      if (mine !== this.seq) return;
      this.clear();
      const p = sheet.pages(setup, !setup.area);
      if (!p) { this.said.textContent = "This sheet is empty"; return; }
      const firstShown = (axis: LineAxis, line: number) => { const size = axis === "rows" ? (i: number) => sheet.height(i) : (i: number) => sheet.width(i); let i = line; while (!size(i) && i < line + 10_000) i++; return i; };
      for (const axis of ["rows", "columns"] as const) {
        const bands = p[axis], own = setup.fit === "page" || (setup.fit === "width" && axis === "columns") ? [] : setup[axis === "rows" ? "row_breaks" : "column_breaks"];
        bands.forEach((b, i) => this.add({ axis, line: firstShown(axis, b.from), end: false, kind: !i ? "edge" : own.includes(b.from) ? "set" : "auto" }));
        let last = bands[bands.length - 1].to;
        while (last > 0 && !(axis === "rows" ? sheet.height(last) : sheet.width(last))) last--;
        this.add({ axis, line: last, end: true, kind: "edge" });
      }
      p.pages.forEach((at, i) => {
        // A name for each page would be too many nodes on a very long sheet.
        if (i >= 2_000) return;
        const node = el("span", { class: "page-breaks-name" }, `Page ${i + 1}`);
        this.names.push({ node, rows: p.rows[at.row], columns: p.columns[at.column] });
        this.el.append(node);
      });
      this.said.textContent = `${p.pages.length.toLocaleString("en-US")} page${p.pages.length === 1 ? "" : "s"} at ${Math.round(p.scale * 100)}%`;
      this.place();
    } catch (e) { if (mine === this.seq) { this.clear(); this.said.textContent = (e as Error).message; } }
  }

  private add(mark: Mark): void {
    const node = el("i", { class: `page-break ${mark.axis} ${mark.kind}`, "aria-hidden": "true" });
    this.marks.push({ mark, node });
    this.el.append(node);
  }

  /** Follow the grid, after it drew. */
  place(): void {
    if (!this.on) return;
    if (this.host.sheet()?.id !== this.shown) { void this.refresh(); return; }
    const o = this.host.origin();
    const line = (axis: LineAxis, i: number, end: boolean) => { const b = axis === "rows" ? this.host.box(i, 0) : this.host.box(0, i); return axis === "rows" ? b.y + (end ? b.h : 0) : b.x + (end ? b.w : 0); };
    // Null when that edge of the line does not show: off screen, or under the frozen ones.
    const at = (axis: LineAxis, i: number, end: boolean): number | null => {
      const s = this.host.span(axis, i, 1), p = line(axis, i, end);
      return s && Math.abs((end ? s.to : s.from) - p) < 1 ? p : null;
    };
    const edge = { rows: { from: line("rows", this.firstOf("rows"), false), to: line("rows", this.lastOf("rows"), true) }, columns: { from: line("columns", this.firstOf("columns"), false), to: line("columns", this.lastOf("columns"), true) } };
    for (const { mark, node } of this.marks) {
      const p = at(mark.axis, mark.line, mark.end);
      node.hidden = p === null;
      if (p === null) continue;
      const cross = mark.axis === "rows" ? "columns" : "rows", from = Math.max(edge[cross].from, cross === "columns" ? o.x : o.y), to = edge[cross].to;
      if (mark.axis === "rows") Object.assign(node.style, { top: `${p - 1}px`, left: `${from}px`, width: `${Math.max(0, to - from)}px` });
      else Object.assign(node.style, { left: `${p - 1}px`, top: `${from}px`, height: `${Math.max(0, to - from)}px` });
    }
    this.shade.hidden = !this.marks.length;
    Object.assign(this.shade.style, { left: `${o.x}px`, top: `${o.y}px` });
    Object.assign(this.paper.style, { left: `${edge.columns.from - o.x}px`, top: `${edge.rows.from - o.y}px`, width: `${Math.max(0, edge.columns.to - edge.columns.from)}px`, height: `${Math.max(0, edge.rows.to - edge.rows.from)}px` });
    // In the middle of what shows of the page.
    const wide = this.el.clientWidth, high = this.el.clientHeight;
    for (const n of this.names) {
      const x0 = Math.max(o.x, line("columns", n.columns.from, false)), x1 = Math.min(wide, line("columns", n.columns.to, true));
      const y0 = Math.max(o.y, line("rows", n.rows.from, false)), y1 = Math.min(high, line("rows", n.rows.to, true));
      n.node.hidden = x1 - x0 < 60 || y1 - y0 < 48;
      if (!n.node.hidden) { n.node.style.left = `${(x0 + x1) / 2}px`; n.node.style.top = `${(y0 + y1) / 2}px`; }
    }
  }
  private firstOf(axis: LineAxis): number { return this.marks.find((m) => m.mark.axis === axis)?.mark.line ?? 0; }
  private lastOf(axis: LineAxis): number { return this.marks.find((m) => m.mark.axis === axis && m.mark.end)?.mark.line ?? 0; }
}
