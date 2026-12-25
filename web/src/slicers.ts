// Slicers on the open sheet: panels with the values of one column of a Table. What is picked is
// the Table's own filter on that column, so everyone sees it. They stand in their own layer over
// the cells, which follows the grid's scroll and zoom, as pictures do.

import type { Rpc } from "./api";
import { formatCount } from "./format";
import { icon } from "./icons";
import type { ColumnValues, Filter, SheetSlicer, SheetTableInfo, SlicerPlace, ViewSpec } from "./protocol";
import { el, toastError } from "./ui";

const LIMIT = 200;
const WIDTH = [120, 1200], HEIGHT = [96, 2000];
const EDGES = ["e", "se", "s"] as const;
const clamp = (n: number, [low, high]: number[]) => Math.min(Math.max(Math.round(n), low), high);

export interface SlicersHost {
  rpc: Rpc;
  cellBox(r: number, c: number): { x: number; y: number; w: number; h: number };
  zoom(): number;
  bodyOrigin(): { x: number; y: number };
  cellAt(clientX: number, clientY: number): { r: number; c: number } | null;
  locked(): boolean;
  wheel(e: WheelEvent): void;
  leave(): void;
  /** A Table of any sheet, as it is now. */
  table(name: string): SheetTableInfo | undefined;
  /** How a value of its column is written. */
  shown(table: string, column: string, value: string): string;
  filter(table: string, view: Pick<ViewSpec, "sort" | "filters">): Promise<void>;
}

interface Node { box: HTMLElement; list: HTMLElement; note: HTMLElement; clear: HTMLButtonElement; several: HTMLButtonElement; values: ColumnValues | null; asked: string; many: boolean }

export class SlicersLayer {
  readonly el = el("div", { class: "sheet-images sheet-slicers" });
  private slicers: SheetSlicer[] = [];
  private nodes = new Map<string, Node>();
  private sheet = 0;
  private seq = 0;
  private dragging = false;
  private wanted: string | null = null;
  private picking: Promise<void> = Promise.resolve();

  constructor(private host: SlicersHost) {
    this.el.addEventListener("wheel", (e) => {
      // Its own list scrolls first.
      const list = (e.target as Element).closest<HTMLElement>(".slicer-list");
      if (list && list.scrollHeight > list.clientHeight) return;
      e.preventDefault();
      this.host.wheel(e);
    }, { passive: false });
  }

  clear(): void { this.seq++; this.show([]); }

  async load(sheet: number): Promise<void> {
    const mine = ++this.seq;
    try {
      const list = await this.host.rpc.call("sheet_slicers", { sheet });
      if (mine !== this.seq || this.dragging) return;
      this.sheet = sheet;
      this.show(list);
    } catch { /* they stay as they were */ }
  }

  private show(list: SheetSlicer[]): void {
    const same = (a: SheetSlicer, b: SheetSlicer) => a.slicer === b.slicer && a.table === b.table && a.column === b.column;
    for (const old of this.slicers) if (!list.some((s) => same(s, old))) { this.nodes.get(old.slicer)?.box.remove(); this.nodes.delete(old.slicer); }
    this.slicers = list;
    for (const s of list) if (!this.nodes.has(s.slicer)) this.build(s);
    this.position();
    this.refresh();
    const made = this.wanted && this.nodes.get(this.wanted);
    if (made) { this.wanted = null; made.box.focus({ preventScroll: true }); }
  }

  private of(id: string): SheetSlicer | undefined { return this.slicers.find((s) => s.slicer === id); }

