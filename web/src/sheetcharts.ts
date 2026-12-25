// S.09: charts placed on a sheet. Each chart is an object over the grid, anchored to a cell. It
// reads its data range from the server (first column categories, first row series names), or a
// Table the server groups for it (`source`), and is
// drawn again whenever the sheet changes. A selected chart has a frame with eight handles and a
// small bar of actions; it moves by dragging or with the arrow keys, and the Chart panel edits
// the rest. Every change is saved with the workbook at once; deleting offers Undo.

import { bucketNames, histogramOf, paintChart, stepChart, suggestType, type ChartData, type ChartOptions, type ChartType } from "./charts";
import { boxData, bubbleData, levelData, readKey, readsRecords, turnColumns, type ChartValues, type PlacedChart } from "./chartdata";
import { withLook } from "./chartmenu";
import type { Buckets, ChartSource, SheetChart } from "./protocol";
import { columnLetter } from "./format";
import { icon } from "./icons";
import { el, toast, toastError } from "./ui";
import { selectBox, type Select } from "./shell/dropdown";

type Area = SheetChart["data"];
export type { ChartValues, PlacedChart } from "./chartdata";

/** What the server keeps with a chart, beyond the first set of types and options. */
export interface ChartKeeps {
  /** Histograms, and which series are lines or stand on the right axis. */
  more: boolean;
  /** A histogram of one column alone. */
  single: boolean;
  /** The kinds from waterfall on, trendlines and the other options of `chartstyle.rs`. */
  kinds: boolean;
}

interface ChartsHost {
  /** Top-left of a cell in CSS pixels relative to the grid, and the zoom. */
  cellBox(r: number, c: number): { x: number; y: number };
  zoom(): number;
  /** The body's origin (below the column header, right of the row header). */
  bodyOrigin(): { x: number; y: number };
  /** The cell under a viewport point, or null outside the body. */
  cellAt(clientX: number, clientY: number): { r: number; c: number } | null;
  /** What a chart reads (row-major), from the server: the shown text for labels and the
   *  computed numbers (null where a cell holds no number) for values. */
  values(chart: Pick<PlacedChart, "data" | "source" | "kind" | "options" | "data_sheet">): Promise<ChartValues>;
  /** The columns of a Table, for charts that read its records. */
  columns(table: string): Promise<{ name: string; numeric: boolean }[]>;
  /** One chart takes the whole sheet, or none does any more. */
  fills(on: boolean): void;
  /** Open the menu of the selected chart at a viewport point. */
  menu(x: number, y: number): void;
  save(sheet: number, charts: PlacedChart[]): Promise<void>;
  /** Ask the server once what it keeps with a chart. */
  keeps(): Promise<ChartKeeps>;
  /** Why charts cannot be changed here, if they cannot. */
  locked(): boolean;
  /** Whether only empty cells lie under this part of the view (viewport points). */
  clear(x0: number, y0: number, x1: number, y1: number): boolean;
  /** Scroll the grid under a chart. */
  wheel(e: WheelEvent): void;
  /** A chart was selected, changed while selected, or (null) none is selected any more. */
  selected(chart: PlacedChart | null): void;
  /** Open the Chart panel for the selected chart. */
  edit(): void;
  /** Put the focus back on the cells. */
  leave(): void;
  /** Undo or redo a step, with a chart in focus. */
  undo(redo: boolean): void;
}

export const KINDS: { kind: ChartType; label: string }[] = [
  { kind: "column", label: "Column" }, { kind: "bar", label: "Bar" }, { kind: "line", label: "Line" },
  { kind: "area", label: "Area" }, { kind: "scatter", label: "Scatter" }, { kind: "pie", label: "Pie" }, { kind: "combo", label: "Combo" },
  { kind: "histogram", label: "Histogram" },
  { kind: "bubble", label: "Bubble" }, { kind: "waterfall", label: "Waterfall" }, { kind: "funnel", label: "Funnel" }, { kind: "pareto", label: "Pareto" },
  { kind: "box", label: "Box and whisker" }, { kind: "stock", label: "Stock" }, { kind: "radar", label: "Radar" }, { kind: "treemap", label: "Treemap" },
  { kind: "sunburst", label: "Sunburst" }, { kind: "gauge", label: "Gauge" },
];
/** Kinds an older server does not know. */
const NEW_KINDS = new Set<string>(KINDS.slice(8).map((k) => k.kind));
/** A chart that fills its sheet leaves this much for the bar over it. */
const FILL_TOP = 44;

/** The server's limits (sheetcharts.rs). */
const MIN_W = 160, MIN_H = 120, MAX_SIDE = 2000, MAX_CHARTS = 50;
const EDGES = ["n", "ne", "e", "se", "s", "sw", "w", "nw"] as const;

export function rangeText(a: Area): string {
  return `${columnLetter(a.column)}${a.row + 1}:${columnLetter(a.column + a.columns - 1)}${a.row + a.rows}`;
}

/** What a chart is called: its title, else just that it is one. */
export const chartName = (c: PlacedChart): string => c.title || "Chart";

/** What a chart reads, in words. */
export const readsText = (c: PlacedChart): string => c.source && readsRecords(c) ? `the ${c.source.groups.length > 1 ? "columns" : "column"} ${c.source.groups.join(", ").replace(/, ([^,]*)$/, " and $1")} of ${c.source.table}` : c.source ? `${c.source.table} by ${c.source.groups.join(" and ")}` : rangeText(c.data);

