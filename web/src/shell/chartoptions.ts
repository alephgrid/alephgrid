// The parts of the Chart panel for what a chart shows beside its marks: labels, gridlines,
// trendlines, error bars, and the settings of single kinds. Each part shows only where it applies.

import { colorOf, slicesOf, takesErrors, takesLog, takesRightAxis, takesTrends, namesBubbles, TREND_NAMES, type ChartOptions, type Series } from "../charts";
import { levelsOf, readsRecords } from "../chartdata";
import { writeNumber } from "../chartmath";
import { referenceRanges } from "../references";
import { areaOf } from "../sheetarea";
import { chartColumns, rangeText, type PlacedChart, type SheetChartsLayer } from "../sheetcharts";
import type { ErrorBars, ErrorKind, ErrorSide, LabelPart, LabelPlace, Trend, TrendKind } from "../protocol";
import { icon } from "../icons";
import { el } from "../ui";
import { FORMATS } from "./pivotpanel";
import { selectBox, swatchPopup, type Select } from "./dropdown";

type Change = (patch: ChartOptions, typed?: boolean) => void;
interface Part { sections: HTMLElement[]; sync(): void }

const section = (title: string, ...content: (HTMLElement | null)[]) => el("section", { class: "side-section" }, el("h3", {}, title), ...content);
const labelled = (label: string, control: HTMLElement) => el("label", { class: "side-field" }, el("span", {}, label), control);
const choose = (label: string, options: readonly (readonly [string, string])[]) => selectBox({ "aria-label": label }, ...options.map(([v, t]) => el("option", { value: v }, t)));
const tick = (label: string, run: (on: boolean) => void) => {
  const input = el("input", { type: "checkbox" });
  input.addEventListener("change", () => run(input.checked));
  return { input, row: el("label", { class: "side-check" }, input, label) };
};
/** A field for a number that may be left out. */
function amount(label: string, placeholder: string, valid: (v: number) => boolean, run: (v: number | undefined) => void): HTMLInputElement {
  const input = el("input", { class: "side-input", type: "text", inputmode: "decimal", autocomplete: "off", placeholder, "aria-label": label });
  input.addEventListener("input", () => {
    const s = input.value.replace(/[,\s]/g, ""), v = s ? Number(s) : undefined, bad = v !== undefined && (!Number.isFinite(v) || !valid(v));
    input.setAttribute("aria-invalid", String(bad));
    if (!bad) run(v);
  });
  return input;
}
const put = (input: HTMLInputElement, v: unknown) => { if (document.activeElement !== input) { input.value = v === undefined ? "" : String(v); input.removeAttribute("aria-invalid"); } };

/** Kinds with labels unless they are turned off. */
const LABELLED = new Set(["waterfall", "funnel", "treemap", "sunburst", "pareto"]);
const BARS = ["column", "bar", "histogram", "waterfall"], POINTS = ["line", "area", "scatter", "bubble", "combo", "radar"];
const PLACES: Record<LabelPlace, string> = { auto: "Automatic", outside: "Outside", inside: "Inside the end", center: "Center", base: "Inside the base", above: "Above", below: "Below", left: "Left", right: "Right" };
const placesFor = (kind: string): LabelPlace[] => (BARS.includes(kind) ? ["auto", "outside", "inside", "center", "base"] : POINTS.includes(kind) ? ["auto", "above", "below", "left", "right", "center"] : kind === "pie" ? ["auto", "inside", "outside"] : ["auto"]);
const PARTS: [LabelPart, string][] = [["value", "Value"], ["category", "Category"], ["series", "Series"], ["percent", "Percent"]];
const partsFor = (kind: string): LabelPart[] => (kind === "radar" || kind === "stock" || kind === "box" ? ["value", "category", "series"] : ["value", "category", "series", "percent"]);