  private build(s: SheetSlicer): void {
    const id = s.slicer, locked = this.host.locked();
    const title = s.column.startsWith("_rf_gone_") ? "Column deleted" : s.column;
    const several = el("button", { class: "sheet-chart-edit", type: "button", "aria-pressed": "false", title: "Choose more than one value", disabled: locked, onclick: () => { n.many = !n.many; several.setAttribute("aria-pressed", String(n.many)); } }, "Multi-select") as HTMLButtonElement;
    const clear = el("button", { class: "sheet-chart-edit", type: "button", title: "Clear filter", "aria-label": `Clear the filter on ${title}`, onclick: () => void this.pick(id, null) }, "Clear filter") as HTMLButtonElement;
    const drop = locked ? null : el("button", { class: "icon-btn", type: "button", title: "Delete slicer", "aria-label": `Delete the slicer for ${title}`, onclick: () => void this.remove(id) }, icon("trash"));
    const list = el("div", { class: "slicer-list", role: "group", "aria-label": `Values of ${title}` }), note = el("p", { class: "slicer-note", "aria-live": "polite" });
    const head = el("div", { class: "slicer-head" }, el("strong", { title: `${title} of ${s.table}` }, title), drop);
    const box = el("section", { class: "slicer", tabindex: "0", "aria-label": `Slicer: ${title} of ${s.table}` }, head, el("div", { class: "slicer-tools" }, several, clear), list, note, ...(locked ? [] : EDGES.map((e) => el("span", { class: `sheet-chart-handle at-${e}`, "data-edge": e, "aria-hidden": "true" }))));
    const n: Node = { box, list, note, clear, several, values: null, asked: "", many: false };
    this.nodes.set(id, n);
    this.el.append(box);
    list.addEventListener("keydown", (e) => {
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      if (!step) return;
      const all = [...list.querySelectorAll<HTMLElement>("button")];
      e.preventDefault(); e.stopPropagation();
      all[all.indexOf(document.activeElement as HTMLElement) + step]?.focus();
    });
    box.addEventListener("keydown", (e) => this.key(e, id));
    box.addEventListener("pointerdown", (e) => {
      const t = e.target as HTMLElement;
      if (e.button !== 0 || locked || t.closest("button") || (!t.dataset.edge && !t.closest(".slicer-head"))) return;
      e.preventDefault();
      box.focus({ preventScroll: true });
      this.drag(e, id, t.dataset.edge ?? "");
    });
  }

  /** The data or a filter changed: list the values again. */
  refresh(): void { for (const s of this.slicers) void this.read(s); }

  private async read(s: SheetSlicer): Promise<void> {
    const n = this.nodes.get(s.slicer), t = this.host.table(s.table);
    if (!n) return;
    if (!t || !t.columns.some((c) => c.name === s.column)) {
      n.list.replaceChildren(); n.clear.hidden = n.several.hidden = true;
      n.note.textContent = t ? "This column is no longer in the table." : `The table ${s.table} is gone, or on a hidden sheet.`;
      return;
    }
    n.clear.hidden = n.several.hidden = false;
    // The values that the other filters leave.
    const others = t.view.filters.filter((f) => f.column !== s.column), key = JSON.stringify([others, t.view_rev, t.total_rows]);
    if (n.values) this.draw(s, n, t);
    n.asked = key;
    try {
      const out = await this.host.rpc.call("column_values", { spec: { ...t.view, table: s.table, sort: [], hidden: [], filters: others }, column: s.column, limit: LIMIT });
      if (n.asked !== key) return;
      n.values = out;
      this.draw(s, n, this.host.table(s.table) ?? t);
    } catch (e) { n.note.textContent = (e as Error).message; }
  }

  private picked(t: SheetTableInfo, column: string): { keys: Set<string | null> | null; other: boolean } {
    const mine = t.view.filters.filter((f) => f.column === column), list = mine.find((f) => f.op === "in");
    return { keys: list ? new Set((list.value as unknown as (string | null)[]).map((v) => (v === null ? null : String(v)))) : null, other: mine.some((f) => f.op !== "in") };
  }

