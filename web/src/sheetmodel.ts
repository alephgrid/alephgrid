// What the grid shows of one sheet: the Tables in it and its ordinary cells, as one grid of
// addresses. A Table owns its columns: its header is row 0 and the record at view position p
// is in row p + 1. Each Table has a block cache of its records, the ordinary cells another
// one; `ensure` splits what is on screen between them.

import type { Rpc } from "./api";
import { MAX_SHEET_ROWS, RowCache, SheetCache, type FetchRpc, type KeptRows, type Region, type Write } from "./cache";
import { columnLetter, isNumericKind, rawText } from "./format";
import type { Cell, GridCell, GridTable, Pending } from "./grid";
import { Kept, type Was } from "./known";
import { decimalsOf, plainFormat, plainText, type Decimals } from "./plainnumbers";
import { cellColor, displayValue, emptyPresentation } from "./presentation";
import type { CellValue, Column, DisplayFormat, DraftCell, Presentation, RowBlock, SheetInfo, SheetTableInfo, SourceDrafts, Validation } from "./protocol";

const MIN_ROWS = 1000;
const MIN_COLS = 26;
/** Default width of a column of ordinary cells, and of the one that offers "Add column". */
export const COLUMN_WIDTH = 104;
export const ADD_COLUMN_WIDTH = 102;
export const HEADER_ROW_HEIGHT = 28;
/** What a header holds beside its name: the icon on the left, the caret on the right. */
export const HEADER_ROOM = 50;

let pen: CanvasRenderingContext2D | null = null;
/** The width of a header's name in the grid's own type. */
function nameWidth(name: string): number {
  pen ??= document.createElement("canvas").getContext("2d");
  if (!pen) return Math.ceil(name.length * 7);
  pen.font = `600 13px ${getComputedStyle(document.documentElement).getPropertyValue("--font-grid") || "sans-serif"}`;
  return Math.ceil(pen.measureText(name).width);
}

/** What waits to be sent to a connected Table's source, by record and column. */
export class Drafts {
  private readonly cells = new Map<string, DraftCell>();
  private readonly gone: Map<number, string | undefined>;
  private readonly fresh: Map<number, string | undefined>;

  constructor(readonly all: SourceDrafts) {
    for (const c of all.cells) this.cells.set(`${c.record}:${c.column}`, c);
    this.gone = new Map(all.deletes.map((d) => [d.record, d.conflict]));
    this.fresh = new Map(all.inserts.map((d) => [d.record, d.conflict]));
  }

  cell(record: number, column: string): DraftCell | undefined { return this.cells.get(`${record}:${column}`); }

  /** A new row that nobody wrote in yet: it does not call for attention as a filled one does. */
  blank(record: number): boolean { return this.fresh.has(record) && !this.fresh.get(record) && !this.all.cells.some((c) => c.record === record && !!c.after); }

  /** How a cell is marked, and why, for its tooltip and the screen reader. */
  mark(record: number, column: string): { pending: Pending; about: string } | undefined {
    const c = this.cell(record, column);
    if (c?.conflict) return { pending: "conflict", about: `Conflict: the source has ${c.theirs || "an empty cell"} now` };
    if (this.gone.has(record)) return this.gone.get(record) ? { pending: "conflict", about: `Conflict: ${this.gone.get(record)}` } : { pending: "deleted", about: "This row will be deleted at the source" };
    if (this.blank(record)) return undefined;
    if (this.fresh.has(record)) return this.fresh.get(record) ? { pending: "conflict", about: `Conflict: ${this.fresh.get(record)}` } : { pending: "new", about: "New row, not sent yet" };
    return c ? { pending: "changed", about: `Not sent yet. It was ${c.before || "empty"}` } : undefined;
  }
}

/** How the rows and columns of a Table lay when some of them were read last. `place` names that in `Kept`. */
interface Laid { columns: string[]; id: number; place: string; drafts?: Drafts | null }
let arrangements = 0;

/** One Table of the open sheet. */
export class TableArea {
  readonly cache: RowCache;
  presentation: Presentation = emptyPresentation();
  /** Validation rules of its columns (F.12). */
  rules: Validation[] = [];
  /** The structure generation its positions were last read at. */
  generation: number | undefined;
  /** Why the formula values it is ordered or filtered by are out of date, if they are. */
  stale: string | undefined;
  /** How many decimals each column of numbers shows, learned from its values (see `learn`), and
   *  the most it may show: settled by the first values seen, so that a column does not change
   *  its look when it is sorted or filtered. */
  private decimals = new Map<string, Decimals>();
  /** Changes that wait to be sent to its source; null when it has none, or no write-back. */
  drafts: Drafts | null = null;
  private asked = 0;
  /** The answer that last disagreed with `info`, so one difference asks for one reload. */
  private noticed = "";

