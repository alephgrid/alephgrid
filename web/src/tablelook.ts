// How a Table's columns look on the sheet: their text format, their colour rules, bands. A
// rule is worked out from the values the grid has. The numbers of the whole column that it goes
// by come from the server once for each change of the data; which records repeat a value or meet
// a formula come for a block of rows at a time, when it is first shown.

import type { Rpc } from "./api";
import type { Region } from "./cache";
import { isNumericKind } from "./format";
import type { CellStyle, CellValue, Column, ColumnColorRule, ColumnRuleValue, Presentation } from "./protocol";
import type { TableArea } from "./sheetmodel";
import { onTheme, ruleFill, scaleColor, type CellBar } from "./sheetrules";

/** Rows asked about beyond the ones shown, so that slow scrolling waits for nothing. */
const AHEAD = 200;
const MOST = 5_000;
/** Records remembered before starting over. */
const KEPT = 200_000;

const isDay = (c: Column) => c.kind === "date" || c.kind === "datetime";

/** A value as a number that sorts as the column does; null when it has none. */
export function rank(v: CellValue | undefined, col: Column): number | null {
  if (v === null || v === undefined || v === "" || typeof v === "boolean") return null;
  if (isNumericKind(col.kind)) { const n = Number(v); return Number.isNaN(n) ? null : n; }
  if (!isDay(col)) return null;
  const t = String(v).trim().replace(" ", "T").replace(/([+-]\d{2})$/, "$1:00");
  const n = Date.parse(t.length <= 10 ? `${t}T00:00:00Z` : /(Z|[+-]\d{2}:?\d{2})$/.test(t) ? t : `${t}Z`);
  return Number.isNaN(n) ? null : n;
}

/** Whether a value meets a condition that needs nothing but the value, and `at`, the number the
 *  server worked out for the column. Undefined: only the server can say. */
export function meets(x: ColumnColorRule, v: CellValue, col: Column, at?: ColumnRuleValue): boolean | undefined {
  const n = () => rank(v, col), to = (t: string | undefined) => rank(t ?? null, col);
  const text = () => (v === null ? "" : typeof v === "boolean" ? (v ? "true" : "false") : String(v).toLowerCase());
  const against = (other: number | null, test: (a: number, b: number) => boolean) => { const a = n(); return a !== null && other !== null && test(a, other); };
  switch (x.condition) {
    case "greater": return against(to(x.value), (a, b) => a > b);
    case "less": return against(to(x.value), (a, b) => a < b);
    case "between": {
      const p = to(x.value), q = to(x.and);
      return p !== null && q !== null && against(Math.min(p, q), (a, b) => a >= b) && against(Math.max(p, q), (a, b) => a <= b);
    }
    case "equal": return isNumericKind(col.kind) || isDay(col) ? against(to(x.value), (a, b) => a === b) : v !== null && text() === x.value.toLowerCase();
    case "contains": return text().includes(x.value.toLowerCase());
    case "empty": return v === null || v === "";
    case "not_empty": return v !== null && v !== "";
    case "top": return against(rank(at?.at ?? null, col), (a, b) => a >= b);
    case "bottom": return against(rank(at?.at ?? null, col), (a, b) => a <= b);
    case "above_average": return against(rank(at?.at ?? null, col), (a, b) => a > b);
    case "below_average": return against(rank(at?.at ?? null, col), (a, b) => a < b);
    case "scale": case "bar": return n() !== null;
    default: return undefined;
  }
}

const asked = (x: ColumnColorRule) => x.condition === "duplicate" || x.condition === "unique" || x.condition === "formula";
const measured = (x: ColumnColorRule) => ["top", "bottom", "above_average", "below_average", "scale", "bar"].includes(x.condition);

/** One Table's rules, with what the server said about them. */
class Look {
  values = new Map<number, ColumnRuleValue>();
  /** By rule: the records that meet it. They stay until a newer answer is in. */
  marks = new Map<number, Set<number>>();
  problems = new Map<number, string>();
  known = new Set<number>();
  waiting = new Set<number>();
  version = 0;
  by = new Map<string, [number, ColumnColorRule][]>();
  constructor(readonly of: Presentation) {
    for (const [i, x] of (of.colors ?? []).entries()) this.by.set(x.column, [...(this.by.get(x.column) ?? []), [i, x]]);
  }
  get asks(): boolean { return (this.of.colors ?? []).some(asked); }
}

export class TableLooks {
  private looks = new Map<string, Look>();
  private timer = 0;

  /** `paper`: colours for the light page, whatever the theme. */
  constructor(private rpc: Rpc, private tables: () => TableArea[], private redraw: () => void, private paper = false) {}

  dispose(): void { clearTimeout(this.timer); this.looks.clear(); }

  private look(area: TableArea): Look {
    let l = this.looks.get(area.name);
    if (l?.of !== area.presentation) {
      const old = l;
      this.looks.set(area.name, l = new Look(area.presentation));
      // The same rules, read again: what is known of them holds until it is asked again.
      if (old && JSON.stringify(old.of.colors) === JSON.stringify(l.of.colors)) { l.values = old.values; l.marks = old.marks; l.problems = old.problems; }
      void this.measure(area, l);
    }
    return l;
  }