export function labelsPart(layer: SheetChartsLayer, change: Change, check: HTMLElement): Part {
  const parts = PARTS.map(([part, name]) => ({ part, ...tick(name, () => {
    const now = parts.filter((p) => p.input.checked).map((p) => p.part), usual = usualOf(layer.selected, layer.data?.labels);
    // A label says something: the last part stays.
    if (!now.length) { parts.find((p) => p.part === part)!.input.checked = true; return; }
    change({ labels: true, label_show: now.length === usual.length && now.every((p) => usual.includes(p)) ? undefined : now });
  }) }));
  const place = selectBox({ "aria-label": "Position" }), format = el("input", { class: "side-input mono", type: "text", maxlength: "100", autocomplete: "off", spellcheck: "false", placeholder: "For example #,##0.0" });
  // The usual formats by an example; a code is only for another one.
  const formats = choose("Number format", FORMATS.map((f) => [f.value, f.label] as const));
  let own = "";
  formats.addEventListener("change", () => {
    const code = formats.value === "custom";
    own = code ? layer.selected?.chart ?? "" : "";
    codeField.hidden = !code;
    if (code) format.focus(); else change({ label_format: formats.value || undefined });
  });
  place.addEventListener("change", () => change({ labels: true, label_place: place.value === "auto" ? undefined : place.value as LabelPlace }));
  const problem = el("p", { class: "side-error", role: "alert", hidden: true }, "Write a number format, for example #,##0.0 or 0%.");
  format.addEventListener("input", () => {
    const code = format.value.trim(), bad = !!code && writeNumber(code, 1234.5) === null;
    problem.hidden = !bad;
    format.setAttribute("aria-invalid", String(bad));
    if (!bad) change({ label_format: code || undefined }, true);
  });
  const show = el("div", { class: "side-field" }, el("span", { "aria-hidden": "true" }, "Show"), el("div", { class: "chart-checks", role: "group", "aria-label": "What labels show" }, ...parts.map((p) => p.row))), placeField = labelled("Position", place), formatField = labelled("Number format", formats), codeField = labelled("Format code", format);
  const node = section("Labels", check, show, placeField, formatField, codeField, problem);
  return { sections: [node], sync: () => {
    const c = layer.selected, o = c?.options ?? {}, k = layer.keeps.kinds;
    if (!c) return;
    const on = labelsOn(layer);
    check.hidden = c.kind === "gauge";
    // A chart from an older server has only the first of these controls.
    node.hidden = !k && check.hidden;
    show.hidden = placeField.hidden = !k || !on || c.kind === "gauge";
    formatField.hidden = !k || !(on || c.kind === "gauge");
    const may = partsFor(c.kind), shown = o.label_show ?? usualOf(c, layer.data?.labels);
    for (const p of parts) { p.row.hidden = !may.includes(p.part); p.input.checked = shown.includes(p.part); }
    const all = placesFor(c.kind);
    placeField.hidden ||= all.length < 2;
    place.setOptions(...all.map((v) => el("option", { value: v }, PLACES[v])));
    place.value = o.label_place && all.includes(o.label_place) ? o.label_place : "auto";
    put(format, o.label_format);
    if (own !== c.chart) own = "";
    formats.value = own || !FORMATS.some((f) => f.value === (o.label_format ?? "")) ? "custom" : o.label_format ?? "";
    codeField.hidden = formatField.hidden || formats.value !== "custom";
    if (document.activeElement !== format) problem.hidden = true;
  } };
}
const usualOf = (c: PlacedChart | null, labels: string[] = []): LabelPart[] => (c?.kind === "bubble" && namesBubbles(labels) ? ["category"] : c?.kind === "pie" || c?.options?.stacking === "percent" ? ["percent"] : c?.kind === "sunburst" ? ["category"] : c?.kind === "treemap" ? ["value", "category"] : ["value"]);
/** Whether the selected chart shows labels: chosen, or as its kind does by itself. */
export function labelsOn(layer: SheetChartsLayer): boolean {
  const c = layer.selected, o = c?.options ?? {}, d = layer.data;
  if (o.labels !== undefined || !c || !d) return !!o.labels;
  if (LABELLED.has(c.kind)) return c.kind === "waterfall" ? d.labels.length <= 16 : c.kind === "pareto" ? d.labels.length <= 12 : true;
  return (["column", "bar", "histogram"].includes(c.kind) || (c.kind === "bubble" && namesBubbles(d.labels))) && !o.stacking && d.labels.length * d.series.filter((_, k) => !o.hidden?.includes(k)).length <= 12;
}

