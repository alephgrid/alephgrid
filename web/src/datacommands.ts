// Subtotals, consolidate and the advanced filter: commands of the Data menu that work on ranges
// of ordinary cells. Each is one step to undo.
import { columnLetter, formatCount } from "./format";
import type { CellArea, Combine } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { areaText } from "./shell/rulespanel";
import { areaHere, cellsField, checkBox, field, pickable, placeText, readArea, rowList, textInput, toolDialog, type SheetHost } from "./sheettools";
import { el, FieldError } from "./ui";

const COMBINE: [Combine, string][] = [["sum", "Sum"], ["count", "Count"], ["average", "Average"], ["max", "Largest"], ["min", "Smallest"], ["product", "Product"], ["numbers", "Count of numbers"], ["deviation", "Standard deviation"], ["variance", "Variance"]];
const combineBox = () => selectBox({ "aria-label": "Function" }, ...COMBINE.map(([v, t]) => el("option", { value: v }, t)));
const rowsText = (n: number) => `${formatCount(n)} ${n === 1 ? "row" : "rows"}`;

let lists = 0;

export async function subtotalsDialog(host: SheetHost): Promise<void> {
  const { id, index: sheet } = host.sheet()!, block = await host.block();
  const range = textInput(block ? areaText(block) : "", "A1:D200"), header = checkBox("First row has column names", true);
  const by = selectBox({ "aria-label": "At each change in" }), combine = combineBox();
  const columns = el("div", { class: "clean-columns", role: "group", "aria-labelledby": `totals-${++lists}` });
  const sort = checkBox("Sort by this column first", true), replace = checkBox("Replace existing subtotals", true);
  let boxes: { input: HTMLInputElement; node: HTMLElement }[] = [];
  const lay = () => {
    let a: CellArea;
    try { a = areaHere(host, range); } catch { return; }
    const names = Array.from({ length: Math.min(200, a.columns) }, (_, i) => (header.input.checked && host.text(a.row, a.column + i)) || `Column ${columnLetter(a.column + i)}`);
    const chosen = by.value;
    by.setOptions(...names.map((n, i) => el("option", { value: String(i) }, n)));
    by.value = Number(chosen) < names.length && chosen ? chosen : "0";
    // The columns that hold numbers in their first row, or the last one.
    const first = a.row + (header.input.checked ? 1 : 0), numbers = names.map((_, i) => /^[-(]?[$€£₹¥]?\d[\d,.]*%?\)?$/.test(host.text(first, a.column + i)));
    boxes = names.map((n, i) => checkBox(n, i > 0 && (numbers.slice(1).some(Boolean) ? numbers[i] : i === names.length - 1)));
    columns.replaceChildren(...boxes.map((b) => b.node));
  };
  range.addEventListener("change", lay); header.input.addEventListener("change", lay); lay();
  // Rows come and go: the dialog is gone at once, and the next keys are for the cells as they are then.
  const moved = <T>(sent: () => void, work: () => Promise<T>) => {
    const made = host.moving(async () => { const out = await work(); await host.changed(); return out; });
    sent();
    return made;
  };
  toolDialog(host, "Subtotals", "Adds a total under each group of rows and a grand total at the end, with groups that fold.", "Add subtotals", [
    cellsField(host, "Range", range), header.node, el("div", { class: "field-row" }, field("At each change in", by), field("Function", combine)),
    el("div", { class: "field" }, el("span", { id: `totals-${lists}` }, "Total these columns"), columns), sort.node, replace.node,
  ], async (sent) => {
    const area = areaHere(host, range), layout = host.layout(id, area);
    const made = await moved(sent, () => host.rpc.call("sheet_subtotals", { sheet, layout, plan: { area, header: header.input.checked, by: Number(by.value), columns: boxes.flatMap((b, i) => (b.input.checked ? [i] : [])), combine: combine.value as Combine, sort: sort.input.checked, replace: replace.input.checked } }));
    return `${rowsText(made.rows)} of totals added`;
  }, { label: "Remove subtotals", run: async (sent) => {
    const area = areaHere(host, range), layout = host.layout(id, area), made = await moved(sent, () => host.rpc.call("sheet_subtotals_remove", { sheet, area, layout }));
    return `${rowsText(made.rows)} of totals removed`;
  } });
  by.focus();
}

