// U.17: the find bar (⌘F) anchored to the top right of the grid, with match count,
// previous / next and match case; ⌘H opens its replace row, which uses the table's
// preview-then-apply replacement with undo. The provider says where to look: a table view
// (searched on the server over every row) or, with S.04, a sheet.

import { el, sentence, toast } from "./ui";
import { icon, type IconName } from "./icons";
import { formatCount } from "./format";
import type { CellArea, FindHit, FindResult } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { store, stored, unstore } from "./storage";

/** The selected cells the bar is kept to, and how a person would name them. */
export interface Scope { area: CellArea; text: string }

/** Where the bar looks: `scope` is null when a single cell, or everything, is selected. */
export interface FindTarget { provider: FindProvider; scope: Scope | null }

/** A cell that would change. */
export interface Change { at: string; before: string; after: string }

export interface FindProvider {
  /** Tells one place from another: `table:orders`, `sheet:3`. */
  key: string;
  label: string;
  /** What the whole of it is called in "Search in": "This sheet", "This table". */
  everything: string;
  /** What the empty box says it looks in. */
  hint?: string;
  /** Sheets offer whole-cell and in-formulas matching (S.04). */
  sheetOptions?: boolean;
  /** While the replace row is open: `change` is how many of the matches would change, when that is
   *  not all of them, and `other` says why the rest, or cells beside them, are left. */
  find(text: string, matchCase: boolean, from: number, backwards: boolean, count: boolean): Promise<FindResult & { change?: number; other?: string }>;
  active(): { r: number; c: number };
  go(row: number, column: number): void;
  /** All sheets (S.04): go to the first (or last) match of the next sheet that has one;
   *  false when no other sheet matches. */
  nextSheet?(backwards: boolean): Promise<boolean>;
  replace?: {
    /** The most cells one replacement can change. */
    most: number;
    /** Why nothing can be replaced here, or null. */
    refused(): string | null;
    /** Tables replace in columns; sheets in every matching cell. */
    columns?(): string[];
    /** Offered beside the columns when there are several: replace in all of them (column ""). */
    every?(): string;
    /** How many cells would change, and the first of them. */
    preview(find: string, replacement: string, matchCase: boolean): Promise<{ cells: number; sample: Change[] }>;
    /** Replace what the last preview counted. The bar previews what its fields say right before. */
    apply(find: string, replacement: string, matchCase: boolean): Promise<{ cells: number; step: number }>;
    /** What a person has to know before replacing here. */
    note?(): string;
    /** Replace in the active cell, which is a match. False when it was not changed. */
    one(at: { r: number; c: number }, find: string, replacement: string, matchCase: boolean): Promise<boolean>;
  };
}

/** What the bar needs from the workbook. */
export interface FindHost {
  closed(): void;
  /** Show which cells the bar is kept to (null: none). */
  outline(area: CellArea | null): void;
  /** The step an Undo would take back now; undefined while it is not known. */
  undoStep(): number | null | undefined;
  /** Take back this step. */
  undo(step: number): Promise<void>;
}

/** How much of a text the list of changes shows, and how much of it before the change. */
const SHOWN = 48, BEFORE = 14;
/** Both texts from a little before the place where they start to differ. */
function around(c: Change): [string, string] {
  let at = 0;
  while (at < c.before.length && c.before[at] === c.after[at]) at++;
  const from = at > BEFORE + 4 ? at - BEFORE : 0;
  const cut = (t: string) => `${from ? "…" : ""}${t.slice(from, from + SHOWN)}${t.length > from + SHOWN ? "…" : ""}`;
  return [cut(c.before), cut(c.after)];
}

/** The same text with its first letter in the other case, or null when it has no letters. */
function otherCase(text: string): string | null {
  for (let i = 0; i < text.length; i++) {
    const c = text[i], o = c === c.toLowerCase() ? c.toUpperCase() : c.toLowerCase();
    if (o !== c && o.length === 1) return text.slice(0, i) + o + text.slice(i + 1);
  }
  return null;
}
const short = (text: string) => (text.length > 24 ? `${text.slice(0, 24)}…` : text);

const NOT_READ = /^this is not a regular expression: (.*)$/i;