/** Curves, marks, the hole of a doughnut, gridlines. */
export function marksPart(layer: SheetChartsLayer, change: Change): Part {
  const smooth = tick("Smooth lines", (on) => change({ smooth: on || undefined })), markers = tick("Markers", (on) => change({ markers: on === usualMarks() ? undefined : on }));
  const usualMarks = () => { const n = layer.data?.labels.length ?? 0; return (layer.selected?.kind === "radar" || layer.selected?.kind === "pareto") && n <= 24; };
  const ring = tick("Doughnut", (on) => change({ hole: on ? 55 : undefined })), size = amount("Hole, in percent", "55", (v) => Number.isInteger(v) && v >= 1 && v <= 90, (v) => change({ hole: v ?? 55 }, true)), sizeField = labelled("Hole, in percent", size);
  const lines = section("Lines", smooth.row, markers.row), rows = el("div", {}), pie = section("Slices", ring.row, sizeField, rows);
  let listed = "";
  const value = tick("Value gridlines", (on) => change({ grid_value: on ? undefined : false })), category = tick("Category gridlines", (on) => change({ grid_category: on === (layer.selected?.kind === "radar") ? undefined : on })), minor = tick("Minor gridlines", (on) => change({ grid_minor: on || undefined }));
  const grid = section("Gridlines", value.row, category.row, minor.row);
  return { sections: [lines, pie, grid], sync: () => {
    const c = layer.selected, o = c?.options ?? {}, k = layer.keeps.kinds;
    if (!c) return;
    const curved = ["line", "area", "combo"].includes(c.kind), radar = c.kind === "radar";
    lines.hidden = !k || !(curved || radar || c.kind === "pareto");
    smooth.row.hidden = !curved;
    smooth.input.checked = !!o.smooth;
    markers.input.checked = o.markers ?? usualMarks();
    pie.hidden = !k || c.kind !== "pie";
    ring.input.checked = !!o.hole;
    sizeField.hidden = !o.hole;
    put(size, o.hole);
    // The slices it draws, each with its colour.
    const first = layer.data?.series.find((_, i) => !o.hidden?.includes(i));
    const slices = pie.hidden || !first ? [] : slicesOf({ labels: layer.data!.labels, series: [first], o, key: "slices" }).filter((s) => s.index >= 0);
    const next = JSON.stringify([c.chart, slices, o.colors]);
    if (next !== listed) {
      listed = next;
      const used = rows.contains(document.activeElement) ? document.activeElement!.getAttribute("aria-label") : null;
      rows.replaceChildren(...slices.map((s, at) => {
        const color = o.colors?.[s.index] ?? "", slot = /^theme:(\d+)$/.exec(color)?.[1];
        return el("div", { class: "chart-series-row" }, colorButton(s.name, { name: s.name, values: [], color: slot ? Number(slot) : at }, at, color, (picked) => {
          const now = layer.selected?.options?.colors ?? [], all = Array.from({ length: Math.max(now.length, s.index + 1) }, (_, k) => (k === s.index ? picked : now[k] ?? ""));
          change({ colors: all.some(Boolean) ? all : undefined });
        }), el("span", {}, s.name));
      }));
      if (used) [...rows.querySelectorAll<HTMLElement>("[aria-label]")].find((e) => e.getAttribute("aria-label") === used)?.focus({ preventScroll: true });
    }
    grid.hidden = !k || ["pie", "funnel", "treemap", "sunburst", "gauge"].includes(c.kind);
    value.input.checked = o.grid_value !== false;
    category.input.checked = o.grid_category ?? radar;
    minor.input.checked = !!o.grid_minor;
    minor.row.hidden = radar;
  } };
}

