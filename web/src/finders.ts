// What the find bar searches: a Table (every record, on the server) or the ordinary cells of
// the sheets. Both answer in sheet rows and columns.

import type { Rpc } from "./api";
import type { FindBar, FindProvider, Scope } from "./findbar";
import { columnLetter, counted, formatCount, isNumericKind } from "./format";
import type { Cell, Range } from "./grid";
import type { CellArea, Column, ReplaceSpec, SheetInfo } from "./protocol";
import { areaOf } from "./sheetarea";
import type { TableArea } from "./sheetmodel";
import { areaText } from "./shell/rulespanel";
import { toast } from "./ui";

export interface FinderHost {
  rpc: Rpc;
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
  /** Save what a person could have typed in this cell; false when it was refused (and said). */
  write(row: number, column: number, value: string): Promise<boolean>;
  /** Why this person cannot change these cells at all, or null. */
  refusal(table?: TableArea): string | null;
}

/** `text` with `find` replaced everywhere in it. */
const replaced = (text: string, find: string, replacement: string, matchCase: boolean) =>
  text.replace(new RegExp(find.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), matchCase ? "g" : "gi"), () => replacement);

/** A few names in a line: "region and customer", "id, region, customer and 3 more". */
const few = (names: string[]) => names.length > 4 ? `${names.slice(0, 3).join(", ")} and ${formatCount(names.length - 3)} more` : [names.slice(0, -1).join(", "), names[names.length - 1]].filter(Boolean).join(" and ");

/** The most the server replaces at once: rows of a Table (one undo step holds no more), and cells of the sheets. */
const TABLE_MOST = 1_000_000, SHEET_MOST = 1_000_000;

/** What a selection of several cells keeps the bar to. `area`: a Table, whose records are meant;
 *  without one, ordinary cells. Null when it covers everything, or no record of the Table. */
export function scopeOf(sel: Range, kind: "rows" | "columns" | null, area?: TableArea): Scope | null {
  if (!area) return { area: areaOf(sel), text: said(sel, kind) };
  const r = { r0: Math.max(1, sel.r0), r1: Math.min(area.lastRow, sel.r1), c0: Math.max(area.c0, sel.c0), c1: Math.min(area.c1, sel.c1) };
  if (r.r1 < r.r0 || r.c1 < r.c0 || (r.r0 === 1 && r.r1 === area.lastRow && r.c0 === area.c0 && r.c1 === area.c1)) return null;
  return { area: areaOf(r), text: said(r, kind) };
}

/** "11 selected rows (2 to 12)", "column D", "selected cells (B2:B5)". */
function said(r: Range, kind: "rows" | "columns" | null): string {
  if (kind === "rows") return r.r0 === r.r1 ? `Row ${formatCount(r.r0 + 1)}` : `${formatCount(r.r1 - r.r0 + 1)} selected rows (${formatCount(r.r0 + 1)} to ${formatCount(r.r1 + 1)})`;
  if (kind === "columns") return r.c0 === r.c1 ? `Column ${columnLetter(r.c0)}` : `${r.c1 - r.c0 + 1} selected columns (${columnLetter(r.c0)} to ${columnLetter(r.c1)})`;
  return `Selection (${areaText(areaOf(r))})`;
}

const isText = (c: Column) => c.kind === "text" && !c.formula;
/** What keeps a column out of a replacement. */
const holds = (c: Column) => c.formula ? "is worked out by a formula" : isNumericKind(c.kind) ? "holds numbers" : c.kind === "date" || c.kind === "datetime" ? "holds dates" : "does not hold text";

/** Find in a whole Table, or in the selected cells of it. Replace changes the current match;
 *  Replace all changes every match that Find counts, in a column or all of them. */
