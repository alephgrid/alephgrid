// The Chart panel in the right-hand slot: everything about the selected chart that is not done
// on the chart itself. Changes show at once and are saved by the charts layer.

import { readsRecords } from "../chartdata";
import { chosenColor, MAX_BINS, placesOf, seriesColor, startsAtZero, takesRightAxis, type ChartOptions, type ChartType, type LegendPlace } from "../charts";
import { columnLetter } from "../format";
import { referenceRanges } from "../references";
import { areaOf } from "../sheetarea";
import { chartColumns, countedColumn, KINDS, rangeText, readsText, type SheetChartsLayer } from "../sheetcharts";
import type { CellArea } from "../protocol";
import { el } from "../ui";
import { colorButton, columnsPart, errorsPart, kindPart, labelsOn, labelsPart, logsFor, marksPart, oneColor, trendsPart } from "./chartoptions";
import { selectBox } from "./dropdown";
import type { RightPanel } from "./rightpanel";

interface ChartPanelHost {
  right: RightPanel;
  layer: SheetChartsLayer;
  /** Why a chart cannot read `area`, or null. */
  refuses(area: CellArea): string | null;
}

const ID = "chart";

/** Stacked columns are a type of their own to choose, though they are columns that stack. */
type Tile = ChartType | "stacked";
const TILES: { kind: Tile; label: string }[] = [KINDS[0], { kind: "stacked", label: "Stacked" }, ...KINDS.slice(1)];
const tileOf = (c: { kind: string; options?: { stacking?: string } }): string => (c.kind === "column" && c.options?.stacking === "stacked" ? "stacked" : c.kind);

/** Small drawn previews, 40 by 24; the second shade is the same ink, fainter. */
const PREVIEWS: Record<Tile, string> = {
  stacked: '<path d="M9 22v-8M20 22V11M31 22v-6" stroke-width="6"/><path d="M9 13V8M20 10V3M31 15V6" stroke-width="6" opacity=".38"/>',
  combo: '<path d="M8 22v-7M20 22V13M32 22v-9" stroke-width="6" opacity=".45"/><path d="M4 12l10-6 9 4 13-7" stroke-width="2"/>',
  column: '<path d="M7 22v-8M15 22V8M23 22V12M31 22V4" stroke-width="5"/>',
  bar: '<path d="M6 4h26M6 12h18M6 20h11" stroke-width="5"/>',
  line: '<path d="M4 19l9-8 8 4L36 4" stroke-width="2"/>',
  area: '<path d="M4 22v-5l9-7 8 4 15-9v17z" fill="currentColor" stroke="none" opacity=".3"/><path d="M4 17l9-7 8 4 15-9" stroke-width="2"/>',
  scatter: '<g fill="currentColor" stroke="none"><circle cx="8" cy="18" r="2.2"/><circle cx="15" cy="11" r="2.2"/><circle cx="21" cy="16" r="2.2"/><circle cx="26" cy="8" r="2.2"/><circle cx="34" cy="5" r="2.2"/></g>',
  histogram: '<path d="M7 22v-4M13 22v-9M19 22V4M25 22v-12M31 22v-6" stroke-width="5.4"/>',
  bubble: '<g fill="currentColor" stroke="none"><circle cx="9" cy="17" r="3"/><circle cx="20" cy="9" r="5.5" opacity=".45"/><circle cx="32" cy="14" r="4"/></g>',
  waterfall: '<path d="M7 22V12M31 22V5" stroke-width="5.4"/><path d="M15 12V5M23 5v5" stroke-width="5.4" opacity=".45"/>',
  funnel: '<path d="M4 4h32M9 12h22M15 20h10" stroke-width="5.4"/>',
  pareto: '<path d="M7 22V9M15 22v-8M23 22v-5M31 22v-3" stroke-width="5.4" opacity=".45"/><path d="M7 9l8-4 8-2 8-1" stroke-width="2"/>',
  box: '<path d="M12 2v4M12 16v5M28 5v4M28 18v4" stroke-width="1.6"/><path d="M8 6h8v10H8zM24 9h8v9h-8zM8 11h8M24 13h8" stroke-width="1.6"/>',
  stock: '<path d="M8 4v16M20 2v14M32 7v15" stroke-width="1.6"/><path d="M8 8v8M20 5v7M32 11v7" stroke-width="5"/>',
  radar: '<path d="M20 2l10 7-4 12H14L10 9z" stroke-width="1.4" opacity=".5"/><path d="M20 6l6 4-2 8-7-1-3-6z" stroke-width="2"/>',
  treemap: '<path d="M6 2h15v20H6z" fill="currentColor" stroke="none"/><path d="M23 2h11v11H23zM23 15h11v7H23z" fill="currentColor" stroke="none" opacity=".45"/>',
  sunburst: '<path d="M20 5a7 7 0 1 1-7 7" stroke-width="4"/><path d="M20 1.5a10.5 10.5 0 0 1 10.5 10.5" stroke-width="2.4" opacity=".5" transform="translate(0 0)"/><path d="M13 12a7 7 0 0 1 7-7" stroke-width="4" opacity=".45"/>',
  gauge: '<path d="M8 20a12 12 0 0 1 24 0" stroke-width="5" opacity=".38"/><path d="M8 20A12 12 0 0 1 23 8.4" stroke-width="5"/>',
  pie: '<g fill="currentColor" stroke="none"><path d="M19 13V2.5a10.5 10.5 0 1 0 9.7 14.5z" opacity=".38"/><path d="M21.5 11V1.5a10.5 10.5 0 0 1 9 14z"/></g>',
};