const TRENDS = Object.entries(TREND_NAMES) as [TrendKind, string][];
const ERRORS: [ErrorKind, string][] = [["fixed", "Fixed value"], ["percent", "Percent"], ["deviation", "Standard deviation"], ["error", "Standard error"], ["custom", "Custom ranges"]];
const SIDES: [ErrorSide, string][] = [["both", "Both ways"], ["plus", "Up only"], ["minus", "Down only"]];

/** Cards of a list that can grow: trendlines, or error bars. The cards are kept while their
 *  number and kinds stay the same, so that the field in use keeps the focus. */
function listPart<T extends { series: number; kind: string }>(layer: SheetChartsLayer, o: { title: string; add: string; one: string; read(): T[]; write(all: T[], typed?: boolean): void; make(series: number): T; full(all: T[]): boolean; takes: typeof takesTrends; fields(item: () => T, set: (patch: Partial<T>, typed?: boolean) => void, name: string): { nodes: HTMLElement[]; sync(item: T): void } }): Part {
  const list = el("div", { class: "chart-cards" });
  const add = el("button", { class: "btn btn-small", type: "button", onclick: () => {
    const all = o.read(), names = layer.data?.series ?? [], hidden = layer.selected?.options?.hidden ?? [];
    const free = names.findIndex((_, i) => !hidden.includes(i) && !all.some((t) => t.series === i));
    o.write([...all, o.make(Math.max(0, free))]);
    list.lastElementChild?.querySelector<HTMLElement>("button.select")?.focus();
  } }, icon("plus"), o.add);
  // A type without them says so: a part that is only gone looks lost.
  const none = el("p", { class: "side-note side-small", hidden: true }), node = section(o.title, none, list, add);
  let shape = "", syncs: ((item: T) => void)[] = [];
  return { sections: [node], sync: () => {
    const c = layer.selected, names = layer.data?.series.map((s) => s.name) ?? [];
    node.hidden = !layer.keeps.kinds || !c;
    if (node.hidden || !c) return;
    const takes = o.takes(c.kind, c.options), stacked = (c.options?.stacking ?? "none") !== "none" && o.takes(c.kind, { ...c.options, stacking: undefined });
    none.hidden = takes;
    list.hidden = add.hidden = !takes;
    if (!takes) { none.textContent = `A ${stacked ? "stacked" : c.kind === "pie" && c.options?.hole ? "doughnut" : layer.kindName(c.kind).toLowerCase()} chart has no ${o.title.toLowerCase()}.`; return; }
    const all = o.read(), next = JSON.stringify([c.chart, all.map((t) => [t.kind]), names]);
    if (next !== shape) {
      const used = list.contains(document.activeElement) ? document.activeElement!.getAttribute("aria-label") : null;
      shape = next;
      syncs = [];
      list.replaceChildren(...all.map((_, i) => {
        const item = () => o.read()[i], set = (patch: Partial<T>, typed?: boolean) => o.write(o.read().map((t, k) => (k === i ? { ...t, ...patch } : t)), typed);
        const name = `${o.one} ${i + 1}`, series = choose(`Series of ${name}`, names.map((n, k) => [String(k), n] as const));
        series.addEventListener("change", () => set({ series: Number(series.value) } as Partial<T>));
        const { nodes, sync } = o.fields(item, set, name);
        syncs.push((t) => { series.value = String(t.series); sync(t); });
        return el("div", { class: "chart-item", role: "group", "aria-label": name }, el("div", { class: "chart-item-head" }, series,
          el("button", { class: "icon-btn", type: "button", "aria-label": `Remove ${name}`, title: "Remove", onclick: () => { o.write(o.read().filter((_, k) => k !== i)); add.focus(); } }, icon("trash"))), ...nodes);
      }));
      if (used) [...list.querySelectorAll<HTMLElement>("[aria-label]")].find((e) => e.getAttribute("aria-label") === used)?.focus({ preventScroll: true });
    }
    all.forEach((t, i) => syncs[i](t));
    add.disabled = o.full(all);
  } };
}

