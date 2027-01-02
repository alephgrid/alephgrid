// Everyday work on cells: AutoSum, inserting and deleting cells, sorting by several levels,
// colours in the filter popup, today's date and the time, and Refresh all.
import { sourcesApi } from "./sources";
import type { Aim, Seen } from "./aim";
import type { Rpc } from "./api";
import { isMac } from "./commands";
import { TOTALS, totalAt, totalFormula, totalsOf, type SumSource, type Total } from "./autosum";
import { shiftDialog, type ShiftChoice } from "./cellshift";
import { ruleFilters, type ColorChoice } from "./filtercolors";
import { columnLetter } from "./format";
import type { Cell, Range } from "./grid";
import type { CellArea, ColorFilter, Filter, MaterializedTable, SheetInfo, SortBy, SortKey } from "./protocol";
import { refreshAll, type Refreshable } from "./refreshall";
import { guessKind } from "./filterpopup";
import { sortDialog } from "./sortdialog";
import type { TableArea } from "./sheetmodel";
import { toast, toastError, type MenuItem } from "./ui";

export interface CellToolsHost {
  rpc: Rpc;
  workbook: string;
  sheet(): number | null;
  sheets(): SheetInfo[];
  selection(): Range;
  active(): Cell;
  /** Whole rows or columns are selected. */
  entire(): "rows" | "columns" | null;
  select(range: Range): void;
  focus(): void;
  sums: SumSource;
  /** The shown text of an ordinary cell. */
  text(r: number, c: number): string;
  /** Whether what it holds is text: headings are. */
  isText(r: number, c: number): boolean;
  /** Open the editor of the active cell with this in it, and select `from` to `to` of it. */
  edit(text: string, from: number, to: number): void;
  /** What was typed or undone last is in the cells. */
  settled(): Promise<void>;
  /** What the command is for that is given now: one that waits before it commits takes it along (see aim.ts). */
  aim(): Aim;
  commit(edits: { r: number; c: number; value: string }[], aim?: Aim): Promise<boolean>;
  /** The layout in which the person saw the rows; null when it is out of date (and that was said). */
  layout(sheet: number, r0: number, r1: number): Seen<number> | null;
  /** Send a change that goes over `area`, whatever is there. `again`: asked first when the person did not see what that is,
   *  and this sends it then. */
  enter(sheet: number, area: CellArea, work: (made: number) => Promise<unknown>, again: (() => void) | undefined): Promise<void>;
  /** The Table with a column among these, or undefined. */
  over(c0: number, c1: number): TableArea | undefined;
  /** Insert rows into a table above the selected ones, as many as they are, or delete those. */
  tableRows(what: "insert" | "delete", area: TableArea): Promise<void>;
  /** The Table to act on. */
  table(): TableArea | undefined;
  setView(area: TableArea, view: { sort: SortKey[]; filters: Filter[] }): Promise<void>;
  /** Insert or delete whole rows or columns. */
  lines(what: "insert" | "delete", axis: "rows" | "columns", at: number, count: number): Promise<void>;
  /** Why whole columns cannot be, or false. */
  fixedColumns(at: number, remove: number): string | false;
  refuse(message: string): void;
  /** Why this person cannot change the workbook, or false. */
  locked(): false | string;
  refresh(): Promise<void>;
  /** Do what moves rows or columns: what is typed meanwhile waits for it. */
  rearranging<T>(work: () => Promise<T>): Promise<T>;
  conflict(e: unknown): Promise<void>;
  kept(): MaterializedTable[];
  /** What is being done, in the status row; null when it is over. */
  busy(text: string | null): void;
  /** Read what changed again after Refresh all. */
  resync(): Promise<void>;
}

const areaOf = (s: Range): CellArea => ({ row: s.r0, column: s.c0, rows: s.r1 - s.r0 + 1, columns: s.c1 - s.c0 + 1 });
const two = (n: number) => String(n).padStart(2, "0");

export class CellTools {
  /** The levels of the last sort of a range, to start from. */
  private last: { sheet: number; key: string; by: SortBy[]; header: boolean } | null = null;

  constructor(private host: CellToolsHost) {}

  /** What the sum button's menu offers. */
  sumItems(): MenuItem[] {
    return TOTALS.map(({ total, label }): MenuItem => ({ label, ...(total === "SUM" ? { hint: isMac() ? "⌥=" : "Alt+=" } : {}), action: () => void this.sum(total) }));
  }

