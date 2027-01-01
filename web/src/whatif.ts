// The what-if tools: data tables, scenarios and the forecast sheet. The solver is in solver.ts,
// goal seek in goalseek.ts.
import { formatCount } from "./format";
import type { CellArea, CellSpot, DataTable, Scenario } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { areaText } from "./shell/rulespanel";
import { areaHere, areasHere, button, cellsField, checkBox, field, namedSpot, spotHere, spotText, textInput, toolDialog, type SheetHost } from "./sheettools";
import { icon, type IconName } from "./icons";
import { dialogParts, el, FieldError, formErrors, openModal, toast } from "./ui";

const inside = (a: CellArea, s: CellSpot) => s.row >= a.row && s.row < a.row + a.rows && s.column >= a.column && s.column < a.column + a.columns;

export async function dataTableDialog(host: SheetHost): Promise<void> {
  const sheet = host.sheet()!.index, tables = await host.rpc.call("sheet_data_tables", { sheet });
  const here = tables.find((t) => inside(t.area, host.cell())), block = here?.area ?? await host.block();
  const area = textInput(block ? areaText(block) : "", "A4:D10");
  const across = textInput(here?.row_input ? spotText(here.row_input) : "", "B1"), down = textInput(here?.column_input ? spotText(here.column_input) : "", "B2");
  const inputs = (t: DataTable) => [t.row_input && `top row into ${spotText(t.row_input)}`, t.column_input && `left column into ${spotText(t.column_input)}`].filter(Boolean).join(", ");
  const list = tables.length ? el("div", { class: "field" }, el("span", {}, "On this sheet"), el("ul", { class: "what-items" }, ...tables.map((t) => el("li", {},
    el("span", { class: "what-item-text" }, el("strong", {}, areaText(t.area)), ` ${inputs(t)}${t.reason ? `. Shows older results, ${t.reason}` : t.stale ? ". Needs recalculating: it takes too long to follow every change" : ""}`))))) : null;
  const d = toolDialog(host, "Data table", "Shows what a formula gives for many values. Write the values along the top, the left side, or both, and the formula where they meet. The results follow every change.",
    here ? "Save" : "Fill the table", [
      cellsField(host, "Range", area, "With the values and the formula."),
      el("div", { class: "field-row" }, cellsField(host, "Row input cell", across, "Takes the values of the top row.", "cell"), cellsField(host, "Column input cell", down, "Takes the values of the left column.", "cell")),
      list,
      tables.length ? button("Recalculate tables", () => void host.rpc.call("sheet_data_tables_recalculate", { sheet }).then(async () => { d.close(); await host.changed(); toast("Data tables recalculated", "success"); }, (e: Error) => d.errors.show(e))) : null,
    ], async () => {
      const at = areaHere(host, area);
      const table: DataTable = { area: at, ...(across.value.trim() ? { row_input: spotHere(host, across) } : {}), ...(down.value.trim() ? { column_input: spotHere(host, down) } : {}) };
      await host.rpc.call("sheet_data_table_set", { sheet, table });
      await host.changed();
      return `Data table ${areaText(at)} filled`;
    }, here ? { label: "Remove table", run: async () => {
      await host.rpc.call("sheet_data_table_delete", { sheet, area: here.area, clear: true });
      await host.changed();
      return `Data table ${areaText(here.area)} removed`;
    } } : undefined);
  (here || !block ? area : across).focus();
}