export function trendsPart(layer: SheetChartsLayer, change: Change): Part {
  return listPart<Trend>(layer, { takes: takesTrends, title: "Trendlines", add: "Add a trendline", one: "trendline",
    read: () => layer.selected?.options?.trends ?? [], write: (all, typed) => change({ trends: all.length ? all : undefined }, typed),
    make: (series) => ({ series, kind: "linear" }), full: (all) => all.length >= 40,
    fields: (item, set, name) => {
      const kind = choose(`Type of ${name}`, TRENDS), t = item();
      kind.addEventListener("change", () => set({ kind: kind.value as TrendKind, order: undefined, period: undefined, ...(kind.value === "moving_average" ? { forward: undefined, backward: undefined, equation: undefined, r2: undefined } : {}) }));
      const order = choose(`Order of ${name}`, [2, 3, 4, 5, 6].map((n) => [String(n), `Order ${n}`] as const));
      order.addEventListener("change", () => set({ order: Number(order.value) }));
      const period = amount(`Values in ${name}`, "2", (v) => Number.isInteger(v) && v >= 2 && v <= 1000, (v) => set({ period: v }, true));
      const on = (v: number) => v >= 0 && v <= 1000, forward = amount(`Periods forward of ${name}`, "0", on, (v) => set({ forward: v || undefined }, true)), backward = amount(`Periods backward of ${name}`, "0", on, (v) => set({ backward: v || undefined }, true));
      const equation = tick("Show the equation", (v) => set({ equation: v || undefined })), r2 = tick("Show R²", (v) => set({ r2: v || undefined }));
      const average = t.kind === "moving_average";
      return { nodes: [kind, ...(t.kind === "polynomial" ? [order] : []), ...(average ? [labelled("Values in each average", period)] : [el("div", { class: "side-pair" }, labelled("Periods forward", forward), labelled("Periods backward", backward)), equation.row, r2.row])],
        sync: (x) => { kind.value = x.kind; order.value = String(x.order ?? 2); put(period, x.period); put(forward, x.forward); put(backward, x.backward); equation.input.checked = !!x.equation; r2.input.checked = !!x.r2; } };
    } });
}

