// What the find bar searches: a Table (every record, on the server) or the ordinary cells of
// the sheets. Both answer in sheet rows and columns.

import type { Rpc } from "./api";
import type { FindBar, FindProvider } from "./findbar";
import { counted, formatCount } from "./format";
import type { Cell, Range } from "./grid";
import type { CellArea, Column, FindHit, FindResult, ReplaceSpec, SheetInfo, SheetSearch, SkippedColumn } from "./protocol";
import { areaOf } from "./sheetarea";
import type { TableArea } from "./sheetmodel";
import { areaText } from "./shell/rulespanel";
import { store, stored, unstore } from "./storage";
import { toast } from "./ui";

export interface FinderHost {
  rpc: Rpc;
  workbook: string;
  bar: FindBar;
  /** The Table by name in the open sheet, while it is there. */
  table(name: string): TableArea | undefined;
  sheets(): SheetInfo[];
  sheet(): { index: number; name: string } | null;
  active(): Cell;
  select(row: number, column: number): void;
  openSheet(index: number): Promise<void>;
  refresh(): Promise<void>;
  editText(row: number, column: number): string;
  layout(sheet: number, row: number): number | null;
  /** Save what a person could have typed in this cell. */
  write(row: number, column: number, value: string): Promise<unknown>;
  /** Why this person cannot change these cells at all, or null. */
  refusal(table?: TableArea): string | null;
}

/** How long a count of the matches in a selection may take. */
const COUNT_MS = 2_000;

/** The next `rows` rows of an area with matches (all of them without it). The server looks through
 *  the whole sheet or Table, two rows of matches at a time; what is outside the area is left out
 *  here. `stop` ends a count that nobody waits for any more. */
async function within(area: CellArea, find: (from: number, backwards: boolean) => Promise<FindHit[]>, from: number, backwards: boolean, rows?: number, stop = () => false): Promise<{ hits: FindHit[]; more: boolean }> {
  const first = area.row, last = area.row + area.rows - 1, until = performance.now() + COUNT_MS, hits: FindHit[] = [];
  let at = backwards ? Math.min(from, last) : Math.max(from, first);
  while (at >= first && at <= last) {
    const found = await find(at, backwards);
    if (!found.length) break;
    for (const h of found) {
      const columns = h.columns.filter((c) => c >= area.column && c < area.column + area.columns);
      if (h.row >= first && h.row <= last && columns.length) hits.push({ row: h.row, columns });
    }
    if (rows !== undefined ? hits.length >= rows : performance.now() > until || stop()) return { hits, more: true };
    at = found[found.length - 1].row + (backwards ? -1 : 1);
  }
  return { hits, more: false };
}
const cellsIn = (hits: FindHit[]) => hits.reduce((n, h) => n + h.columns.length, 0);

/** `text` with `find` replaced everywhere in it. */
const replaced = (text: string, find: string, replacement: string, matchCase: boolean) =>
  text.replace(new RegExp(find.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), matchCase ? "g" : "gi"), () => replacement);

/** A few names in a line: "region and customer", "id, region, customer and 3 more". */
const few = (names: string[]) => names.length > 4 ? `${names.slice(0, 3).join(", ")} and ${formatCount(names.length - 3)} more` : [names.slice(0, -1).join(", "), names[names.length - 1]].filter(Boolean).join(" and ");

/** The most the server replaces at once: rows of a Table (one undo step holds no more), and cells of the sheets. */
const TABLE_MOST = 1_000_000, SHEET_MOST = 1_000_000;

/** The columns a replacement left alone, with the server's reason once for those that share it. */
function leftAlone(skipped: SkippedColumn[]): string {
  const by = new Map<string, string[]>();
  for (const { column, reason } of skipped) by.set(reason, [...(by.get(reason) ?? []), column]);
  return [...by].map(([reason, names]) => `Left as ${names.length === 1 ? "it is" : "they are"}: ${few(names)}. ${reason}`).join(" ");
}

/** The part of a selection that is a Table's records: what Find can be kept to. Null when that is
 *  one cell or none, or every record. */
