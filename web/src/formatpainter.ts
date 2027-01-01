// The format painter: takes the look of the selected cells and gives it to the next cells that
// are selected, once, or again and again until Escape. A Table's column takes
// what a column can hold, for every row: number format, text format, colours and colour rules. Every paint is one change on the server, so one undo step.

import { columnLetter, isNumericKind } from "./format";
import type { Grid, Range } from "./grid";
import { codeOfFormat, formatFromCode } from "./presentation";
import type { CellArea, CellStyle, Column, ColumnColorRule, DisplayFormat, PastedCell, Presentation } from "./protocol";
import type { TableArea } from "./sheetmodel";
import type { Rpc } from "./api";
import { nextTurn } from "./cache";
import { conditionsFor } from "./shell/columnrules";
import { el } from "./ui";

interface PainterHost {
  rpc(): Rpc;
  grid(): Grid;
  /** The open sheet: its position now, its id, and its last used row. */
  sheet(): { id: number; index: number; rows: number } | null;
  indexOf(id: number): number | null;
  /** The Table with a column among these, if any. */
  over(c0: number, c1: number): TableArea | undefined;
  layout(sheet: number, r0: number, r1: number): Promise<number | null>;
  /** Why a paint of this many cells, sent as this, is too large, or null. */
  tooLarge(cells: number, frame: unknown): string | null;
  /** Run a change of the sheet after the ones before it. */
  inOrder<T>(work: () => Promise<T>): Promise<T>;
  saveLook(area: TableArea, patch: Partial<Presentation>): Promise<void>;
  /** The cells were painted: read the sheet again. */
  painted(area: CellArea): Promise<void>;
  failed(e: unknown): Promise<void>;
  refuse(message: string): void;
  changed(): void;
}

interface ColumnLook { code: string; format?: DisplayFormat; style?: CellStyle; rules?: ColumnColorRule[]; table?: string }

interface Source {
  sheet: number;
  range: Range;
  area: CellArea;
  layout: number | null;
  /** A Table's columns: the number format, text format and colour rules of each. */
  columns: ColumnLook[] | null;
}

const areaOf = (r: Range): CellArea => ({ row: r.r0, column: r.c0, rows: r.r1 - r.r0 + 1, columns: r.c1 - r.c0 + 1 });
const address = (r: Range) => `${columnLetter(r.c0)}${r.r0 + 1}${r.r0 === r.r1 && r.c0 === r.c1 ? "" : `:${columnLetter(r.c1)}${r.r1 + 1}`}`;

/** Whether a column of this kind can be shown so: no dates on amounts, nor decimals on words. */
const suits = (f: DisplayFormat, c: Column) => (f.kind === "date" || f.kind === "datetime" ? c.kind === "date" || c.kind === "datetime" : isNumericKind(c.kind));

/** What a column can hold of a cell's format. */
export function columnStyle(s: CellStyle | undefined): CellStyle | undefined {
  const out: CellStyle = { ...(s?.b ? { b: true } : {}), ...(s?.i ? { i: true } : {}), ...(s?.u ? { u: true } : {}), ...(s?.s ? { s: true } : {}), ...(s?.color ? { color: s.color } : {}), ...(s?.fill ? { fill: s.fill } : {}), ...(s?.h && ["left", "center", "right"].includes(s.h) ? { h: s.h } : {}), ...(s?.wrap ? { wrap: true } : {}) };
  return Object.keys(out).length ? out : undefined;
}

