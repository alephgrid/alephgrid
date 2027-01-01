// The Summarize panel in the right-hand slot: group a Table's records and write the result as an
// ordinary block of cells, beside the Table or on a new sheet. The server groups and adds up
// every record (the `report` analysis); only the result comes here. Where a formula can say the
// same, the block holds formulas over the Table, so it follows the Table; otherwise its values.

import { sure } from "../aim";
import type { Rpc } from "../api";
import { columnLetter, formatCount, isNumericKind } from "../format";
import { icon } from "../icons";
import type { Aggregate, CellArea, CellValue, ChartSource, Column, PastedCell, SheetInfo, SheetInput } from "../protocol";
import { NAMES_SOMETHING } from "../plainnumbers";
import type { TableArea } from "../sheetmodel";
import { busy, el } from "../ui";
import { section } from "./chartpanel";
import { selectBox, type Select } from "./dropdown";
import type { RightPanel } from "./rightpanel";

interface SummarizeHost {
  rpc: Rpc;
  right: RightPanel;
  /** The open sheet's Tables, the current one first. */
  tables(): TableArea[];
  sheet(): SheetInfo | null;
  /** A name for a new sheet that no sheet has. */
  freeName(name: string): string;
  /** Open a sheet that was just added. */
  openSheet(sheet: SheetInfo): Promise<void>;
  /** Read the sheet again after its cells changed. */
  refresh(): Promise<void>;
  /** Select cells and bring them into view. */
  show(area: CellArea): void;
  /** The number format a Table's column is shown with, if it has one. */
  format(area: TableArea, column: string): string;
  /** The first free column right of what lies over these cells (a Table, a chart), or null. */
  covered(area: CellArea): number | null;
  /** Chart these cells, under the summary's name. */
  chart(area: CellArea, title: string): void;
  /** Place a chart that reads the grouped Table itself. */
  chartOf(area: TableArea, source: ChartSource, title: string): Promise<void>;
  leave(): void;
}

/** A column's name as words: dep_delay_min is "dep delay min". */
const plain = (column: string) => column.replace(/_+/g, " ").trim() || column;

const ID = "summarize";
const AGGREGATES: { value: Aggregate; label: string; name: (column: string) => string; fn: string }[] = [
  { value: "sum", label: "Sum", name: (c) => `Sum of ${plain(c)}`, fn: "SUM" },
  { value: "average", label: "Average", name: (c) => `Average ${plain(c)}`, fn: "AVERAGE" },
  { value: "count", label: "Count", name: () => "Count", fn: "COUNT" },
  { value: "min", label: "Minimum", name: (c) => `Minimum ${plain(c)}`, fn: "MIN" },
  { value: "max", label: "Maximum", name: (c) => `Maximum ${plain(c)}`, fn: "MAX" },
  { value: "count_distinct", label: "Count different", name: (c) => `Different ${plain(c)}`, fn: "" },
];
const MAX_GROUPS = 4, MAX_VALUES = 8;
/** More formulas than this over a large Table would make every edit slow. */
const MAX_LIVE_CELLS = 120;

interface Value { aggregate: Aggregate; column: string }
interface Plan {
  area: TableArea; groups: Column[]; values: Value[]; filtered: boolean; place: string;
  /** The block's own title and headings, instead of ones made from the column names. */
  title?: string;
  headings?: string[];
}
interface Written { sheet: SheetInfo; block: CellArea; chart: CellArea | null; live: boolean; title: string }

const upperFirst = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

let pen: CanvasRenderingContext2D | null = null;
/** How wide a cell's text is drawn; headings and totals are bold, and so wider. */
function textWidth(text: string, bold: boolean): number {
  pen ??= document.createElement("canvas").getContext("2d");
  if (!pen) return text.length * 8;
  pen.font = `${bold ? "600 " : ""}13px ${getComputedStyle(document.documentElement).getPropertyValue("--font-ui").trim() || "sans-serif"}`;
  return pen.measureText(text).width;
}

export class SummarizePanel {
  constructor(private host: SummarizeHost) {}