export function tableFinder(host: FinderHost, table: string): FindProvider {
  let pending: { spec: ReplaceSpec; revision: number } | null = null;
  /** The columns of the selection, or all of them. */
  const within = (): Column[] => {
    const area = host.table(table), scope = host.bar.area;
    return (area?.info.columns ?? []).filter((_, i) => !scope || (area!.c0 + i >= scope.column && area!.c0 + i < scope.column + scope.columns));
  };
  const columns = () => within().filter(isText).map((c) => c.name);
  /** Where Find looks. While something can be replaced: only where Replace all works, so that the
   *  count is the number of cells it changes. */
  const targets = (): string[] => {
    const text = columns();
    if (!host.bar.replacing || !text.length || host.refusal(host.table(table))) return within().map((c) => c.name);
    return host.bar.column ? text.filter((c) => c === host.bar.column) : text;
  };
  /** The rows of the view, which has no header row. */
  const rows = () => { const s = host.bar.area; return s ? { start: s.row - 1, count: s.rows } : undefined; };
  return {
    key: `table:${table}`,
    label: table,
    everything: "This table",
    hint: "Find in every column",
    find: async (text, matchCase, from, backwards, count) => {
      const area = host.table(table);
      if (!area) return { hits: [] };
      const looked = targets(), only = rows();
      // Records start in the row under the header.
      const out = await host.rpc.call("find_in_view", { view_id: area.info.view_id, text, match_case: matchCase, from: Math.max(0, Math.min(from, Number.MAX_SAFE_INTEGER) - 1), backwards, count,
        ...(looked.length < area.info.columns.length ? { columns: looked } : {}), ...(only ? { rows: only } : {}) });
      const hits = out.hits.map((h) => ({ row: h.row + 1, columns: h.columns.map((c) => c + area.c0) }));
      const beside = (out.by_column ?? []).filter((m) => m.matches > 0 && !looked.includes(m.column)).map((m) => ({ ...m, info: within().find((c) => c.name === m.column) })).filter((m) => m.info);
      const text1 = beside.filter((m) => isText(m.info!)), rest = beside.filter((m) => !isText(m.info!));
      const other = host.bar.replacing && [
        text1.length ? `Not looked in: ${few(text1.map((m) => `${m.column} (${formatCount(m.matches)})`))}.` : "",
        ...rest.slice(0, 3).map((m) => `Left as it is: ${formatCount(m.matches)} in ${m.column}, which ${holds(m.info!)}.`),
        rest.length > 3 ? `Matches in ${counted(rest.length - 3, "more column")} are left too.` : "",
      ].filter(Boolean).join(" ");
      return { hits, ...(out.matches === undefined ? {} : { matches: out.matches }), ...(other ? { other } : {}) };
    },
    active: () => host.active(),
    go: (row, c) => host.select(row, c),
    replace: {
      most: TABLE_MOST,
      columns,
      refused: () => {
        const area = host.table(table), no = host.refusal(area);
        if (no) return no;
        return !area || columns().length ? null : `Replace works in text columns, and ${host.bar.area ? "the selection" : "this table"} has none.`;
      },
      every: () => "All text columns",
      preview: async (find, replacement, matchCase) => {
        const area = host.table(table);
        if (!area) return { cells: 0, sample: [] };
        // The rows on screen: with a filter, those it hides are not searched and not changed.
        const only = rows() ?? (area.filtered ? { start: 0, count: area.info.row_count } : undefined);
        const spec: ReplaceSpec = { table, find, replacement, match_case: matchCase, columns: targets(), ...(only ? { rows: { view_id: area.info.view_id, ...only } } : {}) };
        const p = await host.rpc.call("replace_preview", { spec });
        pending = { spec, revision: p.sample.revision };
        return { cells: p.matches, sample: p.sample.rows.map(([before, after, column]) => ({ at: String(column), before: String(before ?? ""), after: String(after ?? "") })) };
      },
      apply: async () => {
        if (!pending) throw new Error("Nothing was counted to replace");
        const r = await host.rpc.call("replace_apply", pending);
        pending = null;
        return { cells: r.cells, step: r.undo_revision };
      },
      note: () => {
        const area = host.table(table), scope = host.bar.area, text = columns(), all = within();
        return [
          text.length < all.length && !host.bar.column ? `Replace works in text columns: ${few(text)}.` : "",
          area?.filtered && !scope ? "Rows the filter hides are left as they are." : "",
          (scope ? scope.rows : area?.info.total_rows ?? 0) > TABLE_MOST ? `At most ${formatCount(TABLE_MOST)} rows change at once.` : "",
        ].filter(Boolean).join(" ");
      },
      one: async (find, replacement, matchCase) => {
        const { r, c } = host.active(), text = host.table(table)?.value(r, c);
        if (typeof text !== "string") return false;
        const next = replaced(text, find, replacement, matchCase);
        return next !== text && host.write(r, c, next);
      },
    },
  };
}