export async function scenariosDialog(host: SheetHost): Promise<void> {
  const sheet = host.sheet()!.index, { rpc } = host;
  let all = await rpc.call("sheet_scenarios", { sheet });
  const form = el("form", { class: "dialog sheet-dialog" });
  const error = el("div", { class: "dialog-error", role: "alert" });
  const close = () => { modal.close(); host.focus(); };
  let submit: () => Promise<void> = async () => undefined;
  const errors = formErrors(form, error);
  const attempt = async (go: () => Promise<unknown>) => { errors.clear(); try { await go(); } catch (e) { errors.show(e); } };
  form.addEventListener("submit", (e) => { e.preventDefault(); void attempt(submit); });
  const view = (title: string, body: (HTMLElement | null)[], actions: (HTMLElement | null)[]) => {
    errors.clear();
    form.replaceChildren(...dialogParts(title, [...body, error], actions, close));
    form.querySelector<HTMLElement>(".sheet-dialog-body input, .sheet-dialog-body button, .btn-primary")?.focus();
  };
  const primary = (label: string) => el("button", { class: "btn btn-primary", type: "submit" }, label);
  const list = (): void => {
    submit = async () => edit(null);
    view("Scenarios", [
      el("p", {}, "A scenario is a named set of values for some cells. Show one to put its values in the sheet, or compare all of them in a report."),
      all.length ? el("ul", { class: "what-items" }, ...all.map((s) => el("li", {},
        el("span", { class: "what-item-text" }, el("strong", {}, s.name), el("span", { class: "what-item-values" }, `${s.cells.slice(0, 4).map(holds).join(" · ")}${s.cells.length > 4 ? ` and ${s.cells.length - 4} more` : ""}`), s.note ? el("small", {}, s.note) : null),
        named(button("Show", () => void attempt(async () => {
          await rpc.call("sheet_scenario_show", { sheet, name: s.name });
          close(); await host.changed();
          toast(`Scenario ${s.name} shown`, "success", 5000, host.back());
        }), "btn-small"), s), small("Edit", "pencil", () => edit(s), s),
        small("Delete", "trash", () => void attempt(async () => { all = await rpc.call("sheet_scenario_delete", { sheet, name: s.name }); list(); toast(`Scenario ${s.name} deleted`, "success", 5000, host.back()); }), s))))
        : el("p", { class: "dialog-note" }, "No scenarios on this sheet yet."),
    ], [all.length ? button("Report…", report, "sheet-dialog-other") : null, button("Close", close), primary("Add scenario…")]);
  };
  const small = (label: string, face: IconName, onclick: () => void, s: Scenario) => el("button", { class: "icon-btn", type: "button", title: label, "aria-label": `${label} ${s.name}`, onclick }, icon(face));
  /** One value of a scenario: what the cell is, and the value as the cell would show it. */
  const holds = (c: Scenario["cells"][number]): string => {
    const name = /\((.*)\)$/.exec(namedSpot(host, c))?.[1] ?? spotText(c), n = c.value.trim() ? Number(c.value) : NaN;
    return `${name} ${Number.isFinite(n) ? host.like(c, n) : c.value || "empty"}`;
  };
  const named = (b: HTMLElement, s: Scenario) => { b.setAttribute("aria-label", `${b.textContent} ${s.name}`); return b; };
  const edit = (was: Scenario | null): void => {
    const name = textInput(was?.name ?? "", "Best case"), note = textInput(was?.note ?? ""), sel = host.selection();
    const cells = textInput(was ? was.cells.map(spotText).join(", ") : all[0]?.cells.map(spotText).join(", ") ?? (sel.rows * sel.columns <= 100 ? areaText(sel) : ""), "B1, B3:B5");
    const values = el("div", { class: "what-values" });
    const boxes = new Map<string, HTMLInputElement>();
    const spots = (): CellSpot[] => areasHere(host, cells).flatMap((a) => Array.from({ length: Math.min(101, a.rows * a.columns) }, (_, i) => ({ row: a.row + Math.floor(i / a.columns), column: a.column + (i % a.columns) })));
    const lay = () => {
      let at: CellSpot[];
      try { at = spots().slice(0, 100); } catch { return; }
      values.replaceChildren(...at.map((s) => {
        const key = spotText(s);
        if (!boxes.has(key)) boxes.set(key, textInput(was?.cells.find((c) => c.row === s.row && c.column === s.column)?.value ?? host.text(s.row, s.column)));
        return field(namedSpot(host, s), boxes.get(key)!);
      }));
    };
    cells.addEventListener("change", lay);
    submit = async () => {
      const at = spots();
      lay();
      const scenario: Scenario = { name: name.value.trim(), note: note.value.trim(), cells: at.map((s) => ({ ...s, value: boxes.get(spotText(s))?.value ?? "" })) };
      all = await rpc.call("sheet_scenario_set", { sheet, ...(was ? { was: was.name } : {}), scenario });
      list();
      toast(`Scenario ${scenario.name} saved`, "success", 5000, host.back());
    };
    view(was ? "Edit scenario" : "Add scenario", [field("Name", name), cellsField(host, "Changing cells", cells, "Cells that hold values, not formulas. Commas between ranges.", "ranges"), values, field("Note (optional)", note)], [button("Back", list), primary("Save")]);
    lay();
  };
  const report = (): void => {
    const results = textInput(spotText(host.cell()), "B10, B12");
    submit = async () => {
      const spots = areasHere(host, results).flatMap((a) => Array.from({ length: Math.min(101, a.rows * a.columns) }, (_, i) => ({ row: a.row + Math.floor(i / a.columns), column: a.column + (i % a.columns) })));
      const made = await rpc.call("sheet_scenario_report", { sheet, results: spots });
      close(); await host.open(made);
      toast(`${formatCount(all.length)} ${all.length === 1 ? "scenario" : "scenarios"} compared on ${made.name}`, "success", 5000, host.back());
    };
    view("Scenario report", [el("p", {}, "A new sheet shows the changing cells and these results under every scenario, beside the current values. The report does not update later."), cellsField(host, "Result cells", results, "Cells with formulas. Commas between them.", "ranges")], [button("Back", list), primary("Make report")]);
  };
  const modal = openModal(form, close);
  list();
}

