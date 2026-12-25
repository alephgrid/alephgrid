// What a person does to a column of a Table: sort, filter, add, rename, compute, label, delete
// and summarize it. The column's letter menu, its header's caret, the toolbar and the Data
// menu all come here.

import { isMac } from "./commands";
import type { Rpc } from "./api";
import type { ColorChoice } from "./filtercolors";
import { filterPopup, sortPhrase } from "./filterpopup";
import { formatCount, formatStat, formatValue, isNumericKind, rawText } from "./format";
import { features } from "./features";
import { columnLabelDialog, labelName, labelOf, tableLabelsDialog } from "./labels";
import type { CellValue, Column, ColumnLabel, Filter, FilterOp, ViewSpec } from "./protocol";
import type { TableArea } from "./sheetmodel";
import { confirmDialog, el, formDialog, openModal, refusal, toast, toastError, type MenuItem, type ToastAction, wrong } from "./ui";

const FILTER_OPS: { value: FilterOp; label: string; needsValue: boolean }[] = [
  { value: "eq", label: "is equal to", needsValue: true },
  { value: "neq", label: "is not equal to", needsValue: true },
  { value: "contains", label: "contains", needsValue: true },
  { value: "not_contains", label: "does not contain", needsValue: true },
  { value: "starts_with", label: "starts with", needsValue: true },
  { value: "gt", label: "is greater than", needsValue: true },
  { value: "gte", label: "is greater than or equal to", needsValue: true },
  { value: "lt", label: "is less than", needsValue: true },
  { value: "lte", label: "is less than or equal to", needsValue: true },
  { value: "is_empty", label: "is empty", needsValue: false },
  { value: "not_empty", label: "is not empty", needsValue: false },
];

const COLUMN_TYPES = [
  { value: "sheet", label: "Formula" },
  { value: "formula", label: "SQL expression" },
  { value: "VARCHAR", label: "Text" },
  { value: "BIGINT", label: "Whole number" },
  { value: "DOUBLE", label: "Decimal number" },
  { value: "DATE", label: "Date" },
  { value: "TIMESTAMP", label: "Date and time" },
  { value: "BOOLEAN", label: "True/false" },
];

/** A filter in words, for the status bar's tooltip. */
export function describeFilter(f: Filter): string {
  if (f.op === "in") {
    const vals = Array.isArray(f.value) ? (f.value as (string | null)[]) : [];
    const shown = vals.slice(0, 3).map((v) => (v === null ? "(Empty)" : `“${v}”`)).join(", ");
    return vals.length <= 3 ? `${f.column} is ${shown || "none"}` : `${f.column} is one of ${vals.length} values`;
  }
  const op = FILTER_OPS.find((o) => o.value === f.op);
  return `${f.column} ${op?.label ?? f.op}${op?.needsValue ? ` “${f.value ?? ""}”` : ""}`;
}

export interface TableColumnsHost {
  rpc: Rpc;
  workbook: string;
  /** The person may only read. */
  viewer(): boolean;
  /** The sheet of the open Table is locked. */
  sheetLocked(): boolean;
  /** A column is about to be added: charts in its way move right. */
  room(area: TableArea): Promise<void>;
  labels: { get(): ColumnLabel[]; set(all: ColumnLabel[]): void };
  setView(area: TableArea, view: Pick<ViewSpec, "sort" | "filters">): Promise<void>;
  hide(column: number): Promise<void>;
  /** The colours the Table's rules give a column. */
  colors?(area: TableArea, column: string): Promise<ColorChoice[]>;
  /** A column was added: show the Table as it is now and select it. */
  added(table: string, column: string): Promise<void>;
  /** The Undo of a message about the change just made. */
  back(): ToastAction;
  busy(message: string | null): void;
  focus(): void;
}

export class TableColumns {
  constructor(private host: TableColumnsHost) {}

  /** Why columns of `area` cannot be changed, or false. */
  locked(area: TableArea): string | false {
    return this.host.viewer() ? "You can only view this workbook" : this.host.sheetLocked() ? "This sheet is locked" : (area.readOnly || area.writeBack) && `Connected to ${area.info.source.label || "its source"}: its columns come from there`;
  }