  open(): void {
    const { right } = this.host;
    if (right.openId === ID) { right.el.querySelector<HTMLElement>(".side-form .select")?.focus(); return; }
    right.open(ID, { title: `Summarize ${this.host.tables()[0]?.name ?? ""}`.trim(), onClose: (replaced) => { if (!replaced) this.host.leave(); } }, (body) => this.render(body));
    right.el.querySelector<HTMLElement>(".side-form .select")?.focus({ preventScroll: true });
  }

  private render(body: HTMLElement): void {
    const tables = this.host.tables();
    if (!tables.length) { body.append(el("p", { class: "side-note" }, "Open a sheet with a table to summarize it.")); return; }
    let area = tables[0];
    let groups: string[] = [], values: Value[] = [];
    const table = selectBox({ "aria-label": "Table" }, ...tables.map((t) => el("option", { value: t.name }, t.name)));
    const groupList = el("div", { class: "side-list" }), valueList = el("div", { class: "side-list" });
    const rows = selectBox({ "aria-label": "Rows" }, el("option", { value: "all" }, "All rows"), el("option", { value: "filtered" }, "Only the filtered rows"));
    const place = selectBox({ "aria-label": "Put the result" }, el("option", { value: "sheet" }, "On a new sheet"), el("option", { value: "beside" }, "Beside the table"), el("option", { value: "chart" }, "As a chart only"));
    const run = el("button", { class: "btn btn-primary side-run", type: "button" }, "Summarize");
    const status = el("div", { class: "side-status", role: "status" });
    const rowsSection = section("Rows", rows);
    const formula = el("code", { class: "side-formula", title: "The formula of the first value" });
    const preview = el("div", { class: "side-field" }, el("span", {}, "Formulas it will write"), formula);
    const showFormula = () => {
      const v = values[0], of = (c: string) => `${area.name}[${c}]`, where = groups.map((g) => `${of(g)}, …`).join(", ");
      const fn = AGGREGATES.find((a) => a.value === v.aggregate)!.fn;
      preview.hidden = !fn || place.value === "chart";
      formula.textContent = v.aggregate === "count" ? `=COUNTIFS(${where})` : `=${fn}IFS(${of(v.column)}, ${where})`;
    };
    place.addEventListener("change", showFormula);

    const columns = () => area.info.columns;
    const defaults = () => {
      const texts = columns().filter((c) => c.kind === "text" || c.kind === "bool");
      const number = columns().find((c) => isNumericKind(c.kind) && !NAMES_SOMETHING.test(c.name.toLowerCase()));
      groups = [(texts[0] ?? columns()[0]).name];
      values = [{ aggregate: "count", column: "" }, ...(number ? [{ aggregate: "average" as Aggregate, column: number.name }] : [])];
    };
    const remove = (label: string, act: () => void, only: boolean) =>
      el("button", { class: "icon-btn", type: "button", "aria-label": label, title: "Remove", disabled: only, onclick: act }, icon("x"));
    const add = (label: string, act: () => void) => el("button", { class: "btn btn-ghost side-add", type: "button", onclick: act }, icon("plus"), label);
    const redraw = (focus?: HTMLElement) => {
      groupList.replaceChildren(...groups.map((g, i) => {
        const pick = selectBox({ "aria-label": `Group ${i + 1}` }, ...columns().filter((c) => c.name === g || !groups.includes(c.name)).map((c) => el("option", { value: c.name, selected: c.name === g }, c.name)));
        pick.addEventListener("change", () => { groups[i] = pick.value; redraw(groupList); });
        return el("div", { class: "side-row" }, pick, remove(`Remove group ${g}`, () => { groups.splice(i, 1); redraw(groupList); }, groups.length === 1));
      }), groups.length < Math.min(MAX_GROUPS, columns().length)
        ? add("Add a column", () => { const free = columns().filter((c) => !groups.includes(c.name)); groups.push((free.find((c) => c.kind === "text") ?? free[0]).name); redraw(groupList); }) : "");
      valueList.replaceChildren(...values.map((v, i) => {
        const how = selectBox({ "aria-label": `Value ${i + 1}`, class: "side-how" }, ...AGGREGATES.map((a) => el("option", { value: a.value, selected: a.value === v.aggregate }, a.label)));
        const numeric = v.aggregate === "sum" || v.aggregate === "average";
        const offered = columns().filter((c) => (numeric ? isNumericKind(c.kind) : c.kind !== "bool"));
        const of: Select | HTMLElement = v.aggregate === "count" ? el("span", { class: "side-of" }, "of rows")
          : selectBox({ "aria-label": `Column of value ${i + 1}` }, ...offered.map((c) => el("option", { value: c.name, selected: c.name === v.column }, c.name)));
        how.addEventListener("change", () => {
          const aggregate = how.value as Aggregate;
          const fits = columns().filter((c) => (aggregate === "sum" || aggregate === "average" ? isNumericKind(c.kind) : c.kind !== "bool"));
          if (aggregate !== "count" && !fits.length) { redraw(valueList); status.replaceChildren(el("p", { class: "side-error" }, `${area.name} has no column of numbers.`)); return; }
          values[i] = { aggregate, column: aggregate === "count" ? "" : fits.some((c) => c.name === v.column) ? v.column : (fits.find((c) => isNumericKind(c.kind)) ?? fits[0]).name };
          redraw(valueList);
        });
        if (v.aggregate !== "count") of.addEventListener("change", () => { values[i].column = (of as Select).value; showFormula(); });
        return el("div", { class: "side-row" }, how, of, remove(`Remove value ${i + 1}`, () => { values.splice(i, 1); redraw(valueList); }, values.length === 1));
      }), values.length < MAX_VALUES ? add("Add a value", () => {
        const number = columns().find((c) => isNumericKind(c.kind) && !values.some((v) => v.column === c.name)) ?? columns().find((c) => isNumericKind(c.kind));
        values.push(number ? { aggregate: "sum", column: number.name } : { aggregate: "count", column: "" });
        redraw(valueList);
      }) : "");
      rowsSection.hidden = !area.filtered;
      showFormula();
      // The control that was used is another one now: stay in its list.
      if (focus && (document.activeElement === document.body || !document.activeElement)) focus.querySelector<HTMLElement>(".side-row:last-of-type .select")?.focus({ preventScroll: true });
    };
    table.addEventListener("change", () => { area = tables.find((t) => t.name === table.value) ?? area; defaults(); redraw(); });
    run.addEventListener("click", async () => {
      const now = this.host.tables().find((t) => t.name === area.name);
      if (!now) { status.replaceChildren(el("p", { class: "side-error" }, `Open the sheet with ${area.name} to summarize it.`)); return; }
      area = now;
      const plan: Plan = { area, groups: groups.flatMap((g) => columns().find((c) => c.name === g) ?? []), values: values.map((v) => ({ ...v })), filtered: area.filtered && rows.value === "filtered", place: place.value };
      const done = busy(run);
      status.replaceChildren(el("p", {}, `Reading ${formatCount(plan.filtered ? area.info.row_count : area.info.total_rows)} rows…`));
      try {
        if (plan.place === "chart") {
          await this.host.chartOf(area, this.source(plan), this.title(plan));
          status.replaceChildren(el("p", {}, `The chart is on this sheet. It updates when ${area.name} changes.`));
          return;
        }
        const { sheet, block, chart, live, title } = await this.write(plan);
        const shown = () => this.host.sheet()?.id === sheet.id;
        if (shown()) this.host.show(block);
        status.replaceChildren(
          el("p", {}, `${plan.place === "sheet" ? "Added on a new sheet." : `Added beside ${area.name}.`} ${live ? `It updates when ${area.name} changes.` : `It holds values: summarize again after ${area.name} changes.`}`),
          chart ? el("button", { class: "btn", type: "button", onclick: async () => { if (!shown()) await this.host.openSheet(sheet); if (shown()) this.host.chart(chart, title); } }, icon("chart"), "Make a chart") : "");
      } catch (e) {
        status.replaceChildren(el("p", { class: "side-error", role: "alert" }, (e as Error).message));
      } finally {
        done();
      }
    });
    const cancel = el("button", { class: "btn", type: "button", onclick: () => this.host.right.close(ID) }, "Cancel");
    defaults();
    redraw();
    body.classList.add("side-form");
    body.append(
      ...(tables.length > 1 ? [section("Table", table)] : []),
      section("Group by", groupList), section("Values", valueList), rowsSection, section("Put the result", place), preview, el("div", { class: "side-actions" }, cancel, run), status);
  }

