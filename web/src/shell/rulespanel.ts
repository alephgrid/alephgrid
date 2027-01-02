// The panel for rules on cells: what they may hold (a list, a number, a date, a text) and how
// they are coloured (a condition, a colour scale, bars). It covers ordinary cells and a
// Table's columns (columnrules.ts has their colours). The third part is which cells are locked.

import type { Rpc } from "../api";
import { icon } from "../icons";
import { columnLetter } from "../format";
import { parseAddress, quoteSheet } from "../names";
import type { AlertStyle, CellArea, ChipColor, Column, RuleKind, ScaleAt, ScalePoint, SheetColorRule, SheetInfo, SheetLocks, SheetRules, SheetValidation, Validation } from "../protocol";
import { CHIP_CHOICES, CHIP_TONES, chipColor, toneOf } from "../chips";
import { allows, ruleFill, timeText } from "../sheetrules";
import { busy, el, FieldError, formErrors, isBusy, toast, toastError, type ToastAction } from "../ui";
import { readable } from "../contrast";
import { section } from "./chartpanel";
import { columnRules } from "./columnrules";
import { selectBox, swatchField } from "./dropdown";
import type { RightPanel } from "./rightpanel";

export type RuleTab = "values" | "colors" | "locks";
const TITLES: Record<RuleTab, string> = { values: "Data validation", colors: "Conditional formatting", locks: "Lock cells" };
const TABS: [RuleTab, string][] = [["values", "Validation"], ["colors", "Formatting"], ["locks", "Locks"]];

/** Where a rule goes: cells of a sheet, or a column of a Table. */
type SheetRef = Pick<SheetInfo, "index" | "id" | "name">;
export type RulePlace = { sheet: SheetRef; area: CellArea } | { sheet: SheetRef; table: string; column: string; kind?: Column["kind"] };

export interface RulesPanelHost {
  rpc: Rpc;
  right: RightPanel;
  /** The selection as a place for a rule. */
  place(): RulePlace | null;
  sheets(): SheetInfo[];
  select(area: CellArea): void;
  /** Rules were saved; `table` when a Table's. */
  changed(rules: SheetRules | null, table?: string): void;
  /** Whether this person may lock and unlock. */
  owner(): boolean;
  locks(sheet: number): SheetLocks | undefined;
  setLocks(sheet: number, locks: SheetLocks): Promise<void>;
  /** Protect the open sheet or change its protection, or take that off. */
  protect(what: "sheet" | "off"): void;
  /** Take back the change that was just made. */
  /** The Undo of a message about the change just made. */
  back(): ToastAction;
  focus(): void;
  /** Why a colour rule of a Table no longer works, if it does not. */
  columnProblem(table: string, rule: number): string | undefined;
  /** What a column of a Table holds. */
  columnKind(table: string, column: string): Column["kind"] | undefined;
}

/** A colour rule in the list, first the one that wins. */
export interface ColorItem {
  mark: HTMLElement;
  where: string;
  what: string;
  /** It is on the selected cells. */
  here: boolean;
  edit: () => void;
  /** Put it `by` places further down; left out at the end of the list. */
  up: (() => Promise<void>) | null;
  down: (() => Promise<void>) | null;
  remove: () => Promise<void>;
}

const ID = "rules";
const opts = (list: [string, string][]) => list.map(([value, label]) => el("option", { value }, label));
const field = (label: string, control: HTMLElement) => el("label", { class: "side-field" }, el("span", {}, label), control);
const input = (o: Record<string, unknown> = {}) => el("input", { class: "side-input", type: "text", autocomplete: "off", ...o });

const DAY = 86_400_000, EPOCH = Date.UTC(1899, 11, 30);
/** A sheet's day number as `YYYY-MM-DD`, and back. */
export const dayText = (n: number): string => { const d = new Date(EPOCH + Math.floor(n) * DAY); return Number.isNaN(d.getTime()) ? String(n) : d.toISOString().slice(0, 10); };
const dayNumber = (t: string): number => (Date.parse(`${t}T00:00:00Z`) - EPOCH) / DAY;

/** `09:30` as a part of a day. */
const timeNumber = (t: string): number => { const [h, m, s = 0] = t.split(":").map(Number); return (h * 3600 + m * 60 + s) / 86_400; };

/** What a sheet without locks has; what stays allowed is as the server has it by default. */
export const NOT_LOCKED: SheetLocks = {
  sheet: false, has_password: false,
  allow: { select_locked: true, select_open: true, format_cells: false, format_columns: true, format_rows: true, insert_columns: false, insert_rows: false, delete_columns: false, delete_rows: false, sort: true, filter: true, objects: false },
};

/** The cells a person wrote, whole columns too ("B:D"); null when they are not cells. */
export function readArea(text: string): CellArea | null {
  const lines = /^\s*\$?([A-Za-z]{1,3})\s*:\s*\$?([A-Za-z]{1,3})\s*$/.exec(text);
  const a = parseAddress(lines ? `${lines[1]}1:${lines[2]}1` : text);
  return a && { row: a.r0, column: a.c0, rows: lines ? 1_048_576 : a.r1 - a.r0 + 1, columns: a.c1 - a.c0 + 1 };
}

export const areaText = (a: CellArea): string => {
  const from = `${columnLetter(a.column)}${a.row + 1}`, to = `${columnLetter(a.column + a.columns - 1)}${a.row + a.rows}`;
  return a.rows >= 1_048_576 ? `${columnLetter(a.column)}:${columnLetter(a.column + a.columns - 1)}` : from === to ? from : `${from}:${to}`;
};

const CONDITION: Record<string, string> = { greater: "Greater than", less: "Less than", equal: "Equal to", contains: "Contains", empty: "Is empty", not_empty: "Is not empty" };
/** Scales to start from: mild enough that text reads on them in both themes. */
const SCALES: { label: string; low: string; mid?: string; high: string }[] = [
  { label: "White to emerald", low: "#FFFFFF", high: "#5FB894" },
  { label: "White to blue", low: "#FFFFFF", high: "#7FA9EE" },
  { label: "Red, white, green", low: "#E68A80", mid: "#FFFFFF", high: "#5FB894" },
  { label: "Green, white, red", low: "#5FB894", mid: "#FFFFFF", high: "#E68A80" },
];