/** The columns a chart has to draw: its categories, then its series. */
export const chartColumns = (c: PlacedChart): number => readsRecords(c) ? c.source!.groups.length : c.source ? 1 + c.source.measures.length : c.data.columns;

/** The read values of a chart as its data. A grouped Table has no cells: its values count from A1. */
export function drawn(c: PlacedChart, v: ChartValues): ChartData {
  if (c.kind === "histogram") return c.source ? countedBuckets(v.buckets, c) : bucketsOf(v, c);
  const o = c.options ?? {}, extra = { ...(v.note ? { note: v.note } : {}), ...(v.errorCells ? { errorCells: v.errorCells } : {}) };
  const named = (d: ChartData): ChartData => ({ ...d, ...extra, title: c.title || d.title });
  if (c.kind === "box" && readsRecords(c)) return named(countedBoxes(v, c));
  const area = c.source ? { row: 0, column: 0, rows: v.text.length, columns: chartColumns(c) } : c.data;
  // One column alone has no categories: every cell is a value.
  if (c.kind === "box" && area.columns === 1) return named(boxData(oneColumn(v, area, o.names)));
  const levels = c.kind === "treemap" || c.kind === "sunburst";
  const base = dataOf(v, area, "", c.source || levels ? 0 : o.category, levels && !c.source ? undefined : o.names);
  return named(levels ? levelData(v, area.columns, o, base) : c.kind === "box" ? boxData(base) : c.kind === "bubble" ? bubbleData(base) : base);
}

/** The boxes the server worked out for a Table's column. */
function countedBoxes(v: ChartValues, c: PlacedChart): ChartData {
  const { groups } = c.source!, value = groups[groups.length - 1], all = v.boxes ?? [];
  return { labels: all.map((b) => b.name || (groups.length > 1 ? "(empty)" : "")), series: [{ name: c.options?.names?.[0] || value, values: all.map((b) => b.median) }], boxes: [all],
    title: `${value}${groups.length > 1 ? ` by ${midSentence(groups[0])}` : ""}` };
}

function oneColumn(v: ChartValues, a: Area, given: string[] = []): ChartData {
  // A first cell that holds a number is a value, not a name.
  const from = v.numbers[0]?.[0] == null ? 1 : 0, name = given[0] || (from && v.text[0]?.[0]) || `Column ${columnLetter(a.column)}`, values = v.numbers.slice(from).map((r) => r[0] ?? null);
  return { labels: values.map(() => ""), series: [{ name, values, format: styleOfTexts(v.text.slice(from).filter((_, i) => values[i] !== null).map((r) => r[0])) }], title: name };
}

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

/** Cells as chart data: a column of categories, and every other column a series. */
export function dataOf(v: ChartValues, a: Area, title: string, category = 0, given: string[] = []): ChartData {
  const head = v.text[0] ?? [], rows = v.text.slice(1), numbers = v.numbers.slice(1);
  // Rows below the last filled one are not categories.
  let end = rows.length;
  while (end && rows[end - 1].every((t) => !t)) end--;
  const others = Array.from({ length: a.columns }, (_, j) => j).filter((j) => j !== category);
  const written = (columns: number[]) => styleOfTexts(rows.slice(0, end).flatMap((r, i) => columns.filter((j) => numbers[i]?.[j] != null).map((j) => r[j])));
  const name = (j: number) => head[j] || `Column ${columnLetter(a.column + j)}`;
  const series = others.map((j, k) => ({ name: given[k] || name(j), values: rows.slice(0, end).map((_, i) => numbers[i]?.[j] ?? null), format: written([j]) }));
  return {
    labels: rows.slice(0, end).map((r) => r[category] ?? ""), series,
    // Without a title of its own, a chart says what it shows.
    title: title || `${(series.length <= 3 ? series.map((s) => s.name) : [...series.slice(0, 2).map((s) => s.name), `${series.length - 2} more`]).join(", ").replace(/, ([^,]*)$/, " and $1")}${head[category] ? ` by ${midSentence(head[category])}` : ""}`,
    x: rows.slice(0, end).map((_, i) => numbers[i]?.[category] ?? null), xName: head[category] || undefined,
    format: written(others),
  };
}

/** How cells write their numbers: with a percent sign, a money sign, or plainly. */
function styleOfTexts(texts: string[]): { percent: boolean; prefix?: string } {
  const symbol = /^[-−(]?\s*([$€£¥₹])/.exec(texts[0] ?? "")?.[1];
  return { percent: texts.length > 0 && texts.every((t) => /%\s*\)?$/.test(t)), ...(symbol && texts.every((t) => t.includes(symbol)) ? { prefix: symbol } : {}) };
}

/** The column a histogram counts: the chosen one, else the first that holds mostly numbers. */
export function countedColumn(v: ChartValues, columns: number, category?: number): number {
  if (category !== undefined && category < columns) return category;
  const share = (j: number) => { const filled = v.text.slice(1).filter((r) => r[j]).length; return filled ? v.numbers.slice(1).filter((r) => r[j] != null).length / filled : 0; };
  return Math.max(0, Array.from({ length: columns }, (_, j) => j).findIndex((j) => share(j) > 0.5));
}

