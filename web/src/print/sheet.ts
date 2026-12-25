// One sheet read for printing: its cells through a grid model of its own, its sizes, rules,
// charts, pictures and sparklines. It is a snapshot, so the open sheet can go on changing.

import type { Rpc } from "../api";
import { MAX_SHEET_ROWS } from "../cache";
import { isNumericKind } from "../format";
import { readable } from "../contrast";
import { cellInk, isShaped, neededHeight, textPad } from "../celltext";
import { cellFont, ROW_H, type GridCell } from "../grid";
import type { CellArea, CellStyle, DrawnSparkline, PageSetup, SheetImage, SheetInfo, SheetLayout, SheetShape } from "../protocol";
import type { ChartValues, PlacedChart } from "../sheetcharts";
import { HEADER_ROW_HEIGHT, SheetModel, type TableArea } from "../sheetmodel";
import { SheetRuleView, type CellBar } from "../sheetrules";
import { rangeOf } from "../sheetarea";
import { TableLooks } from "../tablelook";
import { TOTAL_NAMES, totalText } from "../totalrow";
import { plan, type AxisIn, type Band, type Plan } from "./pages";
import { gridFamily, measuring } from "./pen";

/** What is printed at once at most. */
export const PRINT_ROWS = 50_000;
export const PRINT_CELLS = 500_000;
const PAPER = "#FFFFFF", ERROR = "#C2362B", BAND = "#F5F7F8";
export const TEXT = "#111315";

const TOTAL_STYLE: CellStyle = { b: true, borders: "t" };

/** More than is printed at once; the message says what to do. */
export class TooMuch extends Error {}

export interface PrintHost {
  rpc: Rpc;
  sheets(): SheetInfo[];
  /** The short label tag of a Table column, or "". */
  tag(table: string, column: string): string;
  chartValues(c: PlacedChart, sheet: number): Promise<ChartValues>;
}

/** Room along one axis: where each line starts, in grid pixels from the first line read. */
class Track {
  private starts: Float64Array;
  constructor(readonly band: Band, private size: (line: number) => number) {
    this.starts = new Float64Array(band.to - band.from + 2);
    for (let i = band.from; i <= band.to; i++) this.starts[i - band.from + 1] = this.starts[i - band.from] + size(i);
  }
  at(line: number): number {
    const { from, to } = this.band;
    if (line >= from && line <= to + 1) return this.starts[line - from];
    let n = 0;
    if (line < from) { for (let i = line; i < from; i++) n -= this.size(i); return n; }
    for (let i = to + 1; i < line; i++) n += this.size(i);
    return this.starts[to + 1 - from] + n;
  }
  /** The line `pixels` further than where `line` starts. */
  after(line: number, pixels: number): number {
    let i = line, left = pixels;
    while (left > 0 && i < 1_048_576) { left -= this.size(i); i++; }
    return Math.max(line, i - 1);
  }
}

export interface CellLook { text: string; align: "left" | "center" | "right"; ink: string; fill?: string; st?: CellStyle; cell: GridCell | null; bar?: CellBar; spark?: DrawnSparkline }

export class PrintSheet {
  private model: SheetModel;
  private rules = new SheetRuleView(true);
  private looks: TableLooks;
  private sparks = new Map<string, DrawnSparkline>();
  private layout: SheetLayout | null = null;
  private widths: number[] = [];
  private heights = new Map<number, number>();
  /** Rows made higher for the text wrapped in them. */
  private grown = new Map<number, number>();
  /** The rows of totals, by place: they stand under the grid, and under the last record on paper. */
  private totals = new Map<string, GridCell>();
  private totalRows = new Set<number>();
  private failed: Error | null = null;
  private loadedTo: { r: number; c: number } = { r: -1, c: -1 };
  charts: { chart: PlacedChart; values: ChartValues | null }[] = [];
  images: SheetImage[] = [];
  shapes: SheetShape[] = [];
  merges: { r0: number; c0: number; r1: number; c1: number }[] = [];
  rows!: Track;
  columns!: Track;
  /** The cells to print, without what `area` leaves empty at the end; null when there are none. */
  region: { rows: Band; columns: Band } | null = null;