/** What a bar rule keeps as its color. The sheet draws bars in the theme's own green and red, so
 *  that numbers read on them in both themes. */
const BAR = "#9CCDB8";

export class RulesPanel {
  private tab: RuleTab = "values";
  private show: (() => void) | null = null;
  /** The colour rule that is being changed (as it was, to find it again), or a new one written. */
  private editing: string | null = null;
  private adding = false;
  /** The form that is open can go on with other cells: what was written stays. */
  private follow: ((place: RulePlace) => boolean) | null = null;
  /** What gets the focus after the next drawing: the form, or a button of the rule in the list. */
  private goal: "form" | "up" | "down" | null = null;

  constructor(private host: RulesPanelHost) {}

  open(tab: RuleTab): void {
    if (tab !== this.tab) this.leave();
    this.tab = tab;
    const { right } = this.host;
    if (right.openId !== ID) right.open(ID, { title: TITLES[tab], onClose: () => { this.show = null; this.leave(); this.host.focus(); } }, (body) => { this.render(body); });
    else this.show?.();
    this.retitle();
    right.el.querySelector<HTMLElement>(".seg-pair [aria-pressed=true]")?.focus({ preventScroll: true });
  }

  private leave(): void { this.editing = null; this.adding = false; this.follow = null; this.goal = null; }

  /** The panel is called by what it is used for now. */
  private retitle(): void { this.host.right.retitle(ID, TITLES[this.tab]); }

  /** The selection or the rules changed. */
  sync(): void { if (this.host.right.openId === ID) this.show?.(); }

  /** Someone changed the rules: show them, unless a rule is being written here. */
  refresh(): void {
    const { right } = this.host;
    if (right.openId !== ID || right.el.querySelector("form")?.contains(document.activeElement)) return;
    this.stale = true;
    this.show?.();
  }
  private stale = false;

  private refreshNow(): void { this.stale = true; this.show?.(); }

  private render(body: HTMLElement): void {
    const tabs = TABS.map(([t, label]) => el("button", { type: "button", onclick: () => { this.leave(); this.tab = t; this.retitle(); draw(true); } }, label));
    const bar = el("div", { class: "seg-pair", role: "group", "aria-label": "Kind of rule" }, ...tabs);
    const content = el("div", { class: "side-form" });
    body.append(bar, content);
    let shown = "", seq = 0;
    // `to`: the place in the list of the rule that was just added, which gets the focus.
    const draw = (fresh = false, to?: number) => {
      const place = this.host.place();
      tabs.forEach((b, i) => { const on = TABS[i][0] === this.tab; b.setAttribute("aria-pressed", String(on)); });
      if (!place) { shown = ""; this.follow = null; content.replaceChildren(el("p", { class: "side-note" }, "Open a sheet and select the cells the rule is for.")); return; }
      const key = this.editing !== null && this.tab === "colors" ? `edit:${place.sheet.id}:${this.editing}` : `${this.tab}:${place.sheet.id}:${"table" in place ? `${place.table}.${place.column}` : areaText(place.area)}`;
      // Typing in the form is not lost to a refresh of the same cells.
      if (!fresh && !this.stale && (key === shown || (shown && this.follow?.(place)))) { shown = key; return; }
      this.stale = false;
      this.follow = null;
      const turn = ++seq;
      const load: Promise<HTMLElement[]> = this.tab === "locks" ? this.locks(place, (to) => draw(true, to)) : this.tab === "colors" ? this.colors(place, (to) => draw(true, to)) : "table" in place ? this.column(place, (to) => draw(true, to)) : this.values(place, (to) => draw(true, to));
      load.then((parts) => { if (turn === seq) { shown = key; this.replace(content, parts, to); } }, (e: Error) => { if (turn === seq) content.replaceChildren(el("p", { class: "side-error", role: "alert" }, e.message)); });
    };
    this.show = () => draw();
    draw(true);
  }

  /** Draw `parts` in place of what `content` holds. The focus stays: on what stands at the same
   *  place, or on the rule at `to` in the list. */
  private replace(content: HTMLElement, parts: HTMLElement[], to?: number): void {
    const stops = () => [...content.querySelectorAll<HTMLElement>("button, input, textarea, .select, [tabindex]")].filter((x) => x.tabIndex >= 0 && x.offsetParent !== null);
    const at = content.contains(document.activeElement) ? stops().indexOf(document.activeElement as HTMLElement) : -1;
    content.replaceChildren(...parts);
    const goal = this.goal;
    this.goal = null;
    if (goal === "form") { content.querySelector<HTMLElement>("form :is(button, input):not([hidden])")?.focus({ preventScroll: true }); return; }
    if (goal && to !== undefined) {
      const li = content.querySelectorAll<HTMLElement>(".side-rules > li")[to];
      // At the end of the list its button is off: the other one goes back.
      (li?.querySelector<HTMLElement>(`[data-move="${goal}"]:not(:disabled)`) ?? li?.querySelector<HTMLElement>("[data-move]:not(:disabled)"))?.focus({ preventScroll: true });
      return;
    }
    if (at < 0) return;
    const row = to === undefined ? undefined : content.querySelectorAll<HTMLElement>(".side-rules > li")[to];
    if (!row) { const all = stops(); all[Math.min(at, all.length - 1)]?.focus({ preventScroll: true }); return; }
    const stop = row.querySelector<HTMLElement>("button.side-rule") ?? row;
    if (stop === row) row.tabIndex = -1;
    stop.focus({ preventScroll: true });
    row.scrollIntoView({ block: "nearest" });
  }

  private async save(sheet: number, rules: SheetRules): Promise<void> {
    await this.host.rpc.call("set_sheet_rules", { sheet, rules });
    this.host.changed(rules);
  }