function preview(kind: Tile): SVGSVGElement {
  const t = document.createElement("template");
  t.innerHTML = `<svg width="40" height="24" viewBox="0 0 40 24" fill="none" stroke="currentColor" stroke-linejoin="round" stroke-linecap="butt" aria-hidden="true">${PREVIEWS[kind]}</svg>`;
  return t.content.firstElementChild as SVGSVGElement;
}

const labelled = (label: string, control: HTMLElement, ...rest: (HTMLElement | null)[]) =>
  el("label", { class: "side-field" }, el("span", {}, label), control, ...rest);
export const section = (title: string, ...content: (HTMLElement | null)[]) =>
  el("section", { class: "side-section" }, el("h3", {}, title), ...content);

export class ChartPanel {
  /** Brings the open panel up to date with the selected chart. */
  private show: (() => void) | null = null;

  /** It closes because its chart is out of view, with the focus elsewhere. */
  private gone = false;

  constructor(private host: ChartPanelHost) {}

  open(): void {
    const { right, layer } = this.host;
    if (!layer.selected) return;
    if (right.openId !== ID) right.open(ID, { title: "Chart", onClose: () => { this.show = null; if (!this.gone) layer.focus(); } }, (body) => this.render(body));
    right.el.querySelector<HTMLElement>(".chart-type[aria-checked=true]")?.focus({ preventScroll: true });
  }

  /** The selected chart changed, or none is selected any more. */
  sync(): void {
    if (this.host.layer.selected) { this.show?.(); return; }
    // The focus moves only when it was in the panel.
    this.gone = !this.host.right.el.contains(document.activeElement);
    try { this.host.right.close(ID); } finally { this.gone = false; }
  }