  /** `laid`: until rows of it are read, what stands where is what the person saw there before, whatever the order is
   *  now. */
  constructor(public info: SheetTableInfo, sheet: () => number, private rpc: Rpc, private hooks: SheetModelHooks, kept: KeptRows, public laid?: Laid) {
    const read: FetchRpc = {
      revisions: rpc.revisions,
      call: async (_op, p) => {
        const from = p.column_start ?? 0;
        const blocks = await rpc.call("sheet_table_fetch", {
          sheet: sheet(), row_start: p.row_start + 1, row_count: p.row_count,
          column_start: this.c0 + from, column_count: Math.max(1, Math.min(p.column_count ?? Infinity, this.info.columns.length - from)),
        });
        const b = blocks.find((x) => x.table === this.info.name);
        if (!b) { hooks.moved(); return EMPTY(p.row_start, from); }
        const seen = `${b.view_id}:${b.view_rev}:${b.row_count}`;
        if (seen !== `${this.info.view_id}:${this.info.view_rev}:${this.info.row_count}` && seen !== this.noticed) {
          this.noticed = seen;
          hooks.moved();
        }
        this.generation = this.cache.viewGeneration = b.records.generation;
        if (this.stale !== b.records.stale) { this.stale = b.records.stale; hooks.staleChanged(); }
        const columns = this.info.columns.map((c) => c.name), had = this.laid?.columns.join("\n") === columns.join("\n") ? this.laid : undefined, id = had?.id ?? ++arrangements;
        this.laid = { id, columns: had?.columns ?? columns, place: `${id}:${rpc.drops}:${b.view_rev}:${b.records.generation}` };
        return { ...b.records, place: this.laid.place };
      },
    };
    this.cache = new RowCache(read, hooks.loaded, hooks.error, { kept });
    this.cache.reset(info.view_id, info.columns.length);
    this.cache.rows = info.row_count;
    if (this.writeBack) void this.loadDrafts();
  }

  /** This Table as it is shown now (see `SheetModel.picture`). */
  picture(): TableArea { return Object.assign(Object.create(TableArea.prototype) as TableArea, this, { cache: this.cache.picture() }); }

  /** Read again what waits to be sent; done when the newest answer is in. */
  loadDrafts(): Promise<void> { return this.reading = this.readDrafts(); }
  private reading: Promise<void> | undefined;

  private async readDrafts(): Promise<void> {
    const turn = ++this.asked, had = this.drafts?.all;
    // Without an answer (the connection was lost) they stay as they were shown.
    const all = this.writeBack ? await this.rpc.call("source_drafts", { table: this.name }).catch(() => had ?? null) : null;
    if (turn !== this.asked) return this.reading;
    this.drafts = all && (all.cells.length || all.inserts.length || all.deletes.length) ? new Drafts(all) : null;
    if (!had && !this.drafts) return;
    this.hooks.drafted(this);
    this.hooks.loaded();
  }

  get name(): string { return this.info.name; }
  /** Its first and last sheet column. */
  get c0(): number { return this.info.column_start; }
  get c1(): number { return this.info.column_start + this.info.columns.length - 1; }
  /** Changes when its rows are known to stand in another order, or to be more or fewer: all that
   *  can be told before the first of them are read and `generation` is known. */
  get order(): string { return `${this.info.view_rev}:${this.info.row_count}`; }
  /** The sheet row of its last record (0 when no record is shown). */
  get lastRow(): number { return this.info.row_count + (this.drafts?.all.inserts.length ?? 0); }
  get filtered(): boolean { return this.info.view.filters.length > 0; }
  get sorted(): boolean { return this.info.view.sort.length > 0; }
  get readOnly(): boolean { return this.info.source.read_only && !this.writeBack; }
  /** Connected, and what is typed waits until it is sent to the source. */
  get writeBack(): boolean { return this.info.source.kind === "connected" && !!this.info.source.write_back; }
  /** Records can be added by typing under the last one. */
  get canAppend(): boolean { return !this.readOnly && !this.filtered && !this.sorted; }

