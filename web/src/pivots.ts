// Pivot tables on the open sheet. The server works them out and writes their cells; here is what
// a person does with them: put one on a sheet, change its fields (shell/pivotpanel.ts), refresh,
// move and delete it, and see the rows behind a value.

import type { Seen } from "./aim";
import type { Rpc } from "./api";
import { columnLetter, formatCount } from "./format";
import { parseAddress, quoteSheet } from "./names";
import type { CellArea, PivotField, PivotSource, PivotSpec, PlacedPivot, SheetInfo, ViewSpec } from "./protocol";
import { icon } from "./icons";
import { areaContains } from "./sheetarea";
import { PivotPanel } from "./shell/pivotpanel";
import type { RightPanel } from "./shell/rightpanel";
import { confirmDialog, el, formDialog, panelDialog, toast, toastError, type MenuItem, refusal, wrong, type FieldRefusal } from "./ui";

export interface PivotsHost {
  rpc: Rpc;
  right: RightPanel;
  sheets(): SheetInfo[];
  sheet(): SheetInfo | null;
  /** The Table the selection is in, by name. */
  table(): string | null;
  /** The selected cells, or the filled cells around a single one. */
  area(): Promise<CellArea>;
  active(): { r: number; c: number };
  canEdit(): boolean;
  refuse(message: string): void;
  /** How the cells of a sheet lay when the dialog was opened (see aim.ts). It fails when they are not there any more. */
  layout(sheet: SheetInfo, row: number): Seen<number>;
  refresh(): Promise<void>;
  /** Open a sheet, which may have just been made. */
  openSheet(index: number): Promise<void>;
  /** Show a Table with these filters: the drill-down of analyses. */
  openView(spec: ViewSpec): Promise<void>;
  /** The sort and filters a Table has now. */
  view(table: string): Pick<ViewSpec, "sort" | "filters">;
  show(area: CellArea): void;
  /** What a field of a form asks to pick its cells on the sheet. */
  pick(label: string): (now: string) => Promise<string | null>;
  leave(): void;
}

const cellName = (r: number, c: number) => `${columnLetter(c)}${r + 1}`;
export const areaName = (a: CellArea) => `${cellName(a.row, a.column)}:${cellName(a.row + a.rows - 1, a.column + a.columns - 1)}`;

/** Rows above the values: field names, the items of each column field, names of the values. */
const headRows = (s: PivotSpec) => (s.columns.length ? 1 + s.columns.length + (s.values.length > 1 ? 1 : 0) : 1);

export class Pivots {
  private list: PlacedPivot[] = [];
  private sheetId: number | null = null;
  private asked = 0;
  readonly panel: PivotPanel;
  /** Beside the formula: the pivot table under the cursor shows old numbers, and how to renew them. */
  readonly chip = el("div", { class: "source-chip pivot-chip-stale", role: "group", "aria-label": "Pivot table", hidden: true });

  constructor(private host: PivotsHost) {
    this.panel = new PivotPanel({
      rpc: host.rpc, right: host.right, canEdit: () => host.canEdit(),
      find: (id) => this.list.find((p) => p.id === id),
      changed: async (p) => { this.put(p); await host.refresh(); },
      refresh: (p) => this.refresh(p), source: (p) => this.chooseSource(p), move: (p) => this.move(p), remove: (p) => this.remove(p),
      leave: () => host.leave(),
    });
  }

  private put(p: PlacedPivot): void { this.list = this.list.map((x) => (x.id === p.id ? p : x)); this.showChip(); }

  private showChip(): void {
    const { r, c } = this.host.active(), p = this.at(r, c);
    // A problem: why the numbers are from an earlier state. The panel says it in the same words.
    const why = p?.problem;
    this.chip.hidden = !p?.stale && !why;
    if (!p || (!p.stale && !why)) { this.chip.replaceChildren(); return; }
    this.chip.replaceChildren(
      el("button", { class: "source-chip-main", type: "button", title: why ? `This is an earlier result: ${why}` : `“${p.source_name}” has changed since this pivot table was made.`, onclick: () => this.panel.open(p, true) },
        icon("clock", 14), el("strong", {}, why ? "Earlier result" : "Pivot table is out of date"), ...(why ? [el("span", {}, `: ${why}`)] : [])),
      ...(this.host.canEdit() ? [el("button", { class: "source-chip-refresh", type: "button", onclick: () => void this.refresh(p) }, icon("refresh", 14), el("span", {}, "Refresh"))] : []));
  }

