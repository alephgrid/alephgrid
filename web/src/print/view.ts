// The print view: the pages on the left as they will come out, the settings on the right. The
// pages it prints are built by the same code as the ones it shows.

import { columnIndex, columnLetter, formatCount } from "../format";
import { icon } from "../icons";
import { MAX_SHEET_ROWS } from "../cache";
import type { CellArea, PageSetup, PageText, SheetInfo } from "../protocol";
import { areaText } from "../shell/rulespanel";
import { selectBox } from "../shell/dropdown";
import { busy, el, isBusy, openModal, showMenu, toast, toastError, type MenuItem } from "../ui";
import { buildPage, PictureFiles } from "./page";
import { fillTokens, MARGINS, marginsName, MM, PAPERS, paperSize, TEXTS, TOKENS, type Plan } from "./pages";
import { PrintSheet, TooMuch, type PrintHost } from "./sheet";

/** Pages printed at once at most. */
const PRINT_PAGES = 5_000;
/** Pages kept drawn in the preview, beside those in view. */
const KEEP = 24;

export type What = "sheet" | "area" | "selection" | "all";

export interface ViewOptions {
  host: PrintHost;
  workbook: string;
  sheet: SheetInfo;
  /** What is selected; null when that is one cell. */
  selection: CellArea | null;
  viewer: boolean;
  saved(setup: PageSetup): void;
  closed(): void;
}

interface Section { sheet: PrintSheet; setup: PageSetup; plan: Plan }
interface Leaf { section: Section; index: number }

const same = (a: PageSetup, b: PageSetup) => JSON.stringify(a) === JSON.stringify(b);
const opts = (list: [string, string][]) => list.map(([value, label]) => el("option", { value }, label));
const labelled = (label: string, control: HTMLElement, ...rest: (HTMLElement | null)[]) => el("label", { class: "side-field" }, el("span", {}, label), control, ...rest);
const section = (title: string, ...content: (HTMLElement | null)[]) => el("section", { class: "side-section" }, el("h3", {}, title), ...content);
const plural = (n: number, one: string) => `${formatCount(n)} ${one}${n === 1 ? "" : "s"}`;

/** Rows ("11:12") or columns ("A:B") as a run; null when nothing is written, undefined when it cannot be read. */
function lineRun(text: string, rows: boolean): { start: number; count: number } | null | undefined {
  const m = (rows ? /^\$?(\d{1,7})(?:\s*[:-]\s*\$?(\d{1,7}))?$/ : /^\$?([a-z]{1,3})(?:\s*[:-]\s*\$?([a-z]{1,3}))?$/i).exec(text.trim());
  if (!text.trim()) return null;
  if (!m) return undefined;
  const at = (x: string) => (rows ? Number(x) - 1 : columnIndex(x)), a = at(m[1]), b = m[2] ? at(m[2]) : a, start = Math.min(a, b), count = Math.abs(a - b) + 1;
  return start < 0 || start + count > (rows ? MAX_SHEET_ROWS : 16_384) || count > 100 ? undefined : { start, count };
}

export class PrintView {
  private setup!: PageSetup;
  private kept!: PageSetup;
  private what: What = "sheet";
  private sheets = new Map<number, Promise<PrintSheet>>();
  private files: PictureFiles;
  private leaves: Leaf[] = [];
  private turn = 0;
  private modal: { close: () => void } | null = null;
  private watcher: IntersectionObserver | null = null;
  private resizer: ResizeObserver;
  private wait = 0;
  private zoom = 1;
  private busy = false;
  private closed = false;
  private readonly date = new Date().toLocaleDateString();

  private readonly pagesEl = el("div", { class: "print-pages", role: "region", "aria-label": "Pages", tabindex: "0" });
  private readonly countEl = el("span", { class: "print-count", role: "status" });
  /** Offered while columns fall off the page. */
  private readonly fitBtn = el("button", { class: "btn btn-small", type: "button", hidden: true, onclick: () => { this.ownScale = false; this.change({ fit: "width" }); this.renderPanel(); this.goBtn.focus(); } }, "Fit all columns on one page");
  private readonly panel = el("div", { class: "print-panel side-form" });
  private readonly goBtn = el("button", { class: "btn btn-primary", type: "button", disabled: true, onclick: () => void this.print() }, "Print");
  private readonly saveBtn = el("button", { class: "btn", type: "button", disabled: true, onclick: () => void this.save(true) }, "Save page setup");
  private readonly dialog: HTMLElement;