  private draw(s: SheetSlicer, n: Node, t: SheetTableInfo): void {
    const { keys, other } = this.picked(t, s.column), values = n.values!;
    const at = [...n.list.querySelectorAll("button")].indexOf(document.activeElement as HTMLButtonElement), scroll = n.list.scrollTop;
    // A value that is picked and no longer occurs can still be let go.
    const gone = keys ? [...keys].filter((k) => !values.values.some((v) => v.value === k)) : [];
    const row = (value: string | null, count: number) => {
      const on = keys ? keys.has(value) : false, text = value === null ? "(Empty)" : value === "" ? "(Blank text)" : this.host.shown(s.table, s.column, value);
      return el("button", { class: "slicer-value", type: "button", "aria-pressed": String(on), disabled: this.host.locked(), title: text, onclick: (e: MouseEvent) => void this.pick(s.slicer, value, n.many || e.metaKey || e.ctrlKey || e.shiftKey) },
        el("span", { class: "slicer-tick", "aria-hidden": "true" }, on ? icon("check", 12) : null), el("span", { class: "slicer-text" }, text), el("span", { class: "slicer-count" }, formatCount(count)));
    };
    n.list.replaceChildren(...values.values.map((v) => row(v.value, v.count)), ...gone.map((k) => row(k, 0)));
    n.list.scrollTop = scroll;
    if (at >= 0) n.list.querySelectorAll<HTMLElement>("button")[at]?.focus({ preventScroll: true });
    n.clear.disabled = this.host.locked() || (!keys && !other);
    n.note.textContent = [other ? "A condition filters this column too." : "", values.truncated ? `${formatCount(values.values.length)} of ${formatCount(values.distinct)} values. The column's own filter finds the others.` : ""].filter(Boolean).join(" ");
  }

  /** Show only `value`, or add it to and take it from what is picked; null alone clears. */
  private pick(id: string, value: string | null, several?: boolean): Promise<void> {
    // One after the other: a second click works on what the first one left.
    return this.picking = this.picking.then(() => this.pickNow(id, value, several));
  }

  private async pickNow(id: string, value: string | null, several?: boolean): Promise<void> {
    const s = this.of(id), t = s && this.host.table(s.table);
    if (!s || !t || this.host.locked()) return;
    const now = this.picked(t, s.column).keys, rest = t.view.filters.filter((f) => f.column !== s.column);
    let next: (string | null)[] = [];
    if (several !== undefined) {
      if (several) { const set = new Set(now ?? []); if (!set.delete(value)) set.add(value); next = [...set]; }
      else next = now?.size === 1 && now.has(value) ? [] : [value];
    }
    const filters: Filter[] = next.length ? [...rest, { column: s.column, op: "in", value: next as unknown as Filter["value"] }] : rest;
    try { await this.host.filter(s.table, { sort: t.view.sort, filters }); } catch (e) { toastError(e); }
    this.refresh();
  }

  /** Beside the slicers that are there, and as high as its values need, up to eight of them. */
  async add(sheet: number, table: string, column: string, at: { r: number; c: number }): Promise<{ r: number; c: number }> {
    const t = this.host.table(table), z = this.host.zoom();
    const values = t ? await this.host.rpc.call("column_values", { spec: { ...t.view, table, sort: [], hidden: [], filters: [] }, column, limit: 8 }).catch(() => null) : null;
    const height = clamp(32 + 32 + 10 + 26 * Math.max(3, Math.min(8, values?.distinct ?? 8)), HEIGHT);
    const boxes = this.slicers.map((s) => { const b = this.host.cellBox(s.place.row, s.place.column); return { x: b.x, y: b.y, r: b.x + s.place.width * z, b: b.y + s.place.height * z }; });
    // Column by column to the right until nothing lies under it.
    for (let tries = 0; tries < 400; tries++) {
      const b = this.host.cellBox(at.r, at.c);
      if (!boxes.some((x) => b.x < x.r + 8 && x.x < b.x + 200 * z + 8 && b.y < x.b + 8 && x.y < b.y + height * z + 8)) break;
      at = { r: at.r, c: at.c + 1 };
    }
    const made = await this.host.rpc.call("sheet_slicer_add", { sheet, table, column, place: { row: at.r, column: at.c, width: 200, height } });
    this.wanted = made.slicer;
    await this.load(sheet);
    return at;
  }