/** Cells of one column as a histogram. A first cell that holds a number is counted, not a name. */
function bucketsOf(v: ChartValues, c: PlacedChart): ChartData {
  const j = countedColumn(v, c.data.columns, c.options?.category), head = v.numbers[0]?.[j] == null ? v.text[0]?.[j] : "";
  const name = head || `column ${columnLetter(c.data.column + j)}`;
  const at = v.numbers.map((r, i) => ({ n: r[j], t: v.text[i]?.[j] ?? "" })).filter((x): x is { n: number; t: string } => x.n != null);
  const unit = /^[$€£¥₹]$/.test(c.options?.unit ?? "") ? { prefix: c.options!.unit } : {};
  const format = { ...styleOfTexts(at.map((x) => x.t)), ...unit };
  const { labels, edges, counts } = histogramOf(at.map((x) => x.n), c.options ?? {}, format);
  return { labels, edges, series: [{ name: "Count", values: counts }], title: c.title || `Distribution of ${midSentence(name)}`, xName: name, format };
}

/** The buckets the server counted in a Table's column. */
function countedBuckets(b: Buckets | null | undefined, c: PlacedChart): ChartData {
  const name = c.source!.groups[0], format = /^[$€£¥₹]$/.test(c.options?.unit ?? "") ? { prefix: c.options!.unit } : {};
  const names = b ? bucketNames({ from: b.from, size: b.size, count: b.counts.length, high: b.high, whole: b.whole }, format) : { labels: [] };
  return { ...names, series: [{ name: "Count", values: b?.counts ?? [] }], title: c.title || `Distribution of ${midSentence(name)}`, xName: name, format };
}

/** A heading in the middle of a sentence: "Carrier" is "carrier", "ID" and "iPhone" stay. */
const midSentence = (s: string) => s.replace(/(^|\s)([A-Z])(?=[a-z]+(\s|$))/g, (m) => m.toLowerCase());

interface Placed { box: HTMLElement; body: HTMLElement; values: ChartValues | null; error: string | null; read: string; drawn: string; width: number; height: number }

export class SheetChartsLayer {
  readonly el = el("div", { class: "sheet-charts" });
  private charts: PlacedChart[] = [];
  private nodes = new Map<string, Placed>();
  private sheet = 0;
  private picked: string | null = null;
  private bar: HTMLElement;
  private kind: Select;
  /** What the server has, for when a change is refused. */
  private stored: PlacedChart[] = [];
  private timer = 0;
  private saving = 0;
  private queue: Promise<void> = Promise.resolve();
  private dragging = false;
  private frame = 0;
  /** What the server keeps with a chart, once it said so. */
  private kept: ChartKeeps = { more: false, single: false, kinds: false };
  /** The columns of the Tables whose records are charted, once they were read. */
  private columns = new Map<string, { name: string; numeric: boolean }[]>();
  private copyButton: HTMLElement;
  private asked: Promise<ChartKeeps> | null = null;

  constructor(private host: ChartsHost) {
    this.kind = selectBox({ "aria-label": "Chart type" });
    this.kind.addEventListener("change", () => this.become(this.kind.value));
    const action = (name: string, title: string, face: Element, run: () => void) => el("button", { class: "icon-btn", type: "button", title, "aria-label": name, onclick: run }, face);
    this.copyButton = el("button", { class: "sheet-chart-edit", type: "button", title: "Duplicate (⌘D)", "aria-label": "Duplicate chart", onclick: () => this.duplicate() }, icon("copy"), "Duplicate");
    const more = el("button", { class: "icon-btn", type: "button", title: "Copy as image, download, move, templates", "aria-label": "More chart actions", "aria-haspopup": "menu", onclick: () => { const r = more.getBoundingClientRect(); this.host.menu(r.left, r.bottom + 4); } }, icon("more"));
    this.bar = el("div", { class: "sheet-chart-bar", role: "toolbar", "aria-label": "Chart tools", hidden: true }, this.kind,
      el("span", { class: "sheet-chart-sep", "aria-hidden": "true" }),
      el("button", { class: "sheet-chart-edit", type: "button", title: "Edit this chart (Enter)", onclick: () => this.host.edit() }, icon("pencil"), "Edit"),
      this.copyButton,
      action("Delete chart", "Delete chart (Delete)", icon("trash"), () => this.remove()), more);
    this.bar.addEventListener("keydown", (e) => { if (this.undoKey(e)) { e.preventDefault(); return; } if (e.key === "Escape" && !e.defaultPrevented) { e.preventDefault(); this.focus(); } });
    this.el.append(this.bar);
    this.el.addEventListener("wheel", (e) => { e.preventDefault(); this.host.wheel(e); }, { passive: false });
  }

  get selected(): PlacedChart | null { return this.charts.find((c) => c.chart === this.picked) ?? null; }

  /** The drawn data of the selected chart, once it was read. */
  get data(): ChartData | null {
    const c = this.selected, n = c && this.nodes.get(c.chart);
    try { return c && n?.values ? drawn(c, n.values) : null; } catch { return null; }
  }