export function errorsPart(layer: SheetChartsLayer, change: Change): Part {
  return listPart<ErrorBars>(layer, { takes: takesErrors, title: "Error bars", add: "Add error bars", one: "error bars",
    read: () => layer.selected?.options?.errors ?? [], write: (all, typed) => change({ errors: all.length ? all : undefined }, typed),
    make: (series) => ({ series, kind: "error" }), full: (all) => all.length >= Math.min(40, layer.data?.series.length ?? 1),
    fields: (item, set, name) => {
      const kind = choose(`Size of ${name}`, ERRORS), side = choose(`Direction of ${name}`, SIDES), t = item();
      kind.addEventListener("change", () => {
        // Custom sizes start from the cells of the series itself, and are then chosen.
        const c = layer.selected!, area = { ...c.data, row: c.data.row + 1, rows: Math.min(1000, c.data.rows - 1), columns: 1, column: c.data.column + Math.min(c.data.columns - 1, item().series + 1) };
        set({ kind: kind.value as ErrorKind, amount: undefined, plus: kind.value === "custom" ? area : undefined, minus: kind.value === "custom" ? area : undefined });
      });
      side.addEventListener("change", () => set({ side: side.value === "both" ? undefined : side.value as ErrorSide }));
      const size = amount(`Amount of ${name}`, t.kind === "percent" ? "5" : "1", (v) => v >= 0, (v) => set({ amount: v }, true));
      const cells = (key: "plus" | "minus", label: string) => {
        const input = el("input", { class: "side-input mono", type: "text", autocomplete: "off", spellcheck: "false", "aria-label": `${label} of ${name}` });
        input.addEventListener("change", () => {
          const text = input.value.trim(), r = text ? referenceRanges(text.startsWith("=") ? text : `=${text}`)[0] : undefined, area = r && areaOf(r), other = item()[key === "plus" ? "minus" : "plus"];
          const bad = text ? !area || (area.rows > 1 && area.columns > 1) || area.rows > 1000 || area.columns > 1000 : !other;
          input.setAttribute("aria-invalid", String(bad));
          input.title = bad ? "One row or one column of cells, for example D2:D9" : "";
          if (!bad) set({ [key]: area || undefined });
        });
        return { input, field: labelled(label, input) };
      };
      const plus = cells("plus", "Cells for up"), minus = cells("minus", "Cells for down");
      return { nodes: [el("div", { class: "side-pair" }, kind, side), ...(t.kind === "custom" ? [el("div", { class: "side-pair" }, plus.field, minus.field)] : [labelled(t.kind === "percent" ? "Percent" : t.kind === "fixed" ? "Amount" : "How many", size)])],
        sync: (x) => { kind.value = x.kind; side.value = x.side ?? "both"; put(size, x.amount); put(plus.input, x.plus && rangeText(x.plus)); put(minus.input, x.minus && rangeText(x.minus)); } };
    } });
}

/** What only one kind has: totals, levels, the target, the parts of a box. */
export function kindPart(layer: SheetChartsLayer, change: Change): Part {
  const list = el("div", { class: "chart-totals", role: "group", "aria-label": "Categories that are totals" });
  const totals = section("Totals", el("p", { class: "side-note side-small" }, "A total stands on zero. The steps after it go on from there."), list);
  const levels = selectBox({ "aria-label": "Levels" }), depth = section("Levels", labelled("Columns that are levels", levels));
  levels.addEventListener("change", () => change({ levels: levels.value ? Number(levels.value) : undefined }));
  const target = amount("Target", "None", () => true, (v) => change({ target: v }, true)), goal = section("Target", labelled("Value to reach", target));
  const mean = tick("Mark the mean", (on) => change({ mean: on ? undefined : false })), far = tick("Show far values", (on) => change({ outliers: on ? undefined : false })), box = section("Boxes", mean.row, far.row);
  let listed = "";
  return { sections: [totals, depth, goal, box], sync: () => {
    const c = layer.selected, o = c?.options ?? {}, d = layer.data, k = layer.keeps.kinds;
    if (!c) return;
    totals.hidden = !k || c.kind !== "waterfall";
    depth.hidden = !k || !(c.kind === "treemap" || c.kind === "sunburst") || !!c.source || c.data.columns < 3;
    goal.hidden = !k || c.kind !== "gauge";
    box.hidden = !k || c.kind !== "box";
    put(target, o.target);
    mean.input.checked = o.mean !== false;
    far.input.checked = o.outliers !== false;
    if (!depth.hidden && layer.values) {
      levels.setOptions(el("option", { value: "" }, `Automatic (${levelsOf(layer.values, c.data.columns)})`), ...Array.from({ length: Math.min(6, c.data.columns - 1) }, (_, i) => el("option", { value: String(i + 1) }, String(i + 1))));
      levels.value = String(o.levels ?? "");
    }
    if (totals.hidden || !d) { listed = ""; return; }
    const names = d.labels.slice(0, 200), key = JSON.stringify([c.chart, names]);
    if (key !== listed) {
      listed = key;
      list.replaceChildren(...names.map((n, i) => tick(n || `Row ${i + 1}`, () => change({ totals: [...list.querySelectorAll("input")].flatMap((x, at) => (x.checked ? [at] : [])) })).row));
    }
    const last = d.labels.length - 1;
    // Drawn by itself: the last category, when it is named so and holds the sum.
    const sum = d.series.find((_, i) => !o.hidden?.includes(i))?.values ?? [], own = /^(grand |net )?(total|sum|end|balance|closing)/i.test(d.labels[last] ?? "") && Math.abs((sum[last] ?? 0) - sum.slice(0, last).reduce<number>((n, v) => n + (v ?? 0), 0)) <= 1e-6 * Math.max(1, Math.abs(sum[last] ?? 0));
    list.querySelectorAll("input").forEach((x, i) => { x.checked = o.totals ? o.totals.includes(i) : own && i === last; });
  } };
}