  /** Follow the grid's scroll and zoom. */
  position(): void {
    if (!this.slicers.length) return;
    const o = this.host.bodyOrigin(), z = this.host.zoom();
    Object.assign(this.el.style, { left: `${o.x}px`, top: `${o.y}px` });
    for (const s of this.slicers) {
      const n = this.nodes.get(s.slicer), b = this.host.cellBox(s.place.row, s.place.column);
      if (n) Object.assign(n.box.style, { left: `${b.x - o.x}px`, top: `${b.y - o.y}px`, width: `${s.place.width}px`, height: `${s.place.height}px`, transform: z === 1 ? "" : `scale(${z})` });
    }
  }

  private change(s: SheetSlicer, patch: Partial<SlicerPlace>): void {
    Object.assign(s.place, patch);
    this.position();
    const { sheet } = this;
    this.host.rpc.call("sheet_slicer_set", { sheet, slicer: s.slicer, place: { ...s.place } }).catch((e) => { toastError(e); void this.load(sheet); });
  }

  private key(e: KeyboardEvent, id: string): void {
    const s = this.of(id), step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[e.key];
    if (e.key === "Escape") { this.host.leave(); e.preventDefault(); e.stopPropagation(); return; }
    // The panel itself has the focus, not something in it.
    if (!s || this.host.locked() || e.target !== this.nodes.get(id)?.box) return;
    if (step && e.shiftKey) this.change(s, { width: clamp(s.place.width + step[1] * 20, WIDTH), height: clamp(s.place.height + step[0] * 20, HEIGHT) });
    else if (step && !e.metaKey && !e.ctrlKey && !e.altKey) this.change(s, { row: Math.max(0, s.place.row + step[0]), column: Math.max(0, s.place.column + step[1]) });
    else if (e.key === "Delete" || e.key === "Backspace") void this.remove(id);
    else return;
    e.preventDefault(); e.stopPropagation();
  }

  private drag(e: PointerEvent, id: string, edge: string): void {
    const s = this.of(id)!, from = { ...s.place }, box = this.nodes.get(id)!.box.getBoundingClientRect(), z = this.host.zoom(), abort = new AbortController(), { signal } = abort;
    let moved = false;
    window.addEventListener("pointermove", (m) => {
      const dx = m.clientX - e.clientX, dy = m.clientY - e.clientY;
      if (!moved && Math.hypot(dx, dy) < 4) return;
      moved = this.dragging = true;
      if (edge) Object.assign(s.place, { ...(edge.includes("e") ? { width: clamp(from.width + dx / z, WIDTH) } : {}), ...(edge.includes("s") ? { height: clamp(from.height + dy / z, HEIGHT) } : {}) });
      else { const at = this.host.cellAt(box.left + dx + 8, box.top + dy + 8); if (at) { s.place.row = at.r; s.place.column = at.c; } }
      this.position();
    }, { signal });
    const end = (keep: boolean) => {
      abort.abort();
      this.dragging = false;
      if (!moved) return;
      if (keep) this.change(s, {}); else { s.place = from; this.position(); }
    };
    window.addEventListener("pointerup", () => end(true), { signal });
    window.addEventListener("pointercancel", () => end(false), { signal });
    window.addEventListener("keydown", (k) => { if (k.key === "Escape") { k.preventDefault(); k.stopPropagation(); end(false); } }, { signal, capture: true });
  }

  private async remove(id: string): Promise<void> {
    const { sheet } = this;
    try { await this.host.rpc.call("sheet_slicer_set", { sheet, slicer: id }); } catch (e) { toastError(e); return; }
    this.host.leave();
    await this.load(sheet);
  }
}
