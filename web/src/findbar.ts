// U.17: the find bar (⌘F) anchored to the top right of the grid, with match count,
// previous / next and match case; ⌘H opens its replace row, which uses the table's
// preview-then-apply replacement with undo. The provider says where to look: a table view
// (searched on the server over every row) or, with S.04, a sheet.

import { el, sentence, toast } from "./ui";
import { icon, type IconName } from "./icons";
import { formatCount } from "./format";
import type { CellArea, FindHit, FindResult } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { areaText } from "./shell/rulespanel";

export interface FindProvider {
  label: string;
  /** What the whole of it is called in "Search in": "This sheet", "This table". */
  everything: string;
  /** What the empty box says it looks in. */
  hint?: string;
  /** Sheets offer whole-cell and in-formulas matching (S.04). */
  sheetOptions?: boolean;
  find(text: string, matchCase: boolean, from: number, backwards: boolean, count: boolean): Promise<FindResult>;
  active(): { r: number; c: number };
  go(row: number, column: number): void;
  columnName?(c: number): string;
  /** The last count stopped before the end: there are more than it says. */
  more?: boolean;
  /** All sheets (S.04): go to the first (or last) match of the next sheet that has one;
   *  false when no other sheet matches. */
  nextSheet?(backwards: boolean): Promise<boolean>;
  replace?: {
    /** The most cells one replacement can change. */
    most: number;
    /** Why Replace all cannot be used now, for `column`, and whether Replace can; null when both can. */
    refused?(column: string): { why: string; one: boolean } | null;
    /** Tables replace in one column; sheets in every matching cell (no column). */
    columns?(): string[];
    /** Offered beside the columns when there are several: replace in all of them (column ""). */
    every?(): string;
    /** The cells that would change, and what is left as it is, as a sentence. */
    preview(column: string, find: string, replacement: string): Promise<{ cells: number; left?: string }>;
    /** Replace what the last preview counted. The bar previews what its fields say right before. */
    apply(): Promise<string>;
    undo(): Promise<string>;
    /** Whether there is a replacement of this browser to take back. */
    undoable(): boolean;
    /** What a person has to know before replacing here. */
    note?(matchCase: boolean): string;
    /** Replace in the current match only. Answers why it was left as it is, when it was. */
    one?(find: string, replacement: string, matchCase: boolean): Promise<string | void>;
  };
}

const NOT_READ = /^this is not a regular expression: (.*)$/i;

/** The server's words for a pattern it cannot read, for a person. */
function explain(message: string): string {
  const why = NOT_READ.exec(message)?.[1];
  if (why === undefined) return sentence(message);
  if (/unclosed group/.test(why)) return "The pattern has an opening bracket without a closing one.";
  if (/unopened group/.test(why)) return "The pattern has a closing bracket without an opening one.";
  if (/unclosed character class/.test(why)) return "The pattern has a [ without its closing ].";
  if (/repetition operator/.test(why)) return "The pattern has *, + or ? with nothing before it to repeat.";
  if (/incomplete escape/.test(why)) return "The pattern ends with a backslash. Write \\\\ to find one.";
  return `The pattern cannot be read: ${why}.`;
}

export class FindBar {
  readonly el: HTMLElement;
  private input = el("input", { type: "search", class: "find-input", placeholder: "Find", "aria-label": "Find" }) as HTMLInputElement;
  private count = el("span", { class: "find-count", role: "status", "aria-live": "polite" });
  private error = el("p", { class: "find-error", role: "alert", id: "find-error", hidden: true });
  private noteEl = el("p", { class: "find-note", hidden: true });
  /** The cells that were selected when the bar opened, which it can be kept to. */
  private scope: CellArea | null = null;
  private scopeBox = selectBox({ "aria-label": "Search in" });
  private scopeRow = el("div", { class: "find-scope", hidden: true }, el("span", { "aria-hidden": "true" }, "Search in"), this.scopeBox);
  private caseBtn = this.option("Match case", "matchCase");
  private replaceRow = el("div", { class: "find-replace", hidden: true });
  private column = selectBox({ "aria-label": "Replace in column", title: "Replace all works in this text column" });
  private replacement = el("input", { type: "text", placeholder: "Replace with", "aria-label": "Replace with" }) as HTMLInputElement;
  private toggle = el("button", { class: "icon-btn find-toggle", type: "button", title: "Replace (⇧⌘H)", "aria-label": "Show replace", "aria-expanded": "false" }, icon("replace"));
  private oneBtn = el("button", { class: "btn", type: "button", title: "Replace in this cell and go to the next" }, "Replace");
  private previewBtn = el("button", { class: "btn", type: "button", title: "Count the cells that would change" }, "Preview");
  private applyBtn = el("button", { class: "btn btn-primary", type: "button", title: "Replace in every matching cell. Undo takes it back in one step." }, "Replace all");
  private undoBtn = el("button", { class: "btn btn-ghost", type: "button", hidden: true }, "Undo replace");
  private matchCase = false;
  private broken = false;
  private working = false;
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