  /** Rows for the rules a sheet has: go to the cells, or delete. */
  private list(title: string, items: { mark: HTMLElement | null; where: string; what: string; go: (() => void) | null; remove: (() => Promise<void>) | null }[], none: string, verb: "Delete the rule on" | "Unlock" | "Lock" = "Delete the rule on"): HTMLElement {
    const error = el("p", { class: "side-error", role: "alert" });
    return section(title, items.length ? el("ul", { class: "side-rules" }, ...items.map((x) => el("li", {},
      x.mark,
      el(x.go ? "button" : "span", { class: "side-rule", ...(x.go ? { type: "button", title: "Go to these cells", onclick: x.go } : {}) }, el("strong", {}, x.where), el("span", {}, x.what)),
      // A padlock would read as the state; the word says what the button does.
      x.remove && el("button", { class: verb === "Delete the rule on" ? "icon-btn" : "btn btn-small", type: "button", "aria-label": `${verb} ${x.where}`, title: `${verb} ${x.where}`, onclick: () => void x.remove!().catch((e: Error) => { error.textContent = e.message; }) }, verb === "Delete the rule on" ? icon("trash") : verb)))) : el("p", { class: "side-note" }, none), error);
  }

  private cellsText(f: { sheet_id: number; area: CellArea }): string {
    const s = this.host.sheets().find((x) => x.id === f.sheet_id);
    return s && f.area.rows ? `${quoteSheet(s.name)}!${areaText(f.area)}` : "cells that are gone";
  }