  /** Read the pivots of the open sheet again. */
  async load(): Promise<void> {
    const sheet = this.host.sheet(), turn = ++this.asked;
    if (sheet?.id !== this.sheetId) { this.list = []; this.sheetId = sheet?.id ?? null; }
    if (!sheet) { this.showChip(); this.panel.sync(); return; }
    try {
      const list = await this.host.rpc.call("sheet_pivots", { sheet: sheet.index });
      if (turn !== this.asked || this.host.sheet()?.id !== sheet.id) return;
      this.list = list;
    } catch { return; /* the cells are there; the next change asks again */ }
    this.showChip();
    this.panel.sync();
    // The cell that was selected while they were read may be in one.
    const { r, c } = this.host.active();
    this.selected(r, c);
  }

  at(r: number, c: number): PlacedPivot | undefined { return this.list.find((p) => areaContains(p.area, r, c)); }

  /** The selection moved: the panel shows the fields of the pivot it is in now. It opens by itself
   *  for a person who can change them and did not close them, when no other panel is open and it
   *  does not lie over the cells (shell.css, 900 px). The focus stays in the cells. */
  selected(r: number, c: number): void {
    this.showChip();
    const p = this.at(r, c);
    if (!p || this.panel.shown === p.id) return;
    if (this.panel.shown || (this.host.canEdit() && !this.host.right.openId && !this.panel.dismissed.has(p.id) && innerWidth > 900)) this.panel.open(p);
  }

  /** Why the cell takes no typing, or null. */
  readOnly(r: number, c: number): string | null {
    return this.at(r, c) ? `${cellName(r, c)} belongs to a pivot table and cannot be typed over. Change the pivot table's fields, or the data it reads.` : null;
  }

  /** Open the fields of the pivot table here. */
  fields(r: number, c: number): void { const p = this.at(r, c); if (p) this.panel.open(p, true); }

  /** A double click: the rows behind a value, or the fields when a label was hit. */
  has(r: number, c: number): boolean { return !!this.at(r, c); }
  open(r: number, c: number): boolean {
    const p = this.at(r, c);
    if (!p) return false;
    if (this.isValue(p, r, c)) void this.rows(p, r, c); else this.panel.open(p);
    return true;
  }

  private isValue(p: PlacedPivot, r: number, c: number): boolean {
    return p.spec.values.length > 0 && r >= p.area.row + headRows(p.spec) && c >= p.area.column + Math.max(1, p.spec.rows.length);
  }

  private async rows(p: PlacedPivot, r: number, c: number): Promise<void> {
    const { rpc } = this.host;
    try {
      const got = await rpc.call("pivot_rows", { sheet: p.sheet, pivot: p.id, row: r, column: c });
      if (got.view && this.host.canEdit()) {
        const table = got.view.table, before = this.host.view(table);
        await this.host.openView(got.view);
        toast(`Showing the rows of “${table}” behind this number${got.title ? ` (${got.title})` : ""}.`, "info", 12_000, { label: "Back to pivot table", run: async () => {
          // The table gets back the filters it had, not only an empty one.
          try { await this.host.openView({ ...got.view!, ...before }); await this.host.openSheet(p.sheet); this.host.show({ row: r, column: c, rows: 1, columns: 1 }); } catch (e) { toastError(e); }
        } });
        return;
      }
      let { columns, rows, total } = got;
      if (got.view) {
        // A viewer cannot filter the table for everyone: the first rows are listed here.
        const view = await rpc.call("open_view", { spec: got.view });
        try {
          const block = await rpc.call("fetch", { view_id: view.view_id, row_start: 0, row_count: 500 });
          columns = view.columns.map((x) => x.name);
          rows = block.rows.map((row) => row.map((v) => (v === null ? null : String(v))));
          total = view.row_count;
        } finally { void rpc.call("close_view", { view_id: view.view_id }).catch(() => {}); }
      }
      panelDialog(`Rows behind ${cellName(r, c)}`, async (body) => {
        const list = el("div", { class: "pivot-rows", tabindex: "0", role: "region", "aria-label": "Rows behind the value" }, el("table", {},
          el("thead", {}, el("tr", {}, ...columns.map((x) => el("th", { scope: "col" }, x)))),
          el("tbody", {}, ...rows.map((row) => el("tr", {}, ...row.map((v) => el("td", {}, v ?? "")))))));
        body.append(list);
        // The arrow keys scroll the rows at once.
        requestAnimationFrame(() => list.focus());
      }, { lede: `${got.title}. ${total > rows.length ? `The first ${formatCount(rows.length)} of ${formatCount(total)} rows.` : `${formatCount(total)} ${total === 1 ? "row" : "rows"}.`}`, sheet: true });
    } catch (e) { toastError(e); }
  }