  private render(body: HTMLElement): void {
    const { layer } = this.host;
    const types = TILES.map(({ kind, label }) => el("button", { class: "chart-type", type: "button", role: "radio", "data-kind": kind, onclick: () => {
      const c = layer.selected, was = c && tileOf(c);
      if (!c || was === kind) return;
      const stacking = kind === "stacked" ? "stacked" : was === "stacked" ? undefined : c.options?.stacking;
      layer.become(kind === "stacked" ? "column" : kind, { stacking });
    } }, preview(kind), label));
    const grid = el("div", { class: "chart-types", role: "radiogroup", "aria-label": "Chart type" }, ...types);
    grid.addEventListener("keydown", (e) => {
      const across = getComputedStyle(grid).gridTemplateColumns.split(" ").length;
      const step = { ArrowRight: 1, ArrowDown: across, ArrowLeft: -1, ArrowUp: -across }[e.key];
      const offered = types.filter((t) => !t.hidden && t.getAttribute("aria-disabled") !== "true"), i = offered.indexOf(document.activeElement as HTMLButtonElement);
      if (!step || i < 0) return;
      e.preventDefault();
      const next = offered[(i + step + offered.length) % offered.length];
      next.focus();
      next.click();
    });

    const title = el("input", { class: "side-input", type: "text", maxlength: "200", autocomplete: "off" });
    title.addEventListener("input", () => layer.update({ title: title.value.trim() }, true));

    const range = el("input", { class: "side-input mono", type: "text", autocomplete: "off", spellcheck: "false", "aria-describedby": "chart-range-error" });
    const problem = el("p", { class: "side-error", id: "chart-range-error", role: "alert", hidden: true });
    let wait = 0;
    const readRange = (say: boolean) => {
      clearTimeout(wait);
      const text = range.value.trim();
      const r = referenceRanges(text.startsWith("=") ? text : `=${text}`)[0];
      const area = r ? areaOf(r) : null;
      const now = layer.selected, counts = now?.kind === "histogram" || (now?.kind === "box" && layer.keeps.kinds);
      const why = !area ? "Write the range as A1:C10."
        : counts && layer.keeps.single && area.rows < 2 ? "This chart reads at least two rows."
        : !(counts && layer.keeps.single) && (area.rows < 2 || area.columns < 2) ? "A chart reads at least two rows and two columns."
        : area.rows > 1001 || area.columns > 21 ? "A chart reads at most 1,000 rows and 20 series."
        : now?.data_sheet === undefined ? this.host.refuses(area) : null;
      problem.hidden = !(say && why);
      problem.textContent = why ?? "";
      range.setAttribute("aria-invalid", String(!problem.hidden));
      if (!why && area && now && rangeText(area) !== rangeText(now.data)) layer.update({ data: area, ...(now.options ? { options: { ...now.options, hidden: undefined, category: undefined, lines: undefined, right: undefined, totals: undefined } } : {}) });
    };
    range.addEventListener("input", () => { clearTimeout(wait); wait = window.setTimeout(() => readRange(false), 500); });
    range.addEventListener("change", () => readRange(true));
    range.addEventListener("keydown", (e) => { if (e.key === "Enter") readRange(true); });

    const series = el("div", { class: "chart-series" });
    const seriesField = el("div", { class: "side-field" }, el("span", {}, "Series"), series);
    const extra = this.options(), buckets = this.buckets(), columns = columnsPart(layer);
    const rangeField = labelled("Data range", range, problem);
    // A chart of a grouped Table reads no cells.
    const reads = el("p", { class: "side-note" });
    body.classList.add("side-form");
    // Why some types are faint, and what a histogram can read.
    const faint = el("p", { class: "side-note side-small", hidden: true });
    const limits = el("p", { class: "side-note side-small", hidden: true }, "A histogram reads up to 1,000 cells of one column. For more, select a column of a table and insert a chart: every record is counted.");
    body.append(section("Type", grid, faint),
      section("Titles", labelled("Title", title), extra.subtitle),
      section("Data", rangeField, limits, reads, extra.category, seriesField),
      ...columns.sections, buckets.section,
      ...extra.sections);

    let listed = "";
    this.show = () => {
      const c = layer.selected, data = layer.data;
      if (!c) return;
      for (const t of types) { const on = t.dataset.kind === tileOf(c); t.setAttribute("aria-checked", String(on)); t.tabIndex = on ? 0 : -1;
        const why = layer.refuses(t.dataset.kind === "stacked" ? "column" : t.dataset.kind!);
        // A type this server does not keep is not offered at all.
        t.hidden = why === "";
        t.setAttribute("aria-disabled", String(!!why));
        t.title = why ?? ""; }
      const whys = new Set(types.filter((t) => !t.hidden && t.title).map((t) => t.title));
      faint.hidden = !whys.size;
      faint.textContent = whys.size ? c.kind === "histogram" && !c.source ? "Other types need two or more columns: names, and numbers beside them." : `${[...whys][0]}.` : "";
      limits.hidden = c.kind !== "histogram" || !!c.source;
      // Never under the person's typing.
      if (document.activeElement !== title) title.value = c.title;
      title.placeholder = data?.title || "Add a title";
      if (document.activeElement !== range) { range.value = rangeText(c.data); problem.hidden = true; range.removeAttribute("aria-invalid"); }
      const counts = c.kind === "histogram";
      rangeField.hidden = !!c.source;
      columns.sync();
      extra.category.hidden = !!c.source || c.data.columns < 2 || c.kind === "treemap" || c.kind === "sunburst";
      seriesField.hidden = counts;
      buckets.sync();
      reads.hidden = !c.source && c.data_sheet === undefined;
      reads.textContent = !c.source ? "The cells are on another sheet. The chart follows them." : c.source ? `Reads ${readsRecords(c) ? "" : "the table "}${readsText(c)}${c.source.filters.length ? ", only the filtered rows" : ""}. It updates when the table changes.` : "";
      extra.sync();
      if (counts) { listed = ""; return; }
      const names = data?.series.map((s) => s.name) ?? [], given = c.options?.names ?? [];
      const places = data ? placesOf(c.kind, c.options ?? {}, data.series) : [];
      const key = JSON.stringify([names, c.options?.hidden, c.kind, places, layer.keeps.more, layer.keeps.kinds, c.options?.stacking, c.options?.colors]);
      if (key === listed || (series.contains(document.activeElement) && (document.activeElement as HTMLInputElement).type === "text")) return;
      listed = key;
      const hidden = new Set(c.options?.hidden ?? []);
      // As the chart colours them: by place among the series drawn.
      const drawnAs = names.map((_, i) => i).filter((i) => !hidden.has(i));
      const forms = layer.keeps.more && c.kind === "combo", sides = layer.keeps.more && takesRightAxis(c.kind, c.options) && drawnAs.length > 1;
      // The focus stays on the control that was used, which is another one now.
      const used = series.contains(document.activeElement) ? document.activeElement!.getAttribute("aria-label") : null;
      /** The series with `what` on, when series `i` is set so; the ones hidden keep their place. */
      const set = (what: "line" | "right", i: number, on: boolean) => places.map((p, k) => ((k === i ? on : p[what]) ? k : -1)).filter((k) => k >= 0);
      /** One always stays as it is: a mixed chart has a bar, and every chart a left axis. */
      const last = (what: "line" | "right", i: number) => !places[i][what] && drawnAs.filter((k) => !places[k][what]).length === 1;
      const choice = (what: "line" | "right", i: number, label: string, off: string, on: string, why: string) => {
        const pick = selectBox({ "aria-label": `${label} ${names[i]}` }, el("option", { value: "" }, off), el("option", { value: "1" }, on));
        pick.value = places[i][what] ? "1" : "";
        pick.disabled = hidden.has(i) || last(what, i);
        if (pick.disabled && !hidden.has(i)) pick.title = why;
        // Both are written down, so that choosing one does not move the other.
        pick.addEventListener("change", () => this.option({ ...(forms ? { lines: set("line", -1, false) } : {}), right: set("right", -1, false), [what === "line" ? "lines" : "right"]: set(what, i, !!pick.value) }));
        return pick;
      };
      // The lists beside the names say what they choose.
      const caption = forms || sides ? el("div", { class: "chart-series-head", "aria-hidden": "true" }, forms ? el("span", {}, "Draw as") : null, sides ? el("span", {}, "Axis") : null) : null;
      series.replaceChildren(...(caption ? [caption] : []), ...names.map((name, i) => {
        const color = c.options?.colors?.[i] ?? "", { slot, hex } = chosenColor(color);
        const swatch: HTMLElement = layer.keeps.kinds && oneColor(c) && !hidden.has(i) ? colorButton(name, { ...data!.series[i], color: slot ?? drawnAs.indexOf(i) }, i, hex ?? color, (next) => {
          const all = names.map((_, k) => (k === i ? next : layer.selected?.options?.colors?.[k] ?? ""));
          this.option({ colors: all.some(Boolean) ? all : undefined });
        }) : el("i", { class: c.kind === "pie" || hidden.has(i) ? "chart-rest" : seriesColor(drawnAs.indexOf(i)), "aria-hidden": "true" });
        const text = el("input", { class: "side-input", type: "text", maxlength: "200", autocomplete: "off", value: name, "aria-label": `Name of series ${i + 1}` });
        text.addEventListener("input", () => {
          const next = names.map((_, k) => layer.selected?.options?.names?.[k] ?? given[k] ?? "");
          next[i] = text.value.trim();
          this.option({ names: next.some(Boolean) ? next : undefined }, true);
        });
        const box = el("input", { type: "checkbox", checked: !hidden.has(i), "aria-label": `Show ${name}` });
        box.addEventListener("change", () => {
          if (box.checked) hidden.delete(i); else hidden.add(i);
          // At least one series stays.
          if (hidden.size >= names.length) { hidden.delete(i); box.checked = true; return; }
          this.option({ hidden: hidden.size ? [...hidden].sort((a, b) => a - b) : undefined });
        });
        if (forms && places[i].line) swatch.classList.add("chart-swatch-line");
        return el("div", { class: "chart-series-row" }, el("label", { class: "chart-show" }, box), swatch, text,
          forms ? choice("line", i, "Draw as bars or a line:", "Bars", "Line", "A combo chart keeps at least one series of bars") : null,
          sides ? choice("right", i, "Axis of", "Left", "Right", "One series stays on the left axis") : null);
      }));
      if (used) [...series.querySelectorAll<HTMLElement>("[aria-label]")].find((e) => e.getAttribute("aria-label") === used)?.focus({ preventScroll: true });
    };
    this.show();
  }