  /** Summarize a Table beside it without the panel (the sample workbook does). */
  beside(area: TableArea, groups: string[], values: Value[], as: { title: string; headings: string[] }): Promise<Written> {
    return this.write({ area, ...as, groups: groups.flatMap((g) => area.info.columns.find((c) => c.name === g) ?? []), values, filtered: false, place: "beside" });
  }

  private source({ area, groups, values, filtered }: Plan): ChartSource {
    const names = this.names(values);
    return { table: area.name, groups: groups.map((g) => g.name), filters: filtered ? area.info.view.filters : [],
      measures: values.map((v, i) => ({ aggregate: v.aggregate, ...(v.column ? { value: v.column } : {}), name: names[i] })) };
  }

  /** What the summary is called, and a chart of it: "Flights by carrier". */
  private title({ title, area, groups }: Plan): string {
    return title ?? `${upperFirst(plain(area.name))} by ${groups.map((g) => plain(g.name)).join(" and ")}`;
  }

  /** Group, find the place, write. Returns the block and what of it a chart reads. */
  private async write(plan: Plan): Promise<Written> {
    const { rpc } = this.host;
    const { area, groups, values } = plan;
    // The sheet the Table is on: another one may be opened while the server counts.
    const from = this.host.sheet();
    if (!from) throw new Error("Open a sheet first.");
    const { result } = await rpc.call("analyze", { spec: {
      kind: "report", table: area.name, groups: groups.map((g) => g.name),
      // Names of our own, so that they never meet a column's.
      measures: values.map((v, i) => ({ aggregate: v.aggregate, ...(v.column ? { value: v.column } : {}), name: `value ${i + 1} ·` })),
      calculated: [], totals: true, filters: plan.filtered ? area.info.view.filters : [],
    } });
    if (result.truncated) throw new Error(`That makes more groups than a summary holds (500). Group by a column with fewer different values.`);
    const kindAt = result.columns.length - 1, first = groups.length;
    const body = result.rows.filter((r) => r[kindAt] === "row"), total = result.rows.find((r) => r[kindAt] === "total");
    if (!body.length) throw new Error("There are no rows to summarize.");
    const names = plan.headings?.slice(groups.length) ?? this.names(values);
    const width = first + values.length, height = body.length + 2 + (total ? 1 : 0);

    const added = plan.place === "sheet";
    // The sheet as it is now, and still in view once a free place on it is found.
    const open = this.host.sheet() ?? from;
    const stays = () => { if (!added && this.host.sheet()?.id !== from.id) throw new Error(`Nothing was written: another sheet was opened. Go back to ${from.name} and try again.`); };
    stays();
    const at = { row: 0, column: added ? 0 : await this.free(open, area, width, height) };
    stays();

    const formats = values.map((v, i) => {
      if (v.aggregate === "count" || v.aggregate === "count_distinct") return "#,##0";
      const own = this.host.format(area, v.column);
      if (own) return own;
      const seen = result.rows.map((r) => r[first + i]);
      return !seen.some((x) => typeof x === "number") ? "" : seen.every((x) => x === null || Number.isInteger(x)) ? "#,##0" : v.aggregate === "average" ? "#,##0.0" : "#,##0.00";
    });
    const cell = (v: CellValue, style?: PastedCell["style"]): PastedCell =>
      ({ value: v === null ? "" : typeof v === "boolean" ? (v ? "TRUE" : "FALSE") : String(v), ...(style ? { style } : {}) });
    const group = (v: CellValue, g: Column): PastedCell => ({ ...cell(v === null || v === "" ? "(empty)" : v), ...(g.kind === "text" || v === null ? { text: true } : {}) });
    const numbers = (r: CellValue[], b?: true) => values.map((_, i) => cell(r[first + i], { h: "right", ...(b ? { b } : {}), ...(formats[i] ? { num_fmt: formats[i] } : {}) }));
    const heading = this.title(plan);
    const cells: PastedCell[][] = [
      [{ value: heading, text: true, style: { b: true } }],
      [...groups.map((g, i): PastedCell => ({ value: plan.headings?.[i] ?? upperFirst(plain(g.name)), text: true, style: { b: true } })), ...names.map((n): PastedCell => ({ value: n, text: true, style: { b: true, h: "right" } }))],
      ...body.map((r) => [...groups.map((g, i) => group(r[i], g)), ...numbers(r)]),
      ...(total ? [[{ value: "Total", text: true, style: { b: true } }, ...groups.slice(1).map((): PastedCell => ({ value: "" })), ...numbers(total, true)]] : []),
    ];
    // Room for the longest text in each column, as it is shown.
    const shownText = ({ value, style }: PastedCell) => {
      const f = style?.num_fmt, n = Number(value);
      if (!f || !value || !Number.isFinite(n)) return Number.isFinite(n) && value ? value.slice(0, 12) : value;
      const places = /\.(0+)/.exec(f)?.[1].length ?? 0;
      return n.toLocaleString("en-US", { minimumFractionDigits: places, maximumFractionDigits: places }) + (/[$€£%]/.test(f) ? "%" : "");
    };
    const widths = Array.from({ length: width }, (_, j) =>
      Math.round(Math.max(64, Math.min(240, Math.max(...cells.slice(1).map((r) => (r[j] ? textWidth(shownText(r[j]), !!r[j].style?.b) : 0))) + 18))));
    // The title runs over the empty cells beside it; the block is made wide enough to hold it.
    const short = Math.round(textWidth(heading, true) + 20) - widths.reduce((n, w) => n + w, 0);
    if (short > 0) widths[0] += short;
    const wanted = this.formulas(plan, { ...at, rows: height, columns: width }, body, total);
    const write = (formulas: SheetInput[]) => rpc.call("sheet_place_summary", {
      ...(added ? { new_sheet: this.host.freeName(heading) } : { sheet: open.index }), layout: added ? undefined : sure(open.layout, "the free place was looked for in it"), ...at, cells, formulas, widths, total: !!total });
    // One change, one undo: the cells, their formats and the formulas over them.
    let placed: Awaited<ReturnType<typeof write>>, live = wanted.length > 0;
    try {
      placed = await write(wanted);
    } catch (e) {
      // A refused formula changed nothing. The values say the same, without following the Table.
      if (!live) throw e;
      live = false;
      placed = await write([]);
    }
    const { sheet, area: block } = placed;
    if (added) await this.host.openSheet(sheet);
    if (live) live = await this.agrees(sheet, block, wanted, [...body, ...(total ? [total] : [])].map((r) => r.slice(first, first + values.length)), first);
    await this.host.refresh();
    // What a chart reads: the groups and the values that share a scale, without the totals.
    const largest = values.map((_, i) => Math.max(...body.map((r) => Math.abs(Number(r[first + i] ?? 0)))));
    const apart = largest.findIndex((m) => m > largest[0] * 20 || m * 20 < largest[0]);
    const chart = body.length > 1 && body.length <= 1000 && !(first > 1)
      ? { row: at.row + 1, column: at.column, rows: body.length + 1, columns: 1 + (apart < 0 ? values.length : apart) } : null;
    return { sheet, block, chart, live, title: heading };
  }