  /** What the cell menu offers on a pivot. */
  menu(r: number, c: number): MenuItem[] {
    const p = this.at(r, c);
    if (!p) return [];
    const off = !this.host.canEdit();
    return [
      ...(this.isValue(p, r, c) ? [{ label: "Show the rows behind this number", icon: "list" as const, hint: "Double-click", action: () => void this.rows(p, r, c) }] : []),
      { label: "Pivot table fields…", icon: "sliders", action: () => this.panel.open(p, true) },
      { label: "Refresh pivot table", disabled: off, action: () => void this.refresh(p) },
      { label: "Move pivot table…", disabled: off, action: () => void this.move(p) },
      { label: "Delete pivot table", danger: true, disabled: off, action: () => void this.remove(p) },
      "sep",
    ];
  }

  /** Refresh the pivot at the selection, or every one of the sheet. */
  async refreshHere(): Promise<void> {
    if (!this.host.canEdit()) { this.host.refuse("You can only view this workbook."); return; }
    const { r, c } = this.host.active(), sheet = this.host.sheet();
    if (!sheet || !this.list.length) { this.host.refuse("This sheet has no pivot table."); return; }
    await this.refresh(this.at(r, c));
  }

  private async refresh(p?: PlacedPivot): Promise<void> {
    const sheet = this.host.sheet();
    if (!sheet) return;
    try {
      this.list = await this.host.rpc.call("pivot_refresh", { sheet: sheet.index, ...(p ? { pivot: p.id } : {}) });
      this.showChip();
      await this.host.refresh();
      const bad = this.list.find((x) => x.problem && (!p || x.id === p.id));
      if (bad) toast(`The pivot table keeps its last result: ${bad.problem}`, "error", 8000); else toast(p ? "Pivot table refreshed." : "Pivot tables refreshed.", "success");
    } catch (e) { toastError(e); }
    this.panel.sync();
  }

  private async remove(p: PlacedPivot): Promise<void> {
    if (!await confirmDialog("Delete pivot table?", `This clears ${areaName(p.area)}. “${p.source_name}” does not change. You can undo this.`, "Delete")) return;
    try {
      await this.host.rpc.call("pivot_delete", { sheet: p.sheet, pivot: p.id });
      this.list = this.list.filter((x) => x.id !== p.id);
      this.showChip();
      this.panel.sync();
      await this.host.refresh();
    } catch (e) { toastError(e); }
  }

  /** Where a pivot goes: fields for a form, and how its answers read. */
  private placeFields(sheet: SheetInfo, cell: string, newSheet: boolean) {
    return [
      { name: "place", label: "Place pivot table in", type: "select" as const, value: newSheet ? "new" : String(sheet.id),
        options: [...(newSheet ? [{ value: "new", label: "A new sheet" }] : []), ...this.host.sheets().map((s) => ({ value: String(s.id), label: s.name }))] },
      { name: "cell", label: "Place result in", value: cell, hint: "Top left cell. It fills cells to the right and down, and never writes over filled ones.", pick: this.host.pick("Place result in"), when: (v: Record<string, string>) => v.place !== "new" },
    ];
  }

  private target(v: Record<string, string>): { sheet: SheetInfo | null; row: number; column: number } | FieldRefusal {
    if (v.place === "new") return { sheet: null, row: 0, column: 0 };
    const at = parseAddress(v.cell), sheet = this.host.sheets().find((s) => String(s.id) === v.place);
    if (!sheet) return wrong("place", "That sheet is not here any more.");
    return at && !at.sheet ? { sheet, row: at.r0, column: at.c0 } : wrong("cell", "Write a cell, for example F1.");
  }

  private async move(p: PlacedPivot): Promise<void> {
    const sheet = this.host.sheet();
    if (!sheet) return;
    let moved: PlacedPivot | null = null;
    const v = await formDialog("Move pivot table", this.placeFields(sheet, cellName(p.row, p.column), false), "Move", async (v) => {
      const to = this.target(v);
      if ("field" in to) return to;
      try { moved = await this.host.rpc.call("pivot_move", { sheet: p.sheet, pivot: p.id, to: to.sheet!.index, row: to.row, column: to.column, layout: this.host.layout(to.sheet!, to.row) }); } catch (e) { return wrong("cell", (e as Error).message); }
      return null;
    }, { parts: [] });
    if (v && moved) await this.arrive(moved, false);
  }

  /** Show a pivot that was put somewhere, with its fields. */
  private async arrive(p: PlacedPivot, fields: boolean): Promise<void> {
    if (this.host.sheet()?.index !== p.sheet) await this.host.openSheet(p.sheet); else await this.host.refresh();
    await this.load();
    const now = this.list.find((x) => x.id === p.id);
    if (!now) return;
    this.host.show(now.area);
    if (fields || this.panel.shown) this.panel.open(now, fields);
  }