  /** The menu of sheet column `c`; `value` is the active cell's, when it is in the column. */
  menu(area: TableArea, c: number, x: number, y: number, value: CellValue | undefined): MenuItem[] {
    const col = area.column(c)!;
    const { sort, filters } = area.info.view;
    const set = (view: Partial<Pick<ViewSpec, "sort" | "filters">>) => void this.host.setView(area, { sort, filters, ...view });
    const locked = this.locked(area);
    const viewer = this.host.viewer() && "You can only view this workbook";
    const [up, down] = [false, true].map((desc) => `Sort: ${sortPhrase(col.kind, desc)}`);
    const items: MenuItem[] = [
      { label: up, icon: "arrowUp", disabled: viewer, action: () => set({ sort: [{ column: col.name, desc: false }] }) },
      { label: down, icon: "arrowDown", disabled: viewer, action: () => set({ sort: [{ column: col.name, desc: true }] }) },
      { label: "Add to sort", disabled: viewer || (!sort.length ? "First sort by another column" : sort.some((s) => s.column === col.name) && "Already in the sort"),
        action: () => set({ sort: [...sort, { column: col.name, desc: false }] }) },
      ...(sort.length ? [{ label: "Clear sort", disabled: viewer, action: () => set({ sort: [] }) }] : []),
      "sep",
      { label: "Filter by values…", icon: "filter", hint: isMac() ? "⌥↓" : "Alt+↓", disabled: viewer, action: () => this.filterByValues(area, c, x, y) },
      { label: "Filter by condition…", disabled: viewer, action: () => void this.filterDialog(area, c) },
    ];
    if (value !== undefined && value !== null) {
      const shown = formatValue(value, col.kind);
      items.push({ label: `Only “${shown.length > 24 ? shown.slice(0, 24) + "…" : shown}”`, disabled: viewer,
        action: () => set({ filters: [...filters, { column: col.name, op: "eq", value: rawText(value) }] }) });
    }
    if (filters.some((f) => f.column === col.name)) {
      items.push({ label: "Clear filters on this column", disabled: viewer, action: () => set({ filters: filters.filter((f) => f.column !== col.name) }) });
    }
    const labels = this.host.labels, current = labelOf(labels.get(), area.name, col.name), editor = !this.host.viewer();
    items.push(
      "sep",
      { label: "Column summary", icon: "sigma", action: () => void this.summary(area, col) },
      ...(features().governance ? [{ label: "Label…", icon: "tag" as const, hint: labelName(current?.label ?? "internal"), disabled: !editor && "Only editors set column labels",
        action: async () => {
          const all = await columnLabelDialog(this.host.workbook, area.name, col.name, current);
          if (all) labels.set(all);
        } },
      { label: "Labels of this table…", action: () => tableLabelsDialog(this.host.workbook, area.name, area.info.columns.map((x) => x.name), labels.get(), editor, (all) => labels.set(all)) }] : []),
      "sep",
      { label: "Hide column", disabled: viewer || (area.info.columns.length <= 1 && "The last visible column stays"), action: () => void this.host.hide(c) },
      { label: "Add column…", icon: "columnPlus", disabled: locked, action: () => void this.addDialog(area) },
      ...(col.formula ? [{ label: "Edit formula…", icon: "fx" as const, disabled: locked, action: () => void this.formulaDialog(area, col) },
        { label: "Convert to values", disabled: locked, action: () => void this.convert(area, col) }] : []),
      { label: "Rename…", disabled: locked, action: () => void this.renameDialog(area, col) },
      { label: "Delete column", icon: "trash", danger: true, disabled: locked, action: () => void this.deleteDialog(area, col) },
    );
    return items;
  }

  /** U.16: the value filter popup of a column, at (x, y). */
  filterByValues(area: TableArea, c: number, x: number, y: number): void {
    const col = area.column(c);
    if (!col) return;
    filterPopup(col, area.info.view, x, y + 4, {
      values: (spec, column, search) => this.host.rpc.call("column_values", { spec, column, search, limit: 500 }),
      apply: (spec) => this.host.setView(area, spec),
      conditions: FILTER_OPS,
      colors: this.host.colors && (() => this.host.colors!(area, col.name)),
      show: (v) => area.shown(v, col),
      help: `Cell references like B2 point to the rows you see. ${area.name}[${col.name}] always includes every row.`,
    }, { focus: () => this.host.focus() });
  }

  async filterDialog(area: TableArea, c: number): Promise<void> {
    const cols = area.info.columns;
    const v = await formDialog("Filter rows", [
      { name: "column", label: "Column", type: "select", value: (area.column(c) ?? cols[0])?.name, options: cols.map((x) => ({ value: x.name, label: x.name })) },
      { name: "op", label: "Condition", type: "select", options: FILTER_OPS.map((o) => ({ value: o.value, label: o.label })) },
      { name: "value", label: "Value", placeholder: "e.g. DL, 100, 2024-01-31" },
    ], "Apply filter");
    if (!v) return;
    const { sort, filters } = area.info.view;
    await this.host.setView(area, { sort, filters: [...filters, { column: v.column, op: v.op as FilterOp, value: v.value }] });
  }