  private constructor(private host: PrintHost, readonly info: SheetInfo, readonly setup: PageSetup) {
    this.model = new SheetModel(host.rpc, { loaded: () => {}, error: (e) => { this.failed ??= e; }, moved: () => {}, staleChanged: () => {}, drafted: () => {}, tag: host.tag, canAddColumn: () => false });
    this.model.decorate = (r, c, cell) => this.rules.decorate(r, c, cell);
    this.looks = new TableLooks(host.rpc, () => this.model.tables, () => {}, true);
  }

  /** Read a sheet's sizes, rules and what lies on it. Its cells follow with `prepare`. */
  static async open(host: PrintHost, info: SheetInfo): Promise<PrintSheet> {
    const sheet = info.index, { rpc } = host;
    const setup = await rpc.call("sheet_page_setup", { sheet });
    const s = new PrintSheet(host, info, setup);
    s.model.open(info);
    const [layout, rules, sparks, charts, images, shapes] = await Promise.all([
      rpc.call("sheet_layout", { sheet }), rpc.call("sheet_rules", { sheet }), rpc.call("sheet_sparklines", { sheet }), rpc.call("sheet_charts", { sheet }), rpc.call("sheet_images", { sheet }), rpc.call("sheet_shapes", { sheet }),
      ...s.model.tables.map(async (t) => { t.presentation = await rpc.call("presentation", { table: t.name }); if (t.writeBack) await t.loadDrafts(); }),
    ]);
    s.layout = layout;
    s.rules.set(rules);
    if (s.rules.hasScales) s.rules.setScales(await rpc.call("sheet_rule_scales", { sheet }));
    s.sparks = new Map(sparks.map((x) => [`${x.row}:${x.column}`, x]));
    s.charts = charts.map((chart) => ({ chart, values: null }));
    s.images = images;
    s.shapes = shapes;
    s.model.decorate = (r, c, cell) => s.rules.decorate(r, c, cell);
    s.merges = layout.merged.map(rangeOf);
    const sized = new Map(layout.columns.map((c) => [c.index, c.hidden ? 0 : c.size]));
    s.widths = s.model.columns().map((_, i) => { const own = s.model.columnWidth(i); return own && (sized.get(i) ?? own); });
    s.heights = new Map(layout.rows.map((r) => [r.index, r.hidden ? 0 : r.size]));
    await Promise.all(s.model.tables.map((t) => s.loadTotals(t)));
    if (s.model.tables.length && !s.heights.get(0)) s.heights.set(0, HEADER_ROW_HEIGHT);
    return s;
  }

  private async loadTotals(area: TableArea): Promise<void> {
    if (!Object.keys(area.presentation.totals ?? {}).length) return;
    const list = await this.host.rpc.call("table_totals", { table: area.name }), row = area.lastRow + 1;
    this.totalRows.add(row);
    for (const [i, col] of area.info.columns.entries()) {
      const c = area.c0 + i, own = list.find((t) => t.column === col.name && t.kind === area.presentation.totals?.[col.name]);
      if (!own) { this.totals.set(`${row}:${c}`, { text: i ? "" : "Total", align: "left", owned: true }); continue; }
      const value = totalText(area, col, own), named = `${TOTAL_NAMES[own.kind]} ${value}`;
      // What kind of total it is, unless it is a sum or there is no room to say so.
      const fits = measuring(`600 13px ${gridFamily()}`).measureText(named).width < this.width(c) - 18;
      this.totals.set(`${row}:${c}`, { text: own.kind !== "sum" && fits ? named : value, align: "right", owned: true, exact: true });
    }
  }

  width(c: number): number { return this.widths[c] ?? this.layout?.columns.find((x) => x.index === c)?.size ?? 104; }
  height(r: number): number { return this.grown.get(r) ?? this.heights.get(r) ?? ROW_H; }