  async sum(total: Total = "SUM"): Promise<void> {
    const { host } = this, s = host.selection(), at = host.active();
    const locked = host.locked();
    if (locked) { host.refuse(locked); return; }
    if (host.over(s.c0, s.c1)) { host.refuse("AutoSum writes into ordinary cells. For a Table, use its total row."); return; }
    if (s.r0 === s.r1 && s.c0 === s.c1) {
      const range = await totalAt(at, host.sums), text = totalFormula(total, range), open = total.length + 2;
      const now = host.active();
      // The selection moved on while the block was looked up.
      if (now.r !== at.r || now.c !== at.c) return;
      // The range is selected: Enter takes it, and a click on cells puts another in its place.
      host.edit(text, open, text.length - 1);
      return;
    }
    if (s.r1 - s.r0 > 100_000 || s.c1 - s.c0 > 500) { host.refuse("Select fewer cells, or one cell under the numbers."); return; }
    const sheet = host.sheet(), aim = host.aim();
    await host.settled();
    if (host.sheet() !== sheet) return;
    const totals = totalsOf(s, host.sums);
    if (!totals.length) { host.refuse("The selected cells hold nothing to add up."); return; }
    if (totals.some((t) => host.over(t.at.c, t.at.c))) { host.refuse("The totals would go into a Table. Leave an empty column in the selection for them."); return; }
    if (totals.some((t) => host.sums.filled(t.at.r, t.at.c))) { host.refuse("The cells for the totals are not empty. Select an empty row or column with the numbers."); return; }
    if (await host.commit(totals.map((t) => ({ r: t.at.r, c: t.at.c, value: totalFormula(total, t.range) })), aim))
      host.select({ r0: totals[0].at.r, c0: totals[0].at.c, r1: totals[totals.length - 1].at.r, c1: totals[totals.length - 1].at.c });
    host.focus();
  }

  /** Today's date, or the time now, as a value that stays. */
  async now(what: "date" | "time"): Promise<void> {
    const { host } = this, locked = host.locked();
    if (locked) { host.refuse(locked); return; }
    const d = new Date(), { r, c } = host.active();
    const value = what === "date" ? `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}` : `${two(d.getHours())}:${two(d.getMinutes())}`;
    const sheet = host.sheet();
    if (what === "date" || host.over(c, c) || sheet === null) { void host.commit([{ r, c, value }]); return; }
    // A time typed as words would stay words: the part of the day goes in with its format.
    const layout = host.layout(sheet, r, r);
    if (layout === null) return;
    const params = { sheet, row: r, column: c, layout, cells: [[{ value: String((d.getHours() * 60 + d.getMinutes()) / 1440), style: { num_fmt: "hh:mm" } }]] };
    const send = (again?: () => void): Promise<void> => host.enter(sheet, { row: r, column: c, rows: 1, columns: 1 }, (made) => host.rpc.request("sheet_paste_cells", params, { made }), again).catch((e) => host.conflict(e));
    await send(() => void send());
  }

  /** Insert or delete cells: whole rows or columns at once when they are selected, or else ask. */
  shift(what: "insert" | "delete"): void {
    const { host } = this, s = host.selection(), sheet = host.sheet(), entire = host.entire();
    const locked = host.locked();
    if (locked) { host.refuse(locked); return; }
    if (sheet === null) return;
    const rows = s.r1 - s.r0 + 1, columns = s.c1 - s.c0 + 1;
    const lines = (axis: "rows" | "columns") => host.lines(what, axis, axis === "rows" ? s.r0 : s.c0, axis === "rows" ? rows : columns);
    const noColumns = host.fixedColumns(s.c0, what === "delete" ? columns : 0);
    if (entire === "columns" && noColumns) { host.refuse(`${noColumns}.`); return; }
    if (entire) { void lines(entire); return; }
    // The cells of a table's rows go with their rows.
    const over = host.over(s.c0, s.c1);
    if (over) { void host.tableRows(what, over); return; }
    const run = (c: ShiftChoice): string | null => {
      if (c === "rows" || c === "columns") { void lines(c); return null; }
      const layout = host.layout(sheet, s.r0, s.r1);
      if (layout === null) return "The sheet changed meanwhile. Look at it and try again.";
      void host.rearranging(async () => {
        try { await host.rpc.call("sheet_shift_cells", { sheet, area: areaOf(s), how: c, layout }); await host.refresh(); } catch (e) { await host.conflict(e); }
      });
      return null;
    };
    // A block that is wide moves the shorter way.
    const first: ShiftChoice = what === "insert" ? rows > columns ? "right" : "down" : rows > columns ? "left" : "up";
    shiftDialog(what, "Which way the other cells go", first,
      (c) => (c === "columns" && noColumns), run, () => host.focus());
  }

