// The saved views of a Table: named sorts and filters. A Table has one shared view, so applying
// a saved one changes what everyone sees; column widths and hidden columns belong to the sheet.

import type { Rpc } from "./api";
import { formatCount } from "./format";
import type { SavedView, TableInfo, ViewSpec } from "./protocol";
import type { TableArea } from "./sheetmodel";
import { confirmDialog, formDialog, refusal, showMenu, toast, toastError, type MenuItem } from "./ui";

export interface SavedViewsHost {
  rpc: Rpc;
  setView(area: TableArea, view: Pick<ViewSpec, "sort" | "filters">): Promise<void>;
  /** Show a table made just now. */
  openTable(name: string): Promise<void>;
}

const shape = (s: ViewSpec) => JSON.stringify({ sort: s.sort, filters: s.filters });

export class SavedViews {
  /** The view last applied or saved, by table. */
  private current = new Map<string, string>();

  constructor(private host: SavedViewsHost) {}

  async menu(area: TableArea, anchor: HTMLElement): Promise<void> {
    const r = anchor.getBoundingClientRect();
    let saved: SavedView[];
    try { saved = await this.host.rpc.call("saved_views", { table: area.name }); }
    catch (e) { toastError(e); return; }
    const spec = area.info.view;
    const current = saved.find((v) => v.id === this.current.get(area.name));
    const items: MenuItem[] = [
      { label: "A view sets the sort and filters everyone sees", disabled: true, action: () => {} },
      ...saved.map((v): MenuItem => ({ label: `${v === current && shape(v.spec) === shape(spec) ? "✓ " : ""}${v.name}`,
        action: async () => { this.current.set(area.name, v.id); await this.host.setView(area, v.spec); } })),
      ...(saved.length ? [] : [{ label: "No saved views yet", disabled: true, action: () => {} } as MenuItem]),
      "sep",
      { label: "Save view as…", action: () => this.saveAs(area) },
    ];
    if (current) {
      items.push(
        { label: `Update “${current.name}”`, disabled: shape(current.spec) === shape(spec) && "No changes to save", action: () => void this.save(area, current.name, current.id) },
        { label: `Rename “${current.name}”…`, action: () => void formDialog("Rename view", [{ name: "name", label: "Name", value: current.name }], "Rename",
          (x) => refusal(() => this.host.rpc.call("rename_saved_view", { saved: current.id, name: x.name }))) },
        { label: `Delete “${current.name}”`, danger: true, action: () => void confirmDialog(`Delete the view “${current.name}”?`, "Only the saved view goes; the Table and its data stay.", "Delete",
          () => this.host.rpc.call("delete_saved_view", { saved: current.id })) },
      );
    }
    items.push("sep", { label: "Save rows as a new Table (snapshot)…", action: () => this.snapshot(area) });
    showMenu(items, r.left, r.bottom + 4, { label: "Saved views" });
  }

  private async save(area: TableArea, name: string, id?: string): Promise<boolean> {
    try {
      const v = await this.host.rpc.call("save_view", { ...(id ? { saved: id } : {}), name, spec: area.info.view, widths: {} });
      this.current.set(area.name, v.id);
      toast(`Saved view “${v.name}”`, "success");
      return true;
    } catch (e) { toastError(e); return false; }
  }

  private async saveAs(area: TableArea): Promise<void> {
    const v = await formDialog("Save view", [{ name: "name", label: "View name", placeholder: "e.g. Late flights by fare",
      hint: "Saves the sort and the filters. The view is live: it always shows current data." }], "Save view",
      (x) => (x.name.trim() ? null : "Give the view a name"));
    if (v) await this.save(area, v.name.trim());
  }

  private async snapshot(area: TableArea): Promise<void> {
    const made: { info?: TableInfo } = {};
    const v = await formDialog("Save rows as a new Table", [{ name: "name", label: "Table name", value: `${area.name}_snapshot`,
      hint: `Copies the ${formatCount(area.info.row_count)} rows shown, in this order, into a new Table on a sheet of its own. Later changes to ${area.name} do not reach it.` }], "Create Table",
      (x) => refusal(async () => { made.info = await this.host.rpc.call("table_from_view", { view_id: area.info.view_id, name: x.name }); }));
    if (!v || !made.info) return;
    await this.host.openTable(made.info.name);
    toast(`Created ${made.info.name} (${formatCount(made.info.row_count)} rows, snapshot)`, "success");
  }
}