  column(c: number): Column | undefined { return this.info.columns[c - this.c0]; }
  /** The value in a record's cell, undefined while loading or outside the records. */
  value(r: number, c: number): CellValue | undefined {
    if (this.drafts) {
      const id = this.record(r - 1), d = id === undefined ? undefined : this.drafts.cell(id, this.info.columns[c - this.c0]?.name ?? "");
      if (d) return d.value;
      if (r > this.info.row_count) return this.isRecord(r) ? null : undefined;
    }
    return this.cache.value(r - 1, c - this.c0);
  }
  /** The id of the record at place `i`; a new row that waits to be sent has one below zero. */
  record(i: number): number | undefined { return i < this.info.row_count ? this.cache.record(i) : this.drafts?.all.inserts[i - this.info.row_count]?.record; }
  isRecord(r: number): boolean { return r >= 1 && r <= this.lastRow; }
  /** What was read last in a cell that is not read now. */
  was(r: number, c: number): Was | undefined {
    const { laid } = this, name = this.column(c)?.name ?? "", j = laid ? laid.columns.indexOf(name) : -1;
    const was = j < 0 ? undefined : this.cache.was(laid!.place, r - 1, j, laid!.columns.length);
    const draft = was?.record === undefined ? undefined : (this.drafts ?? laid!.drafts)?.cell(was.record, name);
    return draft ? { ...was, value: draft.value } : was;
  }

  /** Look at the values a frame shows, so that a column writes all its numbers with as many
   *  decimals: as many as they have, at most two, or three where all are below one. */
  learn(r0: number, r1: number, c: number): void {
    const col = this.column(c);
    if (!col || col.kind !== "number" || this.presentation.formats[col.name]) return;
    const known = this.decimals.get(col.name);
    if (known && known.digits >= known.most) return;
    const values: (CellValue | undefined)[] = [];
    for (let r = Math.max(1, r0); r <= Math.min(r1, this.lastRow); r++) values.push(this.value(r, c));
    const found = decimalsOf(values, known);
    if (found) this.decimals.set(col.name, found);
  }

  /** How a column of numbers is written when nobody chose a format; undefined for others. */
  plainFormat(col: Column): DisplayFormat | undefined {
    return plainFormat(col, this.decimals.get(col.name));
  }

  /** A value of a column as its cells show it. */
  shown(v: CellValue, col: Column): string {
    const chosen = this.presentation.formats[col.name];
    return chosen ? displayValue(v, col, chosen) : isNumericKind(col.kind) ? plainText(v, col, this.plainFormat(col)) : String(v ?? "");
  }

  /** Take over the server's current description, keeping the rows on screen where they may stay. */
  update(next: SheetTableInfo): void {
    const old = this.info, columns = JSON.stringify(old.columns) !== JSON.stringify(next.columns);
    this.info = next;
    this.cache.rows = next.row_count;
    if (columns) this.decimals.clear();
    if (columns) { this.cache.leave(); this.cache.reset(next.view_id, next.columns.length); }
    else if (old.view_rev !== next.view_rev) this.cache.rearranged();
    else if (old.row_count !== next.row_count || old.total_rows !== next.total_rows) this.cache.refresh();
    this.cache.viewId = next.view_id;
    if (this.writeBack || this.drafts) void this.loadDrafts();
  }

  /** This client added `count` records after sheet row `last`; the Table has `rows` now. */
  appended(last: number, rows: number, first: number | undefined, count: number, generation: number): void {
    this.info = { ...this.info, row_count: rows, total_rows: Math.max(this.info.total_rows, rows) };
    this.cache.rows = rows;
    this.generation = this.cache.viewGeneration = generation;
    // The new rows sit after the old last one; the next edit of them goes by record.
    if (first !== undefined) this.cache.learn(last, first, count, generation);
  }
}

const EMPTY = (row_start: number, column_start: number): RowBlock => ({ row_start, rows: [], ids: [], column_start, truncated: false, generation: NaN });

export interface SheetModelHooks {
  /** Cells arrived: draw again. */
  loaded(): void;
  error(e: Error): void;
  /** The server shows a Table differently than this model: read the sheets again. */
  moved(): void;
  staleChanged(): void;
  /** Other changes of a connected Table wait to be sent. */
  drafted(area: TableArea): void;
  /** The short label tag of a Table column (C1), or "". */
  tag(table: string, column: string): string;
  /** Whether a Table can get another column here (its "Add column" cell). */
  canAddColumn(area: TableArea): boolean;
}