  /** Formulas over the Table that give the block's values, or none when they cannot. */
  private formulas(plan: Plan, block: CellArea, body: CellValue[][], total: CellValue[] | undefined): SheetInput[] {
    const { area, groups, values } = plan, first = groups.length;
    // Conditions match text without its case, and read some characters as patterns.
    const plain = (v: CellValue) => typeof v === "number" || (typeof v === "string" && /^[A-Za-z][^*?~<>=]*$/.test(v) && v === v.trim() && !/\d|^(true|false)$/i.test(v)) || (typeof v === "string" && /^[A-Za-z][A-Za-z_-]*\d+$/.test(v));
    const keys = body.map((r) => JSON.stringify(r.slice(0, first)).toLowerCase());
    if (plan.filtered || (body.length + 1) * values.length > MAX_LIVE_CELLS || !/^[A-Za-z_][A-Za-z_]*$/.test(area.name)
      || groups.some((g) => g.kind !== "text" && g.kind !== "int") || !body.every((r) => r.slice(0, first).every(plain)) || new Set(keys).size !== keys.length
      || [...body, ...(total ? [total] : [])].some((r) => r.slice(first, first + values.length).some((v) => typeof v !== "number"))
      || values.some((v) => v.aggregate === "count_distinct" || (v.column && !isNumericKind(area.info.columns.find((c) => c.name === v.column)?.kind ?? "text")))) return [];
    const of = (column: string) => `${area.name}[${column.replace(/['[\]#@]/g, "'$&")}]`;
    const letter = (c: number) => columnLetter(block.column + c);
    const inputs: SheetInput[] = [];
    body.forEach((_, i) => {
      const row = block.row + 2 + i;
      const where = groups.map((g, j) => `${of(g.name)},$${letter(j)}${row + 1}`).join(",");
      values.forEach((v, k) => {
        const fn = AGGREGATES.find((a) => a.value === v.aggregate)!.fn;
        inputs.push({ row, column: block.column + first + k, value: v.aggregate === "count" ? `=COUNTIFS(${where})` : `=${fn}IFS(${of(v.column)},${where})` });
      });
    });
    const last = block.row + 2 + body.length;
    if (total) values.forEach((v, k) => {
      const c = letter(first + k), above = `${c}${block.row + 3}:${c}${last}`;
      inputs.push({ row: last, column: block.column + first + k, value: v.aggregate === "average" ? `=AVERAGE(${of(v.column)})` : v.aggregate === "min" ? `=MIN(${above})` : v.aggregate === "max" ? `=MAX(${above})` : `=SUM(${above})` });
    });
    return inputs;
  }