export function recordsIn(area: TableArea, sel: Range): CellArea | null {
  const r = { r0: Math.max(1, sel.r0), r1: Math.min(area.lastRow, sel.r1), c0: Math.max(area.c0, sel.c0), c1: Math.min(area.c1, sel.c1) };
  const rows = r.r1 - r.r0 + 1, columns = r.c1 - r.c0 + 1;
  if (rows < 1 || columns < 1 || rows * columns === 1 || (rows === area.lastRow && columns === area.info.columns.length)) return null;
  return areaOf(r);
}

/** Find in a whole Table, or in the selected cells of it. Replace changes the current match;
 *  Replace all previews, applies and undoes a column or all of them. */
export function tableFinder(host: FinderHost, table: string): FindProvider {
  const key = `alephgrid-replace-${host.workbook}`;
  let revisionToUndo = 0, asked = 0;
  let pending: { spec: ReplaceSpec; revision: number } | null = null;
  const isText = (c: Column) => c.kind === "text" && !c.formula;
  /** The text columns, those of the selection when the bar is kept to one. */
  const columns = () => {
    const area = host.table(table), scope = host.bar.area;
    return (area?.info.columns ?? []).filter((c, i) => isText(c) && (!scope || (area!.c0 + i >= scope.column && area!.c0 + i < scope.column + scope.columns))).map((c) => c.name);
  };
  const finder: FindProvider = {
    label: table,
    everything: "This table",
    hint: "Find in every column",
    find: async (text, matchCase, from, backwards, count) => {
      const scope = host.bar.area;
      finder.more = false;
      const ask = async (at: number, back: boolean, total: boolean): Promise<FindResult> => {
        const area = host.table(table);
        if (!area) return { hits: [] };
        // Records start in the row under the header.
        const out = await host.rpc.call("find_in_view", { view_id: area.info.view_id, text, match_case: matchCase, from: Math.max(0, Math.min(at, Number.MAX_SAFE_INTEGER) - 1), backwards: back, count: total });
        return { ...out, hits: out.hits.map((h) => ({ row: h.row + 1, columns: h.columns.map((c) => c + area.c0) })) };
      };
      if (!scope) return ask(from, backwards, count);
      const next = async (at: number, back: boolean) => (await ask(at, back, false)).hits;
      const near = await within(scope, next, from, backwards, 2);
      if (!count) return { hits: near.hits };
      const mine = ++asked, all = await within(scope, next, scope.row, false, undefined, () => mine !== asked);
      finder.more = all.more;
      return { hits: near.hits, matches: cellsIn(all.hits) };
    },
    active: () => host.active(),
    go: (row, c) => host.select(row, c),
    columnName: (c) => host.table(table)?.column(c)?.name ?? "",
    replace: {
      most: TABLE_MOST,
      columns,
      refused: () => {
        const area = host.table(table), scope = host.bar.area, no = host.refusal(area);
        if (no) return { why: no, one: false };
        if (!area) return null;
        if (!columns().length) return { why: `Replace works in text columns, and ${scope ? "the selection" : "this table"} has none.`, one: false };
        return null;
      },
      every: () => "All columns",
      preview: async (column, find, replacement) => {
        const area = host.table(table), scope = host.bar.area;
        const spec: ReplaceSpec = { table, find, replacement };
        if (column) spec.column = column;
        if (scope && area) {
          // The rows of the view, which has no header row; without a column, those of the selection.
          spec.rows = { view_id: area.info.view_id, start: scope.row - 1, count: scope.rows };
          if (!column) spec.columns = area.info.columns.slice(scope.column - area.c0, scope.column - area.c0 + scope.columns).map((c) => c.name);
        }
        const p = await host.rpc.call("replace_preview", { spec });
        pending = { spec, revision: p.sample.revision };
        finder.more = false;
        return { cells: p.matches, left: leftAlone(p.skipped) };
      },
      apply: async () => {
        if (!pending) throw new Error("Nothing was counted to replace");
        const r = await host.rpc.call("replace_apply", pending);
        revisionToUndo = r.undo_revision;
        store(key, String(r.undo_revision));
        pending = null;
        const left = r.skipped.map((c) => c.column);
        return `Replaced ${counted(r.cells, "cell")}.${left.length ? ` ${few(left)} ${left.length === 1 ? "was" : "were"} left as ${left.length === 1 ? "it was" : "they were"}.` : ""} Undo (⌘Z) takes it back in one step.`;
      },
      undo: async () => {
        const revision = revisionToUndo || Number(stored(key)) || 0;
        if (!revision) throw new Error("No replacement to undo in this browser");
        await host.rpc.call("replace_undo", { revision });
        revisionToUndo = 0;
        unstore(key);
        return "Replacement undone";
      },
      undoable: () => !!(revisionToUndo || stored(key)),
      note: (matchCase) => {
        const area = host.table(table), scope = host.bar.area;
        return [
          `${scope ? "Find looks in the selection" : "Find looks in every column"}. Replace works in text columns: ${few(columns())}.`,
          matchCase ? "" : "Replace all keeps to capital letters: “north” leaves “North” as it is.",
          area?.filtered && !scope ? "It also changes the rows the filter hides." : "",
          (scope ? scope.rows : area?.info.total_rows ?? 0) > TABLE_MOST ? `It changes at most ${formatCount(TABLE_MOST)} rows at once.` : "",
        ].filter(Boolean).join(" ");
      },
      one: async (find, replacement, matchCase) => {
        const { r, c } = host.active(), area = host.table(table), col = area?.column(c);
        if (!area || !col || !area.isRecord(r)) return;
        const text = area.value(r, c);
        if (!isText(col)) {
          const shown = String(text ?? ""), hit = matchCase ? shown.includes(find) : shown.toLowerCase().includes(find.toLowerCase());
          return hit ? `“${col.name}” is ${col.formula ? "worked out by a formula" : "not a text column"}, so that match was left as it is.` : undefined;
        }
        if (typeof text !== "string") return;
        const next = replaced(text, find, replacement, matchCase);
        if (next !== text) await host.write(r, c, next);
      },
    },
  };
  return finder;
}