  /** The last row and column with something on them. */
  private used(): { r: number; c: number } {
    const at = this.model.lastUsed(), rows = new Track({ from: 0, to: 0 }, (r) => this.height(r)), columns = new Track({ from: 0, to: 0 }, (c) => this.width(c));
    let { r, c } = at;
    r = Math.max(r, ...this.totalRows);
    for (const o of [...this.charts.map((x) => x.chart), ...this.images, ...this.shapes]) {
      const inCell = "in_cell" in o && o.in_cell;
      r = Math.max(r, inCell ? o.row : rows.after(o.row, o.height + ("dy" in o ? o.dy : 0)));
      c = Math.max(c, inCell ? o.column : columns.after(o.column, o.width + ("dx" in o ? o.dx : 0)));
    }
    for (const x of this.sparks.values()) { r = Math.max(r, x.row); c = Math.max(c, x.column); }
    return { r, c };
  }

  private get empty(): boolean { return !this.info.rows && !this.info.columns && !this.model.tables.length && !this.charts.length && !this.images.length && !this.shapes.length && !this.sparks.size; }

  /** Read the cells of `area` (all that are used without one) and of the repeated lines.
   *  `trim`: leave out what is empty after the last used cell. */
  async prepare(area: CellArea | null, trim: boolean, repeats: { rows: Band | null; columns: Band | null }): Promise<void> {
    if (!area && this.empty) { this.region = null; return; }
    const used = this.used();
    let r0 = 0, c0 = 0, r1 = used.r, c1 = used.c;
    if (area) {
      ({ r0, c0, r1, c1 } = rangeOf(area));
      // Whole columns and rows end where the sheet does.
      if (trim || area.rows >= 1_048_576) r1 = Math.max(r0, Math.min(r1, used.r));
      if (trim || area.columns >= 16_384) c1 = Math.max(c0, Math.min(c1, used.c));
    }
    let shown = 0;
    if (r1 - r0 >= PRINT_ROWS) { for (let r = r0; r <= r1 && shown <= PRINT_ROWS; r++) if (this.height(r)) shown++; } else shown = r1 - r0 + 1;
    let across = 0;
    for (let c = c0; c <= c1; c++) if (this.width(c)) across++;
    if (shown > PRINT_ROWS) throw new TooMuch(`“${this.info.name}” has more than ${PRINT_ROWS.toLocaleString("en-US")} rows, the most that can be printed at once.`);
    if (shown * across > PRINT_CELLS) throw new TooMuch(`${this.info.name} has ${(shown * across).toLocaleString("en-US")} cells to print. At most ${PRINT_CELLS.toLocaleString("en-US")} are printed at once.`);
    const lead = { r: repeats.rows ? { from: repeats.rows.from, to: repeats.rows.to } : null, c: repeats.columns };
    const rowsOf = [{ from: r0, to: r1 }, ...(lead.r ? [lead.r] : [])], columnsOf = [{ from: c0, to: c1 }, ...(lead.c ? [lead.c] : [])];
    const regions = rowsOf.flatMap((r) => columnsOf.map((c) => ({ r0: r.from, r1: r.to, c0: c.from, c1: c.to })));
    this.model.grow(r1 + 1, c1 + 1);
    this.model.ensure(regions);
    await this.settled();
    // Once more, now that the values are here: how many decimals each column shows.
    this.model.ensure(regions);
    await this.settled();
    await this.looks.readAll(regions);
    this.loadedTo = { r: Math.max(r1, lead.r?.to ?? 0), c: Math.max(c1, lead.c?.to ?? 0) };
    this.fitWrapped(rowsOf, columnsOf);
    // Text that runs over the empty cells after the last column is printed whole.
    if (!area) {
      const end = c1;
      for (let r = r0; r <= r1; r++) {
        if (!this.height(r)) continue;
        let c = end;
        while (c > c0 && !this.model.cell(r, c)?.text) c--;
        c1 = Math.max(c1, Math.min(end + 20, this.spillEnd(r, c, end + 20)));
      }
    }
    this.region = { rows: { from: r0, to: r1 }, columns: { from: c0, to: c1 } };
    this.rows = new Track({ from: Math.min(r0, lead.r?.from ?? r0), to: Math.max(r1, lead.r?.to ?? r1) }, (r) => this.height(r));
    this.columns = new Track({ from: Math.min(c0, lead.c?.from ?? c0), to: Math.max(c1, lead.c?.to ?? c1) }, (c) => this.width(c));
  }