export class FormatPainter {
  readonly hint = el("div", { class: "paint-hint", role: "status", hidden: true });
  private source: Source | null = null;
  private stays = false;
  private queue: Promise<void> = Promise.resolve();
  private readonly escape = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || e.defaultPrevented || !this.source) return;
    e.preventDefault();
    this.stop();
  };

  constructor(private host: PainterHost) {}

  get on(): boolean { return !!this.source; }

  /** A press of the button: the first starts (or ends) it, the second of a double press keeps it on. */
  press(clicks: number): void {
    if (clicks > 1 && this.source) { this.stays = true; this.show(); this.host.grid().focus(); }
    else if (this.source) this.stop();
    else this.start(clicks > 1);
  }

  start(stays = false): void {
    const at = this.host.sheet(), grid = this.host.grid();
    if (!at) return;
    const range = grid.selection(), table = this.host.over(range.c0, range.c1);
    range.r1 = Math.max(range.r0, Math.min(range.r1, at.rows - 1));
    let columns: Source["columns"] = null;
    if (table) {
      // What lies beside the Table is left out.
      range.c0 = Math.max(range.c0, table.c0);
      range.c1 = Math.min(range.c1, table.c1);
      columns = Array.from({ length: range.c1 - range.c0 + 1 }, (_, i) => {
        const col = table.column(range.c0 + i)!, format = table.presentation.formats[col.name];
        const { styles, colors } = table.presentation;
        return { format, style: styles?.[col.name], rules: (colors ?? []).filter((x) => x.column === col.name), table: table.name, code: codeOfFormat(format) || (col.kind === "date" ? "yyyy-mm-dd" : col.kind === "datetime" ? "yyyy-mm-dd hh:mm" : "") };
      });
      range.r1 = range.r0;
    }
    this.source = { sheet: at.id, range, area: areaOf(range), layout: null, columns };
    this.stays = stays;
    document.addEventListener("keydown", this.escape);
    grid.setPainting(() => this.paint());
    this.show();
    grid.focus();
    if (!table) void this.host.layout(at.index, range.r0, range.r1).then((l) => { if (this.source?.range === range) this.source.layout = l; });
  }

  stop(): void {
    if (!this.source) return;
    this.source = null;
    document.removeEventListener("keydown", this.escape);
    this.host.grid().setPainting(null);
    this.show();
  }

  /** Another sheet is open, or the grid was drawn anew: the source is outlined on its own sheet. */
  show(done = ""): void {
    const s = this.source, grid = this.host.grid();
    grid.setPaintSource(s && this.host.sheet()?.id === s.sheet ? s.range : null);
    this.hint.hidden = !s;
    this.hint.replaceChildren(...(s ? [el("b", {}, "Format painter"), el("span", {}, done || (this.stays ? "Stays on until Esc" : "Select cells to paint, Esc to stop"))] : []));
    this.hint.title = s ? `Copies the format of ${address(s.range)}. Drag over cells, or select them with the keys and press Enter. Esc stops.` : "";
    this.host.changed();
  }

  /** The person selected cells: they take the format. */
  private paint(): void {
    const source = this.source, at = this.host.sheet();
    if (!source || !at) return;
    const target = this.host.grid().selection(), once = !this.stays, made = nextTurn();
    if (once) this.stop();
    this.queue = this.queue.then(async () => {
      try {
        const done = await this.apply(source, at.id, target, made);
        if (done && this.source === source) this.show(`Painted ${done}. Stays on until Esc`);
      } catch (e) { await this.host.failed(e); }
    });
  }

  /** `made`: when the person painted. Nobody checks what look the cells have by then. */
  private async apply(source: Source, sheetId: number, to: Range, made: number): Promise<string | null> {
    const sheet = this.host.indexOf(sheetId), from = this.host.indexOf(source.sheet);
    if (sheet === null || from === null) { this.host.refuse("Nothing was painted: the sheet is gone."); return null; }
    const { area } = source, one = to.r0 === to.r1 && to.c0 === to.c1;
    // One cell stands for as many as were copied.
    const target = one ? { ...to, r1: to.r0 + area.rows - 1, c1: to.c0 + area.columns - 1 } : { ...to };
    const table = this.host.over(target.c0, target.c1);
    if (table) return this.paintTable(source, from, table, target);
    const size = areaOf(target), cells = size.rows * size.columns;
    const layout = await this.host.layout(sheet, target.r0, target.r1);
    if (layout === null) return null;
    if (!source.columns) {
      // A smaller selection takes the first of the copied cells; over a larger one the server
      // repeats them, borders and all.
      const cut = { ...area, rows: Math.min(area.rows, size.rows), columns: Math.min(area.columns, size.columns) };
      const large = this.host.tooLarge(cells, null);
      if (large) { this.host.refuse(large); return null; }
      await this.host.inOrder(() => this.host.rpc().request("sheet_paste", { from_sheet: from, source: cut, sheet, row: size.row, column: size.column, rows: size.rows, columns: size.columns, mode: "formats", layout, ...(source.layout !== null ? { source_layout: source.layout } : {}) }, { made }));
    } else {
      // The copied cells are repeated over the larger selection, in one change.
      const pattern = [source.columns.map((c): PastedCell => ({ value: "", ...(c.code || c.style ? { style: { ...c.style, ...(c.code ? { num_fmt: c.code } : {}) } } : {}) }))];
      const params = { sheet, row: size.row, column: size.column, mode: "formats" as const, layout };
      const row = JSON.stringify(pattern[0]).length * size.columns / pattern[0].length;
      const early = this.host.tooLarge(cells, null) ?? (row * size.rows > 64_000_000 ? this.host.tooLarge(Infinity, null) : null);
      if (early) { this.host.refuse(early); return null; }
      const all = Array.from({ length: size.rows }, (_, i) => Array.from({ length: size.columns }, (_, j) => pattern[i % pattern.length][j % pattern[0].length]));
      const large = this.host.tooLarge(cells, { op: "sheet_paste_cells", ...params, cells: all });
      if (large) { this.host.refuse(large); return null; }
      await this.host.inOrder(() => this.host.rpc().request("sheet_paste_cells", { ...params, cells: all }, { made }));
    }
    await this.host.painted(size);
    return address(target);
  }

  /** A block's styles as the server has them: what is out of view is not on this page. */
  private async styles(sheet: number, a: CellArea): Promise<(CellStyle | undefined)[][]> {
    const block = await this.host.rpc().call("sheet_fetch", { sheet, row_start: a.row, row_count: a.rows, column_start: a.column, column_count: a.columns });
    const out: (CellStyle | undefined)[][] = Array.from({ length: a.rows }, () => Array.from({ length: a.columns }, () => undefined));
    for (const s of block.styles ?? []) if (out[s.row - a.row] && s.column >= a.column && s.column < a.column + a.columns) out[s.row - a.row][s.column - a.column] = s.style;
    return out;
  }

  /** A Table's columns take the formats, each for every row. */
  private async paintTable(source: Source, from: number, table: TableArea, to: Range): Promise<string | null> {
    const columns = source.columns ?? (await this.styles(from, { ...source.area, rows: 1 }))[0].map((s): ColumnLook => ({ code: s?.num_fmt ?? "", style: columnStyle(s) }));
    const formats = { ...table.presentation.formats }, styles = { ...table.presentation.styles };
    let colors = [...(table.presentation.colors ?? [])];
    const c0 = Math.max(to.c0, table.c0), c1 = Math.min(to.c1, table.c1);
    let painted = 0;
    for (let c = c0; c <= c1; c++) {
      const col = table.column(c)!, { code, format, style, rules, table: from } = columns[(c - to.c0) % columns.length];
      const next = format ?? formatFromCode(code, formats[col.name]);
      // A number format that a column cannot have, or that does not suit it, stays behind.
      if (next && suits(next, col)) formats[col.name] = { ...next }; else if (next === null) delete formats[col.name];
      if (style) styles[col.name] = { ...style }; else delete styles[col.name];
      if (rules) {
        const fits = conditionsFor(col), number = isNumericKind(col.kind);
        colors = [...colors.filter((x) => x.column !== col.name), ...rules.filter((x) => (x.condition === "scale" || x.condition === "bar" ? number : fits.includes(x.condition)) && (x.condition !== "formula" || from === table.name)).map((x) => ({ ...x, column: col.name }))];
      }
      painted++;
    }
    if (!painted) return null;
    await this.host.saveLook(table, { formats, styles, colors });
    return c0 === c1 ? table.column(c0)!.name : `${columnLetter(c0)}:${columnLetter(c1)}`;
  }
}
