// The "More" menu of a chart: as a picture, on another sheet, and its look as a template.
// Templates are kept in the workbook: everyone who edits it can use them.

import type { Rpc as ApiClient } from "./api";
import type { ChartOptions, ChartType } from "./charts";
import { chartSvg, fileName, pngOf, saveBlob } from "./chartexport";
import type { ChartTemplate } from "./protocol";
import type { SheetChartsLayer } from "./sheetcharts";
import { el, formDialog, panelDialog, refusal, showMenu, toast, toastError, type MenuItem } from "./ui";

export interface ChartMenuHost {
  rpc: Pick<ApiClient, "call">;
  layer: SheetChartsLayer;
  /** The other sheets a chart can move to. */
  others(): { index: number; name: string }[];
  /** The index of the sheet in view. */
  sheet(): number | undefined;
  locked(): boolean;
  /** A chart went to this sheet. */
  moved(sheet: number): void;
}

/** Options that belong to a chart's data and not to its look. */
const OWN = ["subtitle", "unit", "right_unit", "min", "max", "right_min", "right_max", "category", "hidden", "names", "totals", "levels", "target", "bins", "bin_size"] as const;

export function lookOf(o: ChartOptions = {}): ChartOptions {
  const look = structuredClone(o), errors = look.errors?.filter((e) => e.kind !== "custom");
  for (const k of OWN) delete look[k];
  if (errors?.length) look.errors = errors; else delete look.errors;
  return look;
}
/** The options of a chart that takes the look of a template: its own data options stay. */
export function withLook(o: ChartOptions = {}, look: ChartOptions): ChartOptions {
  return { ...Object.fromEntries(OWN.filter((k) => o[k] !== undefined).map((k) => [k, o[k]])), ...structuredClone(look) };
}

export class ChartMenu {
  constructor(private host: ChartMenuHost) {}

  open(x: number, y: number): void {
    const { layer } = this.host, c = layer.selected, more = layer.keeps.kinds;
    if (!c) return;
    const none = layer.data ? false : "Nothing is drawn yet";
    const items: MenuItem[] = [
      { label: "Copy as image", icon: "copy", disabled: none, action: () => void this.copy() },
      { label: "Download as PNG", icon: "download", disabled: none, action: () => void this.download("png") },
      { label: "Download as SVG", disabled: none, action: () => void this.download("svg") },
    ];
    if (!this.host.locked() && more) items.push("sep",
      ...(c.fill ? [] : [{ label: "Move to a new sheet…", action: () => void this.toNew() }]),
      { label: "Move to another sheet…", disabled: this.host.others().length ? false : "There is no other sheet", action: () => void this.toOther() }, "sep",
      { label: "Save as template…", action: () => void this.keep() },
      { label: "Apply template…", action: () => this.apply() });
    showMenu(items, x, y, { label: "More chart actions" });
  }

  // ---------------------------------------------------------------- pictures

  private async picture(): Promise<{ svg: string; size: { width: number; height: number }; name: string }> {
    const { layer } = this.host, c = layer.selected!, data = layer.data, size = layer.size;
    const svg = data && await chartSvg(data, c.kind as ChartType, size, c.options);
    if (!svg) throw new Error("There is nothing to draw in this chart");
    return { svg, size, name: c.title || data!.title || "Chart" };
  }

  private async copy(): Promise<void> {
    if (typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) { toast("This browser cannot copy pictures. Download the chart instead.", "error"); return; }
    try {
      // The picture is given as a promise: some browsers only allow copying right after the click.
      await navigator.clipboard.write([new ClipboardItem({ "image/png": this.picture().then(({ svg, size }) => pngOf(svg, size)) })]);
      toast("Chart copied as an image", "success");
    } catch (e) { toastError(e); }
  }

  private async download(kind: "png" | "svg"): Promise<void> {
    try {
      const { svg, size, name } = await this.picture();
      saveBlob(kind === "svg" ? new Blob([svg], { type: "image/svg+xml" }) : await pngOf(svg, size), fileName(name, kind));
    } catch (e) { toastError(e); }
  }

  // ---------------------------------------------------------------- sheets

  private async move(to: { to: number } | { new_sheet: string }): Promise<string | null> {
    const { layer, rpc } = this.host, chart = layer.selected?.chart, sheet = this.host.sheet();
    if (!chart || sheet === undefined) return "No chart is selected";
    return refusal(async () => {
      await layer.settled();
      const made = await rpc.call("move_chart", { sheet, chart, ...to });
      this.host.moved(made.index);
    });
  }

  private async toNew(): Promise<void> {
    const taken = new Set(this.host.others().map((s) => s.name.toLowerCase()));
    let name = "Chart";
    for (let i = 2; taken.has(name.toLowerCase()); i++) name = `Chart ${i}`;
    await formDialog("Move chart to a new sheet", [{ name: "name", label: "Name of the sheet", value: name }], "Move", (v) => (v.name.trim() ? this.move({ new_sheet: v.name.trim() }) : "Give the sheet a name."), { parts: [] });
  }

  private async toOther(): Promise<void> {
    await formDialog("Move chart to another sheet", [{ name: "sheet", label: "Sheet", type: "select", options: this.host.others().map((s) => ({ value: String(s.index), label: s.name })) }], "Move", (v) => this.move({ to: Number(v.sheet) }), { parts: [] });
  }

  // ---------------------------------------------------------------- templates

  private async keep(): Promise<void> {
    const c = this.host.layer.selected;
    if (!c) return;
    const { kind } = c, options = lookOf(c.options);
    const done = await formDialog("Save chart template", [{ name: "name", label: "Name", value: "", hint: "Keeps the type, colors, labels, lines and legend. It is saved with this workbook. A template of the same name is replaced." }], "Save template",
      (v) => (v.name.trim() ? refusal(() => this.host.rpc.call("save_chart_template", { template: { name: v.name.trim(), kind, options: options as ChartTemplate["options"] } })) : "Give the template a name."), { parts: [] });
    if (done) toast(`Chart template “${done.name.trim()}” saved in this workbook`, "success");
  }

  private apply(): void {
    const { layer, rpc } = this.host;
    panelDialog("Apply chart template", async (body, close) => {
      const show = async (): Promise<void> => {
        const all = await rpc.call("chart_templates");
        if (!all.length) { body.replaceChildren(el("p", {}, "This workbook has no chart templates. Save one from the menu of a chart.")); return; }
        body.replaceChildren(el("ul", { class: "chart-templates" }, ...all.map((t) => {
          const why = layer.refuses(t.kind);
          return el("li", {}, el("span", {}, el("b", {}, t.name), el("small", {}, why ? `${why}.` : layer.kindName(t.kind))),
            el("button", { class: "btn btn-small", type: "button", disabled: why !== null, "aria-label": `Apply ${t.name}`, onclick: () => { layer.become(t.kind, {}, t.options); close(); } }, "Apply"),
            el("button", { class: "btn btn-small", type: "button", "aria-label": `Delete ${t.name}`, onclick: async () => { try { await rpc.call("delete_chart_template", { name: t.name }); await show(); } catch (e) { toastError(e, body); } } }, "Delete"));
        })));
      };
      await show();
    }, { lede: "Templates are saved with this workbook. Applying one keeps the data, the title and the axis limits.", sheet: true, size: "normal" });
  }
}