  async addDialog(area: TableArea, preset: { name?: string; type?: string; formula?: string } = {}): Promise<void> {
    const cols = area.info.columns;
    const numbers = cols.filter((c) => isNumericKind(c.kind) && !/(^|_)id$/i.test(c.name)), example = (numbers[0] ?? cols[0])?.name ?? "column";
    const v = await formDialog(`Add column to ${area.name}`, [
      { name: "name", label: "Name", placeholder: "new_column", value: preset.name },
      { name: "type", label: "Type", type: "select", value: preset.type ?? "sheet", options: COLUMN_TYPES },
      { name: "formula", label: "Formula", mono: true, value: preset.formula, placeholder: `=IF([@${example}] > 100, "large", "small")`,
        hint: `[@${example}] is the value in the same row, for example =${numbers.length > 1 ? `[@${numbers[0].name}]*[@${numbers[1].name}]` : `ROUND([@${example}]*1.2, 2)`}.` },
    ], "Add column", async (vals) => {
      const name = vals.name.trim();
      if (!name) return wrong("name", "Give the column a name.");
      const computed = vals.type === "formula" || vals.type === "sheet";
      if (computed && !vals.formula.trim()) return wrong("formula", "Write a formula.");
      return refusal(async () => {
        await this.host.room(area);
        return computed
        ? this.host.rpc.call("add_formula_column", { table: area.name, name, formula: vals.formula, language: vals.type === "sheet" ? "sheet" : "sql" })
        : this.host.rpc.call("add_column", { table: area.name, name, sql_type: vals.type });
      });
    });
    if (!v) return;
    toast(`Column “${v.name.trim()}” added.`, "success", 5000, this.host.back());
    await this.host.added(area.name, v.name.trim());
  }

  async formulaDialog(area: TableArea, col: Column): Promise<void> {
    await formDialog(`Edit formula: ${col.name}`, [
      { name: "formula", label: "Formula", type: "textarea", mono: true, value: col.formula ?? "", hint: "It computes every row of the column." },
    ], "Save", (vals) => refusal(() => this.host.rpc.call("update_formula", { table: area.name, name: col.name, formula: vals.formula })));
  }

  /** Keep what the column shows as values that can be edited. */
  async convert(area: TableArea, col: Column): Promise<void> {
    this.host.busy(`Converting ${col.name}…`);
    try {
      await this.host.rpc.call("convert_to_values", { table: area.name, name: col.name });
      await this.host.added(area.name, col.name);
      toast(`${col.name} holds values now and no longer follows other columns`, "success", 4000, this.host.back());
    } catch (e) {
      toastError(e);
    } finally {
      this.host.busy(null);
    }
  }

  private async renameDialog(area: TableArea, col: Column): Promise<void> {
    await formDialog("Rename column", [{ name: "name", label: "Name", value: col.name }], "Rename",
      (vals) => refusal(() => this.host.rpc.call("rename_column", { table: area.name, name: col.name, new_name: vals.name.trim() })));
  }

  private async deleteDialog(area: TableArea, col: Column): Promise<void> {
    await confirmDialog(`Delete column “${col.name}”?`, col.formula ? "The formula will be removed." : "Its values in every row will be permanently removed.", "Delete",
      () => this.host.rpc.call("drop_column", { table: area.name, name: col.name }));
  }

  private async summary(area: TableArea, col: Column): Promise<void> {
    this.host.busy("Summarizing…");
    try {
      const s = await this.host.rpc.call("stats", { view_id: area.info.view_id, column: col.name, start: 0, end: area.info.row_count });
      const rows: [string, string][] = [
        ["Rows", formatCount(s.rows)],
        ["Non-empty", formatCount(s.count)],
        ["Empty", formatCount(s.rows - s.count)],
        ...(isNumericKind(col.kind)
          ? [["Sum", formatStat(s.sum)], ["Average", formatStat(s.avg)], ["Min", formatStat(s.min)], ["Max", formatStat(s.max)]] as [string, string][]
          : [["Min", String(s.min ?? "–")], ["Max", String(s.max ?? "–")]] as [string, string][]),
      ];
      const closeBtn = el("button", { class: "btn btn-primary", onclick: () => modal.close() }, "Close");
      const modal = openModal(
        el("div", { class: "dialog" },
          el("h2", {}, col.name),
          el("table", { class: "kv" }, ...rows.map(([k, v]) => el("tr", {}, el("th", { scope: "row" }, k), el("td", {}, v)))),
          el("div", { class: "dialog-actions" }, closeBtn)),
        () => modal.close());
      closeBtn.focus();
    } catch (e) {
      toastError(e);
    } finally {
      this.host.busy(null);
    }
  }
}