  /** Insert → Pivot table. */
  async create(): Promise<void> {
    const sheet = this.host.sheet();
    if (!this.host.canEdit()) { this.host.refuse("You can only view this workbook."); return; }
    if (!sheet) { this.host.refuse("Open a sheet first."); return; }
    const { r, c } = this.host.active();
    if (this.at(r, c)) { this.panel.open(this.at(r, c)!); return; }
    const table = this.host.table(), area = table ? null : await this.host.area();
    const range = area && area.rows > 1 ? `${quoteSheet(sheet.name)}!${areaName(area)}` : "";
    let made: PlacedPivot | null = null;
    const v = await formDialog("Insert pivot table", [
      ...this.sourceFields(sheet, table, range),
      ...this.placeFields(sheet, "A1", true),
    ], "Insert", async (v) => {
      const source = this.source(v, sheet), to = this.target(v);
      if ("field" in source) return source;
      if ("field" in to) return to;
      const spec: PivotSpec = { source, rows: [], columns: [], values: [], filters: [], subtotals: true, total_row: true, total_column: true, slicers: true };
      // Says at once what is wrong with the source, before anything is written.
      const why = await refusal(() => this.host.rpc.call("pivot_columns", { source }), v.source === "range" ? "range" : "source");
      if (why) return why;
      try {
        made = await this.host.rpc.call("pivot_create", { ...(to.sheet ? { sheet: to.sheet.index } : {}), layout: to.sheet ? this.host.layout(to.sheet, to.row) : undefined, row: to.row, column: to.column, spec });
      } catch (e) { return wrong("cell", (e as Error).message); }
      return null;
    }, { parts: [] });
    if (v && made) await this.arrive(made, true);
  }

  /** What a pivot reads: a Table, or cells. */
  private sourceFields(sheet: SheetInfo, table: string | null, range: string) {
    const tables = this.host.sheets().flatMap((s) => (s.tables ?? []).map((t) => t.name));
    const sources = [...(range ? [{ value: "range", label: range }] : []), ...tables.map((t) => ({ value: `table:${t}`, label: `Table ${t}` })), ...(range ? [] : [{ value: "range", label: "A range of cells" }])];
    return [
      { name: "source", label: "Data range", type: "select" as const, value: table ? `table:${table}` : range ? "range" : sources[0].value, options: sources },
      { name: "range", label: "Cells", value: range, placeholder: `${quoteSheet(sheet.name)}!A1:D20`, hint: "The first row names the columns.", when: (x: Record<string, string>) => x.source === "range", pick: this.host.pick("Cells") },
    ];
  }

  /** Another source for a pivot whose own is gone. Fields that the new one lacks are taken out, and said. */
  private async chooseSource(p: PlacedPivot): Promise<void> {
    const sheet = this.host.sheet();
    if (!sheet) return;
    let next: PlacedPivot | null = null, lost: string[] = [];
    await formDialog("Choose another source", this.sourceFields(sheet, null, ""), "Use this source", async (v) => {
      const source = this.source(v, sheet);
      if ("field" in source) return source;
      const field = v.source === "range" ? "range" : "source";
      try {
        const names = new Set((await this.host.rpc.call("pivot_columns", { source })).map((c) => c.name));
        const old = p.spec, has = (f: { column?: string }) => f.column === undefined || names.has(f.column);
        lost = [...new Set([...old.rows, ...old.columns, ...old.values, ...old.filters].filter((f) => !has(f)).map((f) => f.column!))];
        const values = old.values.filter(has);
        // A field sorted by a value that goes is sorted by its own names again.
        const kept = (list: PivotField[]) => list.filter(has).map((f) => {
          if (f.sort?.value === undefined) return f;
          const value = values.indexOf(old.values[f.sort.value]);
          return { ...f, sort: value < 0 ? { descending: false } : { ...f.sort, value } };
        });
        next = await this.host.rpc.call("pivot_set", { sheet: p.sheet, pivot: p.id, spec: { ...old, source, values, rows: kept(old.rows), columns: kept(old.columns), filters: kept(old.filters) } });
      } catch (e) { return wrong(field, (e as Error).message); }
      return null;
    }, { parts: [] });
    if (!next) return;
    if (lost.length) toast(`The new source has no column ${lost.map((x) => `“${x}”`).join(", ")}: ${lost.length === 1 ? "it was" : "they were"} taken out of the pivot table.`, "info", 10_000);
    this.put(next);
    this.panel.open(next, true);
    await this.host.refresh();
  }

  private source(v: Record<string, string>, sheet: SheetInfo): PivotSource | FieldRefusal {
    if (v.source.startsWith("table:")) return { from: "table", table: v.source.slice(6) };
    const a = parseAddress(v.range);
    const on = a && (a.sheet === null ? sheet : this.host.sheets().find((s) => s.name.toLowerCase() === a.sheet!.toLowerCase()));
    if (!a || !on) return wrong("range", "Write the cells as a range, for example A1:D20.");
    return { from: "cells", sheet_id: on.id, area: { row: a.r0, column: a.c0, rows: a.r1 - a.r0 + 1, columns: a.c1 - a.c0 + 1 } };
  }
}