const LAST_ROW = 1_048_575;

/** Find and replace in the ordinary cells of the open sheet, or across all sheets. */
export function sheetFinder(host: FinderHost, sheet: { index: number; name: string }): FindProvider {
  // The provider follows the open sheet: with "All sheets" it moves between them.
  const opened = sheet.index;
  const current = () => host.sheet()?.index ?? opened;
  let last = { text: "", matchCase: false };
  const searchOf = (text: string, matchCase: boolean) => ({ text, match_case: matchCase, whole: host.bar.whole, formulas: host.bar.formulas,
    regex: host.bar.regex, wildcards: host.bar.wildcards && /[*?~]/.test(text) });
  /** The selection the bar is kept to. It belongs to the sheet it was made on. */
  const scope = (): CellArea | null => {
    if (host.bar.area && current() !== opened) throw new Error(`The selection is on “${sheet.name}”. Go back to that sheet, or search in this sheet.`);
    return host.bar.area;
  };
  /** What a replacement would change: in the scope, in this sheet, or in all of them. */
  const preview = (find: string, matchCase: boolean) => {
    const area = scope();
    return host.rpc.call("sheet_replace_preview", { ...(host.bar.allSheets ? {} : { sheet: current() }), search: searchOf(find, matchCase), replacement: host.bar.replacementText, ...(area ? { area } : {}) });
  };
  return {
    key: `sheet:${sheet.index}`,
    label: sheet.name,
    everything: "This sheet",
    sheetOptions: true,
    find: async (text, matchCase, from, backwards, total) => {
      last = { text, matchCase };
      const search = searchOf(text, matchCase), area = scope();
      const out = await host.rpc.call("sheet_find", { sheet: current(), search, from: Math.max(0, Math.min(from, LAST_ROW)), backwards, count: total && !host.bar.allSheets, ...(area ? { area } : {}) });
      if (!total) return out;
      if (host.bar.replacing && !host.refusal()) {
        const p = await preview(text, matchCase), same = p.matches - p.cells - p.formulas;
        return { ...out, matches: p.matches, change: p.cells, other: [
          p.formulas ? `Left as ${p.formulas === 1 ? "it is" : "they are"}: ${counted(p.formulas, "cell")} whose value comes from a formula.` : "",
          same > 0 ? `${counted(same, "cell")} would stay the same.` : "",
        ].filter(Boolean).join(" ") };
      }
      if (!host.bar.allSheets) return out;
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
      refused: () => host.refusal(),
      preview: async (find, _replacement, matchCase) => {
        const p = await preview(find, matchCase);
        return { cells: p.cells, sample: p.sample.map((s) => ({ at: `${host.bar.allSheets ? `${s.sheet} ` : ""}${columnLetter(s.column)}${s.row + 1}`, before: s.before, after: s.after })) };
      },
      apply: async (find, replacement, matchCase) => {
        const search = searchOf(find, matchCase), area = scope();
        const cells = host.bar.allSheets
          ? await host.rpc.call("sheet_replace_all", { search, replacement })
          : await host.rpc.call("sheet_replace", { sheet: current(), search, replacement, ...(area ? { area } : {}) });
        const step = host.rpc.made;
        await host.refresh();
        return { cells, step };
      },
      one: async (find, replacement, matchCase) => {
        const { r, c } = host.active();
        const search = searchOf(find, matchCase);
        if (search.regex || search.wildcards || search.whole) {
          // The server knows the pattern, and a whole cell.
          const n = await host.rpc.call("sheet_replace", { sheet: current(), search, replacement, area: { row: r, column: c, rows: 1, columns: 1 } });
          await host.refresh();
          return n > 0;
        }
        const text = host.editText(r, c);
        // What a formula shows is not in its text, unless formulas are searched.
        if (text.startsWith("=") && !search.formulas) return false;
        const next = replaced(text, find, replacement, matchCase);
        if (next === text) return false;
        const at = current(), layout = host.layout(at, r);
        if (layout === null) return false;
        await host.rpc.call("sheet_set", { sheet: at, inputs: [{ row: r, column: c, value: next }], layout });
        await host.refresh();
        return true;
      },
    },
  };
}