  /** How a histogram sorts its numbers into buckets. */
  private buckets(): { section: HTMLElement; sync: () => void } {
    const { layer } = this.host;
    const how = selectBox({ "aria-label": "Buckets" }, el("option", { value: "" }, "Automatic"), el("option", { value: "bins" }, "Number"), el("option", { value: "bin_size" }, "Size"));
    const amount = el("input", { class: "side-input", type: "text", inputmode: "decimal", autocomplete: "off", "aria-label": "Number of buckets", "aria-describedby": "chart-bins-error" });
    const problem = el("p", { class: "side-error", id: "chart-bins-error", role: "alert", hidden: true });
    let mode = "";
    const say = (why: string | null) => { problem.hidden = !why; problem.textContent = why ?? ""; amount.setAttribute("aria-invalid", String(!!why)); };
    const read = () => {
      const v = Number(amount.value.replace(/[,\s]/g, ""));
      if (!amount.value.trim() || !Number.isFinite(v) || v <= 0) { say(mode === "bins" ? "Write how many buckets, for example 12." : "Write how wide a bucket is, for example 50."); return; }
      if (mode === "bins" && (!Number.isInteger(v) || v > MAX_BINS)) { say(`Write a whole number from 1 to ${MAX_BINS}.`); return; }
      say(null);
      this.option({ bins: mode === "bins" ? v : undefined, bin_size: mode === "bin_size" ? v : undefined }, true);
      say(layer.problem);
    };
    amount.addEventListener("input", read);
    how.addEventListener("change", () => {
      mode = how.value;
      // Start from what is drawn now.
      const edges = layer.data?.edges, count = layer.data?.labels.length ?? 10;
      if (!mode) { say(null); this.option({ bins: undefined, bin_size: undefined }); return; }
      amount.value = String(mode === "bins" ? count : edges ? Number((edges[1] - edges[0]).toPrecision(6)) : 1);
      read();
      amount.focus();
      amount.select();
    });
    const node = section("Buckets", el("div", { class: "side-pair" }, how, amount), problem);
    return { section: node, sync: () => {
      const c = layer.selected;
      node.hidden = c?.kind !== "histogram";
      if (!c || node.hidden) return;
      const o = c.options ?? {};
      if (document.activeElement !== amount) {
        mode = o.bin_size !== undefined ? "bin_size" : o.bins !== undefined ? "bins" : "";
        const v = o.bin_size ?? o.bins;
        amount.value = v === undefined ? "" : String(v);
        say(layer.problem);
      }
      how.value = mode;
      amount.disabled = !mode;
      amount.placeholder = mode ? "" : `${layer.data?.labels.length ?? ""} buckets`;
      amount.setAttribute("aria-label", mode === "bin_size" ? "Size of a bucket" : "Number of buckets");
    } };
  }

