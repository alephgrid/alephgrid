// What the find bar searches: a Table (every record, on the server) or the ordinary cells of
// the sheets. Both answer in sheet rows and columns.

import type { Rpc } from "./api";
import type { FindBar, FindProvider } from "./findbar";
import { formatCount } from "./format";
import type { Cell } from "./grid";
import type { CellArea, FindHit, FindResult, SheetInfo, SheetSearch } from "./protocol";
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
}

/** Find in a whole Table; replace previews, applies and undoes one column. */
export function tableFinder(host: FinderHost, table: string): FindProvider {
  const key = `alephgrid-replace-${host.workbook}`;
  let revisionToUndo = 0;
  let pending: { column: string; find: string; replacement: string; revision: number } | null = null;
  return {
    label: table,
    find: async (text, matchCase, from, backwards, count) => {
      const area = host.table(table);
      if (!area) return { hits: [] };
      // Records start in the row under the header.
      const at = Math.max(0, Math.min(from, Number.MAX_SAFE_INTEGER) - 1);
      const out = await host.rpc.call("find_in_view", { view_id: area.info.view_id, text, match_case: matchCase, from: at, backwards, count });
      return { ...out, hits: out.hits.map((h) => ({ row: h.row + 1, columns: h.columns.map((c) => c + area.c0) })) };
    },
    active: () => host.active(),
    go: (row, c) => host.select(row, c),
    columnName: (c) => host.table(table)?.column(c)?.name ?? "",
    replace: {
      columns: () => (host.table(table)?.info.columns ?? []).filter((c) => c.kind === "text" && !c.formula).map((c) => c.name),
      preview: async (column, find, replacement) => {
        const p = await host.rpc.call("replace_preview", { spec: { table, column, find, replacement } });
        pending = { column, find, replacement, revision: p.sample.revision };
        return p.matches;
      },
      apply: async () => {
        if (!pending) throw new Error("Nothing was counted to replace");
        const { revision, ...rest } = pending;
        const r = await host.rpc.call("replace_apply", { spec: { ...rest, table }, revision });
        revisionToUndo = r.undo_revision;
        store(key, String(r.undo_revision));
        pending = null;
        return `Replaced ${formatCount(r.rows)} ${r.rows === 1 ? "cell" : "cells"}. Undo (⌘Z) takes it back in one step.`;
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
      note: (matchCase) => matchCase ? "" : "Replacing in a table keeps to capital letters: “north” leaves “North” as it is.",
    },
  };
}

const LAST_ROW = 1_048_575;
/** How long a count of the matches in a selection may take. */
const COUNT_MS = 2_000;

/** Find and replace in the ordinary cells of the open sheet, or across all sheets. */
export function sheetFinder(host: FinderHost, sheet: { index: number; name: string }): FindProvider {
  // The provider follows the open sheet: with "All sheets" it moves between them.
  const opened = sheet.index;
  const current = () => host.sheet()?.index ?? opened;
  let last = { text: "", matchCase: false }, replaced = false;
  const searchOf = (text: string, matchCase: boolean) => ({ text, match_case: matchCase, whole: host.bar.whole, formulas: host.bar.formulas,
    regex: host.bar.regex, wildcards: host.bar.wildcards && /[*?~]/.test(text) });
  /** The selection the bar is kept to. It belongs to the sheet it was made on. */
  const scope = (): CellArea | null => {
    if (host.bar.area && current() !== opened) throw new Error(`The selection is on “${sheet.name}”. Go back to that sheet, or search in this sheet.`);
    return host.bar.area;
  };
  /** The next `rows` rows of an area with matches (all of them without it). The server looks
   *  through the sheet two rows of matches at a time; what is outside the area is left out here. */
  const within = async (area: CellArea, search: SheetSearch, from: number, backwards: boolean, rows?: number): Promise<{ hits: FindHit[]; more: boolean }> => {
    const first = area.row, last = area.row + area.rows - 1, until = performance.now() + COUNT_MS, hits: FindHit[] = [];
    let at = backwards ? Math.min(from, last) : Math.max(from, first);
    while (at >= first && at <= last) {
      const found = (await host.rpc.call("sheet_find", { sheet: current(), search, from: at, backwards })).hits;
      if (!found.length) break;
      for (const h of found) {
        const columns = h.columns.filter((c) => c >= area.column && c < area.column + area.columns);
        if (h.row >= first && h.row <= last && columns.length) hits.push({ row: h.row, columns });
      }
      if (rows !== undefined ? hits.length >= rows : performance.now() > until) return { hits, more: true };
      at = found[found.length - 1].row + (backwards ? -1 : 1);
    }
    return { hits, more: false };
  };
  const cellsIn = (hits: FindHit[]) => hits.reduce((n, h) => n + h.columns.length, 0);
  const finder: FindProvider = {
    label: sheet.name,
    sheetOptions: true,
    find: async (text, matchCase, from, backwards, count) => {
      last = { text, matchCase };
      const search = searchOf(text, matchCase), area = scope();
      finder.more = false;
      if (area) {
        const near = await within(area, search, from, backwards, 2), out: FindResult = { hits: near.hits };
        if (!count) return out;
        const all = await within(area, search, area.row, false);
        finder.more = all.more;
        return { ...out, matches: cellsIn(all.hits) };
      }
      const out = await host.rpc.call("sheet_find", { sheet: current(), search, from: Math.max(0, Math.min(from, LAST_ROW)), backwards, count: count && !host.bar.allSheets });
      if (!count || !host.bar.allSheets) return out;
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
      preview: async (_column, find) => {
        const search = searchOf(find, last.matchCase), area = scope();
        finder.more = false;
        if (area) {
          const all = await within(area, search, area.row, false);
          finder.more = all.more;
          return cellsIn(all.hits);
        }
        if (host.bar.allSheets) return (await host.rpc.call("sheet_find_all", { search })).reduce((n, s) => n + s.matches, 0);
        return (await host.rpc.call("sheet_find", { sheet: current(), search, count: true })).matches ?? 0;
      },
      apply: async () => {
        const replacement = host.bar.replacementText;
        const search = searchOf(last.text, last.matchCase), area = scope();
        const n = host.bar.allSheets
          ? await host.rpc.call("sheet_replace_all", { search, replacement })
          : await host.rpc.call("sheet_replace", { sheet: current(), search, replacement, ...(area ? { area } : {}) });
        replaced = n > 0;
        await host.refresh();
        return `Replaced in ${formatCount(n)} ${n === 1 ? "cell" : "cells"}${host.bar.allSheets ? " across the sheets" : area ? ` of ${areaText(area)}` : ""}. Undo (⌘Z) takes it back in one step.`;
      },
      undo: async () => {
        const next = (await host.rpc.call("steps", { limit: 1 })).undo;
        if (next?.label !== "replace") throw new Error("Something else was changed since; undo it from the change history");
        await host.rpc.call("step_undo", { step: next.step });
        replaced = false;
        await host.refresh();
        return "Replacement undone";
      },
      undoable: () => replaced,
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
        const esc = find.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        const next = text.replace(new RegExp(esc, matchCase ? "g" : "gi"), () => replacement);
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