/** The server's words for a pattern it cannot read, for a person. */
function inWords(message: string): string {
  const why = NOT_READ.exec(message)?.[1];
  if (why === undefined) return sentence(message);
  if (/unclosed group/.test(why)) return "The pattern has an opening bracket without a closing one.";
  if (/unopened group/.test(why)) return "The pattern has a closing bracket without an opening one.";
  if (/unclosed character class/.test(why)) return "The pattern has a [ without its closing ].";
  if (/repetition operator/.test(why)) return "The pattern has *, + or ? with nothing before it to repeat.";
  if (/incomplete escape/.test(why)) return "The pattern ends with a backslash. Write \\\\ to find one.";
  return `The pattern cannot be read: ${why}.`;
}

/** A button that cannot be used stays in the Tab order, where its reason is read. */
function setOff(button: HTMLButtonElement, off: boolean, why: string | null): void {
  if (off) button.setAttribute("aria-disabled", "true"); else button.removeAttribute("aria-disabled");
  if (off && why) button.setAttribute("aria-describedby", "find-note"); else button.removeAttribute("aria-describedby");
}
const isOff = (button: HTMLButtonElement) => button.getAttribute("aria-disabled") === "true";

export class FindBar {
  readonly el: HTMLElement;
  private input = el("input", { type: "search", class: "find-input", placeholder: "Find", "aria-label": "Find" }) as HTMLInputElement;
  private count = el("span", { class: "find-count", role: "status", "aria-live": "polite" });
  private error = el("p", { class: "find-error", role: "alert", id: "find-error", hidden: true });
  /** Always there, so that a screen reader follows it. */
  private noteEl = el("p", { class: "find-note", id: "find-note", "aria-live": "polite" });
  /** The first cells that would change, before and after. */
  private list = el("div", { class: "find-changes", hidden: true });
  /** The cells that were selected when the bar opened, or since, which it can be kept to. */
  private scope: Scope | null = null;
  /** No match in the scope was gone to yet: the first one is its first, wherever the cursor is. */
  private fresh = false;
  private scopeBox = selectBox({ "aria-label": "Search in" });
  private scopeRow = el("div", { class: "find-scope", hidden: true }, el("span", { "aria-hidden": "true" }, "Search in"), this.scopeBox);
  private caseBtn = this.option("Match case", "matchCase");
  private replaceRow = el("div", { class: "find-replace", hidden: true });
  private columnBox = selectBox({ "aria-label": "Replace in column", title: "The text columns to replace in" });
  private replacement = el("input", { type: "text", placeholder: "Replace with", "aria-label": "Replace with" }) as HTMLInputElement;
  private toggle = el("button", { class: "icon-btn find-toggle", type: "button", title: "Replace (⇧⌘H)", "aria-label": "Show replace", "aria-expanded": "false" }, icon("replace"));
  private oneBtn = el("button", { class: "btn", type: "button", title: "Replace in this cell and go to the next" }, "Replace");
  private previewBtn = el("button", { class: "btn", type: "button", title: "Show the cells that would change" }, "Preview");
  private applyBtn = el("button", { class: "btn btn-primary", type: "button" }, "Replace all");
  private undoBtn = el("button", { class: "btn", type: "button", hidden: true }, "Undo replace");
  private matchCase = false;
  private broken = false;
  private working = false;
  /** The bar itself moves the selection. */
  moving = false;
  /** Sheet options, read by the sheet provider. */
  whole = false;
  formulas = false;
  allSheets = false;
  /** `*` and `?` stand for other text; or the text is a regular expression. */
  wildcards = true;
  regex = false;
  private wildBtn = this.option("Wildcards", "*?", "Wildcards: * is any text, ? is one character, ~ before them means the character itself", true);
  private regexBtn = this.option("Regular expression", ".*", "Regular expression: $1 in the replacement is the first group");
  private allBtn = this.option("All sheets", "allSheets");
  private wholeBtn = this.option("Whole cell", "wholeCell", "Whole cell: the cell holds this and nothing else");
  private formulaBtn = this.option("In formulas", "inFormulas", "In formulas: search what is typed in the cells, not what they show");
  private seq = 0;
  private timer = 0;
  private provider: FindProvider | null = null;
  /** The last replacement of this browser: its step, and the place it was made in. */
  private made: { step: number; at: string } | null = null;
  /** The server was not asked yet what an Undo takes back since that replacement. */
  private just = false;
  /** Something was typed in the bar since the last replacement: ⌘Z is the field's. */
  private typed = false;