export class SheetModel {
  readonly cells: SheetCache;
  tables: TableArea[] = [];
  info: SheetInfo | null = null;
  private cols: Column[] = [];
  /** Rows and columns shown beyond what is used, after going there. */
  private grown = { rows: 0, columns: 0 };
  /** What was read of Tables and is not shown now, and how each of them lay then, by its name. */
  private kept: KeptRows = new Kept();
  private left = new Map<string, Laid>();
  private leave(area: TableArea): void {
    area.cache.leave();
    if (area.laid) this.left.set(area.name, { ...area.laid, drafts: area.drafts });
  }
  private newArea(t: SheetTableInfo, laid = this.left.get(t.name)): TableArea { return new TableArea(t, () => this.info?.index ?? 0, this.rpc, this.hooks, this.kept, laid); }

  constructor(private rpc: Rpc, private hooks: SheetModelHooks) {
    this.cells = new SheetCache(rpc, hooks.loaded, hooks.error);
  }

  /** What is shown of the sheet now. Nothing that is read or written later changes it. */
  picture(): SheetModel {
    return Object.assign(Object.create(SheetModel.prototype) as SheetModel, this, { cells: this.cells.picture(), tables: this.tables.map((a) => a.picture()) });
  }

  /** Somebody else made this change: to the records of `table`, to ordinary cells, or to any of both. */
  changed(revision: number, what: { table: string } | "cells" | "all"): void {
    if (typeof what === "string") this.cells.theirs = Math.max(this.cells.theirs, revision);
    for (const a of this.tables) if (what === "all" || (typeof what === "object" && a.name === what.table)) a.cache.theirs = Math.max(a.cache.theirs, revision);
  }

  /** Whether somebody else changed something since `was`, a picture of this, was on the screen. */
  changedSince(was: SheetModel): boolean {
    return this.cells.theirs > was.cells.upTo || was.tables.some((a) => (this.named(a.name)?.cache.theirs ?? Infinity) > a.cache.upTo);
  }

  /** Show `info`'s sheet from scratch, or nothing. */
  open(info: SheetInfo | null): void {
    this.info = info;
    for (const a of this.tables) this.leave(a);
    this.tables = (info?.tables ?? []).map((t) => this.newArea(t));
    this.grown = { rows: 0, columns: 0 };
    this.layout();
    this.cells.reset(info?.id ?? -1, info?.index ?? 0, this.cols.length);
  }

  /** The open sheet as the server describes it now. Replies about one sheet leave `tables` out. */
  update(info: SheetInfo): void {
    const next = info.tables ?? this.info?.tables;
    this.info = { ...info, tables: next };
    this.cells.sheet = info.index;
    if (info.tables) {
      const was = this.tables, old = new Map(was.map((a) => [a.name, a]));
      for (const a of was) if (!info.tables.some((t) => t.name === a.name)) this.leave(a);
      this.tables = info.tables.map((t) => {
        const area = old.get(t.name);
        // It can have another name now.
        if (!area) return this.newArea(t, was.find((a) => a.info.view_id === t.view_id)?.laid);
        if (area.info.view_id !== t.view_id) this.rpc.aliasView(area.info.view_id, t.view_id);
        area.update(t);
        return area;
      });
    }
    this.layout();
  }

  private layout(): void {
    const used = Math.max(MIN_COLS, (this.info?.columns ?? 0) + 6, ...this.tables.map((a) => a.c1 + 7), this.grown.columns);
    const count = this.info ? Math.min(used, 16_384) : 0;
    if (this.cols.length !== count) this.cols = Array.from({ length: count }, (_, i) => ({ name: columnLetter(i), sql_type: "", kind: "text" as const }));
    this.cells.columns = count;
  }

  /** The sheet's columns by letter. */
  columns(): Column[] { return this.cols; }

  /** Rows the grid shows: a Table counts with every record, filtered out or not, so the
   *  scrollbar keeps its length while filters change. */
  rowCount(): number {
    if (!this.info) return 0;
    const records = this.tables.reduce((n, a) => Math.max(n, a.info.total_rows, a.lastRow), 0);
    return Math.max(MIN_ROWS, this.info.rows + (this.tables.length ? 20 : 200), this.tables.length ? records + 2 : 0, this.grown.rows);
  }