export async function forecastDialog(host: SheetHost): Promise<void> {
  const sheet = host.sheet()!.index, block = await host.block();
  const col = (n: number): CellArea | null => block && block.columns > n ? { ...block, column: block.column + n, columns: 1 } : null;
  const dates = textInput(col(0) ? areaText(col(0)!) : "", "A1:A24"), values = textInput(col(1) ? areaText(col(1)!) : "", "B1:B24");
  const head = block && block.columns > 1 ? host.text(block.row, block.column + 1) : "";
  const header = checkBox("First row has column names", !!head && !/\d/.test(head));
  const steps = el("input", { type: "number", min: "1", max: "900", value: String(Math.max(3, Math.min(30, Math.round((block?.rows ?? 12) / 4)))) });
  const confidence = el("input", { type: "number", min: "1", max: "99.9", step: "any", value: "95" });
  const season = selectBox({ "aria-label": "Season" }, el("option", { value: "auto" }, "Automatic"), el("option", { value: "1" }, "None"), el("option", { value: "own" }, "Set the length"));
  const length = el("input", { type: "number", min: "2", max: "8760", value: "12" }), lengthField = field("Steps in a season", length, "12 for months of a year, 7 for days of a week.");
  const show = () => { lengthField.hidden = season.value !== "own"; };
  season.addEventListener("change", show); show();
  toolDialog(host, "Forecast sheet", "Continues your values into the future, on a new sheet with a chart. The method is exponential smoothing.", "Create sheet", [
    el("div", { class: "field-row" }, cellsField(host, "Dates", dates), cellsField(host, "Values", values)), header.node,
    el("div", { class: "field-row" }, field("Steps to forecast", steps), field("Confidence, %", confidence)), field("Season", season), lengthField,
  ], async () => {
    const n = Number(steps.value), sure = Number(confidence.value);
    if (!Number.isInteger(n) || n < 1) throw new FieldError(steps, "Write a whole number from 1.");
    if (!(sure >= 1 && sure <= 99.9)) throw new FieldError(confidence, "Write a number from 1 to 99.9.");
    const made = await host.rpc.call("sheet_forecast", { sheet, plan: {
      dates: areaHere(host, dates), values: areaHere(host, values), header: header.input.checked, steps: n, confidence: sure / 100,
      ...(season.value === "auto" ? {} : { season: season.value === "1" ? 1 : Number(length.value) }),
    } });
    await host.open(made);
    return `Sheet “${made.name}” created`;
  });
  (block ? steps : dates).focus();
}