const LAST_ROW = 1_048_575;

/** Find and replace in the ordinary cells of the open sheet, or across all sheets. */
export function sheetFinder(host: FinderHost, sheet: { index: number; name: string }): FindProvider {
  // The provider follows the open sheet: with "All sheets" it moves between them.
  const opened = sheet.index;
  const current = () => host.sheet()?.index ?? opened;
  let last = { text: "", matchCase: false }, changed = false, asked = 0;
  const searchOf = (text: string, matchCase: boolean) => ({ text, match_case: matchCase, whole: host.bar.whole, formulas: host.bar.formulas,
    regex: host.bar.regex, wildcards: host.bar.wildcards && /[*?~]/.test(text) });
  /** The selection the bar is kept to. It belongs to the sheet it was made on. */
  const scope = (): CellArea | null => {
    if (host.bar.area && current() !== opened) throw new Error(`The selection is on “${sheet.name}”. Go back to that sheet, or search in this sheet.`);
    return host.bar.area;
  };
  const next = (search: SheetSearch) => async (from: number, backwards: boolean) => (await host.rpc.call("sheet_find", { sheet: current(), search, from, backwards })).hits;
  /** Every match in the area; a count that a newer one follows stops. */
  const count = (area: CellArea, search: SheetSearch) => { const mine = ++asked; return within(area, next(search), area.row, false, undefined, () => mine !== asked); };
  const finder: FindProvider = {
    label: sheet.name,
    everything: "This sheet",
    sheetOptions: true,
    find: async (text, matchCase, from, backwards, total) => {
      last = { text, matchCase };
      const search = searchOf(text, matchCase), area = scope();
      finder.more = false;
      if (area) {
        const near = await within(area, next(search), from, backwards, 2), out: FindResult = { hits: near.hits };
        if (!total) return out;
        const all = await count(area, search);
        finder.more = all.more;
        return { ...out, matches: cellsIn(all.hits) };
      }
      const out = await host.rpc.call("sheet_find", { sheet: current(), search, from: Math.max(0, Math.min(from, LAST_ROW)), backwards, count: total && !host.bar.allSheets });
      if (!total || !host.bar.allSheets) return out;
      const all = await host.rpc.call("sheet_find_all", { search });
      return { ...out, matches: all.reduce((n, s) => n + s.matches, 0) };
    },
    nextSheet: async (backwards) => {
      const search = searchOf(last.text, last.matchCase);
      const found = await host.rpc.call("sheet_find_all", { search });
      if (!found.length) return false;
      const order = host.sheets().map((s) => s.index);
      const here = order.indexOf(current());
      const ranked = found.map((f) => ({ f, d: ((order.indexOf(f.sheet) - here) * (backwards ? -1 : 1) + order.length) % order.length || order.length }));
      ranked.sort((a, b) => a.d - b.d);
      const target = ranked[0].f;
      if (target.sheet !== current()) await host.openSheet(target.sheet);
      const h = (await host.rpc.call("sheet_find", { sheet: target.sheet, search, from: backwards ? LAST_ROW : 0, backwards })).hits[0];
      if (!h) return false;
      host.select(h.row, backwards ? h.columns[h.columns.length - 1] : h.columns[0]);
      if (target.sheet !== opened || found.length > 1) toast(`Found in ${target.name}`);
      return true;
    },
    active: () => host.active(),
    go: (row, c) => host.select(row, c),
    replace: {
      most: SHEET_MOST,
      refused: () => { const no = host.refusal(); return no ? { why: no, one: false } : null; },
      preview: async (_column, find) => {
        const search = searchOf(find, last.matchCase), area = scope();
        finder.more = false;
        if (area) {
          const all = await count(area, search);
          finder.more = all.more;
          return { cells: cellsIn(all.hits) };
        }
        if (host.bar.allSheets) return { cells: (await host.rpc.call("sheet_find_all", { search })).reduce((n, s) => n + s.matches, 0) };
        return { cells: (await host.rpc.call("sheet_find", { sheet: current(), search, count: true })).matches ?? 0 };
      },
      apply: async () => {
        const replacement = host.bar.replacementText;
        const search = searchOf(last.text, last.matchCase), area = scope();
        const n = host.bar.allSheets
          ? await host.rpc.call("sheet_replace_all", { search, replacement })
          : await host.rpc.call("sheet_replace", { sheet: current(), search, replacement, ...(area ? { area } : {}) });
        changed = n > 0;
        await host.refresh();
        return `Replaced in ${formatCount(n)} ${n === 1 ? "cell" : "cells"}${host.bar.allSheets ? " across the sheets" : area ? ` of ${areaText(area)}` : ""}. Undo (⌘Z) takes it back in one step.`;
      },
      undo: async () => {
        const next = (await host.rpc.call("steps", { limit: 1 })).undo;
        if (next?.label !== "replace") throw new Error("Something else was changed since; undo it from the change history");
        await host.rpc.call("step_undo", { step: next.step });
        changed = false;
        await host.refresh();
        return "Replacement undone";
      },
      undoable: () => changed,
      one: async (find, replacement, matchCase) => {
        const { r, c } = host.active();
        const search = searchOf(find, matchCase);
        if (search.regex || search.wildcards || search.whole) {
          // The server knows the pattern, and a whole cell.
          await host.rpc.call("sheet_replace", { sheet: current(), search, replacement, area: { row: r, column: c, rows: 1, columns: 1 } });
          await host.refresh();
          return;
        }
        const text = host.editText(r, c);
        const next = replaced(text, find, replacement, matchCase);
        if (next === text) return;
        const sheet = current();
        const layout = host.layout(sheet, r);
        if (layout === null) return;
        await host.rpc.call("sheet_set", { sheet, inputs: [{ row: r, column: c, value: next }], layout });
        await host.refresh();
      },
    },
  };
  return finder;
}