  /** Show at least these many rows and columns; true when columns were added. */
  grow(rows: number, columns: number): boolean {
    this.grown = { rows: Math.max(this.grown.rows, Math.min(rows, Math.max(MAX_SHEET_ROWS, this.rowCount()))), columns: Math.max(this.grown.columns, columns) };
    const before = this.cols.length;
    this.layout();
    return this.cols.length !== before;
  }

  /** The Table that owns column `c`. */
  at(c: number): TableArea | undefined { return this.tables.find((a) => c >= a.c0 && c <= a.c1); }
  /** A Table with a column in [c0, c1]. */
  over(c0: number, c1: number): TableArea | undefined { return this.tables.find((a) => a.c0 <= c1 && a.c1 >= c0); }
  named(name: string): TableArea | undefined { return this.tables.find((a) => a.name === name); }

  /** For the grid's lines. */
  gridTables(): GridTable[] {
    return this.tables.map((a) => ({ name: a.name, c0: a.c0, c1: a.c1, lastRow: a.lastRow, filtered: a.filtered, sorted: a.sorted, readOnly: a.readOnly }));
  }

  /** Load what one frame shows. */
  ensure(regions: Region[]): void {
    for (const a of this.tables) {
      a.cache.ensureAll(regions.flatMap((g) => {
        const part = { r0: Math.max(0, g.r0 - 1), r1: Math.min(g.r1, a.info.row_count) - 1, c0: Math.max(g.c0, a.c0) - a.c0, c1: Math.min(g.c1, a.c1) - a.c0 };
        return part.r0 <= part.r1 && part.c0 <= part.c1 ? [part] : [];
      }));
    }
    for (const a of this.tables) for (const g of regions) for (let c = Math.max(g.c0, a.c0); c <= Math.min(g.c1, a.c1); c++) a.learn(g.r0, g.r1, c);
    const ordinary: Region[] = [];
    for (const g of regions) {
      if (g.r0 >= MAX_SHEET_ROWS) continue;
      const r1 = Math.min(g.r1, MAX_SHEET_ROWS - 1);
      let from = g.c0;
      for (const a of this.tables) {
        if (a.c1 < from || a.c0 > g.c1) continue;
        if (a.c0 > from) ordinary.push({ r0: g.r0, r1, c0: from, c1: a.c0 - 1 });
        from = a.c1 + 1;
      }
      if (from <= g.c1) ordinary.push({ r0: g.r0, r1, c0: from, c1: g.c1 });
    }
    this.cells.ensureAll(ordinary);
  }

  /** What to draw in a cell: null when empty, undefined while an ordinary cell loads. */
  /** Formulas are shown in place of their results. */
  showsFormulas = false;
  /** How a formula of a cell is written for this person. */
  notation: (formula: string, r: number, c: number) => string = (formula) => formula;
  /** How a rule draws an ordinary cell: as a checkbox or as chips. */
  decorate: ((r: number, c: number, cell: GridCell) => GridCell) | null = null;

  cell(r: number, c: number): GridCell | null | undefined {
    const area = this.at(c);
    if (area) return this.tableCell(area, r, c);
    const cell = this.cells.cell(r, c);
    if (cell?.[2]?.startsWith("=") && this.showsFormulas) return { text: this.notation(cell[2], r, c), align: "left", code: true };
    if (!cell?.[0] && cell !== undefined && (this.cells.waits(r, c) || this.cells.expects(r, c))) return { text: "…", align: "right", stale: true, waiting: true };
    // A formula whose cells are still being worked out says 0, which nobody should read as a result.
    // The server marks every formula that reads one as waiting too.
    if (cell && this.cells.waits(r, c) && /^-?[$€£]?0([.,]0+)?%?$/.test(cell[0])) return { text: "…", align: cell[1], stale: true, waiting: true };
    if (cell) {
      const plain: GridCell = { text: cell[0], align: cell[1], ...(this.cells.waits(r, c) ? { stale: true } : {}) };
      return this.decorate && cell[0] ? this.decorate(r, c, plain) : plain;
    }
    if (r === 0 && cell === null && this.addsColumnTo(c)) return { text: "Add column", align: "left", kind: "add" };
    return cell;
  }