/** The columns of a chart that reads the records of a Table. */
export function columnsPart(layer: SheetChartsLayer): Part {
  const ROLES: Record<string, string[]> = { histogram: ["Values"], box: ["Group by", "Values"], scatter: ["Across", "Up"], bubble: ["Across", "Up", "Size"] };
  const picks: { role: string; field: HTMLElement; pick: Select }[] = ["Group by", "Values", "Across", "Up", "Size"].map((role) => {
    const pick = selectBox({ "aria-label": `${role} column` });
    pick.addEventListener("change", () => {
      const c = layer.selected!, roles = ROLES[c.kind], groups = roles.map((r) => picks.find((p) => p.role === r)!.pick.value).filter(Boolean);
      layer.update({ source: { ...c.source!, groups } });
    });
    return { role, pick, field: labelled(role, pick) };
  });
  const node = section("Columns", ...picks.map((p) => p.field));
  return { sections: [node], sync: () => {
    const c = layer.selected, all = layer.tableColumns;
    node.hidden = !layer.keeps.kinds || !c || !readsRecords(c) || !all.length;
    if (node.hidden || !c) return;
    const roles = ROLES[c.kind], groups = c.kind === "box" && c.source!.groups.length === 1 ? ["", ...c.source!.groups] : c.source!.groups;
    for (const p of picks) {
      const at = roles.indexOf(p.role), free = p.role === "Group by";
      p.field.hidden = at < 0;
      if (at < 0) continue;
      p.pick.setOptions(...(free ? [el("option", { value: "" }, "No groups")] : []), ...all.filter((x) => free || x.numeric).map((x) => el("option", { value: x.name }, x.name)));
      p.pick.value = groups[at] ?? "";
    }
  } };
}

/** The logarithmic choices of the other axes. */
export const logsFor = (kind: string, o: ChartOptions = {}): { left: boolean; across: boolean; right: boolean } => ({ left: takesLog(kind, o), across: kind === "scatter" || kind === "bubble", right: takesRightAxis(kind, o) });

/** The colour of a series: a button that shows it and offers those of the theme, and any other. */
const THEME = Array.from({ length: 12 }, (_, k) => `Theme color ${k + 1}`);
export function colorButton(name: string, series: Series, i: number, current: string, pick: (color: string) => void): HTMLElement {
  const face = el("i", { class: current.startsWith("#") ? "" : colorOf(series, i), "aria-hidden": "true" });
  if (current.startsWith("#")) face.style.setProperty("--mark", current);
  const button = el("button", { class: "chart-color", type: "button", title: "Color", "aria-label": `Color of ${name}`, "aria-haspopup": "dialog", onclick: () => swatchPopup(button, { label: `Color of ${name}`, none: "Automatic", current: () => current, pick,
    colors: THEME.map((label, k) => ({ label, value: `theme:${k}`, shown: `var(--chart-${k})` })) }) }, face);
  return button;
}
/** Kinds where a series has one colour. */
export const oneColor = (c: PlacedChart): boolean => !["pie", "treemap", "sunburst", "stock"].includes(c.kind) && chartColumns(c) > 0;