  /** The form for what cells may hold; `read` gives the rule or says what is missing. */
  private form(sheet: SheetRef, now: SheetValidation | null, table: boolean, submit: (v: Omit<SheetValidation, "area">, required: boolean, everywhere: boolean) => Promise<void>, clear: (() => Promise<void>) | null, first?: { row: number; column: number }, alike = 0): HTMLElement {
    const kindNow = now ? now.kind ?? (now.list?.length || now.from ? "list" : "number") : "list";
    const kind = selectBox({ "aria-label": "Allow" }, ...opts([["list", "A list of values"], ...(table ? [] : [["cells", "A list from cells"] as [string, string]]), ["number", "Numbers"], ["whole", "Whole numbers"], ["date", "Dates"], ...(table ? [] : [["time", "Times"] as [string, string]]), ["text", "Text, by length or words"], ...(table ? [["required", "Anything but blank"] as [string, string]] : [["custom", "Values that fit a formula"], ["checkbox", "Checkbox"]] as [string, string][])]));
    kind.value = kindNow === "list" && now?.from ? "cells" : kindNow;
    const values = el("textarea", { class: "side-input side-area", rows: "4", placeholder: "One value per line", spellcheck: "false" }, (now?.list ?? []).join("\n"));
    const from = input({ class: "side-input mono", placeholder: "A2:A20 or Lists!A2:A20", value: now?.from ? this.cellsText(now.from) : "" });
    const edge = (n: number | undefined) => (n === undefined ? "" : kindNow === "date" ? dayText(n) : kindNow === "time" ? timeText(n) : String(n));
    const min = input({ value: edge(now?.min) }), max = input({ value: edge(now?.max) });
    const contains = input({ value: now?.contains ?? "" });
    const minLabel = el("span", {}, "At least"), maxLabel = el("span", {}, "At most");
    const pair = el("div", { class: "side-pair" }, el("label", { class: "side-field" }, minLabel, min), el("label", { class: "side-field" }, maxLabel, max));
    const wrong = selectBox({ "aria-label": "When a value is not allowed" }, ...opts([["refuse", "Reject it"], ...(table ? [] : [["warning", "Warn, and let the person decide"], ["information", "Show a message, and keep it"]] as [string, string][]), ["warn", "Keep it, and mark the cell"]]));
    wrong.value = now?.alert && now.alert !== "stop" ? now.alert : now?.warn ? "warn" : "refuse";
    const formula = input({ class: "side-input mono", placeholder: "=B2>0", spellcheck: "false", value: now?.formula ?? "" });
    const written = now?.formula_at ?? now?.area ?? first ?? { row: 0, column: 0 }, home = `${columnLetter(written.column)}${written.row + 1}`;
    const title = input({ maxlength: "64", placeholder: "Value not allowed", value: now?.title ?? "" });
    const promptTitle = input({ maxlength: "64", value: now?.prompt_title ?? "" });
    const prompt = input({ maxlength: "256", value: now?.prompt ?? "" });
    const tick = (label: string, on: boolean) => { const box = el("input", { type: "checkbox", checked: on }) as HTMLInputElement; return { box, row: el("label", { class: "side-check" }, box, el("span", {}, label)) }; };
    const chips = tick("Show values as chips", !!now?.chips), several = tick("Allow several values in a cell", !!now?.several);
    const everywhere = tick(`Apply to other cells with the same settings (${alike})`, true);
    everywhere.row.hidden = !alike;
    // A colour for each value; the text of a chip always shows, so colour is never all there is.
    const chosen = new Map((now?.chip_colors ?? []).map((c) => [c.value, c.color]));
    const tones = el("ul", { class: "chip-colors", "aria-label": "Chip colors" });
    const listed = () => [...new Set(values.value.split("\n").map((t) => t.trim()).filter(Boolean))];
    const paintTones = () => {
      const list = listed();
      message.placeholder = kind.value === "list" && list.length ? `Choose ${list.length > 1 ? "one of: " : ""}${list.slice(0, 6).join(", ")}${list.length > 6 ? " …" : ""}` : "";
      tones.hidden = kind.value !== "list" || !chips.box.checked || !list.length;
      if (tones.hidden) return;
      tones.replaceChildren(...list.slice(0, 50).map((v) => {
        const now = () => chosen.get(v) ?? chipColor({ list }, v);
        const face = el("span", { class: "chip" }, v), pick = selectBox({ "aria-label": `Color of ${v}` }, ...opts(CHIP_TONES.filter((t) => CHIP_CHOICES.includes(t) || t[0] === now()).map(([name, words]) => [name, words])));
        const show = () => { const t = toneOf(now(), document.documentElement.dataset.theme === "dark"); face.style.background = t.fill; face.style.color = t.ink; };
        pick.value = now();
        pick.addEventListener("change", () => { chosen.set(v, pick.value); show(); });
        show();
        return el("li", {}, face, pick);
      }));
    };
    values.addEventListener("input", () => paintTones());
    chips.box.addEventListener("change", () => paintTones());
    const message = input({ maxlength: "256", value: now?.message ?? "" });
    const fields = { values: field("Values", values), from: field("Cells", from), contains: field("Contains (optional)", contains), message: field("Message when a value is not allowed", message), formula: field(`Formula for ${home}, true for what is allowed`, formula), title: field("Title when a value is not allowed", title) };
    // Closed unless there is something in it: most rules need no words of their own.
    const talk = el("details", { class: "side-more", open: !!(now?.title || now?.message || now?.prompt || now?.prompt_title) }, el("summary", {}, "Messages (optional)"),
      el("div", { class: "side-form" }, fields.title, fields.message, field("Title when the cell is selected", promptTitle), field("Message when the cell is selected", prompt)));
    talk.hidden = table;
    // A red corner needs its reason here too: a refused value can be there from before.
    const stays = el("p", { class: "side-note side-hint" }, "Values already in the cells stay and are marked.");
    stays.hidden = table;
    const error = el("p", { class: "side-error", role: "alert" });
    const sync = () => {
      const k = kind.value, date = k === "date", time = k === "time", list = k === "list" || k === "cells";
      fields.formula.hidden = k !== "custom"; fields.title.hidden = table || wrong.value === "warn";
      chips.row.hidden = several.row.hidden = table || !list;
      paintTones();
      fields.values.hidden = k !== "list"; fields.from.hidden = k !== "cells"; fields.contains.hidden = k !== "text"; fields.message.hidden = table;
      pair.hidden = !["number", "whole", "date", "time", "text"].includes(k);
      min.type = max.type = date ? "date" : time ? "time" : "text";
      min.inputMode = max.inputMode = "decimal";
      minLabel.textContent = date ? "First day" : time ? "Earliest" : k === "text" ? "Shortest" : "At least";
      maxLabel.textContent = date ? "Last day" : time ? "Latest" : k === "text" ? "Longest" : "At most";
    };
    kind.addEventListener("change", () => { min.value = max.value = ""; sync(); });
    wrong.addEventListener("change", sync);
    sync();
    const bad = (at: HTMLElement, why: string) => { throw new FieldError(at, why); };
    const read = (): Omit<SheetValidation, "area"> => {
      const say = (key: string, i: HTMLInputElement) => (i.value.trim() && !table ? { [key]: i.value.trim() } : {});
      const alert = wrong.value === "warning" || wrong.value === "information" ? { alert: wrong.value as AlertStyle } : now?.alert === "stop" ? { alert: now.alert } : {};
      const common = { ...(wrong.value !== "refuse" ? { warn: true } : {}), ...alert, ...say("message", message), ...(wrong.value === "warn" ? {} : say("title", title)), ...say("prompt", prompt), ...(prompt.value.trim() ? say("prompt_title", promptTitle) : {}) };
      const drawn = { ...(chips.box.checked ? { chips: true } : {}), ...(several.box.checked ? { several: true } : {}) };
      const k = kind.value;
      if (k === "required") return common;
      if (k === "checkbox") return { kind: "checkbox", ...common };
      if (k === "custom") {
        const f = formula.value.trim();
        if (!f) bad(formula, "Enter a formula, for example =B2>0.");
        return { kind: "custom", formula: f.startsWith("=") ? f : `=${f}`, formula_at: { row: written.row, column: written.column }, ...common };
      }
      if (k === "list") {
        const list = listed();
        if (!list.length) bad(values, "Enter at least one value under Values.");
        const colors: ChipColor[] = chips.box.checked ? list.filter((v) => chosen.has(v)).map((value) => ({ value, color: chosen.get(value)! })) : [];
        if (several.box.checked && list.some((v) => v.includes(","))) bad(values, "With several values in a cell, a value cannot contain a comma.");
        return { kind: "list", list, ...drawn, ...(colors.length ? { chip_colors: colors } : {}), ...common };
      }
      if (k === "cells") {
        const a = parseAddress(from.value, Number.MAX_SAFE_INTEGER);
        if (!a) bad(from, "Enter the cells as A2:A20 or Lists!A2:A20.");
        const s: SheetRef | undefined = a!.sheet === null ? sheet : this.host.sheets().find((x) => x.name.toLowerCase() === a!.sheet!.toLowerCase());
        if (!s) bad(from, `There is no sheet named ${a!.sheet}.`);
        return { kind: "list", from: { sheet_id: s!.id, area: { row: a!.r0, column: a!.c0, rows: a!.r1 - a!.r0 + 1, columns: a!.c1 - a!.c0 + 1 } }, ...drawn, ...common };
      }
      const number = (i: HTMLInputElement): number | undefined => {
        if (!i.value.trim()) return undefined;
        const n = k === "date" ? dayNumber(i.value) : k === "time" ? timeNumber(i.value) : Number(i.value.replace(/,/g, ""));
        if (!Number.isFinite(n) || (k === "text" && (n < 0 || !Number.isInteger(n)))) bad(i, k === "text" ? "Enter a whole number of characters." : "Enter a number.");
        return n;
      };
      const lo = number(min), hi = number(max);
      if (k === "text" && lo === undefined && hi === undefined && !contains.value.trim()) bad(min, "Give a length, or words the text has to contain.");
      return { kind: k as RuleKind, ...(lo !== undefined ? { min: lo } : {}), ...(hi !== undefined ? { max: hi } : {}), ...(k === "text" && contains.value.trim() ? { contains: contains.value.trim() } : {}), ...common };
    };
    const go = el("button", { class: "btn btn-primary", type: "submit" }, now ? "Save rule" : "Add rule");
    const drop = clear && now ? el("button", { class: "btn", type: "button", onclick: () => void clear().catch((e: Error) => errors.show(e)) }, "Remove rule") : null;
    const form = el("form", { class: "side-section", onsubmit: (e: Event) => {
      e.preventDefault();
      if (isBusy(go)) return;
      errors.clear();
      let v; try { v = read(); } catch (x) { errors.show(x); return; }
      const free = busy(go);
      submit(v, kind.value === "required", alike > 0 && everywhere.box.checked).catch((x: Error) => { free(); errors.show(x); }).finally(free);
    } }, field("Allow", kind), fields.values, fields.from, fields.formula, pair, fields.contains, chips.row, several.row, tones, field("When a value is not allowed", wrong), stays, talk, everywhere.row, el("div", { class: "side-foot" }, error, el("div", { class: "side-actions" }, drop, go)));
    const errors = formErrors(form, error);
    return form;
  }