  /** The Table whose "Add column" cell is in column `c` (right of its last column), if any. */
  addsColumnTo(c: number): TableArea | undefined {
    const area = this.at(c - 1);
    return area && area.c1 === c - 1 && !this.at(c) && this.cells.cell(0, c) === null && this.hooks.canAddColumn(area) ? area : undefined;
  }

  /** The Table a formula typed in this cell would compute a column of: it is on a record's row,
   *  in the first column beside the Table or in one of its calculated columns. */
  computes(r: number, c: number): TableArea | undefined {
    const inside = this.at(c), area = inside ?? this.at(c - 1);
    if (!area || area.readOnly || area.writeBack || !area.isRecord(r)) return undefined;
    return !inside || (inside.column(c)!.formula && inside.column(c)!.formula_language === "sheet") ? area : undefined;
  }

  private tableCell(area: TableArea, r: number, c: number): GridCell {
    const col = area.column(c)!;
    if (r === 0) {
      const sort = area.info.view.sort.find((s) => s.column === col.name);
      return {
        text: col.name, align: "left", kind: "header", owned: true, field: col.name,
        ...(area.presentation.style?.startsWith("accent") ? { band: true } : {}),
        glyph: col.formula ? "formula" : isNumericKind(col.kind) ? "number" : col.kind === "text" ? "text" : col.kind === "bool" ? "bool" : "date",
        ...(sort ? { sort: sort.desc ? "desc" as const : "asc" as const } : {}),
        filtered: area.info.view.filters.some((f) => f.column === col.name),
        tag: this.hooks.tag(area.name, col.name),
      };
    }
    const align = isNumericKind(col.kind) || col.kind === "date" || col.kind === "datetime" ? "right" as const : "left" as const;
    const record = area.drafts && area.isRecord(r) ? area.record(r - 1) : undefined;
    const mark = record === undefined ? undefined : area.drafts!.mark(record, col.name);
    const blank: GridCell = { text: "", align, owned: true, field: col.name, computed: !!col.formula && area.isRecord(r), ...(r % 2 === 0 && area.isRecord(r) && area.presentation.style?.endsWith("banded") ? { band: true } : {}), ...mark };
    // A record that is being added is not one yet.
    if (!area.isRecord(r) && !area.cache.pending(r - 1, c - area.c0)) return blank;
    const v = area.value(r, c);
    if (v === undefined) return { ...blank, loading: true };
    if (v === null) return blank;
    if (typeof v === "boolean") return { ...blank, text: v ? "TRUE" : "FALSE", align: "center", kind: "check", on: v };
    // A formula column's error arrives as its code.
    if (col.formula && typeof v === "string" && /^#[A-Z0-9/]+[!?]?$/.test(v)) return { ...blank, text: v, align: "center" };
    const chosen = area.presentation.formats[col.name];
    if (!chosen && isNumericKind(col.kind)) return { ...blank, text: plainText(v, col, area.plainFormat(col)), ...(area.presentation.rules.length ? { fill: cellColor(v, col.name, area.presentation.rules) } : {}) };
    const fill = area.presentation.rules.length ? cellColor(v, col.name, area.presentation.rules) : undefined;
    return { ...blank, text: displayValue(v, col, chosen), ...(chosen ? { exact: true } : {}), ...(fill ? { fill } : {}) };
  }

  /** The cell's text as edited: a formula's source, a value unformatted, a header's name. */
  editText(r: number, c: number): string {
    const area = this.at(c);
    if (area) {
      if (r === 0) return area.column(c)!.name;
      const formula = area.isRecord(r) ? area.column(c)!.formula : undefined;
      if (formula) return formula.startsWith("=") ? formula : `=${formula}`;
      const v = area.isRecord(r) || this.pending(r, c) ? area.value(r, c) : undefined;
      return v === undefined ? "" : rawText(v);
    }
    const cell = this.cells.cell(r, c);
    return cell ? cell[2] ?? cell[0] : "";
  }

  /** What an edit is checked against on the server: the value shown now, undefined while it is
   *  loading or for a record about to be added. */
  base(r: number, c: number): CellValue | undefined {
    const area = this.at(c);
    if (area) return area.isRecord(r) ? area.value(r, c) : undefined;
    const cell = this.cells.cell(r, c);
    return cell === undefined ? undefined : cell === null ? "" : cell[2] ?? cell[0];
  }

  /** What was read last in a cell that is not read now (see known.ts). */
  was(r: number, c: number): Was | undefined {
    const area = this.at(c);
    return area ? area.was(r, c) : this.cells.was(r, c);
  }
  /** Whether the cell is on the screen or close to it, read or not. */
  inView(r: number, c: number): boolean {
    const area = this.at(c);
    return area ? r > 0 && area.cache.shows(r - 1, c - area.c0) : this.cells.shows(r, c);
  }

  /** Whether an entry of this client in the cell is still being saved. */
  pending(r: number, c: number): boolean {
    const area = this.at(c);
    return area ? area.cache.pending(r - 1, c - area.c0) : this.cells.pending(r, c);
  }

  /** The latest entry of this client in the cell that is still being saved. */
  last(r: number, c: number): Write | undefined {
    const area = this.at(c);
    return area ? area.cache.last(r - 1, c - area.c0) : this.cells.last(r, c);
  }

  /** Whether what the cell holds is known: it was read, or this client wrote it. */
  known(r: number, c: number): boolean {
    const area = this.at(c);
    return area ? r === 0 || !area.isRecord(r) || !!area.column(c)!.formula || area.value(r, c) !== undefined : this.cells.cell(r, c) !== undefined;
  }

  /** The last used row and column, a Table's records included. */
  lastUsed(): Cell {
    return {
      r: this.tables.reduce((n, a) => Math.max(n, a.lastRow), Math.max(0, (this.info?.rows ?? 0) - 1)),
      c: this.tables.reduce((n, a) => Math.max(n, a.c1), Math.max(0, (this.info?.columns ?? 0) - 1)),
    };
  }

  /** Where Ctrl/Cmd and an arrow goes, without asking the server which cells are filled: the
   *  edge of the Table or of the used cells first. */
  edge(from: Cell, dr: number, dc: number): Cell {
    const lastRow = Math.max(0, this.rowCount() - 1), lastCol = Math.max(0, this.cols.length - 1);
    const area = this.at(from.c);
    if (dr) {
      // Up stops at the first record, then at the header.
      const stops = area ? [0, Math.min(1, area.lastRow), area.lastRow, ...(area.canAppend ? [area.lastRow + 1] : [])] : [0, Math.max(0, (this.info?.rows ?? 0) - 1), Math.min(lastRow, MAX_SHEET_ROWS - 1)];
      const next = dr > 0 ? stops.find((s) => s > from.r) ?? from.r : [...stops].reverse().find((s) => s < from.r) ?? 0;
      return { r: Math.min(next, lastRow), c: from.c };
    }
    const stops = [...new Set([0, ...this.tables.flatMap((a) => [a.c0, a.c1]), Math.max(0, (this.info?.columns ?? 0) - 1), lastCol])].sort((a, b) => a - b);
    return { r: from.r, c: dc > 0 ? stops.find((s) => s > from.c) ?? lastCol : [...stops].reverse().find((s) => s < from.c) ?? 0 };
  }

  rowIsNew(r: number): "filled" | "blank" | null {
    const t = this.tables.find((t) => !!t.drafts && r > t.info.row_count && t.isRecord(r)), id = t?.record(r - 1);
    return !t ? null : id !== undefined && t.drafts!.blank(id) ? "blank" : "filled";
  }

  frozenRows(): number { return Math.max(this.info?.frozen_rows ?? 0, this.tables.length ? 1 : 0); }

  frozenColumns(): number {
    const first = this.tables[0];
    return Math.max(this.info?.frozen_columns ?? 0, first && first.c0 === 0 ? first.presentation.frozen : 0);
  }

  /** The default width of column `c`. */
  columnWidth(c: number): number {
    const area = this.at(c);
    if (!area) return this.at(c - 1)?.c1 === c - 1 ? ADD_COLUMN_WIDTH : COLUMN_WIDTH;
    const col = area.column(c)!;
    if (area.presentation.hidden.includes(col.name)) return 0;
    const tag = this.hooks.tag(area.name, col.name);
    // The type's icon, the name and the caret of the header.
    const byName = nameWidth(col.name) + HEADER_ROOM + (tag ? tag.length * 7 + 14 : 0) + (area.info.view.sort.some((x) => x.column === col.name) ? 16 : 0);
    const [min, max] = isNumericKind(col.kind) ? [88, 220] : col.kind === "bool" ? [80, 200] : col.kind === "datetime" ? [152, 320] : col.kind === "date" ? [96, 320] : [80, 320];
    return Math.max(min, Math.min(max, byName));
  }
}