  /** Whether the first row of an area looks like headings: text over something else. */
  headed(area: CellArea): boolean {
    const { host } = this, columns = Array.from({ length: area.columns }, (_, i) => area.column + i);
    return columns.every((c) => !host.text(area.row, c) || host.isText(area.row, c)) && columns.some((c) => host.text(area.row, c) && !!host.text(area.row + 1, c) && !host.isText(area.row + 1, c));
  }

  /** The sort dialog, for the Table under the selection or for the selected cells. */
  async sort(selected: () => { sheet: number; area: CellArea; layout: Seen<number> } | null, grow: () => Promise<Range | null>): Promise<void> {
    const { host } = this, table = host.table(), s = host.selection();
    if (host.over(s.c0, s.c1)) {
      if (!table) return;
      const names = table.info.columns.map((c) => c.name), { sort, filters } = table.info.view;
      const here = Math.max(0, names.indexOf(table.column(host.active().c)?.name ?? ""));
      await sortDialog({
        sorted: () => host.focus(),
        title: `Sort ${table.name}`, columns: () => names, kind: (c) => table.info.columns[c]?.kind ?? "text",
        start: sort.length ? sort.map((k) => ({ column: Math.max(0, names.indexOf(k.column)), desc: k.desc })) : [{ column: here }],
        apply: async (by) => {
          const twice = by.find((k, i) => by.findIndex((x) => x.column === k.column) !== i);
          if (twice) return `${names[twice.column]} is there twice. A column sorts a Table once.`;
          void host.setView(table, { sort: by.map((k) => ({ column: names[k.column], desc: !!k.desc })), filters });
          return null;
        },
      });
      return;
    }
    // One cell stands for the block around it, which is sorted by that cell's column.
    const cell = host.active(), from = cell.c;
    if (s.r0 === s.r1) { const block = await grow(); if (block && block.r1 > block.r0) host.select(block); }
    const at = selected();
    if (!at) return;
    if (at.area.rows < 2) { host.refuse("Select the rows to sort first."); return; }
    const { sheet, area } = at, key = JSON.stringify([area.row, area.column, area.columns]);
    const before = this.last?.sheet === sheet && this.last.key === key ? this.last : null;
    const columns = Array.from({ length: area.columns }, (_, i) => area.column + i);
    const heads = this.headed(area);
    await sortDialog({
      // The block was selected to show what is sorted: the person's own selection comes back.
      sorted: () => { if (s.r0 === s.r1) host.select({ r0: cell.r, c0: cell.c, r1: s.r0, c1: cell.c === s.c0 ? s.c1 : s.c0 }); host.focus(); },
      title: "Sort", start: before?.by ?? [{ column: Math.min(area.columns - 1, Math.max(0, from - area.column)) }],
      kind: (i, header) => { const c = columns[i], from = area.row + (header ? 1 : 0); return guessKind(Array.from({ length: Math.min(40, area.row + area.rows - from) }, (_, n) => ({ text: host.text(from + n, c), words: host.isText(from + n, c) }))); },
      columns: (header) => columns.map((c) => (header && host.text(area.row, c)) || `Column ${columnLetter(c)}`),
      cells: {
        header: before?.header ?? heads,
        colors: (column, header) => host.rpc.call("sheet_range_colors", { sheet, area, header, column: area.column + column }),
        lists: () => host.rpc.call("sort_lists", {}),
        saveLists: async (lists) => { await host.rpc.call("set_sort_lists", { lists }); },
      },
      apply: async (by, header) => {
        const layout = host.layout(sheet, area.row, area.row + area.rows - 1);
        if (layout === null) return "The sheet changed meanwhile. Look at it and try again.";
        // Refused, it is still what the dialog starts from next time.
        this.last = { sheet, key, by, header };
        void host.rearranging(async () => {
          try { await host.rpc.call("sheet_sort", { sheet, area, by, header, layout }); await host.refresh(); } catch (e) { await host.conflict(e); }
        });
        return null;
      },
    });
  }