  /** The charts' numbers. Only the printed sheet needs them, not the page-break preview. */
  async loadCharts(): Promise<void> {
    await Promise.all(this.charts.map(async (c) => { c.values ??= await this.host.chartValues(c.chart, this.info.index).catch(() => null); }));
  }

  private async settled(): Promise<void> {
    while (!this.failed && !(this.model.cells.idle && this.model.tables.every((t) => t.cache.idle))) await new Promise((r) => setTimeout(r, 30));
    if (this.failed) { const e = this.failed; this.failed = null; throw e; }
  }

  private fitWrapped(rows: Band[], columns: Band[]): void {
    for (const b of rows) for (let r = b.from; r <= Math.min(b.to, MAX_SHEET_ROWS); r++) {
      // A height somebody set stays.
      if (this.heights.has(r)) continue;
      let need = ROW_H;
      for (const cs of columns) for (let c = cs.from; c <= cs.to; c++) {
        const st = this.style(r, c);
        if (!st?.wrap || !this.width(c) || this.mergeAt(r, c)) continue;
        const text = this.model.cell(r, c)?.text;
        if (text) need = Math.max(need, neededHeight(measuring("13px sans-serif"), text, st, this.width(c), gridFamily()));
      }
      if (need > ROW_H) this.grown.set(r, need); else this.grown.delete(r);
    }
  }

  mergeAt(r: number, c: number): { r0: number; c0: number; r1: number; c1: number } | undefined {
    return this.merges.length ? this.merges.find((m) => r >= m.r0 && r <= m.r1 && c >= m.c0 && c <= m.c1) : undefined;
  }

  /** The last column that the text of a cell reaches: its own, or empty ones at its right. */
  spillEnd(r: number, c: number, limit: number): number {
    const cell = this.cell(r, c);
    if (!cell?.text || cell.align !== "left" || cell.owned || cell.kind || cell.chips) return c;
    const st = this.style(r, c);
    if (isShaped(st) || st?.h === "center" || st?.h === "right" || st?.h === "centercontinuous" || this.mergeAt(r, c)) return c;
    const need = measuring(cellFont(st, gridFamily(), this.height(r))).measureText(cell.text).width + textPad(st);
    let end = c, room = this.width(c);
    for (let k = c + 1; k <= limit && room < need && !this.cell(r, k) && !this.mergeAt(r, k); k++) { room += this.width(k); end = k; }
    return end;
  }

  cell(r: number, c: number): GridCell | null {
    if (r > this.loadedTo.r || c > this.loadedTo.c) return null;
    const cell = this.totals.get(`${r}:${c}`) ?? this.model.cell(r, c);
    return cell?.kind === "add" ? null : cell ?? null;
  }

  style(r: number, c: number): CellStyle | undefined {
    if (this.totals.has(`${r}:${c}`)) return TOTAL_STYLE;
    const area = this.model.at(c);
    if (area) return this.looks.style(area, r, c);
    const cells = this.model.cells;
    return this.rules.style(cells.style(r, c), r, c, () => cells.cell(r, c)?.[0] ?? "", () => cells.number(r, c));
  }