  private done(said: string): void { toast(said, "success", 5000, this.host.back()); }

  private async values(place: Extract<RulePlace, { area: CellArea }>, redraw: (to?: number) => void): Promise<HTMLElement[]> {
    const { sheet, area } = place;
    const rules = await this.host.rpc.call("sheet_rules", { sheet: sheet.index });
    const same = (a: CellArea) => a.row === area.row && a.column === area.column && a.rows === area.rows && a.columns === area.columns;
    const covers = (a: CellArea) => a.row <= area.row && a.column <= area.column && a.row + a.rows >= area.row + area.rows && a.column + a.columns >= area.column + area.columns;
    const at = Math.max(rules.validations.findIndex((v) => same(v.area)), rules.validations.findIndex((v) => covers(v.area)));
    const now = at >= 0 ? rules.validations[at] : null;
    const put = async (validations: SheetValidation[], said: string, to?: number) => { await this.save(sheet.index, { ...rules, validations }); this.done(said); redraw(to); };
    const target = now?.area ?? area;
    // Rules elsewhere on the sheet that say the same: a change can go to all of them.
    const settings = (v: SheetValidation) => JSON.stringify({ ...v, area: null, formula_at: v.formula ? v.formula_at ?? { row: v.area.row, column: v.area.column } : null });
    const alike = now ? rules.validations.filter((v, i) => i !== at && settings(v) === settings(now)) : [];
    return [
      el("p", { class: "side-note" }, "Cells ", el("strong", {}, areaText(target)), now && !same(now.area) ? " have this rule." : "."),
      this.form(sheet, now, false, (v, _required, everywhere) => {
        const next = { ...v, area: target }, also = everywhere ? alike.length : 0;
        return put(at >= 0 ? rules.validations.map((x, i) => (i === at ? next : also && alike.includes(x) ? { ...v, area: x.area } : x)) : [...rules.validations, next], `Rule ${now ? "saved for" : "added to"} ${areaText(target)}${also ? ` and ${also} other ${also === 1 ? "area" : "areas"}` : ""}`, at >= 0 ? undefined : rules.validations.length);
      }, () => put(rules.validations.filter((_, i) => i !== at), `Rule removed from ${areaText(target)}`), target, alike.length),
      this.list("Rules on this sheet", rules.validations.map((v, i) => ({ mark: null, where: areaText(v.area), what: capital(allows(v, dayText, (f) => this.cellsText(f))), go: () => this.host.select(v.area), remove: () => put(rules.validations.filter((_, j) => j !== i), `Rule removed from ${areaText(v.area)}`) })), "No rules yet. Add one above."),
    ];
  }

  private async column(place: Extract<RulePlace, { table: string }>, redraw: (to?: number) => void): Promise<HTMLElement[]> {
    const { sheet, table, column } = place;
    const all = await this.host.rpc.call("validations", { table });
    const now = all.find((v) => v.column === column) ?? null;
    const put = async (rules: Validation[], said: string) => {
      const report = await this.host.rpc.call("set_validations", { table, rules });
      this.host.changed(null, table);
      const broken = report.violations.reduce<number>((a, n, i) => a + (report.rules[i].column === column ? Number(n) : 0), 0);
      toast(broken ? `${said}. ${broken.toLocaleString("en")} rows break it now.` : said);
      redraw();
    };
    const shape = (v: Validation): SheetValidation => {
      const area = { row: 0, column: 0, rows: 1, columns: 1 }, r = v.rule, warn = v.warn ? { warn: true } : {};
      switch (r.kind) {
        case "one_of": return { area, kind: "list", list: r.values, ...warn };
        case "between": return { area, kind: "number", min: r.min, max: r.max, ...warn };
        case "date": return { area, kind: "date", min: r.min === undefined ? undefined : dayNumber(r.min), max: r.max === undefined ? undefined : dayNumber(r.max), ...warn };
        case "required": return { area, ...warn };
        default: return { area, ...r, ...warn };
      }
    };
    const form = this.form(sheet, now && now.rule.kind !== "required" ? shape(now) : null, true, (v, required) => {
      const day = (n?: number) => (n === undefined ? undefined : dayText(n));
      const rule: Validation["rule"] = required ? { kind: "required" } : v.kind === "list" ? { kind: "one_of", values: v.list! } : v.kind === "date" ? { kind: "date", min: day(v.min), max: day(v.max) }
        : v.kind === "text" ? { kind: "text", min: v.min, max: v.max, contains: v.contains } : { kind: v.kind === "whole" ? "whole" : "between", min: v.min, max: v.max };
      // One rule for what the column holds; "not blank" goes beside it.
      const rest = all.filter((x) => x.column !== column || (x.rule.kind === "required") !== required);
      return put([...rest, { column, rule, ...(v.warn ? { warn: true } : {}) }], "Rule saved");
    }, () => put(all.filter((x) => x !== now), "Rule removed"));
    return [
      el("p", { class: "side-note" }, "Column ", el("strong", {}, column), ` of ${table}, every row.`),
      form,
      this.list("Rules in this table", all.map((v) => ({ mark: null, where: v.column, what: v.rule.kind === "required" ? "Anything but blank" : capital(allows(shape(v), dayText, () => "")), go: null, remove: () => put(all.filter((x) => x !== v), "Rule removed") })), "No rules yet. Add one above."),
    ];
  }