  /** The colours of a range's column, for its filter popup. */
  async rangeColors(at: { sheet: number; area: CellArea; header: boolean; column: number }, now: ColorFilter | null, filtered: (by: ColorFilter, hidden: number) => Promise<void>): Promise<ColorChoice[]> {
    const { host } = this, found = await host.rpc.call("sheet_range_colors", at);
    const choice = (on: "fill" | "text") => (color: string | null): ColorChoice => ({
      of: on === "fill" ? "Cell color" : "Text color", color, on: now?.on === on && (now.color ?? null) === color,
      filter: async () => {
        await host.rearranging(async () => {
          try { await filtered({ on, color }, await host.rpc.call("sheet_filter", { ...at, color: { on, color } })); } catch (e) { toastError(e); }
        });
      },
      sort: async (last) => {
        const layout = host.layout(at.sheet, at.area.row, at.area.row + at.area.rows - 1);
        if (layout === null) return;
        await host.rearranging(async () => { try {
          await host.rpc.call("sheet_sort", { sheet: at.sheet, area: at.area, header: at.header, layout, by: [{ column: at.column - at.area.column, on, desc: last, ...(color ? { color } : {}) }] });
          await host.refresh();
        } catch (e) { await host.conflict(e); } });
      },
    });
    return [...found.fill.map(choice("fill")), ...found.text.map(choice("text"))];
  }

  /** The colours a Table's rules give a column. Choosing one filters by what the rule says. */
  async tableColors(area: TableArea, column: string): Promise<ColorChoice[]> {
    const rules = (area.presentation.colors ?? []).map((rule, i) => ({ rule, i })).filter(({ rule }) => rule.column === column);
    if (!rules.length) return [];
    const values = await this.host.rpc.call("table_rule_values", { table: area.name });
    return rules.flatMap(({ rule, i }): ColorChoice[] => {
      const as = ruleFilters(rule, i, values);
      if (!as) return [];
      const { sort, filters } = area.info.view, first = as.largestFirst;
      return [{
        of: "Color rule", color: rule.color, about: as.about, on: as.filters.every((f) => filters.some((x) => x.column === f.column && x.op === f.op && String(x.value) === String(f.value))),
        filter: () => this.host.setView(area, { sort, filters: [...filters.filter((f) => f.column !== column), ...as.filters] }),
        // The rows of such a rule are at one end of the sorted column.
        ...(first === undefined ? {} : { sort: (last: boolean) => this.host.setView(area, { sort: [{ column, desc: first !== last }], filters }) }),
      }];
    });
  }

  /** Read every connected Table again, and work out every kept result and pivot table. */
  async refreshAll(): Promise<void> {
    const { host } = this, locked = host.locked();
    if (locked) { host.refuse(locked); return; }
    const all: Refreshable[] = [], skipped: string[] = [];
    try {
      // Tables first: the results and pivots after them read the new rows.
      for (const t of await sourcesApi.list(host.workbook)) all.push({ name: t.link.table, run: async () => { await sourcesApi.refresh(host.workbook, t.link.id, true); return null; } });
    } catch { /* A server without sources, or a person who may not see them. */ }
    for (const m of host.kept()) {
      if (m.edited) skipped.push(m.table);
      else all.push({ name: m.table, run: async () => { await host.rpc.call("refresh_materialized", { table: m.table }); return null; } });
    }
    for (const s of host.sheets()) {
      try {
        const pivots = await host.rpc.call("sheet_pivots", { sheet: s.index });
        for (const p of pivots) all.push({ name: pivots.length === 1 ? `the pivot table on ${s.name}` : `the pivot table at ${s.name}!${columnLetter(p.column)}${p.row + 1}`,
          // One that cannot be made again keeps its last numbers, and the answer says why.
          run: async () => (await host.rpc.call("pivot_refresh", { sheet: s.index, pivot: p.id })).find((x) => x.id === p.id)?.problem ?? null });
      } catch (e) { toastError(e); }
    }
    await refreshAll(all, skipped, (text) => host.busy(text));
    if (all.length) await host.resync();
    host.focus();
  }

  /** The filter of the selection on or off. */
  toggleFilter(range: { on: boolean; clear(): Promise<void>; open(): void }): void {
    const { host } = this, area = host.table(), s = host.selection();
    if (area && host.over(s.c0, s.c1)) {
      const { sort, filters } = area.info.view;
      if (filters.length) { void host.setView(area, { sort, filters: [] }).then(() => toast("Filter cleared; every row is shown")); return; }
    } else if (range.on) { void range.clear(); return; }
    range.open();
  }
}