  /** The cells to search and replace in; null for all of the place. */
  get area(): CellArea | null { return this.scopeBox.value === "selection" ? this.scope?.area ?? null : null; }
  /** Whether the replace row is open: Find then counts what can be replaced. */
  get replacing(): boolean { return !this.replaceRow.hidden; }
  /** The column a person chose. A selection that leaves only one is not a choice. */
  private wanted = "";
  /** The column to replace in; "" for all that can be. */
  get column(): string { return this.columnBox.value; }

  /** The text in the "Replace with" box. */
  get replacementText(): string {
    return this.replacement.value;
  }

  /** A way of searching that is on or off; `face` is an icon, or the characters it stands for. */
  private option(label: string, face: IconName | "*?" | ".*", title = label, on = false): HTMLButtonElement {
    const text = face === "*?" || face === ".*";
    return el("button", { class: `icon-btn find-case${text ? " find-pattern" : ""}`, type: "button", title, "aria-label": label, "aria-pressed": String(on) }, text ? face : icon(face));
  }

  constructor(private host: FindHost, private storeKey: string) {
    const prev = el("button", { class: "icon-btn find-prev", type: "button", title: "Previous match (Shift+Enter)", "aria-label": "Previous match" }, icon("chevron"));
    const next = el("button", { class: "icon-btn", type: "button", title: "Next match (Enter)", "aria-label": "Next match" }, icon("chevron"));
    const close = el("button", { class: "icon-btn", type: "button", title: "Close (Esc)", "aria-label": "Close find" }, icon("x"));
    this.replaceRow.append(this.replacement, this.columnBox, el("span", { class: "find-actions" }, this.undoBtn, this.oneBtn, this.previewBtn, this.applyBtn));
    this.el = el("div", { class: "find-bar", role: "search", "aria-label": "Find in table", hidden: true },
      el("div", { class: "find-main" }, this.toggle, this.input, this.count,
        el("span", { class: "find-options", role: "group", "aria-label": "How to search" }, this.caseBtn, this.wholeBtn, this.formulaBtn, this.wildBtn, this.regexBtn, this.allBtn), el("span", { class: "find-steps" }, prev, next, close)),
      this.scopeRow, this.error, this.replaceRow, this.noteEl, this.list);
    try {
      const kept = JSON.parse(stored(storeKey) ?? "null") as { step?: unknown; at?: unknown } | null;
      if (typeof kept?.step === "number" && typeof kept.at === "string") this.made = { step: kept.step, at: kept.at };
    } catch { /* written by an older version */ }

    this.input.addEventListener("input", () => {
      this.typed = true;
      this.fail(null);
      this.showChanges([], 0);
      this.explain();
      this.later();
    });
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); void this.step(e.shiftKey); }
    });
    this.replacement.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); if (!isOff(this.oneBtn)) void this.replaceOne(); }
    });
    this.el.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); this.close(); }
      // The replacement is what a person wants back here, unless they typed in the bar since.
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "z" && !this.typed && this.undoable()) {
        e.preventDefault(); e.stopPropagation();
        void this.takeBack();
      }
    });
    const flip = (button: HTMLButtonElement, turn: () => boolean) => button.addEventListener("click", () => { button.setAttribute("aria-pressed", String(turn())); this.showChanges([], 0); void this.refresh(); });
    flip(this.caseBtn, () => (this.matchCase = !this.matchCase));
    flip(this.wholeBtn, () => (this.whole = !this.whole));
    flip(this.allBtn, () => {
      this.allSheets = !this.allSheets;
      if (this.allSheets) this.scopeBox.value = "all";
      this.showScope();
      return this.allSheets;
    });
    this.scopeBox.addEventListener("change", () => {
      if (this.area) { this.allSheets = false; this.allBtn.setAttribute("aria-pressed", "false"); }
      this.fresh = !!this.area;
      this.showScope();
      this.listColumns();
      this.showChanges([], 0);
      void this.refresh();
    });
    flip(this.formulaBtn, () => (this.formulas = !this.formulas));
    const pattern = (which: "wildcards" | "regex") => () => {
      // One or the other, or neither.
      const on = !this[which];
      this.wildcards = this.regex = false;
      this[which] = on;
      this.wildBtn.setAttribute("aria-pressed", String(this.wildcards));
      this.regexBtn.setAttribute("aria-pressed", String(this.regex));
      this.showChanges([], 0);
      void this.refresh();
    };
    this.wildBtn.addEventListener("click", pattern("wildcards"));
    this.regexBtn.addEventListener("click", pattern("regex"));
    prev.addEventListener("click", () => void this.step(true));
    next.addEventListener("click", () => void this.step(false));
    close.addEventListener("click", () => this.close());
    this.toggle.addEventListener("click", () => { this.showReplace(this.replaceRow.hidden); if (this.input.value) void this.refresh(false); });
    this.columnBox.addEventListener("input", () => { this.wanted = this.column; this.showChanges([], 0); void this.refresh(); });
    this.replacement.addEventListener("input", () => {
      this.typed = true;
      this.showChanges([], 0);
      this.explain();
      // On a sheet, whether a cell changes depends on what replaces it.
      if (this.provider?.sheetOptions || this.previewed) this.later(false);
    });
    const press = (button: HTMLButtonElement, run: () => void) => button.addEventListener("click", () => { if (!isOff(button)) run(); });
    press(this.oneBtn, () => void this.replaceOne());
    press(this.previewBtn, () => void this.work(async () => { await this.preview(true); }));
    press(this.applyBtn, () => void this.work(async () => {
      // What the fields say now, whatever was counted before.
      const r = this.provider?.replace;
      if (!r || !await this.preview(false)) return;
      const { cells, step } = await r.apply(this.input.value, this.replacement.value, this.matchCase);
      this.showChanges([], 0);
      if (cells) {
        this.made = { step, at: this.allSheets ? "sheets" : this.provider!.key };
        this.just = true;
        this.typed = false;
        store(this.storeKey, JSON.stringify(this.made));
        toast(`Replaced ${formatCount(cells)} ${cells === 1 ? "cell" : "cells"}. Undo (⌘Z) takes it back in one step.`, "success");
      }
      await this.refresh(false, cells ? `${formatCount(cells)} replaced` : "Nothing was replaced");
    }));
    press(this.undoBtn, () => void this.takeBack());
    this.ready();
  }

  /** One replacement at a time; an error stands in the bar. */
  private async work(run: () => Promise<void>): Promise<void> {
    if (this.working) return;
    this.working = true;
    this.ready();
    try { await run(); } catch (e) { this.fail((e as Error).message); }
    this.working = false;
    this.ready();
  }

  /** Whether the last replacement can be taken back from here: an Undo would take back that one,
   *  and it was made in the place that is open. */
  private undoable(): boolean {
    const m = this.made;
    if (!m || !this.provider?.replace || (m.at !== this.provider.key && !(m.at === "sheets" && this.provider.sheetOptions))) return false;
    return this.just || this.host.undoStep() === m.step;
  }

  /** The workbook knows again what an Undo would take back. */
  undoKnown(): void { this.just = false; this.ready(); }

  private takeBack(): Promise<void> {
    return this.work(async () => {
      const step = this.made!.step;
      try {
        await this.host.undo(step);
      } catch (e) {
        const why = (e as Error).message;
        this.fail(/revision|step/i.test(why) ? "This replacement can no longer be undone here. Look in Change history." : why);
        return;
      }
      this.made = null;
      unstore(this.storeKey);
      toast("Replacement undone", "success");
      await this.refresh(false);
    });
  }

  /** Count what would change with the fields as they are, and show the first of them; false when
   *  nothing can. */
  private async preview(show: boolean): Promise<boolean> {
    const r = this.provider?.replace;
    if (!r || !this.input.value || r.refused()) return false;
    // The search for what was just typed runs first; its count must not then replace
    // the preview's (CI: "2 matches" arrived after "2 cells will change").
    await this.flush();
    if (this.broken) return false;
    this.fail(null);
    const mine = ++this.seq;
    const { cells: n, sample } = await r.preview(this.input.value, this.replacement.value, this.matchCase);
    if (mine !== this.seq) return false;
    this.previewed = true;
    this.over = n > r.most;
    this.said(n === 0 ? "No cell to replace" : `${formatCount(n)} ${n === 1 ? "cell" : "cells"} ${this.over ? "match" : "will change"}${this.column ? ` in ${this.column}` : ""}`);
    if (show) this.showChanges(sample, n);
    if (this.over) this.fail(`${formatCount(n)} cells match, and at most ${formatCount(r.most)} can be replaced at once. Find a longer text that fewer cells have, or use Replace for one match at a time.`);
    return n > 0 && !this.over;
  }

  /** The cells that would change, each as it is and as it will be. */
  private showChanges(sample: Change[], all: number): void {
    if (!sample.length) { if (!this.list.hidden) { this.list.hidden = true; this.list.replaceChildren(); } return; }
    this.list.hidden = false;
    this.list.replaceChildren(
      el("p", {}, sample.length < all ? `The first ${sample.length} of ${formatCount(all)} changes` : all === 1 ? "The change" : `All ${all} changes`),
      el("ul", { tabindex: "0", "aria-label": "Changes" }, ...sample.map((c) => {
        const [before, after] = around(c);
        return el("li", {}, el("span", { class: "find-at" }, c.at), el("span", { class: "find-before", title: c.before }, before),
          el("span", { "aria-hidden": "true" }, "→"), el("span", { class: "sr-only" }, " becomes "), el("span", { class: "find-after", title: c.after }, after || "(empty)"));
      })));
  }

  private replaceOne(): Promise<void> {
    return this.work(async () => {
      const p = this.provider, r = p?.replace;
      if (!p || !r || !this.input.value) return;
      // The cell of the press, wherever the selection goes while the server answers.
      let at = p.active();
      if (await this.flush()) at = p.active();
      if (this.broken) return;
      // Only a match in the scope is replaced: from another cell the next match is gone to first.
      const inScope = !this.fresh && this.holds(at);
      const here = inScope && (await p.find(this.input.value, this.matchCase, at.r, false, false)).hits.some((h) => h.row === at.r && h.columns.includes(at.c));
      if (!here) { await this.step(false); return; }
      const changed = await r.one(at, this.input.value, this.replacement.value, this.matchCase);
      if (changed) this.typed = true;
      await this.step(false);
      await this.refresh(false, changed ? "1 replaced" : "");
    });
  }

  /** Whether a cell is one that is searched. */
  private holds(at: { r: number; c: number }): boolean {
    const a = this.area;
    return !a || (at.r >= a.row && at.r < a.row + a.rows && at.c >= a.column && at.c < a.column + a.columns);
  }

  /** Where a search goes on from: the active cell, or an end of the scope when that is outside it. */
  private from(backwards: boolean): { r: number; c: number } {
    const at = this.provider!.active(), a = this.area;
    if (!a || (!this.fresh && this.holds(at))) return at;
    return backwards ? { r: a.row + a.rows - 1, c: a.column + a.columns } : { r: a.row, c: a.column - 1 };
  }

  private go(row: number, c: number): void {
    this.fresh = false;
    this.moving = true;
    try { this.provider!.go(row, c); } finally { this.moving = false; }
  }
  private async nextSheet(backwards: boolean): Promise<boolean> {
    this.moving = true;
    try { return await this.provider!.nextSheet!(backwards); } finally { this.moving = false; }
  }

  /** Say what is wrong on its own line. With a pattern that cannot be read, nothing can be
   *  searched or replaced until it changes. */
  private fail(message: string | null): void {
    this.error.textContent = message === null ? "" : inWords(message);
    this.error.hidden = message === null;
    this.broken = message !== null && NOT_READ.test(message);
    if (this.broken) { this.input.setAttribute("aria-invalid", "true"); this.input.setAttribute("aria-describedby", this.error.id); this.setCount(""); }
    else { this.input.removeAttribute("aria-invalid"); this.input.removeAttribute("aria-describedby"); }
    this.ready();
  }

  /** The buttons that have something to work on. */
  private ready(): void {
    const why = this.replacing ? this.provider?.replace?.refused() ?? null : null;
    const off = !this.input.value || this.broken || !!why || this.working;
    setOff(this.oneBtn, off, why);
    setOff(this.previewBtn, off, why);
    setOff(this.applyBtn, off || this.over, why);
    const back = this.undoable();
    // The focus does not go with the button.
    if (!back && !this.working && !this.undoBtn.hidden && document.activeElement === this.undoBtn) this.applyBtn.focus();
    if (!this.working) this.undoBtn.hidden = !back;
    setOff(this.undoBtn, this.working, null);
  }

  private previewed = false;
  /** The preview counted more cells than can be replaced at once. */
  private over = false;
  /** What the last count left out, and why. */
  private other = "";
  private said(text: string): void { this.count.textContent = this.count.title = text; }
  private setCount(text: string, other = ""): void {
    this.previewed = this.over = false;
    this.said(text);
    this.other = other;
    this.explain();
  }

  /** The line under the fields: why nothing can be replaced, or what the count leaves out and how
   *  capital letters are read. */
  private explain(): void {
    const r = this.provider?.replace, text = this.input.value, why = this.replacing ? r?.refused() ?? null : null;
    const other = this.regex ? null : otherCase(text);
    const letters = other && (this.matchCase ? `“${short(text)}” does not find “${short(other)}”.` : `“${short(text)}” also finds “${short(other)}”.`);
    const note = !this.replacing ? "" : why ?? [this.other, r?.note?.(), letters].filter(Boolean).join(" ");
    if (this.noteEl.textContent !== note) this.noteEl.textContent = note;
    this.applyBtn.title = why ?? `Replace in every matching cell${this.area ? ` of ${this.scope!.text.replace(/^[SRC](?=election|ow|olumn)/, (c) => c.toLowerCase())}` : this.allSheets ? " of all sheets" : ""}. Undo takes it back in one step.`;
    this.ready();
  }

  get isOpen(): boolean { return !this.el.hidden; }

  focus(): void { this.input.focus(); }

  open({ provider, scope }: FindTarget, replace: boolean): void {
    // Going from match to match leaves one cell selected: the scope stays while the bar is open.
    const kept = this.isOpen && !scope && this.provider?.key === provider.key;
    this.el.hidden = false;
    this.showReplace(replace && !!provider.replace, provider);
    if (!kept) this.place({ provider, scope });
    this.input.focus();
    this.input.select();
    if (this.input.value) void this.refresh(!scope);
  }

  /** The selection changed while the bar is open: several cells are the new scope; one cell keeps
   *  the scope, which stays outlined; another table or sheet is searched from now on. */
  follow({ provider, scope }: FindTarget): void {
    if (!this.isOpen || this.working) return;
    if (this.provider?.key === provider.key) {
      if (!scope) { if (this.holds(provider.active())) this.fresh = false; return; }
      if (JSON.stringify(scope) === JSON.stringify(this.scope) && this.area) return;
    }
    this.place({ provider, scope });
    if (this.input.value) void this.refresh(false);
  }

  private place({ provider, scope }: FindTarget): void {
    if (this.provider?.key !== provider.key) this.wanted = "";
    this.provider = provider;
    // What was counted before was counted elsewhere.
    this.showChanges([], 0);
    this.scope = scope;
    this.fresh = !!scope;
    this.scopeBox.setOptions(...(scope ? [el("option", { value: "selection" }, scope.text)] : []), el("option", { value: "all" }, provider.everything));
    this.scopeBox.value = scope ? "selection" : "all";
    if (scope) { this.allSheets = false; this.allBtn.setAttribute("aria-pressed", "false"); }
    this.el.setAttribute("aria-label", `Find in ${provider.label}`);
    this.input.placeholder = provider.hint ?? "Find";
    this.wholeBtn.hidden = this.formulaBtn.hidden = this.wildBtn.hidden = this.regexBtn.hidden = !provider.sheetOptions;
    this.allBtn.hidden = !provider.nextSheet;
    this.showScope();
    this.showReplace(this.replacing && !!provider.replace);
    this.setCount("");
  }

  private showScope(): void {
    this.scopeRow.hidden = !this.scope;
    this.host.outline(this.area);
  }

  close(): void {
    if (this.el.hidden) return;
    this.el.hidden = true;
    this.seq++;
    this.showChanges([], 0);
    this.host.outline(null);
    this.host.closed();
  }

  private showReplace(on: boolean, provider = this.provider): void {
    const r = provider?.replace, show = on && !!r;
    this.provider = provider;
    this.replaceRow.hidden = !show;
    this.toggle.hidden = !r;
    this.toggle.setAttribute("aria-expanded", String(show));
    this.columnBox.hidden = !r?.columns;
    if (!show) this.showChanges([], 0);
    this.listColumns();
    this.explain();
  }

  /** The columns Replace all can work in: all of them, until a person chooses one. */
  private listColumns(): void {
    const r = this.provider?.replace;
    if (!r?.columns) { this.columnBox.setOptions(); return; }
    const cols = r.columns(), several = cols.length > 1 && !!r.every;
    this.columnBox.setOptions(...(several ? [el("option", { value: "" }, r.every!())] : []), ...cols.map((c) => el("option", { value: c }, c)));
    this.columnBox.value = cols.includes(this.wanted) ? this.wanted : several ? "" : cols[0] ?? "";
    this.columnBox.hidden = !cols.length;
  }

  /** Search once typing pauses. */
  private later(move = true): void {
    // What was typed in the search is still to be gone to, whatever is typed after it.
    this.goes = move || (this.goes && this.timer !== 0);
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => { this.timer = 0; void this.refresh(this.goes); }, 200);
  }

  /** The waiting search goes to its first match. */
  private goes = false;
  /** Run the search for the typed text now if it is still waiting for typing to pause; true when
   *  it went to a match. */
  private async flush(): Promise<boolean> {
    if (!this.timer) return false;
    window.clearTimeout(this.timer);
    this.timer = 0;
    await this.refresh(this.goes);
    return this.goes;
  }

  /** Count the matches and, with `move`, go to the first one from the current cell. `done`: what
   *  was just done, said before the count. */
  async refresh(move = true, done = ""): Promise<void> {
    const p = this.provider;
    if (!p) return;
    this.fail(null);
    const text = this.input.value;
    const mine = ++this.seq;
    if (!text) { this.setCount(done); return; }
    try {
      const a = this.from(false);
      const out = await p.find(text, this.matchCase, a.r, false, true);
      if (mine !== this.seq) return;
      const n = out.matches ?? 0, can = out.change ?? n;
      const where = this.replacing && this.column ? ` in ${this.column}` : "";
      this.setCount(`${done ? `${done}. ` : ""}${n === 0 ? "No matches" : `${formatCount(n)} ${n === 1 ? "match" : "matches"}`}${where}${can < n ? `, ${formatCount(can)} can change` : ""}`, out.other);
      if (!move) return;
      const hit = out.hits[0] ?? (await p.find(text, this.matchCase, 0, false, false)).hits[0];
      if (mine === this.seq && !hit && n > 0 && this.allSheets && p.nextSheet) { await this.nextSheet(false); return; }
      if (mine === this.seq && hit && n > 0) this.go(hit.row, hit.row === a.r && hit.columns.includes(a.c) ? a.c : hit.columns[0]);
    } catch (e) {
      if (mine === this.seq) this.fail((e as Error).message);
    }
  }

  /** The next (or previous) matching cell after the current one, wrapping around. */
  async step(backwards: boolean): Promise<void> {
    const p = this.provider;
    if (!p || !this.input.value) return;
    const text = this.input.value;
    const a = this.from(backwards);
    const pick = (hits: FindHit[], wrapped: boolean): { row: number; c: number } | null => {
      for (const h of hits) {
        const cols = backwards ? [...h.columns].reverse() : h.columns;
        for (const c of cols) {
          if (wrapped || h.row !== a.r || (backwards ? c < a.c : c > a.c)) return { row: h.row, c };
        }
      }
      return null;
    };
    try {
      let target = pick((await p.find(text, this.matchCase, a.r, backwards, false)).hits, false);
      if (!target && this.allSheets && p.nextSheet && await this.nextSheet(backwards)) return;
      if (!target) {
        const from = backwards ? Number.MAX_SAFE_INTEGER : 0;
        target = pick((await p.find(text, this.matchCase, from, backwards, false)).hits, true);
      }
      if (target) this.go(target.row, target.c);
      else this.setCount("No matches");
    } catch (e) {
      this.fail((e as Error).message);
    }
  }
}