  /** How a cell looks on paper; null when there is nothing to draw. */
  look(r: number, c: number): CellLook | null {
    const cell = this.cell(r, c), st = this.style(r, c), spark = this.sparks.get(`${r}:${c}`);
    const fill = st?.fill ?? cell?.fill ?? (cell?.band && cell.kind !== "header" ? BAND : undefined), area = this.model.at(c), bar = area ? this.looks.bar(area, r, c) : !this.rules.hasScales ? undefined : this.rules.bar(r, c, () => this.model.cells.number(r, c));
    if (!cell?.text && !fill && !st?.borders && !bar && !spark) return null;
    const text = cell?.text ?? "", error = text.startsWith("#") && cell?.align === "center";
    const own = cellInk(st, text, ERROR), ink = own && !fill ? own : readable(own ?? (error ? ERROR : TEXT), fill, PAPER);
    // A heading stands over its numbers.
    const col = cell?.kind === "header" ? area?.column(c) : undefined, side = col && (isNumericKind(col.kind) || col.kind === "date" || col.kind === "datetime") ? "right" : cell?.align ?? "left";
    return { text, align: st?.h === "left" || st?.h === "center" || st?.h === "right" ? st.h : side, ink, fill, st, cell, bar, spark };
  }

  /** The last column of a text centred over empty cells that ask for the same. */
  acrossEnd(r: number, c: number): number {
    let end = c;
    while (end < this.columns.band.to && !this.cell(r, end + 1) && this.style(r, end + 1)?.h === "centercontinuous") end++;
    return end;
  }

  /** The Tables of the sheet, for the lines under their headers. */
  tables(): { c0: number; c1: number; lastRow: number }[] { return this.model.tables; }

  /** The pages of what was prepared, or null when there are none. `skip`: without the ones that
   *  have nothing on them, as beside a chart that stands far to the right. */
  pages(setup: PageSetup, skip: boolean): Plan | null {
    const axes = this.axes(setup);
    if (!axes) return null;
    const p = plan(setup, axes.rows, axes.columns, axes.headings);
    if (skip && p.pages.length > 1) {
      const filled = p.pages.filter((at) => !this.blank(p.rows[at.row], p.columns[at.column]));
      if (filled.length) p.pages = filled;
    }
    return p;
  }

  private blank(rows: Band, columns: Band): boolean {
    const x0 = this.columns.at(columns.from), x1 = this.columns.at(columns.to + 1), y0 = this.rows.at(rows.from), y1 = this.rows.at(rows.to + 1);
    const on = (row: number, column: number, dx: number, dy: number, w: number, h: number) => { const x = this.columns.at(column) + dx, y = this.rows.at(row) + dy; return x < x1 && y < y1 && x + w > x0 && y + h > y0; };
    if (this.charts.some(({ chart: o }) => on(o.row, o.column, 0, 0, o.width, o.height)) || this.shapes.some((o) => on(o.row, o.column, o.dx, o.dy, o.width, o.height))
      || this.images.some((o) => on(o.row, o.column, 0, 0, o.in_cell ? 1 : o.width, o.in_cell ? 1 : o.height))
      || this.merges.some((m) => m.r0 <= rows.to && m.r1 >= rows.from && m.c0 <= columns.to && m.c1 >= columns.from && this.look(m.r0, m.c0))) return false;
    for (let r = rows.from; r <= rows.to; r++) {
      if (!this.height(r)) continue;
      // Text that begins before the page may run into it.
      let from = columns.from;
      if (from > 0 && !this.cell(r, from)) { let c = from - 1; while (c > 0 && !this.cell(r, c)) c--; if (this.spillEnd(r, c, from) >= from) return false; }
      for (; from <= columns.to; from++) if (this.width(from) && this.look(r, from)) return false;
    }
    return true;
  }

  /** What the page layout needs to know. */
  axes(setup: PageSetup): { rows: AxisIn; columns: AxisIn; headings: { width: number; height: number } } | null {
    if (!this.region) return null;
    const band = (run: PageSetup["repeat_rows"]): Band | null => (run ? { from: run.start, to: run.start + run.count - 1 } : null);
    return {
      rows: { band: this.region.rows, size: (r) => this.height(r), breaks: setup.row_breaks, repeat: band(setup.repeat_rows) },
      columns: { band: this.region.columns, size: (c) => this.width(c), breaks: setup.column_breaks, repeat: band(setup.repeat_columns) },
      headings: { width: Math.max(32, String(this.region.rows.to + 1).length * 8 + 16), height: ROW_H },
    };
  }
}