  /** Whether the written formulas give the numbers that were counted. When they do not, the
   *  counted numbers replace them (a change of its own). */
  private async agrees(sheet: SheetInfo, block: CellArea, inputs: SheetInput[], wanted: CellValue[][], first: number): Promise<boolean> {
    const { rpc } = this.host;
    const measured: CellArea = { row: block.row + 2, column: block.column + first, rows: wanted.length, columns: block.columns - first };
    try {
      await this.calculated(sheet.index, measured);
      const read = await rpc.call("sheet_numbers", { sheet: sheet.index, area: measured });
      if (wanted.every((r, i) => r.every((v, j) => {
        const got = read[i]?.[j];
        return typeof v === "number" && typeof got === "number" && Math.abs(v - got) <= 1e-9 * Math.max(1, Math.abs(v));
      }))) return true;
    } catch { /* no answer in time: keep what was counted */ }
    await rpc.call("sheet_set", { sheet: sheet.index, layout: sure(sheet.layout, "the block was just put there"), inputs: inputs.map((x) => ({ ...x, base: undefined, value: String(wanted[x.row - measured.row][x.column - measured.column] ?? "") })) });
    return false;
  }

  /** Wait until no cell of the area waits for its result: over a large Table they come later. */
  private async calculated(sheet: number, area: CellArea): Promise<void> {
    for (let i = 0; i < 300; i++) {
      const { stale } = await this.host.rpc.call("sheet_fetch", { sheet, row_start: area.row, row_count: area.rows, column_count: area.column + area.columns });
      if (!stale?.some(([, c]) => c >= area.column)) return;
      await new Promise((done) => setTimeout(done, 100));
    }
    throw new Error("The results took too long.");
  }

  /** A name for each value, no two alike. */
  private names(values: Value[]): string[] {
    const out: string[] = [];
    for (const v of values) {
      const base = AGGREGATES.find((a) => a.value === v.aggregate)!.name(v.column);
      let name = base;
      for (let i = 2; out.includes(name); i++) name = `${base} (${i})`;
      out.push(name);
    }
    return out;
  }

  /** The first column beside the Table, with one left empty after its "add column" cell, where the
   *  block covers nothing. */
  private async free(sheet: SheetInfo, area: TableArea, width: number, height: number): Promise<number> {
    let column = area.c1 + 3;
    for (let i = 0; i < 40; i++) {
      const over = this.host.covered({ row: 0, column, rows: height, columns: width });
      if (over !== null && over > column) { column = over; continue; }
      if (column >= sheet.columns) return column;
      const block = await this.host.rpc.call("sheet_fetch", { sheet: sheet.index, row_start: 0, row_count: height, column_count: column + width });
      let filled = -1;
      for (const row of block.rows) for (let c = column; c < column + width; c++) if (row[c]?.[0]) filled = Math.max(filled, c);
      if (filled < 0) return column;
      column = filled + 2;
    }
    throw new Error("There is no free place beside the table. Put the result on a new sheet.");
  }
}