  /** Data changed: the numbers and marks may be others. The old ones stay until the new are in. */
  changed(): void {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => {
      for (const area of this.tables()) {
        const l = this.look(area);
        l.version++;
        l.known.clear(); l.waiting.clear();
        void this.measure(area, l);
      }
      this.redraw();
    }, 150);
  }

  private async measure(area: TableArea, l: Look): Promise<void> {
    if (!(l.of.colors ?? []).some(measured)) return;
    const version = l.version;
    try {
      const list = await this.rpc.call("table_rule_values", { table: area.name });
      if (this.looks.get(area.name) !== l || l.version !== version) return;
      l.values = new Map(list.map((v) => [v.rule, v]));
      this.redraw();
    } catch { /* drawn without them */ }
  }

  /** Ask about the records these rows show, a block at a time. */
  ensure(regions: Region[]): void {
    for (const area of this.tables()) {
      const l = this.look(area);
      if (!l.asks) continue;
      const want = new Set<number>();
      let due = false;
      for (const g of regions) {
        if (g.c0 > area.c1 || g.c1 < area.c0) continue;
        for (let r = Math.max(1, g.r0 - AHEAD); r <= Math.min(area.info.row_count, g.r1 + AHEAD) && want.size < MOST; r++) {
          const id = area.record(r - 1);
          if (id === undefined || id < 0 || l.known.has(id) || l.waiting.has(id)) continue;
          want.add(id);
          due ||= r >= g.r0 && r <= g.r1;
        }
      }
      if (due) void this.mark(area, l, [...want]);
    }
  }

  /** Everything these rows need, for paper: `ensure` asks only about what is in view. */
  async readAll(regions: Region[]): Promise<void> {
    for (const area of this.tables()) {
      const l = this.look(area), ids = new Set<number>();
      await this.measure(area, l);
      if (!l.asks) continue;
      for (const g of regions) if (g.c0 <= area.c1 && g.c1 >= area.c0) for (let r = Math.max(1, g.r0); r <= Math.min(area.info.row_count, g.r1); r++) {
        const id = area.record(r - 1);
        if (id !== undefined && id >= 0 && !l.known.has(id)) ids.add(id);
      }
      const list = [...ids];
      for (let i = 0; i < list.length; i += MOST) await this.mark(area, l, list.slice(i, i + MOST));
    }
  }

  private async mark(area: TableArea, l: Look, records: number[]): Promise<void> {
    if (l.known.size > KEPT) { l.known.clear(); l.marks.clear(); }
    const version = l.version;
    for (const id of records) l.waiting.add(id);
    try {
      const list = await this.rpc.call("table_rule_marks", { table: area.name, records });
      if (this.looks.get(area.name) !== l || l.version !== version) return;
      for (const m of list) {
        const set = l.marks.get(m.rule) ?? new Set<number>();
        for (const id of records) set.delete(id);
        for (const id of m.records) set.add(id);
        l.marks.set(m.rule, set);
        if (m.problem) l.problems.set(m.rule, m.problem); else l.problems.delete(m.rule);
      }
      for (const id of records) { l.known.add(id); l.waiting.delete(id); }
      this.redraw();
    } catch {
      // Not asked again at once: the next change of the data, or a little time, tries again.
      window.setTimeout(() => { if (l.version === version) for (const id of records) l.waiting.delete(id); }, 5_000);
    }
  }

  /** Why a rule of a Table no longer works, if it does not. */
  problem(table: string, rule: number): string | undefined { return this.looks.get(table)?.problems.get(rule); }

  private met(l: Look, i: number, x: ColumnColorRule, area: TableArea, r: number, v: CellValue, col: Column): boolean {
    const own = meets(x, v, col, l.values.get(i));
    if (own !== undefined) return own;
    const id = area.record(r - 1);
    return id !== undefined && !!l.marks.get(i)?.has(id);
  }

  /** A record cell's format: its column's, and the fill of the newest rule it meets. */
  style(area: TableArea, r: number, c: number): CellStyle | undefined {
    const col = area.column(c);
    if (!col || r < 1) return undefined;
    const p = area.presentation, l = this.look(area);
    let own: CellStyle | undefined = p.styles?.[col.name];
    if (p.bold_first && c === area.c0) own = { ...own, b: true };
    const rules = l.by.get(col.name);
    if (!rules || !area.isRecord(r)) return own;
    const v = area.value(r, c);
    if (v === undefined) return own;
    for (let k = rules.length - 1; k >= 0; k--) {
      const [i, x] = rules[k];
      if (x.condition === "bar" || !this.met(l, i, x, area, r, v, col)) continue;
      if (x.condition !== "scale") return { ...own, fill: ruleFill(x.color, this.paper) };
      const at = l.values.get(i);
      if (x.scale && at?.low !== undefined && at.high !== undefined) return { ...own, fill: onTheme(scaleColor(x.scale, { rule: i, low: at.low, mid: at.mid, high: at.high }, rank(v, col)!), this.paper) };
    }
    return own;
  }

  bar(area: TableArea, r: number, c: number): CellBar | undefined {
    const col = area.column(c), l = this.look(area), rules = col && l.by.get(col.name);
    if (!rules || !area.isRecord(r)) return undefined;
    for (let k = rules.length - 1; k >= 0; k--) {
      const [i, x] = rules[k];
      if (!x.bar) continue;
      const at = l.values.get(i), n = rank(area.value(r, c), col!);
      if (at?.low === undefined || at.high === undefined || n === null) return undefined;
      const low = at.low, span = at.high - low || 1, share = (y: number) => Math.max(0, Math.min(1, (y - low) / span));
      return { zero: share(0), end: share(n), axis: low < 0 };
    }
    return undefined;
  }
}