  /** Why the selected chart cannot be drawn as its options say, if so. */
  get problem(): string | null {
    const c = this.selected, n = c && this.nodes.get(c.chart);
    try { if (c && n?.values) drawn(c, n.values); return null; } catch (e) { return (e as Error).message; }
  }

  get keeps(): ChartKeeps { return this.kept; }

  /** Ask what the server keeps, once: the controls that need it come when it answers. */
  ask(): Promise<ChartKeeps> {
    return this.asked ??= this.host.keeps().then((k) => {
      this.kept = k;
      if (this.selected) { this.offerKinds(); this.host.selected(this.selected); }
      return k;
    }, () => { this.asked = null; return this.kept; });
  }

  /** Why the selected chart cannot become a `kind`, "" when this server does not know it, or null. */
  refuses(kind: string): string | null {
    const c = this.selected;
    if (!c || c.kind === kind) return null;
    if (kind === "histogram" && !this.kept.more) return "";
    if (NEW_KINDS.has(kind) && !this.kept.kinds) return "";
    if (readsRecords(c)) {
      if (!readsRecords({ ...c, kind })) return "This chart reads the records of a table one by one. Summarize the table for a chart of another type";
      const turned = turnColumns(c.source!.groups, c.kind, kind, this.numeric);
      return typeof turned === "string" ? turned : null;
    }
    if (kind === "histogram") return c.source ? "A histogram counts one column. Select a column of the table and insert a chart" : null;
    if (kind === "box" && !c.source) return null;
    if (kind === "stock" && chartColumns(c) < 4) return "A stock chart needs 3 or 4 number columns: high, low, close, or open, high, low, close";
    return !c.source && c.data.columns < 2 ? "This type needs a column of names beside the numbers" : null;
  }

  /** The columns of numbers in the Table whose records the selected chart reads. */
  get numeric(): string[] { return this.tableColumns.filter((t) => t.numeric).map((t) => t.name); }
  get tableColumns(): { name: string; numeric: boolean }[] { return this.columns.get(this.selected?.source?.table ?? "") ?? []; }

  private async readColumns(table: string): Promise<void> {
    try { this.columns.set(table, await this.host.columns(table)); } catch { return; }
    if (this.selected?.source?.table === table) { this.offerKinds(); this.host.selected(this.selected); }
  }

  /** The size the selected chart is drawn at. */
  get size(): { width: number; height: number } { const c = this.selected!; return { width: this.shownWidth(c), height: this.shownHeight(c) }; }

  kindName(kind: string): string { return KINDS.find((k) => k.kind === kind)?.label ?? kind; }

  /** Resolves once every change is saved. */
  async settled(): Promise<void> { if (this.timer) this.flush(); await this.queue; }

  /** Change the selected chart's type. A histogram has its own meaning for the chosen column.
   *  With `look`, the options of a template take the place of the chart's own ones. */
  become(kind: string, options: ChartOptions = {}, look?: ChartOptions): void {
    const c = this.selected;
    if (!c) return;
    if (this.refuses(kind) !== null) { this.kind.value = c.kind; return; }
    const turns = (kind === "histogram") !== (c.kind === "histogram");
    // The colours of a pie are those of its slices, not of series.
    const repaint = (kind === "pie") !== (c.kind === "pie") && !look;
    const groups = kind !== c.kind && readsRecords(c) ? turnColumns(c.source!.groups, c.kind, kind, this.numeric) : null;
    this.update({ kind, ...(Array.isArray(groups) ? { source: { ...c.source!, groups } } : {}),
      ...(c.options || look || Object.keys(options).length ? { options: { ...(look ? withLook(c.options, look) : c.options), ...options, ...(turns ? { category: undefined, min: undefined, max: undefined } : {}), ...(repaint ? { colors: undefined } : {}) } } : {}) });
  }

  private offerKinds(): void {
    this.kind.setOptions(...KINDS.filter((k) => this.refuses(k.kind) === null).map((k) => el("option", { value: k.kind }, k.label)));
    this.kind.value = this.selected?.kind ?? "column";
  }

  list(): readonly PlacedChart[] { return this.charts; }

  /** The last cell a chart lies over. */
  end(c: Pick<PlacedChart, "row" | "column" | "width" | "height">): { r1: number; c1: number } {
    const z = this.host.zoom(), from = this.host.cellBox(c.row, c.column);
    let r1 = c.row, c1 = c.column;
    while (c1 < c.column + 200 && this.host.cellBox(c.row, c1 + 1).x < from.x + c.width * z) {
      // Columns the grid does not show yet have no width: count them as usual ones.
      if (this.host.cellBox(c.row, c1 + 1).x <= this.host.cellBox(c.row, c1).x) return { r1: r1 + Math.ceil(c.height / 24), c1: c.column + Math.ceil(c.width / 80) };
      c1++;
    }
    while (r1 < c.row + 400 && this.host.cellBox(r1 + 1, c.column).y < from.y + c.height * z) r1++;
    return { r1, c1 };
  }

  /** The first column right of the charts that lie over these cells, or null when none does. */
  rightOf(a: Area): number | null {
    const over = this.charts.map((c) => ({ c, ...this.end(c) })).filter(({ c, r1, c1 }) => c.row < a.row + a.rows && r1 >= a.row && c.column < a.column + a.columns && c1 >= a.column);
    return over.length ? Math.max(...over.map((o) => o.c1)) + 2 : null;
  }

