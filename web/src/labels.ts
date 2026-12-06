// Column labels (docs/GOVERNED_SCALE_PLAN.md, C1): how sensitive a table column is. An agent
// connection reads up to a highest label; columns above it reach the agent masked (empty, a
// keyed hash, or the last four characters). People's own reads never change. Labels live in
// the workbook, so they travel with it; editors set them, everyone who reads it sees them.

import { http, seg } from "./api";
import type { ColumnLabel, Label, Mask } from "./types";
import { personName, shortDay } from "./format";
import { el, formDialog, openModal, toast, toastError } from "./ui";

export const LABELS: { value: Label; name: string; tag: string; about: string }[] = [
  { value: "public", name: "Public", tag: "PUBLIC", about: "every agent connection reads it" },
  { value: "internal", name: "Internal", tag: "", about: "the default: connections that read internal or higher see it" },
  { value: "confidential", name: "Confidential", tag: "CONF", about: "only connections that read confidential or restricted columns see it" },
  { value: "restricted", name: "Restricted", tag: "RESTR", about: "only connections that read restricted columns see it" },
];

export const MASKS: { value: Mask; name: string }[] = [
  { value: "null", name: "Empty (NULL)" },
  { value: "hash", name: "A hash: equal values match, so joins and counts still work" },
  { value: "last4", name: "The last 4 characters" },
];

export const labelApi = {
  list: (wb: string) => http<ColumnLabel[]>("GET", `/api/workbooks/${seg(wb)}/labels`),
  set: (wb: string, items: { table: string; column: string; label: Label; mask: Mask }[]) =>
    http<ColumnLabel[]>("PUT", `/api/workbooks/${seg(wb)}/labels`, items.map((i) => ({ ...i, author: "", updated_at: 0 }))),
};

export function labelName(l: Label): string {
  return LABELS.find((x) => x.value === l)?.name ?? l;
}

/** The short tag drawn in a column header ("" for the default, `internal`). */
export function labelTag(l: Label | undefined): string {
  return l ? LABELS.find((x) => x.value === l)?.tag ?? "" : "";
}

/** A label as a chip, in the ledger style. */
export function labelChip(l: Label): HTMLElement {
  return el("span", { class: `label-chip label-${l}` }, labelName(l));
}

/** The label of a column, if one was set. */
export function labelOf(labels: ColumnLabel[], table: string, column: string): ColumnLabel | undefined {
  const t = table.toLowerCase(), c = column.toLowerCase();
  return labels.find((l) => l.table.toLowerCase() === t && l.column.toLowerCase() === c);
}

const MASK_HINT = "Agent connections that read a lower label see this in place of the values. Your own reads do not change.";

/** Set one column's label and mask (an editor, from the column menu). Resolves to every label after saving, or null. */
export async function columnLabelDialog(wb: string, table: string, column: string, current: ColumnLabel | undefined): Promise<ColumnLabel[] | null> {
  let saved = null as ColumnLabel[] | null;
  const done = await formDialog(`Label of ${column}`, [
    { name: "label", label: "Label", type: "select", value: current?.label ?? "internal", options: LABELS.map((l) => ({ value: l.value, label: `${l.name}: ${l.about}` })) },
    { name: "mask", label: "What agents below this label see", type: "select", value: current?.mask ?? "null", options: MASKS.map((m) => ({ value: m.value, label: m.name })), hint: MASK_HINT },
  ], "Save label", async (v) => {
    try {
      saved = await labelApi.set(wb, [{ table, column, label: v.label as Label, mask: v.mask as Mask }]);
      return null;
    } catch (e) { return (e as Error).message; }
  });
  if (done) toast(`${column} is ${labelName((done.label as Label) ?? "internal").toLowerCase()}`, "success");
  return done ? saved : null;
}

/** Every column of a table with its label: a ledger of who set what and when; editors change them in place. */
export function tableLabelsDialog(wb: string, table: string, columns: string[], labels: ColumnLabel[], canEdit: boolean, onChange: (all: ColumnLabel[]) => void): void {
  const rows = columns.map((column) => {
    const cur = labelOf(labels, table, column);
    const label = el("select", { "aria-label": `Label of ${column}`, disabled: !canEdit }, ...LABELS.map((l) => el("option", { value: l.value }, l.name))) as HTMLSelectElement;
    label.value = cur?.label ?? "internal";
    const mask = el("select", { "aria-label": `Mask of ${column}`, disabled: !canEdit }, ...MASKS.map((m) => el("option", { value: m.value }, m.name.split(":")[0]))) as HTMLSelectElement;
    mask.value = cur?.mask ?? "null";
    const who = cur ? `${personName(cur.author)} · ${shortDay(cur.updated_at)}` : "";
    return { column, cur, label, mask, tr: el("tr", {}, el("td", { class: "mono" }, column), el("td", {}, label), el("td", {}, mask), el("td", { class: "muted labels-who" }, who)) };
  });
  const error = el("div", { class: "dialog-error", role: "alert" });
  const save = el("button", { class: "btn btn-primary", type: "button", hidden: !canEdit }, "Save labels");
  const close = el("button", { class: "btn", type: "button" }, "Close");
  const dialog = el("div", { class: "dialog wide labels-dialog" },
    el("p", { class: "eyebrow" }, "Column labels"),
    el("h2", {}, table),
    el("p", { class: "dialog-lede" }, "Agent connections read up to a label set by a space owner. Columns above it reach the agent masked; a formula column that reads one is masked too. People's own reads do not change. ", canEdit ? "" : "Only editors change labels."),
    el("table", { class: "rl-table labels-table" },
      el("caption", { class: "sr-only" }, `Labels of ${table}`),
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Column"), el("th", { scope: "col" }, "Label"), el("th", { scope: "col" }, "Agents below see"), el("th", { scope: "col" }, "Set by"))),
      el("tbody", {}, ...rows.map((r) => r.tr))),
    error,
    el("div", { class: "dialog-actions" }, save, close));
  const modal = openModal(dialog, () => modal.close());
  close.addEventListener("click", () => modal.close());
  save.addEventListener("click", async () => {
    error.textContent = "";
    const changed = rows.filter((r) => r.label.value !== (r.cur?.label ?? "internal") || r.mask.value !== (r.cur?.mask ?? "null"))
      .map((r) => ({ table, column: r.column, label: r.label.value as Label, mask: r.mask.value as Mask }));
    if (!changed.length) { modal.close(); return; }
    try {
      const all = await labelApi.set(wb, changed);
      onChange(all);
      toast(`Saved ${changed.length} label${changed.length === 1 ? "" : "s"}`, "success");
      modal.close();
    } catch (e) { toastError(e, error); }
  });
  (canEdit ? rows[0]?.label : close)?.focus();
}