export function consolidateDialog(host: SheetHost): void {
  const here = host.sheet()!.index, sel = host.selection(), combine = combineBox();
  const rangeCell = (value: string) => pickable(host, "Ranges", textInput(value, "Sheet2!A1:C9", "Range"));
  const ranges = rowList("Range", "Add a range", () => [rangeCell("")], 1);
  ranges.add([rangeCell(sel.rows * sel.columns > 1 ? placeText(host, { sheet: here, area: sel }) : "")]);
  ranges.add();
  const top = checkBox("First row has column names"), left = checkBox("First column has row names"), linked = checkBox("Keep the result linked to the ranges"), replace = checkBox("Overwrite cells that are not empty");
  const to = textInput("", "G1");
  toolDialog(host, "Consolidate", "Combines several ranges into one. With labels, rows and columns are matched by name; without, by position.", "Consolidate", [
    field("Function", combine), el("div", { class: "field" }, el("span", {}, "Ranges"), ranges.node), top.node, left.node, linked.node, cellsField(host, "Place result in", to, "Top left cell.", "cell"), replace.node,
  ], async () => {
    const sources = [...ranges.node.querySelectorAll<HTMLInputElement>(".what-row input")].filter((i) => i.value.trim()).map((i) => {
      const at = readArea(host, i.value);
      if (!at) throw new FieldError(i, "Write a range, as in A1:C9 or Sheet2!A1:C9.");
      return at;
    });
    const at = readArea(host, to.value);
    if (!at) throw new FieldError(to, "Write one cell, as in G1.");
    const out = await host.rpc.call("sheet_consolidate", { plan: { sources, combine: combine.value as Combine, top: top.input.checked, left: left.input.checked, linked: linked.input.checked, to: { sheet: at.sheet, row: at.area.row, column: at.area.column }, replace: replace.input.checked } });
    await host.changed();
    if (at.sheet === host.sheet()?.index) host.select(out);
    return `${formatCount(sources.length)} ${sources.length === 1 ? "range" : "ranges"} consolidated in ${placeText(host, { sheet: at.sheet, area: out })}`;
  });
  ranges.node.querySelector<HTMLElement>("input")?.focus();
}

export async function advancedFilterDialog(host: SheetHost): Promise<void> {
  const { id, index: sheet } = host.sheet()!, block = await host.block();
  const range = textInput(block ? areaText(block) : "", "A1:D200"), criteria = textInput("", "G1:H3");
  const how = selectBox({ "aria-label": "Result" }, el("option", { value: "here" }, "Hide the other rows"), el("option", { value: "copy" }, "Copy to another place"));
  const to = textInput("", "J1"), toField = cellsField(host, "Place result in", to, "Top left cell. Column names written there choose the columns.", "cell");
  const unique = checkBox("Unique rows only"), replace = checkBox("Overwrite cells that are not empty");
  const show = () => { toField.hidden = replace.node.hidden = how.value !== "copy"; };
  how.addEventListener("change", show); show();
  toolDialog(host, "Advanced filter", "Keeps the rows that meet conditions written in cells: column names, and under them conditions such as Oslo or >100. All conditions in one row must be met. Use another row for “or”.", "Filter", [
    cellsField(host, "Range", range, "With the column names on top."), cellsField(host, "Conditions", criteria, "Leave empty to filter by repeats only."), field("Result", how), toField, unique.node, replace.node,
  ], async () => {
    const area = areaHere(host, range), at = criteria.value.trim() ? readArea(host, criteria.value) : null;
    if (criteria.value.trim() && !at) throw new FieldError(criteria, "Write cells, as in G1:H3.");
    if (!at && !unique.input.checked) throw new FieldError(criteria, "Name the conditions, or choose Unique rows only.");
    const goal = how.value === "copy" ? readArea(host, to.value) : null;
    if (how.value === "copy" && !goal) throw new FieldError(to, "Write one cell, as in J1.");
    const done = await host.rpc.call("sheet_advanced_filter", { sheet, layout: host.layout(id, area), filter: { area, ...(at ? { criteria: at } : {}), unique: unique.input.checked, ...(goal ? { to: { sheet: goal.sheet, row: goal.area.row, column: goal.area.column } } : {}), replace: replace.input.checked } });
    await host.changed();
    return `${formatCount(done.passed)} of ${rowsText(done.of)} ${goal ? "copied" : "shown"}`;
  }, { label: "Clear filter", run: async () => {
    const area = areaHere(host, range);
    await host.rpc.call("sheet_advanced_filter", { sheet, layout: host.layout(id, area), filter: { area } });
    await host.changed();
    return "Every row is shown";
  } });
  criteria.focus();
}