  constructor(private o: ViewOptions) {
    this.files = new PictureFiles(o.host.rpc);
    this.dialog = el("div", { class: "print-view" },
      el("header", { class: "print-bar" }, el("h2", {}, "Print"), this.countEl, this.fitBtn,
        el("div", { class: "print-actions" }, o.viewer ? null : this.saveBtn, el("button", { class: "btn", type: "button", onclick: () => this.close() }, "Cancel"), this.goBtn)),
      el("div", { class: "print-main" }, this.pagesEl, this.panel));
    this.dialog.addEventListener("keydown", (e) => {
      if (e.key.toLowerCase() === "p" && (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey) { e.preventDefault(); e.stopPropagation(); if (!this.goBtn.disabled && !isBusy(this.goBtn)) void this.print(); }
    });
    this.resizer = new ResizeObserver(() => this.fit());
  }

  async open(): Promise<void> {
    this.modal = openModal(this.dialog, () => this.close());
    this.resizer.observe(this.pagesEl);
    this.say("Reading the sheet…");
    try {
      const sheet = await this.sheet(this.o.sheet);
      if (this.closed) return;
      this.kept = structuredClone(sheet.setup);
      this.setup = structuredClone(sheet.setup);
      if (this.setup.area) this.what = "area";
      this.renderPanel();
      await this.update();
      // The choices for a footer say how many pages there are.
      if (!this.closed && !this.panel.contains(document.activeElement)) this.renderPanel();
    } catch (e) { this.say((e as Error).message, true); }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.turn++;
    clearTimeout(this.wait);
    this.resizer.disconnect();
    this.watcher?.disconnect();
    this.modal?.close();
    this.files.dispose();
    this.o.closed();
  }

  private sheet(info: SheetInfo): Promise<PrintSheet> {
    let s = this.sheets.get(info.id);
    if (!s) { s = PrintSheet.open(this.o.host, info); s.catch(() => this.sheets.delete(info.id)); this.sheets.set(info.id, s); }
    return s;
  }

  // ------------------------------------------------------------------ pages

  private change(next: Partial<PageSetup>): void {
    this.setup = { ...this.setup, ...next };
    this.saveBtn.disabled = same(this.setup, this.kept);
    clearTimeout(this.wait);
    this.wait = window.setTimeout(() => void this.update(), 120);
  }

  /** Lay the pages out again and show them. */
  private async update(): Promise<void> {
    const mine = ++this.turn;
    this.goBtn.disabled = true;
    const slow = window.setTimeout(() => { if (mine === this.turn) this.countEl.textContent = "Reading cells…"; }, 300);
    try {
      const sections: Section[] = [];
      let rows = 0;
      const infos = this.what === "all" ? this.o.host.sheets() : [this.o.sheet];
      for (const info of infos) {
        const sheet = await this.sheet(info);
        const setup = info.id === this.o.sheet.id ? this.setup : sheet.setup;
        const area = this.what === "selection" ? this.o.selection : this.what === "sheet" ? null : setup.area;
        const run = (r: PageSetup["repeat_rows"]) => (r ? { from: r.start, to: r.start + r.count - 1 } : null);
        await sheet.prepare(area, this.what === "selection", { rows: run(setup.repeat_rows), columns: run(setup.repeat_columns) });
        await sheet.loadCharts();
        if (mine !== this.turn) return;
        const laid = sheet.pages(setup, !area);
        if (!laid) continue;
        rows += sheet.region!.rows.to - sheet.region!.rows.from + 1;
        sections.push({ sheet, setup, plan: laid });
      }
      const pages = sections.reduce((n, s) => n + s.plan.pages.length, 0);
      if (pages > PRINT_PAGES) throw new TooMuch(`That makes ${formatCount(pages)} pages. At most ${formatCount(PRINT_PAGES)} are printed at once.`);
      if (infos.length > 1 && rows > 50_000) throw new TooMuch("All sheets together have more than 50,000 rows to print.");
      await document.fonts?.ready;
      if (mine !== this.turn) return;
      this.leaves = sections.flatMap((section) => section.plan.pages.map((_, index) => ({ section, index })));
      if (!this.leaves.length) { this.say(this.what === "all" ? "The workbook is empty. There is nothing to print." : "This sheet is empty. There is nothing to print."); return; }
      this.show();
      this.goBtn.disabled = false;
    } catch (e) {
      if (mine === this.turn) this.say((e as Error).message, true, e instanceof TooMuch);
    } finally { clearTimeout(slow); }
  }

  /** A message in place of the pages. */
  private say(text: string, alert = false, offer = false): void {
    this.leaves = [];
    this.watcher?.disconnect();
    this.countEl.textContent = "";
    this.fitBtn.hidden = true;
    const selection = offer && this.what !== "selection" && this.o.selection;
    this.pagesEl.replaceChildren(el("div", { class: "print-message", role: alert ? "alert" : undefined }, el("p", {}, text),
      offer ? el("p", { class: "side-note" }, selection ? "Print the selected cells instead, or set a print area." : "Select fewer cells, or set a print area, then print again.") : null,
      selection ? el("button", { class: "btn", type: "button", onclick: () => { this.what = "selection"; this.renderPanel(); void this.update(); } }, `Print the selection instead (${areaText(selection)})`) : null));
  }

  private page(i: number, waits: Promise<unknown>[]): HTMLElement {
    const { section: s, index } = this.leaves[i];
    return buildPage(s.sheet, s.setup, s.plan, index, { page: i + 1, pages: this.leaves.length, sheet: s.sheet.info.name, workbook: this.o.workbook, date: this.date }, this.files, waits);
  }

  private show(): void {
    this.watcher?.disconnect();
    const top = this.pagesEl.scrollTop, n = this.leaves.length;
    const drawnPages: HTMLElement[] = [];
    this.watcher = new IntersectionObserver((entries) => {
      for (const e of entries) {
        const stage = e.target as HTMLElement;
        if (!e.isIntersecting || stage.firstChild) continue;
        stage.append(this.page(Number(stage.dataset.page), []));
        drawnPages.push(stage);
        // The ones left longest ago go, so that a long sheet stays light.
        while (drawnPages.length > KEEP) drawnPages.shift()!.replaceChildren();
      }
    }, { root: this.pagesEl, rootMargin: "400px 0px" });
    const figures = this.leaves.map((leaf, i) => {
      const paper = paperSize(leaf.section.setup);
      const stage = el("div", { class: "print-stage", inert: true, "data-page": String(i), "data-w": String(paper.width * MM), "data-h": String(paper.height * MM) });
      this.watcher!.observe(stage);
      return el("figure", { class: "print-leaf" }, stage, el("figcaption", {}, this.what === "all" ? `${i + 1} of ${n} · ${leaf.section.sheet.info.name}` : `${i + 1} of ${n}`));
    });
    this.pagesEl.replaceChildren(...figures);
    this.fit();
    this.pagesEl.scrollTop = top;
    const scales = [...new Set(this.leaves.map((l) => Math.round(l.section.plan.scale * 100)))];
    this.countEl.textContent = `${plural(n, "page")}${scales.length === 1 ? ` at ${scales[0]}%` : ""}`;
    this.fitBtn.hidden = this.setup.fit !== "none" || !this.leaves.some((l) => l.section.sheet.info.id === this.o.sheet.id && l.section.plan.columns.length > 1);
  }

  /** The pages as wide as there is room for, never larger than they are. */
  private fit(): void {
    const stages = this.pagesEl.querySelectorAll<HTMLElement>(".print-stage");
    if (!stages.length) return;
    const widest = Math.max(...[...stages].map((s) => Number(s.dataset.w)));
    this.zoom = Math.max(0.2, Math.min(1, (this.pagesEl.clientWidth - 64) / widest));
    this.pagesEl.style.setProperty("--print-zoom", String(this.zoom));
    for (const s of stages) { s.style.width = `${Number(s.dataset.w) * this.zoom}px`; s.style.height = `${Number(s.dataset.h) * this.zoom}px`; }
  }

  // --------------------------------------------------------------- printing

  private async save(say: boolean): Promise<boolean> {
    if (this.o.viewer || same(this.setup, this.kept)) return true;
    const free = busy(this.saveBtn);
    try {
      const setup = structuredClone(this.setup);
      await this.o.host.rpc.call("set_sheet_page_setup", { sheet: this.o.sheet.index, setup });
      this.kept = setup;
      free();
      // Nothing is left to save: on to the next button.
      const here = document.activeElement === this.saveBtn;
      this.saveBtn.disabled = same(this.setup, this.kept);
      if (here && this.saveBtn.disabled) (this.goBtn.disabled ? this.saveBtn.nextElementSibling as HTMLElement : this.goBtn).focus();
      this.o.saved(setup);
      if (say) toast("Page setup saved.", "success");
      return true;
    } catch (e) { free(); toastError(e); return false; }
  }

  async print(): Promise<void> {
    if (this.busy || !this.leaves.length) return;
    this.busy = true;
    const free = busy(this.goBtn);
    const said = this.countEl.textContent;
    const root = el("div", { id: "print-root" }), rules = el("style", {});
    const clean = () => { root.remove(); rules.remove(); document.documentElement.classList.remove("printing"); };
    try {
      // What is printed is what is kept with the sheet.
      await this.save(false);
      const turn = this.turn, waits: Promise<unknown>[] = [], sizes: string[] = [];
      for (let i = 0; i < this.leaves.length; i++) {
        const paper = paperSize(this.leaves[i].section.setup), size = `${paper.width}mm ${paper.height}mm`;
        if (!sizes.includes(size)) sizes.push(size);
        root.append(el("div", { class: `print-sheet print-size-${sizes.indexOf(size)}`, style: `height:calc(${paper.height}mm - 1px)` }, this.page(i, waits)));
        if (i % 40 === 39) {
          this.countEl.textContent = `Preparing page ${formatCount(i + 1)} of ${formatCount(this.leaves.length)}…`;
          await new Promise((r) => setTimeout(r));
          if (this.closed || turn !== this.turn) return;
        }
      }
      // Sheets may have paper of their own.
      rules.textContent = `@page { size: ${sizes[0]}; margin: 0; }\n` + sizes.map((s, i) => `@page size${i} { size: ${s}; margin: 0; }\n.print-size-${i} { page: size${i}; }`).join("\n");
      await Promise.all(waits);
      if (this.closed) return;
      document.head.append(rules);
      document.body.append(root);
      document.documentElement.classList.add("printing");
      const over = new Promise<void>((done) => window.addEventListener("afterprint", () => done(), { once: true }));
      window.print();
      await over;
    } catch (e) { toastError(e); } finally {
      clean();
      this.busy = false;
      free();
      if (!this.closed) { this.countEl.textContent = said; this.goBtn.disabled = !this.leaves.length; }
    }
  }

  // --------------------------------------------------------------- settings

  private renderPanel(): void {
    const s = this.setup, o = this.o, all = this.what === "all";
    const redraw = (next: Partial<PageSetup>) => { this.change(next); this.renderPanel(); };
    const scroll = this.panel.scrollTop;
    // Redrawing the panel keeps the focus on the control that was used.
    const focused = this.panel.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.name : undefined;
    const select = (name: string, list: [string, string][], value: string, pick: (v: string) => void) => {
      const b = selectBox({ "data-name": name, "aria-label": name }, ...opts(list));
      b.value = value;
      b.addEventListener("change", () => pick(b.value));
      return b;
    };
    const check = (label: string, on: boolean, pick: (v: boolean) => void) => {
      const b = el("input", { type: "checkbox", checked: on, "data-name": label });
      b.addEventListener("change", () => pick(b.checked));
      return el("label", { class: "side-check" }, b, label);
    };
    const number = (label: string, value: number, low: number, high: number, step: number, pick: (v: number) => void) => {
      const b = el("input", { class: "side-input", type: "number", min: String(low), max: String(high), step: String(step), value: String(value), "data-name": label });
      b.addEventListener("change", () => {
        const n = b.valueAsNumber;
        if (!Number.isFinite(n)) { b.value = String(value); return; }
        const v = Math.min(high, Math.max(low, Math.round(n / step) * step));
        b.value = String(Math.round(v * 10) / 10);
        pick(Math.round(v * 10) / 10);
      });
      return labelled(label, b);
    };
    const what = select("What to print", [["sheet", "Current sheet"], ...(s.area ? [["area", `Print area (${areaText(s.area)})`] as [string, string]] : []),
      ...(o.selection ? [["selection", `Selection (${areaText(o.selection)})`] as [string, string]] : []), ["all", "All sheets"]], this.what, (v) => { this.what = v as What; this.renderPanel(); void this.update(); });
    const pair = (label: string, choices: [string, boolean][], value: boolean, pick: (v: boolean) => void) => el("div", { class: "side-field" }, el("span", {}, label),
      el("div", { class: "seg-pair", role: "group", "aria-label": label }, ...choices.map(([name, v]) => el("button", { type: "button", "aria-pressed": String(value === v), "data-name": name, onclick: () => { if (value !== v) pick(v); } }, name))));
    const named = this.custom ? "custom" : marginsName(s.margins), m = s.margins;
    const margin = (label: string, key: keyof PageSetup["margins"]) => number(label, m[key], 0, 100, 0.1, (v) => this.change({ margins: { ...this.setup.margins, [key]: v } }));
    const percent = s.fit === "none" && s.percent === 100 && !this.ownScale ? "100" : s.fit === "none" ? "custom" : s.fit;
    const repeat = (label: string, key: "repeat_rows" | "repeat_columns") => {
      const now = s[key], rows = key === "repeat_rows", name = (i: number) => (rows ? String(i + 1) : columnLetter(i));
      const b = el("input", { class: "side-input", type: "text", autocomplete: "off", value: now ? (now.count === 1 ? name(now.start) : `${name(now.start)}:${name(now.start + now.count - 1)}`) : "", placeholder: rows ? "1 or 1:2" : "A or A:B", "data-name": label });
      const wrong = el("p", { class: "field-error", role: "alert", id: `print-${key}-error`, hidden: true });
      b.addEventListener("input", () => { wrong.hidden = true; b.removeAttribute("aria-invalid"); b.removeAttribute("aria-describedby"); });
      b.addEventListener("change", () => {
        const run = lineRun(b.value, rows);
        if (run !== undefined) { this.change({ [key]: run }); return; }
        wrong.textContent = rows ? "Write row numbers, as in 1 or 11:12. At most 100 rows." : "Write column letters, as in A or A:B. At most 100 columns.";
        wrong.hidden = false;
        b.setAttribute("aria-invalid", "true");
        b.setAttribute("aria-describedby", wrong.id);
      });
      return el("div", { class: "print-repeat" }, labelled(label, b), wrong);
    };
    const breaks = s.row_breaks.length + s.column_breaks.length;
    this.panel.replaceChildren(
      section("Range", labelled("What to print", what),
        all ? el("p", { class: "side-note side-small" }, `Each sheet uses its own page setup. The settings below are those of ${o.sheet.name}.`) : null,
        s.area ? el("button", { class: "btn print-quiet", type: "button", "data-name": "clear-area", onclick: () => { if (this.what === "area") this.what = "sheet"; redraw({ area: null }); } }, "Clear print area") : null),
      section("Paper", labelled("Size", select("Paper size", PAPERS.map((p) => [p.value, p.label]), s.paper, (v) => this.change({ paper: v as PageSetup["paper"] }))),
        pair("Orientation", [["Portrait", false], ["Landscape", true]], s.landscape, (v) => redraw({ landscape: v })),
        labelled("Margins", select("Margins", [...MARGINS.map((x): [string, string] => [x.id, x.label]), ["custom", "Custom"]], named, (v) => {
          const known = MARGINS.find((x) => x.id === v);
          this.custom = !known;
          if (known) redraw({ margins: { ...known.margins } }); else this.renderPanel();
        })),
        named === "custom" ? el("div", { class: "print-margins", role: "group", "aria-label": "Margins in millimetres" }, margin("Top (mm)", "top"), margin("Bottom (mm)", "bottom"), margin("Left (mm)", "left"), margin("Right (mm)", "right"), margin("Header (mm)", "header"), margin("Footer (mm)", "footer")) : null),
      section("Scale", labelled("Scale", select("Scale", [["100", "Actual size"], ["width", "Fit all columns on one page"], ["page", "Fit sheet on one page"], ["custom", "Custom percent"]], percent, (v) => {
        this.ownScale = v === "custom";
        redraw(v === "width" || v === "page" ? { fit: v } : { fit: "none", percent: v === "100" ? 100 : s.percent });
      })), percent === "custom" ? number("Percent", s.percent, 10, 400, 1, (n) => this.change({ percent: n })) : null),
      section("Show", check("Gridlines", s.gridlines, (v) => this.change({ gridlines: v })), check("Row numbers and column letters", s.headings, (v) => this.change({ headings: v })),
        check("Center horizontally", s.center_across, (v) => this.change({ center_across: v })), check("Center vertically", s.center_down, (v) => this.change({ center_down: v }))),
      section("Repeat on every page", repeat("Rows to repeat at top", "repeat_rows"), repeat("Columns to repeat at left", "repeat_columns")),
      this.texts("Header", "header"), this.texts("Footer", "footer"),
      section("Pages", labelled("Page order", select("Page order", [["down", "Down, then across"], ["over", "Across, then down"]], s.over_then_down ? "over" : "down", (v) => this.change({ over_then_down: v === "over" }))),
        el("p", { class: "side-note side-small" }, breaks ? `${plural(breaks, "page break")} set by hand.${s.fit === "page" ? " They do not count while everything is fitted to one page." : ""}` : "No page breaks set by hand. The Insert menu adds one at the active cell."),
        breaks ? el("button", { class: "btn print-quiet", type: "button", "data-name": "clear-breaks", onclick: () => redraw({ row_breaks: [], column_breaks: [] }) }, "Remove all page breaks") : null),
      el("p", { class: "side-note side-small" }, o.viewer ? "You can only view this workbook. This page setup is used for this print and is not saved." : "Printing also saves this page setup."));
    this.panel.scrollTop = scroll;
    if (focused) this.panel.querySelector<HTMLElement>(`[data-name="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
  }
  /** "Custom" was chosen, though the numbers are still those of a named choice. */
  private custom = false;
  private ownScale = false;
  /** Headers and footers whose three parts are open, though they are still those of a named choice. */
  private ownText = { header: false, footer: false };

  /** The three parts of a header or footer, and what can be put in them. */
  private texts(title: string, key: "header" | "footer"): HTMLElement {
    const now = this.setup[key], same = (t: PageText) => t.left === now.left && t.center === now.center && t.right === now.right;
    const known = this.ownText[key] ? undefined : TEXTS.find((x) => same(x.text)), values = { page: 1, pages: Math.max(1, this.leaves.length), sheet: this.o.sheet.name, workbook: this.o.workbook, date: this.date };
    const reads = (t: PageText) => [t.left, t.center, t.right].filter(Boolean).map((x) => fillTokens(x, values)).join(" · ");
    const pick = selectBox({ "data-name": title, "aria-label": title }, ...opts([...TEXTS.map((x): [string, string] => [x.id, x.label || reads(x.text)]), ["custom", "Custom"]]));
    pick.value = known?.id ?? "custom";
    pick.addEventListener("change", () => {
      const to = TEXTS.find((x) => x.id === pick.value);
      this.ownText[key] = !to;
      if (to) this.change({ [key]: { ...to.text } });
      this.renderPanel();
    });
    if (known) return section(title, pick);
    const part = (label: string, at: keyof PageText) => {
      const input = el("input", { class: "side-input", type: "text", maxlength: "80", autocomplete: "off", value: this.setup[key][at], "data-name": `${title} ${label}`, "aria-label": `${title}, ${label.toLowerCase()}` });
      input.value = this.setup[key][at];
      input.addEventListener("input", () => this.change({ [key]: { ...this.setup[key], [at]: input.value } }));
      const insert = el("button", { class: "icon-btn", type: "button", title: "Insert a page number, date or name", "aria-label": `Insert a field at the ${label.toLowerCase()} of the ${key}`, "aria-haspopup": "menu", onclick: () => { const r = insert.getBoundingClientRect(); showMenu(fields(input), r.left, r.bottom + 4, { label: "Insert field", above: r.top - 4 }); } }, icon("plus", 14));
      return el("div", { class: "print-part" }, el("span", { "aria-hidden": "true" }, label), el("div", { class: "print-part-field" }, input, insert));
    };
    const fields = (input: HTMLInputElement): MenuItem[] => TOKENS.map(({ token, label }) => ({ label, action: () => {
      const from = input.selectionStart ?? input.value.length, to = input.selectionEnd ?? from;
      if (input.value.length - (to - from) + token.length > 80) return;
      input.setRangeText(token, from, to, "end");
      input.dispatchEvent(new Event("input"));
      input.focus();
    } }));
    return section(title, pick, el("div", { class: "print-three" }, part("Left", "left"), part("Center", "center"), part("Right", "right")));
  }
}