  private option(patch: ChartOptions, typed = false): void {
    const c = this.host.layer.selected;
    if (c) this.host.layer.update({ options: { ...c.options, ...patch } }, typed);
  }

  /** The controls of what `ChartOptions` holds. */
  private options(): { subtitle: HTMLElement; category: HTMLElement; sections: HTMLElement[]; sync: () => void } {
    const { layer } = this.host;
    const text = (key: "subtitle" | "unit" | "right_unit", placeholder: string) => {
      const input = el("input", { class: "side-input", type: "text", maxlength: "200", autocomplete: "off", placeholder });
      input.addEventListener("input", () => this.option({ [key]: input.value.trim() || undefined }, true));
      return input;
    };
    const bound = (key: "min" | "max" | "right_min" | "right_max") => {
      const input = el("input", { class: "side-input", type: "text", inputmode: "decimal", autocomplete: "off", placeholder: "Auto" });
      input.addEventListener("input", () => {
        const s = input.value.replace(/[,\s]/g, ""), v = s ? Number(s) : undefined;
        const bad = v !== undefined && !Number.isFinite(v);
        input.setAttribute("aria-invalid", String(bad));
        if (!bad) this.option({ [key]: v }, true);
      });
      return input;
    };
    const check = (key: "log" | "log_x" | "right_log" | "labels", label: string) => {
      const input = el("input", { type: "checkbox" });
      input.addEventListener("change", () => this.option({ [key]: input.checked || (key === "labels" || (key === "right_log" && layer.selected?.options?.log) ? false : undefined) }));
      return { input, row: el("label", { class: "side-check" }, input, label) };
    };
    const subtitle = text("subtitle", "None"), unit = text("unit", "For example $ or flights"), min = bound("min"), max = bound("max");
    const unit2 = text("right_unit", "For example % or minutes"), min2 = bound("right_min"), max2 = bound("right_max");
    const log = check("log", "Logarithmic scale"), labels = check("labels", "Data labels"), logX = check("log_x", "Logarithmic horizontal axis"), log2 = check("right_log", "Logarithmic scale");
    const zeroInput = el("input", { type: "checkbox" });
    zeroInput.addEventListener("change", () => {
      const on = zeroInput.checked, usual = startsAtZero(layer.selected?.kind ?? "");
      // A typed minimum would win over the choice.
      this.option({ zero: on === usual ? undefined : on, min: undefined, right_min: undefined });
    });
    const zero = { input: zeroInput, row: el("label", { class: "side-check" }, zeroInput, "Start at zero") };
    const category = selectBox({ "aria-label": "Categories" });
    category.addEventListener("change", () => {
      // The other series are other columns now.
      const at = Number(category.value), counts = layer.selected?.kind === "histogram";
      this.option({ category: counts ? at : at || undefined, ...(counts ? {} : { hidden: undefined, lines: undefined, right: undefined }) });
    });
    const categoryField = labelled("Categories", category);
    const legend = selectBox({ "aria-label": "Legend" }, ...([["auto", "Automatic"], ["top", "Top"], ["right", "Right"], ["bottom", "Bottom"], ["left", "Left"], ["none", "None"]] as const).map(([v, t]) => el("option", { value: v }, t)));
    legend.addEventListener("change", () => this.option({ legend: legend.value === "auto" ? undefined : legend.value as LegendPlace }));
    const stacking = selectBox({ "aria-label": "Stacking" }, ...([["none", "Side by side"], ["stacked", "Stacked"], ["percent", "Stacked to 100%"]] as const).map(([v, t]) => el("option", { value: v }, t)));
    stacking.addEventListener("change", () => this.option({ stacking: stacking.value === "none" ? undefined : stacking.value as ChartOptions["stacking"] }));
    const stack = labelled("Stacking", stacking);
    const axis = section("Axis", el("div", { class: "side-pair" }, labelled("Minimum", min), labelled("Maximum", max)), labelled("Unit", unit), zero.row, log.row, logX.row);
    const heading = axis.querySelector("h3")!;
    const axis2 = section("Right axis", el("div", { class: "side-pair" }, labelled("Minimum", min2), labelled("Maximum", max2)), labelled("Unit", unit2), log2.row);
    const layout = section("Layout", stack, labelled("Legend", legend));
    const change = (patch: ChartOptions, typed?: boolean) => this.option(patch, typed);
    const parts = [labelsPart(layer, change, labels.row), marksPart(layer, change), kindPart(layer, change), trendsPart(layer, change), errorsPart(layer, change)];
    return {
      subtitle: labelled("Subtitle", subtitle), category: categoryField,
      sections: [layout, axis, axis2, ...parts.flatMap((p) => p.sections)],
      sync: () => {
        const c = layer.selected, head = layer.values?.text[0] ?? [];
        if (!c) return;
        const o = c.options ?? {}, many = chartColumns(c) > 2;
        const put = (input: HTMLInputElement, v: unknown) => { if (document.activeElement !== input) input.value = v === undefined ? "" : String(v); };
        put(subtitle, o.subtitle); put(unit, o.unit); put(min, o.min); put(max, o.max);
        put(unit2, o.right_unit); put(min2, o.right_min); put(max2, o.right_max);
        const counts = c.kind === "histogram", two = !!layer.data && layer.keeps.more && placesOf(c.kind, o, layer.data.series).some((p, i) => p.right && !o.hidden?.includes(i));
        axis2.hidden = !two;
        heading.textContent = two ? "Left axis" : "Axis";
        const has = layer.keeps.kinds, logs = logsFor(c.kind, o);
        layout.hidden = counts || ["funnel", "treemap", "sunburst", "gauge", "box"].includes(c.kind) && !(c.kind === "box" && many);
        const name = categoryField.querySelector("span")!;
        name.textContent = counts ? "Column to count" : "Categories";
        category.setAttribute("aria-label", counts ? "Column to count" : "Categories");
        log.input.checked = !!o.log;
        labels.input.checked = labelsOn(layer);
        logX.input.checked = !!o.log_x;
        log2.input.checked = o.right_log ?? !!o.log;
        log2.row.hidden = !has;
        category.setOptions(...Array.from({ length: c.data.columns }, (_, j) => el("option", { value: String(j) }, head[j] || `Column ${columnLetter(c.data.column + j)}`)));
        category.value = String(counts && layer.values ? countedColumn(layer.values, c.data.columns, o.category) : o.category ?? 0);
        legend.value = o.legend ?? "auto";
        stacking.value = o.stacking ?? "none";
        zero.input.checked = o.min === undefined ? startsAtZero(c.kind, o) : o.min === 0;
        // Only what applies to this type.
        zero.row.hidden = ["pie", "gauge", "waterfall", "pareto", "radar"].includes(c.kind) || !!o.log || (many && o.stacking === "percent");
        const bars = c.kind === "column" || c.kind === "bar" || counts;
        stack.hidden = !many || !((bars && !counts) || c.kind === "area");
        axis.hidden = ["pie", "funnel", "treemap", "sunburst"].includes(c.kind);
        log.row.hidden = has ? !logs.left : c.kind !== "line" && c.kind !== "scatter";
        logX.row.hidden = !has || !logs.across;
        labels.row.hidden = !has && (!bars || !!o.stacking);
        for (const p of parts) p.sync();
      },
    };
  }
}