  /** Move the charts that lie over `a`, and those right of them, so that the first of them starts
   *  in column `to`. Resolves once that is saved, so what follows is a later change. */
  async makeRoom(a: Area, to: number): Promise<void> {
    const over = this.charts.filter((c) => { const { r1, c1 } = this.end(c); return c.row < a.row + a.rows && r1 >= a.row && c.column < a.column + a.columns && c1 >= a.column; });
    if (!over.length || this.host.locked()) return;
    const first = Math.min(...over.map((c) => c.column)), by = to - first;
    if (by <= 0) return;
    for (const c of this.charts) if (c.column >= first) c.column += by;
    this.position();
    this.save(0);
    await this.queue;
  }

  get values(): ChartValues | null { return (this.picked && this.nodes.get(this.picked)?.values) || null; }

  /** Show these charts of `sheet` (from the server) and read their values again. */
  set(charts: PlacedChart[], sheet = this.sheet): void {
    this.sheet = sheet;
    this.stored = charts;
    // A change on its way to the server is newer than this answer.
    if (!this.timer && !this.saving && !this.dragging) this.show(charts);
    void this.refresh();
  }

  clear(): void {
    if (this.timer) this.flush();
    this.select(null);
    this.stored = [];
    this.show([]);
  }

  private show(charts: PlacedChart[]): void {
    this.charts = charts.map((c) => ({ ...c, data: { ...c.data } }));
    const fills = this.charts.some((c) => c.fill);
    if (fills !== this.el.classList.contains("filled")) { this.el.classList.toggle("filled", fills); this.host.fills(fills); }
    for (const [id, n] of this.nodes) if (!this.charts.some((c) => c.chart === id)) { n.box.remove(); this.nodes.delete(id); }
    for (const c of this.charts) if (!this.nodes.has(c.chart)) this.build(c);
    if (this.picked && !this.selected) this.select(null);
    this.position();
    for (const c of this.charts) this.draw(c);
    // A chart with a sheet of its own is what the sheet is about.
    const own = this.charts.find((c) => c.fill);
    if (own && !this.picked) {
      this.select(own.chart);
      // The cells behind it take no keys: the chart does, unless the person is somewhere else.
      window.setTimeout(() => { const at = document.activeElement; if ((!at || at === document.body) && this.selected?.chart === own.chart) this.focus(); }, 0);
    }
    else if (this.selected) this.host.selected(this.selected);
  }

  /** Read every chart's values again (after the sheet changed). */
  async refresh(): Promise<void> {
    await Promise.all(this.charts.map((c) => this.read(c)));
  }

  /** The width a chart is shown at: on a narrow screen never wider than the cells in view, so a
   *  chart can be read without scrolling sideways. The saved width stays. */
  private shownWidth(c: PlacedChart): number {
    if (c.fill) return Math.max(MIN_W, this.el.clientWidth);
    const room = this.el.clientWidth / this.host.zoom() - 8;
    return innerWidth <= 760 && room > 160 ? Math.min(c.width, Math.floor(room)) : c.width;
  }

  private shownHeight(c: PlacedChart): number { return c.fill ? Math.max(MIN_H, this.el.clientHeight - FILL_TOP) : c.height; }

  /** Follow the grid's scroll and zoom. */
  position(): void {
    const o = this.host.bodyOrigin(), z = this.host.zoom();
    const own = this.charts.some((c) => c.fill);
    Object.assign(this.el.style, own ? { left: "0px", top: "0px" } : { left: `${o.x}px`, top: `${o.y}px` });
    for (const c of this.charts) {
      const n = this.nodes.get(c.chart);
      if (!n) continue;
      const p = this.host.cellBox(c.row, c.column);
      if (c.fill) Object.assign(n.box.style, { left: "0px", top: "0px", width: "100%", height: "100%" });
      else Object.assign(n.box.style, { left: `${p.x - o.x}px`, top: `${p.y - o.y}px`, width: `${this.shownWidth(c) * z}px`, height: `${c.height * z}px` });
      if (n.drawn && (n.width !== this.shownWidth(c) || n.height !== this.shownHeight(c))) this.draw(c);
    }
    this.placeBar();
  }

  /** The bar stands 8 px over the chart, or under it, where it covers no filled cells: the Total
   *  row of a summary stands right over its chart. */
  private placeBar(): void {
    const c = this.selected, n = c && this.nodes.get(c.chart);
    if (!n) return;
    if (c?.fill) { Object.assign(this.bar.style, { visibility: "", left: "8px", top: "6px" }); return; }
    const W = this.el.clientWidth, H = this.el.clientHeight, w = this.bar.offsetWidth, h = this.bar.offsetHeight;
    const { offsetLeft: x, offsetTop: y, offsetWidth: cw, offsetHeight: ch } = n.box;
    // The chart is scrolled out of view: so is its bar.
    this.bar.style.visibility = x + cw < 0 || y + ch < 0 || x > W || y > H ? "hidden" : "";
    const left = clamp(x, 4, Math.max(4, W - w - 4)), view = this.el.getBoundingClientRect();
    const free = (t: number) => t >= 4 && t + h <= H - 4 && this.host.clear(view.left + left, view.top + t, view.left + left + w, view.top + t + h);
    // Rather over cells than over the plot; on the chart's foot only when it fills the view.
    const fits = (t: number) => t >= 4 && t + h <= H - 4;
    const top = [y - h - 8, y + ch + 8].find(free) ?? [y + ch + 8, y - h - 8].find(fits) ?? Math.min(y + ch, H) - h - 8;
    this.bar.style.left = `${left}px`;
    this.bar.style.top = `${clamp(top, 4, Math.max(4, H - h - 4))}px`;
  }

