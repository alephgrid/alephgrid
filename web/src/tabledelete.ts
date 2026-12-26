// The question before a table is deleted: what stops it, or what stops working without it.

import type { Rpc } from "./api";
import { formatCount } from "./format";
import type { TableUse } from "./protocol";
import { choiceDialog, confirmDialog, toastError } from "./ui";

/** `A, B and C`; a long list ends with how many more there are. */
function listed(names: string[]): string {
  const shown = names.length > 5 ? names.slice(0, 4) : names, more = names.length - shown.length;
  const all = more ? [...shown, `${formatCount(more)} more`] : shown;
  return all.length < 2 ? all.join("") : `${all.slice(0, -1).join(", ")} and ${all[all.length - 1]}`;
}

const things = (names: string[], one: string, many: string) => (names.length === 1 ? `The ${one} ${names[0]}` : `${formatCount(names.length)} ${many} (${listed(names)})`);

/** What a person loses besides the rows, a sentence for each kind of thing. */
export function lossWords(u: TableUse): string[] {
  const out: string[] = [];
  if (u.pivots.length) out.push(`${things(u.pivots, "pivot table at", "pivot tables")} will keep ${u.pivots.length === 1 ? "its" : "their"} last numbers and stop updating.`);
  if (u.charts.length) out.push(`${things(u.charts, "chart at", "charts")} will have nothing to show.`);
  if (u.slicers.length) out.push(`${things(u.slicers, "slicer at", "slicers")} will stop working.`);
  if (u.queries.length) out.push(`${things(u.queries.map((q) => `“${q}”`), "saved query", "saved queries")} will no longer run.`);
  if (u.analyses.length) out.push(`${things(u.analyses.map((q) => `“${q}”`), "saved analysis", "saved analyses")} will no longer run.`);
  if (u.results.length) out.push(`${things(u.results, "table", "tables")}, made from it by a query, can no longer be refreshed.`);
  return out;
}

const FINAL = "You cannot undo this: deleted rows are not kept. To be able to go back, choose Save a version in the File menu first.";

/** Ask before `tables` go, with the sheet called `sheet` or without one; true when they are gone. */
export async function confirmTableDelete(rpc: Rpc, tables: { name: string; rows: number }[], act: () => Promise<unknown>, go: (place: string) => void, sheet?: string): Promise<boolean> {
  const what = sheet === undefined ? `“${tables[0].name}”` : `sheet “${sheet}”`;
  let uses: TableUse[];
  try { uses = await Promise.all(tables.map((t) => rpc.call("table_uses", { table: t.name }))); } catch (e) { toastError(e); return false; }
  const held = uses.findIndex((u) => u.formulas.length);
  if (held >= 0) {
    const { formulas } = uses[held], one = formulas.length === 1, name = tables[held].name;
    const cell = formulas.find((f) => f.includes("!"));
    const said = `${one ? "A formula reads" : `${formatCount(formulas.length)} formulas read`} the table ${name}: ${listed(formulas)}. Change or delete ${one ? "it" : "them"} first.`;
    if (await choiceDialog(`${what[0].toUpperCase()}${what.slice(1)} cannot be deleted yet`, said, cell ? [{ value: cell, label: `Go to ${cell}`, primary: true }] : [])) go(cell!);
    return false;
  }
  const rows = tables.reduce((n, t) => n + t.rows, 0), count = `${formatCount(rows)} ${rows === 1 ? "row" : "rows"}`;
  const first = sheet === undefined ? `This removes the table and its ${count}.`
    : `This removes the sheet with ${tables.length === 1 ? `the table ${tables[0].name}` : `its ${formatCount(tables.length)} tables`} (${count}). Formulas elsewhere that read other cells of this sheet will show #REF!.`;
  return confirmDialog(`Delete ${what}?`, [first, ...uses.flatMap(lossWords), FINAL].join(" "), sheet === undefined ? "Delete table" : "Delete sheet", act);
}