  /** The cells to search and replace in; null for the whole sheet. */
  get area(): CellArea | null { return this.scopeBox.value === "selection" ? this.scope : null; }

  /** The text in the "Replace with" box. */
  get replacementText(): string {
    return this.replacement.value;
  }

  /** A way of searching that is on or off; `face` is an icon, or the characters it stands for. */
  private option(label: string, face: IconName | "*?" | ".*", title = label, on = false): HTMLButtonElement {
    const text = face === "*?" || face === ".*";
    return el("button", { class: `icon-btn find-case${text ? " find-pattern" : ""}`, type: "button", title, "aria-label": label, "aria-pressed": String(on) }, text ? face : icon(face));
  }

  constructor(private onClose: () => void) {
    const prev = el("button", { class: "icon-btn find-prev", type: "button", title: "Previous match (Shift+Enter)", "aria-label": "Previous match" }, icon("chevron"));
    const next = el("button", { class: "icon-btn", type: "button", title: "Next match (Enter)", "aria-label": "Next match" }, icon("chevron"));
    const close = el("button", { class: "icon-btn", type: "button", title: "Close (Esc)", "aria-label": "Close find" }, icon("x"));
    this.replaceRow.append(this.replacement, this.column, el("span", { class: "find-actions" }, this.undoBtn, this.oneBtn, this.previewBtn, this.applyBtn));
    this.el = el("div", { class: "find-bar", role: "search", "aria-label": "Find in table", hidden: true },
      el("div", { class: "find-main" }, this.toggle, this.input, this.count,
        el("span", { class: "find-options", role: "group", "aria-label": "How to search" }, this.caseBtn, this.wholeBtn, this.formulaBtn, this.wildBtn, this.regexBtn, this.allBtn), el("span", { class: "find-steps" }, prev, next, close)),
      this.scopeRow, this.error, this.replaceRow, this.noteEl);

    this.input.addEventListener("input", () => {
      this.fail(null);
      this.ready();
      window.clearTimeout(this.timer);
      this.timer = window.setTimeout(() => { this.timer = 0; void this.refresh(); }, 200);
    });
    this.input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); void this.step(e.shiftKey); }
    });
    this.replacement.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && this.provider?.replace?.one) { e.preventDefault(); void this.replaceOne(); }
    });
    this.el.addEventListener("keydown", (e) => {
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); this.close(); }
    });
    const flip = (button: HTMLButtonElement, turn: () => boolean) => button.addEventListener("click", () => { button.setAttribute("aria-pressed", String(turn())); void this.refresh(); });
    flip(this.caseBtn, () => { this.matchCase = !this.matchCase; this.explainReplace(); return this.matchCase; });
    flip(this.wholeBtn, () => (this.whole = !this.whole));
    flip(this.allBtn, () => {
      this.allSheets = !this.allSheets;
      if (this.allSheets) this.scopeBox.value = "all";
      this.explainReplace();
      return this.allSheets;
    });
    this.scopeBox.addEventListener("change", () => {
      if (this.area) { this.allSheets = false; this.allBtn.setAttribute("aria-pressed", "false"); }
      this.listColumns();
      this.explainReplace();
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
      void this.refresh();
    };
    this.wildBtn.addEventListener("click", pattern("wildcards"));
    this.regexBtn.addEventListener("click", pattern("regex"));
    prev.addEventListener("click", () => void this.step(true));
    next.addEventListener("click", () => void this.step(false));
    close.addEventListener("click", () => this.close());
    this.toggle.addEventListener("click", () => this.showReplace(this.replaceRow.hidden));
    // A count of a preview is about what the fields said then.
    for (const i of [this.column, this.replacement]) i.addEventListener("input", () => { this.explainReplace(); if (this.previewed) void this.refresh(); });
    this.oneBtn.addEventListener("click", () => void this.replaceOne());
    this.previewBtn.addEventListener("click", () => void this.work(async () => { await this.preview(); }));
    this.applyBtn.addEventListener("click", () => void this.work(async () => {
      // What the fields say now, whatever was counted before.
      const r = this.provider?.replace;
      if (!r || !await this.preview()) return;
      const said = await r.apply();
      toast(said, "success");
      await this.refresh();
    }));
    this.undoBtn.addEventListener("click", () => void this.work(async () => {
      const r = this.provider?.replace;
      if (!r) return;
      toast(sentence(await r.undo()), "success");
      await this.refresh();
    }));
    this.ready();
  }

  /** One replacement at a time; an error stands in the bar. */
  private async work(run: () => Promise<void>): Promise<void> {
    if (this.working) return;
    this.working = true;
    try { await run(); } catch (e) { this.fail((e as Error).message); }
    this.working = false;
    this.ready();
  }

  /** Count what would change with the fields as they are; false when nothing can. */
  private async preview(): Promise<boolean> {
    const r = this.provider?.replace;
    if (!r || !this.input.value || this.refusal()) return false;
    // The search for what was just typed runs first; its count must not then replace
    // the preview's (CI: "2 matches" arrived after "2 cells will change").
    await this.flush();
    if (this.broken) return false;
    this.fail(null);
    const mine = ++this.seq, column = r.columns ? this.column.value : "";
    const { cells: n, left = "" } = await r.preview(column, this.input.value, this.replacement.value);
    if (mine !== this.seq) return false;
    this.previewed = true;
    // Several columns: a row counts once towards the limit, and only the server knows how many there are.
    this.over = n > r.most && (!r.columns || !!column);
    this.left = left;
    this.explainReplace();
    const where = [column, this.area ? areaText(this.area) : ""].filter(Boolean);
    this.count.textContent = n === 0 ? "No cell to replace" : `${this.provider?.more ? "More than " : ""}${formatCount(n)} ${n === 1 ? "cell" : "cells"} ${this.over ? n === 1 ? "matches" : "match" : "will change"}${where.length ? ` in ${where.join(", ")}` : ""}`;
    this.count.title = this.count.textContent;
    if (this.over) this.fail(`${formatCount(n)} cells match, and at most ${formatCount(r.most)} can be replaced at once. Find a longer text that fewer cells have${r.one ? ", or use Replace for one match at a time" : ""}.`);
    return n > 0 && !this.over;
  }

  private replaceOne(): Promise<void> {
    return this.work(async () => {
      const r = this.provider?.replace;
      if (!r?.one || !this.input.value) return;
      await this.flush();
      if (this.broken) return;
      // The cell that is replaced is one that is searched: another is gone to first.
      const a = this.area, at = this.provider!.active();
      if (a && !(at.r >= a.row && at.r < a.row + a.rows && at.c >= a.column && at.c < a.column + a.columns)) { await this.step(false); return; }
      const kept = await r.one(this.input.value, this.replacement.value, this.matchCase);
      await this.step(false);
      // A match that was left as it is still counts, and the next one is gone to already.
      if (kept) this.fail(kept); else await this.refresh();
    });
  }

  /** Say what is wrong on its own line. With a pattern that cannot be read, nothing can be
   *  searched or replaced until it changes. */
  private fail(message: string | null): void {
    this.error.textContent = message === null ? "" : explain(message);
    this.error.hidden = message === null;
    this.broken = message !== null && NOT_READ.test(message);
    if (this.broken) { this.input.setAttribute("aria-invalid", "true"); this.input.setAttribute("aria-describedby", this.error.id); this.setCount(""); }
    else { this.input.removeAttribute("aria-invalid"); this.input.removeAttribute("aria-describedby"); }
    this.ready();
  }

  /** The buttons that have something to work on. */
  private ready(): void {
    const off = !this.input.value || this.broken, why = this.refusal();
    this.oneBtn.disabled = off || why?.one === false;
    this.previewBtn.disabled = off || !!why;
    this.applyBtn.disabled = off || !!why || this.over;
    // Offered once the bar can act on it: a press while it works would be lost.
    this.undoBtn.hidden = this.working || !this.provider?.replace?.undoable();
  }

  /** Why Replace all cannot be used with the fields as they are, or null. */
  private refusal(): { why: string; one: boolean } | null { return this.replaceRow.hidden ? null : this.provider?.replace?.refused?.(this.column.value) ?? null; }

  private previewed = false;
  /** The preview counted more cells than can be replaced at once. */
  private over = false;
  /** What the preview said is left as it is. */
  private left = "";
  private setCount(text: string): void {
    this.previewed = this.over = false;
    this.count.textContent = this.count.title = text;
    if (this.left) { this.left = ""; this.explainReplace(); }
  }

  private explainReplace(): void {
    const why = this.refusal()?.why;
    const note = this.replaceRow.hidden ? "" : why ?? [this.left, this.provider?.replace?.note?.(this.matchCase)].filter(Boolean).join(" ");
    this.noteEl.textContent = note;
    this.noteEl.hidden = !note;
    this.previewBtn.title = why ?? "Count the cells that would change";
    this.applyBtn.title = why ?? `Replace in every matching cell${this.area ? ` of ${areaText(this.area)}` : this.allSheets ? " of all sheets" : ""}. Undo takes it back in one step.`;
    this.ready();
  }

  get isOpen(): boolean { return !this.el.hidden; }

  /** `selected`: the cells selected now, when they are several. */
  open(provider: FindProvider, replace: boolean, selected: CellArea | null = null): void {
    // Going from match to match leaves one cell selected: the scope stays while the bar is open.
    const kept = !this.el.hidden && !selected && this.provider?.label === provider.label;
    this.provider = provider;
    if (!kept) {
      // What was counted before was counted elsewhere.
      this.setCount("");
      this.scope = selected;
      this.scopeBox.setOptions(...(this.scope ? [el("option", { value: "selection" }, `Selection (${areaText(this.scope)})`)] : []), el("option", { value: "all" }, provider.everything));
      this.scopeBox.value = this.scope ? "selection" : "all";
      this.scopeRow.hidden = !this.scope;
      if (this.scope) { this.allSheets = false; this.allBtn.setAttribute("aria-pressed", "false"); }
    }
    this.el.setAttribute("aria-label", `Find in ${provider.label}`);
    this.input.placeholder = provider.hint ?? "Find";
    this.el.hidden = false;
    this.wholeBtn.hidden = this.formulaBtn.hidden = this.wildBtn.hidden = this.regexBtn.hidden = !provider.sheetOptions;
    this.allBtn.hidden = !provider.nextSheet;
    this.showReplace(replace && !!provider.replace);
    this.input.focus();
    this.input.select();
    if (this.input.value) void this.refresh();
  }

  close(): void {
    if (this.el.hidden) return;
    this.el.hidden = true;
    this.seq++;
    this.onClose();
  }

  private showReplace(on: boolean): void {
    const r = this.provider?.replace;
    const show = on && !!r;
    this.replaceRow.hidden = !show;
    this.toggle.hidden = !r;
    this.toggle.setAttribute("aria-expanded", String(show));
    this.column.hidden = !r?.columns;
    this.oneBtn.hidden = !r?.one;
    this.listColumns(true);
    this.explainReplace();
  }

  /** The columns Replace all can work in. The current cell's is chosen when the row opens. */
  private listColumns(opening = false): void {
    const r = this.provider?.replace;
    if (this.replaceRow.hidden || !r?.columns) return;
    const cols = r.columns(), before = this.column.value, here = this.provider!.columnName?.(this.provider!.active().c);
    const several = cols.length > 1 && !!r.every;
    this.column.setOptions(...(several ? [el("option", { value: "" }, r.every!())] : []), ...cols.map((c) => el("option", { value: c }, c)));
    // Selected columns are all meant; otherwise the one of the current cell, or the first.
    this.column.value = several && this.area ? "" : (opening ? [here, before] : [before, here]).find((c) => c && cols.includes(c)) ?? cols[0] ?? "";
    this.column.hidden = !cols.length;
  }

  /** Run the search for the typed text now if it is still waiting for typing to pause. */
  private async flush(): Promise<void> {
    if (!this.timer) return;
    window.clearTimeout(this.timer);
    this.timer = 0;
    await this.refresh();
  }

  /** Count the matches and move to the first one from the current cell. */
  async refresh(): Promise<void> {
    const p = this.provider;
    if (!p) return;
    this.fail(null);
    const text = this.input.value;
    const mine = ++this.seq;
    if (!text) { this.setCount(""); return; }
    try {
      const a = p.active();
      const out = await p.find(text, this.matchCase, a.r, false, true);
      if (mine !== this.seq) return;
      const n = out.matches ?? 0;
      this.setCount(n === 0 ? "No matches" : `${p.more ? "More than " : ""}${formatCount(n)} ${n === 1 ? "match" : "matches"}`);
      const hit = out.hits[0] ?? (await p.find(text, this.matchCase, 0, false, false)).hits[0];
      if (mine === this.seq && !hit && n > 0 && this.allSheets && p.nextSheet) { await p.nextSheet(false); return; }
      if (mine === this.seq && hit && n > 0) {
        const c = hit.row === a.r && hit.columns.includes(a.c) ? a.c : hit.columns[0];
        p.go(hit.row, c);
      }
    } catch (e) {
      if (mine === this.seq) this.fail((e as Error).message);
    }
  }

  /** The next (or previous) matching cell after the current one, wrapping around. */
  async step(backwards: boolean): Promise<void> {
    const p = this.provider;
    if (!p || !this.input.value) return;
    const text = this.input.value;
    const a = p.active();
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
      if (!target && this.allSheets && p.nextSheet && await p.nextSheet(backwards)) return;
      if (!target) {
        const from = backwards ? Number.MAX_SAFE_INTEGER : 0;
        target = pick((await p.find(text, this.matchCase, from, backwards, false)).hits, true);
      }
      if (target) p.go(target.row, target.c);
      else this.setCount("No matches");
    } catch (e) {
      this.fail((e as Error).message);
    }
  }
}