  // ---------------------------------------------------------------- selection

  select(id: string | null): void {
    // Nothing else can be selected on a sheet that a chart fills.
    if (id === null && this.selected?.fill) return;
    if (id === this.picked) return;
    if (this.picked) this.nodes.get(this.picked)?.box.classList.remove("selected");
    this.picked = id;
    const c = this.selected;
    this.bar.hidden = !c || this.host.locked();
    if (c) {
      const box = this.nodes.get(c.chart)!.box;
      box.classList.add("selected");
      // The selected chart lies over the others, and its bar follows it in the tab order.
      if (box.nextSibling !== this.bar) this.bar.before(box);
      if (!this.host.locked()) void this.ask();
      if (c.source && readsRecords(c) && !this.columns.has(c.source.table)) void this.readColumns(c.source.table);
      this.copyButton.hidden = !!c.fill;
      this.offerKinds();
      this.placeBar();
    }
    this.host.selected(c);
  }

  /** Focus the selected chart, or select the next one. */
  focus(next = false): void {
    if (next && this.charts.length) {
      const i = this.charts.findIndex((c) => c.chart === this.picked);
      this.select(this.charts[(i + 1) % this.charts.length].chart);
    }
    if (this.picked) this.nodes.get(this.picked)?.box.focus({ preventScroll: true });
  }

  // ---------------------------------------------------------------- changes

  /** Place a new chart of `data`, select it, and save it. */
  insert(at: { data: Area; source?: ChartSource; data_sheet?: number; row: number; column: number; width: number; height: number; title?: string; kind?: ChartType; options?: ChartOptions }, values: ChartValues): boolean {
    if (this.charts.length >= MAX_CHARTS) { toast(`A sheet holds at most ${MAX_CHARTS} charts`, "error"); return false; }
    const chart: PlacedChart = {
      chart: `c${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`,
      kind: "column", title: at.title ?? "", data: at.data, ...(at.source ? { source: at.source } : {}), ...(at.options ? { options: at.options } : {}), ...(at.data_sheet === undefined ? {} : { data_sheet: at.data_sheet }),
      row: at.row, column: at.column, width: at.width, height: at.height,
    };
    chart.kind = at.kind ?? suggestType(drawn({ ...chart, title: "" }, values));
    this.charts.push(chart);
    this.build(chart);
    this.nodes.get(chart.chart)!.values = values;
    this.nodes.get(chart.chart)!.read = readKey(chart);
    this.position();
    this.draw(chart);
    this.select(chart.chart);
    this.focus();
    this.save(0);
    return true;
  }

  /** Change the selected chart. What is typed is saved after a pause, the rest at once. */
  update(patch: Partial<PlacedChart>, typed = false): void {
    const c = this.selected;
    if (!c || this.host.locked()) return;
    const before = readKey(c);
    Object.assign(c, patch);
    this.position();
    this.draw(c);
    if (readKey(c) !== before) void this.read(c);
    this.offerKinds();
    this.host.selected(c);
    this.save(typed ? 400 : 0);
  }

  duplicate(): void {
    const c = this.selected, values = c && this.nodes.get(c.chart)?.values;
    if (!c || !values || this.host.locked()) return;
    this.insert({ data: { ...c.data }, ...(c.source ? { source: structuredClone(c.source) } : {}), ...(c.data_sheet === undefined ? {} : { data_sheet: c.data_sheet }), row: c.row + 2, column: c.column + 1, width: c.width, height: c.height, title: c.title, kind: c.kind as ChartType, ...(c.options ? { options: structuredClone(c.options) } : {}) }, values);
  }

  remove(): void {
    const c = this.selected, sheet = this.sheet;
    if (!c || this.host.locked()) return;
    const at = this.charts.indexOf(c);
    this.show(this.charts.filter((x) => x !== c));
    this.save(0);
    this.host.leave();
    toast("Chart deleted", "info", 6000, { label: "Undo", run: () => {
      if (this.sheet !== sheet || this.charts.some((x) => x.chart === c.chart)) return;
      this.show([...this.charts.slice(0, at), c, ...this.charts.slice(at)]);
      void this.read(c);
      this.select(c.chart);
      this.focus();
      this.save(0);
    } });
  }

  private save(wait: number): void {
    clearTimeout(this.timer);
    this.timer = 0;
    if (wait) this.timer = window.setTimeout(() => this.flush(), wait);
    else this.flush();
  }

  private flush(): void {
    clearTimeout(this.timer);
    this.timer = 0;
    const { sheet } = this, charts = structuredClone(this.charts);
    this.saving++;
    this.queue = this.queue.then(async () => {
      try {
        await this.host.save(sheet, charts);
        if (this.sheet === sheet) this.stored = charts;
      } catch (e) {
        toastError(e);
        if (this.sheet === sheet && this.saving === 1 && !this.timer) { this.show(this.stored); void this.refresh(); }
      } finally {
        this.saving--;
      }
    });
  }

