// Possible mistakes in the open sheet: which cells have one, the button beside the active cell,
// its card with what is wrong and what to do about it, and the panel that lists them all.
import type { Rpc } from "./api";
import { MAX_SHEET_ROWS } from "./cache";
import { columnLetter, formatCount } from "./format";
import { errorWords } from "./formulawords";
import { icon } from "./icons";
import type { CellArea, CheckKind, SheetCheck, SheetInfo } from "./protocol";
import type { RightPanel } from "./shell/rightpanel";
import { store, stored, unstore } from "./storage";
import { el } from "./ui";

const ID = "checks";
/** Ignored mistakes kept for one workbook; the oldest go first. */
const MAX_IGNORED = 500;

const TITLES: Record<CheckKind, string> = {
  error: "The formula gives an error",
  number_as_text: "Number stored as text",
  differs: "Differs from the formulas around it",
  leaves_out: "Leaves out numbers next to its range",
};

export interface ChecksHost {
  rpc: Rpc;
  right: RightPanel;
  workbook: string;
  sheet(): SheetInfo | null;
  at(): { r: number; c: number };
  box(r: number, c: number): { left: number; top: number; right: number; bottom: number } | null;
  canEdit(): boolean;
  go(sheet: number, area: CellArea): Promise<void>;
  write(r: number, c: number, value: string): Promise<boolean>;
  evaluate(): void;
  trace(): void;
  repaint(): void;
  focus(): void;
}

export class FormulaChecks {
  /** The button beside the active cell, and its card. */
  readonly button = el("button", { class: "cell-check", type: "button", hidden: true, "aria-haspopup": "dialog", onclick: () => this.open() }, icon("warning", 14));
  readonly card = el("div", { class: "cell-card", role: "dialog", "aria-label": "Possible mistake", hidden: true });
  private found = new Map<string, SheetCheck>();
  private all: SheetCheck[] = [];
  private more = false;
  private seq = 0;
  private timer = 0;
  private body: HTMLElement | null = null;
  private ignored: string[];
  private on = stored("alephgrid-checks") !== "off";