  private async locks(place: RulePlace, redraw: (to?: number) => void): Promise<HTMLElement[]> {
    const { sheet } = place, owner = this.host.owner();
    const now = this.host.locks(sheet.index) ?? NOT_LOCKED;
    const open = now.open ?? [], ranges = now.ranges ?? [];
    const error = el("p", { class: "side-error", role: "alert" });
    // Undo leaves locks alone, so the message carries the way back: the locks as they were.
    const put = async (next: SheetLocks, said: string, back?: string) => {
      await this.host.setLocks(sheet.index, next);
      const was = structuredClone(now);
      toast(said, "success", 5000, back ? { label: back, run: () => void this.host.setLocks(sheet.index, was).then(() => this.refreshNow(), toastError) } : undefined);
      redraw();
    };
    const attempt = (next: SheetLocks, said: string, back?: string) => { error.textContent = ""; void put(next, said, back).catch((e: Error) => { error.textContent = e.message; }); };
    const area = "area" in place ? place.area : null;
    const note = input({ maxlength: "200", placeholder: "Closed for the year" });
    const what = now.sheet ? "This sheet is protected." : ranges.length ? "Some cells are locked." : "No cells are locked.";
    const say = owner ? now.sheet ? `${what} Nobody can change its cells, including you and agents, except those listed here.` : `${what} Locked cells cannot be changed by anyone, including you and agents, until you unlock them here.` : `${what} Ask the workbook owner to lock or unlock cells.`;
    const buttons = !owner ? null : now.sheet ? el("div", { class: "side-actions side-actions-start" },
      area && !open.some((a) => areaText(a) === areaText(area)) ? el("button", { class: "btn btn-primary", type: "button", onclick: () => attempt({ ...now, open: [...open, area] }, `${areaText(area)} can be edited. The rest stays protected.`, "Lock again") }, `Allow editing ${areaText(area)}`) : null,
      el("button", { class: "btn", type: "button", onclick: () => this.host.protect("sheet") }, "Change protection…"),
      el("button", { class: "btn", type: "button", onclick: () => this.host.protect("off") }, "Unprotect sheet")) : null;
    // Locking all but a few cells is the other way round: it starts from the sheet.
    const whole = owner && !now.sheet ? section("Lock the rest instead", el("p", { class: "side-note" }, "To lock everything except a few cells, protect the sheet and name the cells that stay open."),
      el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn", type: "button", onclick: () => this.host.protect("sheet") }, "Protect sheet…"))) : null;
    const form = owner && area && !now.sheet ? el("form", { class: "side-section", onsubmit: (e: Event) => {
      e.preventDefault();
      attempt({ ...now, ranges: [...ranges, { area, ...(note.value.trim() ? { note: note.value.trim() } : {}) }] }, `${areaText(area)} locked`, "Unlock");
    } }, field(`Reason for locking ${areaText(area)} (optional)`, note), el("div", { class: "side-actions" }, el("button", { class: "btn btn-primary", type: "submit" }, `Lock ${areaText(area)}`))) : null;
    const items = now.sheet
      ? [...open.map((a, i) => ({ mark: null, where: areaText(a), what: "Everyone who can edit, agents too", go: () => this.host.select(a), remove: owner ? () => put({ ...now, open: open.filter((_, j) => j !== i) }, `${areaText(a)} locked`, "Unlock") : null })),
        ...(now.editable ?? []).map((x, i) => ({ mark: null, where: areaText(x.area), what: x.roles?.length ? "Editors" : "Some people", go: () => this.host.select(x.area), remove: owner ? () => put({ ...now, editable: now.editable!.filter((_, j) => j !== i) }, `${areaText(x.area)} locked`, "Unlock") : null }))]
      : ranges.map((r, i) => ({ mark: null, where: areaText(r.area), what: r.note ?? "Locked", go: () => this.host.select(r.area), remove: owner ? () => put({ ...now, ranges: ranges.filter((_, j) => j !== i) }, `${areaText(r.area)} unlocked`, "Lock again") : null }));
    return [el("p", { class: "side-note" }, say), ...(buttons ? [buttons] : []), error, ...(form ? [form] : []), this.list(now.sheet ? "Cells people can still edit" : "Locked cells", items, now.sheet ? "Every cell is locked." : "No cells are locked.", now.sheet ? "Lock" : "Unlock"), ...(whole ? [whole] : [])];
  }

  /** The colour rules as a list, first the one that wins: change, move up and down, delete. */
  private colorList(title: string, items: ColorItem[], redraw: () => void): HTMLElement[] {
    const error = el("p", { class: "side-error", role: "alert" });
    const run = (what: () => Promise<void>, goal: typeof this.goal = null) => { error.textContent = ""; this.goal = goal; void what().catch((e: Error) => { this.goal = null; error.textContent = e.message; }); };
    const move = (x: ColorItem, way: "up" | "down") => el("button", { class: "icon-btn", type: "button", "data-move": way, disabled: !x[way], title: `Move ${way}`, "aria-label": `Move the rule on ${x.where} ${way}`, onclick: () => run(x[way]!, way) }, icon(way === "up" ? "arrowUp" : "arrowDown"));
    return [
      section(title, el("ul", { class: "side-rules side-color-rules" }, ...items.map((x) => el("li", {}, x.mark,
        el("button", { class: "side-rule", type: "button", title: "Change this rule", ...(x.here ? { "aria-current": "true" } : {}), onclick: () => { this.goal = "form"; x.edit(); } }, el("strong", {}, x.where), el("span", {}, x.what)),
        el("span", { class: "side-rule-tools" }, ...(items.length > 1 ? [move(x, "up"), move(x, "down")] : []),
          el("button", { class: "icon-btn", type: "button", "aria-label": `Delete the rule on ${x.where}`, title: "Delete", onclick: () => run(x.remove) }, icon("trash")))))),
        error),
      el("button", { class: "btn side-wide", type: "button", onclick: () => { this.adding = true; this.goal = "form"; redraw(); } }, icon("plus"), "Add another rule"),
      ...(items.length > 1 ? [el("p", { class: "side-note" }, "If two rules overlap, the top one applies.")] : []),
    ];
  }

  /** The buttons under the form of a colour rule. */
  private colorButtons(old: boolean, any: boolean, redraw: () => void, remove: () => Promise<void>, fail: (e: Error) => void): { go: HTMLButtonElement; row: HTMLElement } {
    const go = el("button", { class: "btn btn-primary", type: "submit" }, old ? "Save rule" : "Add rule");
    return { go, row: el("div", { class: "side-actions" },
      old ? el("button", { class: "btn side-first", type: "button", onclick: () => void remove().then(() => this.leave(), fail) }, "Remove rule") : null,
      old || any ? el("button", { class: "btn", type: "button", onclick: () => { this.leave(); redraw(); } }, "Cancel") : null, go) };
  }

  /** How a cell looks with the chosen fill. */
  private sample(fill: HTMLElement & { value: string }): HTMLElement {
    const face = el("span", { class: "rule-sample", "aria-hidden": "true" }, "1,234");
    const show = () => {
      // The dark sheet draws a light colour as a tint, under its own text.
      const drawn = ruleFill(fill.value, false);
      face.style.background = drawn;
      face.style.color = drawn === fill.value ? readable(getComputedStyle(document.documentElement).getPropertyValue("--text").trim(), fill.value, "#FFFFFF") : "";
    };
    fill.addEventListener("change", show);
    show();
    return el("div", { class: "rule-fill" }, fill, face);
  }

  private async colors(place: RulePlace, redraw: (to?: number) => void): Promise<HTMLElement[]> {
    if ("table" in place) return columnRules({
      rpc: this.host.rpc, table: place.table, column: place.column, kind: place.kind ?? "text", scales: SCALES, bar: BAR, field, input,
      kindOf: (column) => this.host.columnKind(place.table, column) ?? "text",
      editing: this.editing, adding: this.adding,
      edit: (rule) => { this.editing = rule; redraw(); },
      done: () => { this.leave(); },
      list: (title, items) => this.colorList(title, items, () => redraw()),
      buttons: (old, any, remove, fail) => this.colorButtons(old, any, () => redraw(), remove, fail),
      sample: (fill) => this.sample(fill),
      problem: (rule) => this.host.columnProblem(place.table, rule),
      saved: (said, to) => { this.host.changed(null, place.table); this.done(said); redraw(to); },
    });
    const { sheet } = place;
    let area = place.area;
    const rules = await this.host.rpc.call("sheet_rules", { sheet: sheet.index });
    const put = async (colors: SheetColorRule[], said: string, to?: number) => { await this.save(sheet.index, { ...rules, colors }); this.done(said); redraw(to); };
    const at = this.editing === null ? -1 : rules.colors.findIndex((r) => JSON.stringify(r) === this.editing);
    // Somebody else changed or deleted it meanwhile.
    if (at < 0) this.editing = null;
    const old = rules.colors[at], drop = (i: number) => put(rules.colors.filter((_, j) => j !== i), `Rule removed from ${areaText(rules.colors[i].area)}`);
    if (!old && !this.adding && rules.colors.length) {
      const swap = (i: number, by: number) => i + by < 0 || i + by >= rules.colors.length ? null : async () => {
        const next = [...rules.colors];
        next.splice(i + by, 0, ...next.splice(i, 1));
        await put(next, `Rule on ${areaText(rules.colors[i].area)} moved ${by < 0 ? "up" : "down"}`, i + by);
      };
      const covers = (a: CellArea) => a.row <= area.row && a.column <= area.column && a.row + a.rows > area.row && a.column + a.columns > area.column;
      return this.colorList("Rules on this sheet", rules.colors.map((r, i) => ({ mark: ruleMark(r), where: areaText(r.area), what: colorText(r), here: covers(r.area),
        edit: () => { this.editing = JSON.stringify(r); this.host.select(r.area); redraw(); }, up: swap(i, -1), down: swap(i, 1), remove: () => drop(i) })), () => redraw());
    }
    const look = selectBox({ "aria-label": "Format by" }, ...opts([["condition", "A condition"], ["scale", "A color scale"], ["bar", "Data bars"]]));
    const condition = selectBox({ "aria-label": "Condition" }, ...opts(Object.entries(CONDITION)));
    const plain = old && !old.bar && old.condition !== "scale";
    const value = input({ value: plain ? old.value : "" }), range = input({ class: "side-input mono", value: old ? areaText(old.area) : "", spellcheck: "false" });
    const fill = swatchField({ label: "Fill", color: plain ? old.color : "#D5EFE4" });
    if (plain) condition.value = old.condition;
    if (old && !plain) look.value = old.bar ? "bar" : "scale";
    const valueField = field("Value", value);
    const one = el("div", { class: "side-form" }, field("Condition", condition), valueField, el("div", { class: "side-field" }, el("span", {}, "Fill"), this.sample(fill)));

    const was = old?.scale, known = was ? SCALES.findIndex((s) => s.low === was.low.color && s.high === was.high.color && s.mid === was.mid?.color) : 0;
    const ramp = selectBox({ "aria-label": "Colors" }, ...opts([...SCALES.map((s, i): [string, string] => [String(i), s.label]), ...(known < 0 ? [["own", "Your own colors"] as [string, string]] : [])]));
    if (known !== 0) ramp.value = known < 0 ? "own" : String(known);
    const points = (["low", "mid", "high"] as const).map((name) => {
      const at = selectBox({ "aria-label": `${name === "low" ? "Low" : name === "mid" ? "Middle" : "High"} point` }, ...opts([...(name === "low" ? [["lowest", "Lowest"] as [string, string]] : name === "high" ? [["highest", "Highest"] as [string, string]] : []), ["number", "Number"], ["percent", "Percent"], ["percentile", "Percentile"]]));
      const n = input({ "aria-label": `Value of the ${name} point`, inputmode: "decimal" });
      const color = swatchField({ label: `Color of the ${name} point`, color: "#FFFFFF" });
      color.addEventListener("change", () => legend());
      const row = el("div", { class: "side-row side-point" }, color, at, n);
      const sync = () => { n.hidden = at.value === "lowest" || at.value === "highest"; };
      at.addEventListener("change", () => { if (at.value !== "number" && !n.value) n.value = "50"; sync(); });
      if (name === "mid") { at.value = "percentile"; n.value = "50"; }
      sync();
      return { name, at, n, color, row };
    });
    const strip = el("div", { class: "rule-legend", role: "img" });
    const legend = () => {
      const shown = points.filter((p) => !p.row.hidden);
      strip.style.background = `linear-gradient(to right, ${shown.map((p) => p.color.value).join(", ")})`;
      strip.setAttribute("aria-label", `From ${shown.map((p) => p.color.value).join(" to ")}`);
    };
    const usesRamp = () => {
      const s = SCALES[Number(ramp.value)];
      if (!s) { legend(); return; }
      points[0].color.value = s.low; points[2].color.value = s.high;
      points[1].row.hidden = !s.mid;
      if (s.mid) points[1].color.value = s.mid;
      legend();
    };
    ramp.addEventListener("change", usesRamp);
    if (was) {
      points[1].row.hidden = !was.mid;
      for (const p of points) {
        const from = was[p.name];
        if (!from) continue;
        p.color.value = from.color; p.at.value = from.at; p.n.value = from.value === undefined ? "" : String(from.value);
        p.n.hidden = from.at === "lowest" || from.at === "highest";
      }
      legend();
    } else usesRamp();
    const scale = el("div", { class: "side-form" }, field("Colors", ramp), el("div", { class: "side-field" }, el("span", {}, "Low to high"), strip, el("div", { class: "side-list" }, ...points.map((p) => p.row))));

    const barLow = input({ placeholder: "Automatic", value: old?.bar?.low ?? "" }), barHigh = input({ placeholder: "Automatic", value: old?.bar?.high ?? "" });
    const bars = el("div", { class: "side-form" }, el("p", { class: "side-note" }, "Green to the right of zero, red to the left of it."), el("div", { class: "side-pair" }, field("Minimum", barLow), field("Maximum", barHigh)));

    const error = el("p", { class: "side-error", role: "alert" });
    const sync = () => {
      one.hidden = look.value !== "condition"; scale.hidden = look.value !== "scale"; bars.hidden = look.value !== "bar";
      valueField.hidden = condition.value === "empty" || condition.value === "not_empty";
    };
    look.addEventListener("change", sync);
    condition.addEventListener("change", sync);
    sync();
    const number = (i: HTMLInputElement): number => {
      const n = Number(i.value.replace(/,/g, ""));
      if (!i.value.trim() || !Number.isFinite(n)) throw new FieldError(i, "Enter a number.");
      return n;
    };
    const read = (): SheetColorRule => {
      if (old) {
        const a = readArea(range.value);
        if (!a) throw new FieldError(range, "Enter cells of this sheet, as in B2:D9.");
        area = a;
      }
      if (look.value === "bar") return { area, condition: "bar", value: "", color: BAR, bar: { ...(barLow.value.trim() ? { low: number(barLow) } : {}), ...(barHigh.value.trim() ? { high: number(barHigh) } : {}) } };
      if (look.value === "scale") {
        const point = (p: (typeof points)[number]): ScalePoint => ({ at: p.at.value as ScaleAt, color: p.color.value, ...(p.n.hidden ? {} : { value: number(p.n) }) });
        return { area, condition: "scale", value: "", color: points[2].color.value, scale: { low: point(points[0]), ...(points[1].row.hidden ? {} : { mid: point(points[1]) }), high: point(points[2]) } };
      }
      const c = condition.value;
      if (!valueField.hidden && !value.value.trim()) throw new FieldError(value, "Enter the value to compare with.");
      if (c === "greater" || c === "less") number(value);
      return { area, condition: c, value: valueField.hidden ? "" : value.value.trim(), color: fill.value };
    };
    const { go, row } = this.colorButtons(!!old, rules.colors.length > 0, () => redraw(), () => { this.editing = null; return drop(at); }, (e) => errors.show(e));
    const cells = el("strong", {}, areaText(area));
    // What is written stays when other cells are selected for it.
    if (!old) this.follow = (to) => { if (!("area" in to) || to.sheet.id !== sheet.id) return false; area = to.area; cells.textContent = areaText(area); return true; };
    const form = el("form", { class: "side-section", onsubmit: (e: Event) => {
      e.preventDefault();
      if (isBusy(go)) return;
      errors.clear();
      let r: SheetColorRule; try { r = read(); } catch (x) { errors.show(x); return; }
      const free = busy(go);
      // The newest rule wins where two cover a cell.
      const before = this.editing;
      this.leave();
      (old ? put(rules.colors.map((x, i) => (i === at ? r : x)), `Rule saved for ${areaText(area)}`, at) : put([r, ...rules.colors], `Rule added to ${areaText(area)}`, 0))
        .catch((x: Error) => { this.editing = before; this.adding = !old; free(); errors.show(x); }).finally(free);
    } }, old ? field("Range", range) : null, field("Format by", look), one, scale, bars, el("div", { class: "side-foot" }, error, row));
    const errors = formErrors(form, error);
    return [
      old ? el("p", { class: "side-note" }, "Change this rule.") : el("p", { class: "side-note" }, "Cells ", cells, "."), form,
      ...(rules.colors.length ? [] : [section("Rules on this sheet", el("p", { class: "side-note" }, "No rules yet. Add one above."))]),
    ];
  }
}

/** A list of values stays as it was typed; words of ours start with a capital. */
const capital = (text: string): string => (/^(a|text)\b/.test(text) ? text[0].toUpperCase() + text.slice(1) : text);

/** A colour rule as a small picture of its color. */
export const ruleMark = (r: Pick<SheetColorRule, "bar" | "scale" | "color">): HTMLElement => r.bar ? el("span", { class: "rules-swatch rules-swatch-bar", "aria-hidden": "true" })
  : el("span", { class: "rules-swatch", "aria-hidden": "true", style: r.scale ? `background:linear-gradient(to right, ${[r.scale.low, r.scale.mid, r.scale.high].flatMap((p) => (p ? [p.color] : [])).join(", ")})` : `background:${ruleFill(r.color, false)}` });
const colorText = (r: SheetColorRule): string => r.bar ? "Data bars" : r.condition === "scale" ? "Color scale" : `${CONDITION[r.condition] ?? r.condition}${r.value ? ` ${r.value}` : ""}`;
