// Regions in a sheet (backlog E8, docs/TARGET_ARCHITECTURE.md §6.3): a table, a result handle
// or a pinned lake read shown at an anchor cell, next to free cells. The layer answers the
// grid's per-cell questions for cells inside a region (header row, then rows), loads rows a
// page at a time, and keeps free-cell edits out of regions. The relation stays in DuckDB;
// the grid only draws it.

import { http, seg } from "./api";
import type { CellStyle } from "./protocol";

export interface RegionInfo {
  id: string;
  sheet: number;
  row: number;
  column: number;
  relation: { kind: "table"; name: string } | { kind: "handle"; handle: string } | { kind: "lake"; connection: string; source: string; snapshot: string };
  view: unknown;
  overlay: Record<string, unknown> | null;
}

interface Page { columns: string[]; rows: unknown[][]; total: number; editable: boolean }

const PAGE = 200;
/** Rows drawn at most per region, so a huge table cannot swallow the sheet. */
const MAX_DRAWN = 100_000;

interface Loaded {
  info: RegionInfo;
  columns: string[];
  total: number;
  editable: boolean;
  pages: Map<number, unknown[][]>;
  pending: Set<number>;
  /** Why it cannot be drawn (a lake region not read yet, a missing table). */
  problem?: string;
}

/** Where a cell falls in a region. */
export interface RegionHit { region: Loaded; header: boolean; row: number; col: number }

export const regionApi = {
  list: (wb: string) => http<RegionInfo[]>("GET", `/api/workbooks/${seg(wb)}/regions`),
  add: (wb: string, b: { sheet: number; row: number; column: number; relation: RegionInfo["relation"] }) => http<RegionInfo>("POST", `/api/workbooks/${seg(wb)}/regions`, b),
  remove: (wb: string, id: string) => http<void>("DELETE", `/api/workbooks/${seg(wb)}/regions/${seg(id)}`),
  move: (wb: string, id: string, row: number, column: number) => http<void>("PATCH", `/api/workbooks/${seg(wb)}/regions/${seg(id)}`, { row, column }),
  rows: (wb: string, id: string, offset: number, limit: number) => http<Page>("GET", `/api/workbooks/${seg(wb)}/regions/${seg(id)}/rows?offset=${offset}&limit=${limit}`),
  refresh: (wb: string, id: string) => http<{ handle: string; rows: number }>("POST", `/api/workbooks/${seg(wb)}/regions/${seg(id)}/refresh`),
};

function text(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

// Canvas colours (no CSS variables): translucent, so they read in light and dark themes.
const HEADER_STYLE: CellStyle = { b: true, fill: "rgba(80, 120, 220, 0.20)" } as CellStyle;
const BODY_STYLE: CellStyle = { fill: "rgba(80, 120, 220, 0.06)" } as CellStyle;

export class RegionLayer {
  private regions: Loaded[] = [];
  private workbook = "";
  private sheet = -1;
  private generation = 0;

  constructor(private changed: () => void) {}

  /** Load the regions of a sheet (and the first page of each). */
  async load(workbook: string, sheet: number): Promise<void> {
    this.workbook = workbook;
    this.sheet = sheet;
    const gen = ++this.generation;
    let all: RegionInfo[] = [];
    try { all = await regionApi.list(workbook); } catch { all = []; }
    if (gen !== this.generation) return;
    this.regions = all.filter((r) => r.sheet === sheet).map((info) => ({ info, columns: [], total: 0, editable: false, pages: new Map(), pending: new Set() }));
    await Promise.all(this.regions.map((r) => this.fetch(r, 0)));
    if (gen === this.generation) this.changed();
  }

  clear(): void {
    this.generation++;
    this.regions = [];
    this.sheet = -1;
  }

  list(): RegionInfo[] {
    return this.regions.map((r) => r.info);
  }

  private async fetch(r: Loaded, page: number): Promise<void> {
    if (r.pages.has(page) || r.pending.has(page)) return;
    r.pending.add(page);
    const gen = this.generation;
    try {
      const p = await regionApi.rows(this.workbook, r.info.id, page * PAGE, PAGE);
      if (gen !== this.generation) return;
      r.columns = p.columns;
      r.total = Math.min(p.total, MAX_DRAWN);
      r.editable = p.editable;
      r.problem = undefined;
      r.pages.set(page, p.rows);
    } catch (e) {
      r.problem = (e as Error).message;
    } finally {
      r.pending.delete(page);
    }
  }

  /** The region a cell is in, if any. A region with a problem occupies its anchor cell only. */
  hit(row: number, col: number): RegionHit | null {
    for (const r of this.regions) {
      const { row: r0, column: c0 } = r.info;
      const width = Math.max(1, r.columns.length);
      const height = 1 + r.total;
      if (row >= r0 && row < r0 + height && col >= c0 && col < c0 + width) {
        return { region: r, header: row === r0, row: row - r0 - 1, col: col - c0 };
      }
    }
    return null;
  }

  /** The last row any region reaches (the sheet grows to show it). */
  extentRows(): number {
    return this.regions.reduce((m, r) => Math.max(m, r.info.row + 1 + r.total), 0);
  }

  extentCols(): number {
    return this.regions.reduce((m, r) => Math.max(m, r.info.column + Math.max(1, r.columns.length)), 0);
  }

  /** What the grid draws in a region cell; undefined while its page loads. */
  cell(h: RegionHit): { text: string; align: "left" | "right" | "center" } | null | undefined {
    const r = h.region;
    if (r.problem && h.header && h.col === 0) return { text: `⚠ ${label(r.info)}: ${r.problem}`, align: "left" };
    if (h.header) return { text: r.columns[h.col] ?? "", align: "left" };
    const page = Math.floor(h.row / PAGE);
    const rows = r.pages.get(page);
    if (!rows) {
      void this.fetch(r, page).then(() => this.changed());
      return undefined;
    }
    const v = rows[h.row - page * PAGE]?.[h.col];
    return { text: text(v), align: typeof v === "number" ? "right" : "left" };
  }

  style(h: RegionHit): CellStyle {
    return h.header ? HEADER_STYLE : BODY_STYLE;
  }

  /** Load the pages rows [first, last] of every region need. */
  ensure(first: number, last: number): void {
    for (const r of this.regions) {
      const a = Math.max(0, first - r.info.row - 1);
      const b = Math.min(r.total - 1, last - r.info.row - 1);
      for (let p = Math.floor(a / PAGE); p <= Math.floor(Math.max(a, b) / PAGE); p++) {
        if (!r.pages.has(p)) void this.fetch(r, p).then(() => this.changed());
      }
    }
  }

  /** Forget loaded rows (after a change to a region's table) and load again. */
  async reload(): Promise<void> {
    if (this.sheet < 0) return;
    await this.load(this.workbook, this.sheet);
  }
}

export function label(info: RegionInfo): string {
  switch (info.relation.kind) {
    case "table": return `table ${info.relation.name}`;
    case "handle": return `result ${info.relation.handle}`;
    case "lake": return `${info.relation.source} @ ${info.relation.snapshot || "latest"}`;
  }
}