  // ---------------------------------------------------------------- one chart

  private build(c: PlacedChart): void {
    const id = c.chart;
    const body = el("div", { class: "sheet-chart-body" }, loading());
    const box = el("section", { class: "sheet-chart", role: "region", tabindex: "0", "aria-label": chartName(c), "aria-roledescription": "chart" }, body,
      ...(this.host.locked() || c.fill ? [] : EDGES.map((e) => el("span", { class: `sheet-chart-handle at-${e}`, "data-edge": e, "aria-hidden": "true" }))));
    this.bar.before(box);
    this.nodes.set(id, { box, body, values: null, error: null, read: "", drawn: "", width: 0, height: 0 });
    box.classList.toggle("fill", !!c.fill);
    box.addEventListener("focus", () => this.select(id));
    box.addEventListener("blur", () => stepChart(body, 0));
    box.addEventListener("dblclick", (e) => { if (!(e.target as Element).closest("button") && !this.host.locked()) this.host.edit(); });
    box.addEventListener("keydown", (e) => this.key(e));
    box.addEventListener("contextmenu", (e) => { e.preventDefault(); e.stopPropagation(); box.focus({ preventScroll: true }); this.select(id); this.host.menu(e.clientX, e.clientY); });
    box.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || (e.target as Element).closest("button")) return;
      box.focus({ preventScroll: true });
      this.select(id);
      if (!this.host.locked() && !c.fill) this.drag(box, e, (e.target as HTMLElement).dataset.edge ?? "");
    });
  }

  /** ⌘Z and ⇧⌘Z work with a chart or its bar in focus as they do in the cells. */
  private undoKey(e: KeyboardEvent): boolean {
    if (!(e.metaKey || e.ctrlKey) || !/^[zy]$/i.test(e.key)) return false;
    const redo = e.shiftKey || e.key.toLowerCase() === "y";
    void this.settled().then(() => this.host.undo(redo));
    return true;
  }

  private key(e: KeyboardEvent): void {
    const c = this.selected;
    if (!c || e.target !== this.nodes.get(c.chart)?.box) return;
    const step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[e.key];
    const locked = this.host.locked();
    // Alt with the arrows reads the values, one category at a time.
    if (step && e.altKey) stepChart(this.nodes.get(c.chart)!.body, step[0] + step[1]);
    else if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) { const r = this.nodes.get(c.chart)!.box.getBoundingClientRect(); this.host.menu(Math.max(8, r.left + 16), Math.max(8, r.top + 16)); }
    else if (e.key === "Escape" && !c.fill) this.host.leave();
    else if (locked || (c.fill && step)) return;
    else if (step && e.shiftKey) this.update({ width: clamp(c.width + step[1] * 20, MIN_W, MAX_SIDE), height: clamp(c.height + step[0] * 20, MIN_H, MAX_SIDE) }, true);
    else if (step && !e.metaKey && !e.ctrlKey && !e.altKey) this.update({ row: Math.max(0, c.row + step[0]), column: Math.max(0, c.column + step[1]) }, true);
    else if (e.key === "Enter") this.host.edit();
    else if (e.key === "Delete" || e.key === "Backspace") this.remove();
    else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "d" && !c.fill) this.duplicate();
    else if (!this.undoKey(e)) return;
    e.preventDefault();
    e.stopPropagation();
  }

  /** Move the chart, or its edges, with the pointer. Corners follow cells, so a chart lines up
   *  with the rows and columns around it. */
  private drag(box: HTMLElement, e: PointerEvent, edge: string): void {
    const c = this.selected!;
    const z = this.host.zoom(), from = { ...c }, start = box.getBoundingClientRect(), view = this.el.getBoundingClientRect();
    let moved = false;
    /** The column or row whose start is nearest to a viewport position. */
    const near = (x: number, y: number) => {
      const cell = this.host.cellAt(clamp(x, view.left + 2, view.right - 2), clamp(y, view.top + 2, view.bottom - 2));
      if (!cell) return null;
      const o = this.host.bodyOrigin(), a = this.host.cellBox(cell.r, cell.c), b = this.host.cellBox(cell.r + 1, cell.c + 1);
      return { r: cell.r + (y - view.top + o.y > (a.y + b.y) / 2 ? 1 : 0), c: cell.c + (x - view.left + o.x > (a.x + b.x) / 2 ? 1 : 0) };
    };
    const move = (m: PointerEvent) => {
      const dx = m.clientX - e.clientX, dy = m.clientY - e.clientY;
      if (!moved && Math.hypot(dx, dy) < 4) return;
      moved = this.dragging = true;
      const left = !edge || edge.includes("w"), top = !edge || edge.includes("n");
      const at = near(start.left + (left ? dx : 0), start.top + (top ? dy : 0));
      const here = this.host.cellBox(from.row, from.column);
      if (at && left && Math.abs(dx) > 6) {
        const x = this.host.cellBox(from.row, at.c).x;
        const width = Math.round(from.width + (here.x - x) / z);
        if (!edge) c.column = at.c;
        else if (width >= MIN_W && width <= MAX_SIDE) { c.column = at.c; c.width = width; }
      } else if (left) { c.column = from.column; c.width = from.width; }
      if (at && top && Math.abs(dy) > 6) {
        const y = this.host.cellBox(at.r, from.column).y;
        const height = Math.round(from.height + (here.y - y) / z);
        if (!edge) c.row = at.r;
        else if (height >= MIN_H && height <= MAX_SIDE) { c.row = at.r; c.height = height; }
      } else if (top) { c.row = from.row; c.height = from.height; }
      if (edge.includes("e")) c.width = Math.round(clamp(from.width + dx / z, MIN_W, MAX_SIDE));
      if (edge.includes("s")) c.height = Math.round(clamp(from.height + dy / z, MIN_H, MAX_SIDE));
      box.classList.add("dragging");
      this.position();
      cancelAnimationFrame(this.frame);
      if (edge) this.frame = requestAnimationFrame(() => this.draw(c));
    };
    const end = (keep: boolean) => {
      abort.abort();
      box.classList.remove("dragging");
      this.dragging = false;
      if (!moved) return;
      if (!keep) Object.assign(c, from);
      this.position();
      this.draw(c);
      if (keep) this.save(0);
    };
    const abort = new AbortController();
    const { signal } = abort;
    window.addEventListener("pointermove", move, { signal });
    window.addEventListener("pointerup", () => end(true), { signal });
    window.addEventListener("pointercancel", () => end(false), { signal });
    window.addEventListener("keydown", (k) => { if (k.key === "Escape" && moved) { k.preventDefault(); k.stopPropagation(); end(false); } }, { signal, capture: true });
  }

  private async read(c: PlacedChart): Promise<void> {
    const n = this.nodes.get(c.chart), range = readKey(c);
    if (!n) return;
    let values: ChartValues | null = null, error: string | null = null;
    try { values = await this.host.values(c); } catch (e) { error = (e as Error).message; }
    const now = this.charts.find((x) => x.chart === c.chart);
    // The chart is gone or reads other cells by now.
    if (!now || this.nodes.get(c.chart) !== n || readKey(now) !== range) return;
    Object.assign(n, { values, error, read: range });
    this.draw(now);
    if (now.chart === this.picked) this.host.selected(now);
  }

  private draw(c: PlacedChart): void {
    const n = this.nodes.get(c.chart);
    if (!n) return;
    n.box.setAttribute("aria-label", chartName(c));
    n.box.querySelector(".sheet-chart-busy")?.remove();
    if (n.error) { n.drawn = ""; n.body.replaceChildren(this.note(n.error)); return; }
    if (!n.values || n.read !== readKey(c)) { if (!n.values) return; n.box.setAttribute("aria-busy", "true"); n.box.append(el("span", { class: "sheet-chart-busy" }, "Calculating…")); return; }
    n.box.removeAttribute("aria-busy");
    // Drawn as it is already: the tooltip stays.
    n.width = this.shownWidth(c);
    n.height = this.shownHeight(c);
    const key = JSON.stringify([c.kind, c.title, n.width, n.height, c.options, n.values]);
    if (key === n.drawn) return;
    n.drawn = key;
    let data: ChartData;
    try { data = drawn(c, n.values); } catch (e) { n.body.replaceChildren(this.note(c.kind === "histogram" ? "Too many buckets" : (e as Error).message)); return; }
    const ok = paintChart(n.body, data, c.kind as ChartType, { width: n.width, height: n.height, pad: 16, heading: true, options: c.options });
    if (!ok) { n.body.replaceChildren(this.note(`${readsText(c)} has no numbers to plot.`, true)); return; }
    // Cells that a chart of this type cannot show: what it needs, what is there, and two ways on.
    const needs = n.body.querySelector("svg[data-needs]")?.getAttribute("data-needs");
    if (!needs) return;
    const count = data.series.filter((s) => s.values.some((v) => v !== null)).length;
    n.body.replaceChildren(this.note(c.kind === "stock" ? `${needs} Now: ${count === 1 ? "one column" : `${count} columns`} of numbers.` : needs, true));
  }

  /** Why there is no chart, and where to change that: in the whole panel, or in its two first parts. */
  private note(text: string, choose = false): HTMLElement {
    const way = (label: string, field?: string) => el("button", { class: "btn btn-small", type: "button", onclick: (e: Event) => {
      const id = [...this.nodes].find(([, n]) => n.box.contains(e.target as Node))?.[0];
      if (!id) return;
      this.select(id);
      this.host.edit();
      if (field) document.querySelector<HTMLElement>(`.right-panel ${field}`)?.focus();
    } }, label);
    const grouped = !!this.charts.find((c) => c.chart === this.picked)?.source;
    return el("div", { class: "sheet-chart-note" }, el("p", {}, text),
      this.host.locked() ? null : choose ? el("div", { class: "sheet-chart-ways" }, way("Change type", '.chart-type[aria-checked="true"]'), grouped ? null : way("Choose data", '[aria-describedby="chart-range-error"]')) : way("Edit the chart"));
  }
}

/** The axes hold their place while the values load. */
function loading(): HTMLElement {
  return el("div", { class: "sheet-chart-loading", "aria-hidden": "true" }, ...[46, 72, 58, 88, 64].map((h) => el("i", { style: `height:${h}%` })));
}