  constructor(private host: ChecksHost) {
    try { const v: unknown = JSON.parse(stored(this.key) ?? "[]"); this.ignored = Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []; }
    catch { this.ignored = []; }
    this.card.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); this.closeCard(true); } });
  }

  private get key(): string { return `alephgrid-checks-ignored-${this.host.workbook}`; }
  get marking(): boolean { return this.on; }

  /** Mark cells, or stop doing so. */
  toggle(): void {
    this.on = !this.on;
    store("alephgrid-checks", this.on ? "on" : "off");
    if (this.on) this.soon(0); else this.clear();
  }

  /** What may be wrong with a cell, in a few words. */
  title(r: number, c: number): string | undefined {
    const found = this.on ? this.found.get(`${r}:${c}`) : undefined;
    return found && TITLES[found.kind];
  }

  clear(): void { this.seq++; clearTimeout(this.timer); this.found.clear(); this.all = []; this.closeCard(); this.button.hidden = true; this.host.repaint(); }

  /** Look again shortly: one look for many changes. */
  soon(ms = 400): void { clearTimeout(this.timer); this.timer = window.setTimeout(() => void this.load(), ms); }

  private async load(): Promise<void> {
    const sheet = this.host.sheet(), mine = ++this.seq;
    if (!sheet || (!this.on && !this.body)) { this.found.clear(); this.all = []; this.moved(); this.list(); return; }
    try {
      const { checks, more } = await this.host.rpc.call("sheet_checks", { sheet: sheet.index, area: { row: 0, column: 0, rows: MAX_SHEET_ROWS, columns: 16384 } });
      if (mine !== this.seq) return;
      this.all = checks;
      this.more = more;
      this.sort();
    } catch { /* the marks stay as they were */ }
  }

  /** Leave out what is ignored, and show the rest. */
  private sort(): void {
    const gone = new Set(this.ignored);
    this.found = new Map(this.all.filter((x) => !gone.has(this.name(x))).map((x) => [`${x.row}:${x.column}`, x]));
    this.host.repaint();
    this.moved();
    this.list();
  }

  /** A mistake is ignored in its cell for as long as the cell holds the same. */
  private name(x: SheetCheck): string { return `${this.host.sheet()?.id}:${x.row}:${x.column}:${x.kind}:${x.input.slice(0, 200)}`; }

  private ignore(x: SheetCheck): void {
    this.ignored = [...this.ignored, this.name(x)].slice(-MAX_IGNORED);
    store(this.key, JSON.stringify(this.ignored));
    this.sort();
    this.host.focus();
  }

  /** The active cell is another one, or it stands elsewhere. */
  moved(): void {
    this.closeCard();
    this.place();
  }

  place(): void {
    const { r, c } = this.host.at(), box = this.on && this.found.has(`${r}:${c}`) ? this.host.box(r, c) : null;
    this.button.hidden = !box;
    if (!box) { this.card.hidden = true; return; }
    const title = this.title(r, c)!;
    this.button.title = title;
    this.button.setAttribute("aria-label", `${columnLetter(c)}${r + 1}: ${title}`);
    // At the cell's left, where its mark is; at its right beside the row numbers.
    const left = box.left - 26 >= (this.button.parentElement?.getBoundingClientRect().left ?? 0) + 48;
    this.button.style.left = `${left ? box.left - 26 : box.right + 2}px`;
    this.button.style.top = `${box.top + Math.max(0, (box.bottom - box.top - 24) / 2)}px`;
    if (!this.card.hidden) this.placeCard(box);
  }

  private placeCard(box: { left: number; right: number; bottom: number; top: number }): void {
    const { offsetWidth: w, offsetHeight: h } = this.card;
    this.card.style.left = `${Math.max(8, Math.min(box.left, innerWidth - w - 8))}px`;
    this.card.style.top = `${box.bottom + 6 + h > innerHeight - 40 ? Math.max(8, box.top - h - 6) : box.bottom + 6}px`;
  }

  closeCard(focus = false): void {
    if (this.card.hidden) return;
    this.card.hidden = true;
    if (focus) this.host.focus();
  }

  /** The card of the active cell; the list when nothing is wrong with it. */
  open(): void {
    const { r, c } = this.host.at(), x = this.found.get(`${r}:${c}`), box = this.host.box(r, c);
    if (!x || !box) { this.openList(); return; }
    if (!this.card.hidden) { this.closeCard(true); return; }
    const act = (label: string, run: () => void, primary = false) => el("button", { class: `btn btn-small${primary ? " btn-primary" : ""}`, type: "button", onclick: run }, label);
    const fix = x.fix !== undefined && this.host.canEdit() ? x.fix : null;
    this.card.replaceChildren(
      el("button", { class: "icon-btn cell-card-close", type: "button", title: "Close (Esc)", "aria-label": "Close", onclick: () => this.closeCard(true) }, icon("x")),
      el("h3", {}, TITLES[x.kind]),
      el("p", { class: "cell-check-words" }, this.words(x)),
      ...(fix !== null && x.kind !== "number_as_text" ? [el("p", { class: "cell-check-fix" }, fix)] : []),
      el("div", { class: "cell-card-actions" },
        ...(fix !== null ? [act(x.kind === "number_as_text" ? "Make it a number" : "Use this formula", () => void this.fix(x, fix), true)] : []),
        act("Ignore", () => this.ignore(x))),
      ...(x.input.startsWith("=") ? [el("div", { class: "cell-card-more" },
        el("button", { class: "link-btn", type: "button", onclick: () => { this.closeCard(); this.host.evaluate(); } }, "Evaluate formula"),
        el("button", { class: "link-btn", type: "button", onclick: () => { this.closeCard(); this.host.trace(); } }, "Trace cells"))] : []));
    // Which error it is, in words, comes with the cell.
    if (x.kind === "error") {
      const words = this.card.querySelector<HTMLElement>(".cell-check-words")!, sheet = this.host.sheet();
      words.textContent = "Evaluate the formula to see which part fails, or trace the cells it reads.";
      if (sheet) void this.host.rpc.call("sheet_cell_detail", { sheet: sheet.index, row: r, column: c }).then((d) => {
        if (d.error && words.isConnected) { words.textContent = errorWords(d.error.code, d.error.message); const at = this.host.box(r, c); if (at && !this.card.hidden) this.placeCard(at); }
      }).catch(() => { /* the general words stay */ });
    }
    this.card.hidden = false;
    this.placeCard(box);
    this.card.querySelector<HTMLElement>(".cell-card-actions button")?.focus();
  }

  private words(x: SheetCheck): string {
    switch (x.kind) {
      case "error": return "";
      case "number_as_text": return "Sums and other formulas leave it out.";
      case "differs": return "The cells on both sides hold the same formula, and this one holds another. The same formula here would be:";
      default: return "The cells next to the range it reads hold numbers too. With them it would be:";
    }
  }

  private async fix(x: SheetCheck, value: string): Promise<void> {
    this.closeCard();
    await this.host.write(x.row, x.column, value);
    this.host.focus();
  }

  /** The panel with every possible mistake of the open sheet. */
  openList(): void {
    const { right } = this.host;
    if (right.openId !== ID) {
      right.open(ID, { title: "Possible mistakes", onClose: (replaced) => { this.body = null; if (!this.on) this.clear(); if (!replaced) this.host.focus(); } }, (body) => {
        this.body = el("div", { class: "side-form" });
        body.append(this.body);
      });
    }
    this.list();
    this.soon(0);
  }

  private list(): void {
    const body = this.body, sheet = this.host.sheet();
    if (!body) return;
    if (!sheet) { body.replaceChildren(el("p", { class: "side-note" }, "Open a sheet first.")); return; }
    const list = [...this.found.values()], hidden = this.all.length - list.length;
    body.replaceChildren(
      el("p", { class: "side-note", role: "status" }, list.length ? `${this.more ? "The first " : ""}${formatCount(list.length)} in ${sheet.name}. A hollow corner at the top left marks each cell.` : `Nothing found in ${sheet.name}.`),
      ...(list.length ? [el("ul", { class: "side-rules" }, ...list.slice(0, 300).map((x) => el("li", {},
        el("button", { class: "side-rule", type: "button", title: "Go to this cell", onclick: () => void this.host.go(sheet.index, { row: x.row, column: x.column, rows: 1, columns: 1 }) },
          el("strong", {}, `${columnLetter(x.column)}${x.row + 1} · ${TITLES[x.kind]}`), el("span", { class: x.input.startsWith("=") ? "mono-line" : "" }, x.input.slice(0, 200))),
        el("button", { class: "btn btn-small", type: "button", "aria-label": `Ignore ${columnLetter(x.column)}${x.row + 1}`, onclick: () => this.ignore(x) }, "Ignore"))))] : []),
      ...(list.length > 300 ? [el("p", { class: "side-note" }, `${formatCount(list.length - 300)} more are marked in the sheet.`)] : []),
      ...(hidden > 0 ? [el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn", type: "button", onclick: () => { this.ignored = []; unstore(this.key); this.sort(); } }, `Show ${formatCount(hidden)} ignored`))] : []),
      el("p", { class: "side-note" }, "A cell you ignore stays ignored on this computer until it changes."));
  }
}
