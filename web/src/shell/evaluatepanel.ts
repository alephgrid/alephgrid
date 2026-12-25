// The Evaluate formula panel: goes through a formula part by part, in the order it is worked
// out, and shows what each part gives. Worked out on the server, on a copy.
import type { Rpc } from "../api";
import { columnLetter, formatCount } from "../format";
import type { FormulaSteps, SheetInfo } from "../protocol";
import { el } from "../ui";
import { section } from "./chartpanel";
import type { RightPanel } from "./rightpanel";

const ID = "evaluate";

export interface EvaluatePanelHost {
  rpc: Rpc;
  right: RightPanel;
  here(): { sheet: SheetInfo; row: number; column: number } | null;
  sheets(): SheetInfo[];
  focus(): void;
}

/** A formula with the parts before `at` written as their values, in pieces: the part `at` is
 *  the one to mark. */
export function shownFormula({ formula, steps }: FormulaSteps, at: number): { before: string; part: string; after: string } {
  const chars = [...formula], done = steps.slice(0, at);
  // Of the parts already worked out, those that are not inside another one.
  const outer = done.filter((x) => !done.some((y) => y !== x && y.start <= x.start && y.end >= x.end && (y.end - y.start > x.end - x.start || done.indexOf(y) > done.indexOf(x)))).sort((a, b) => a.start - b.start);
  const text = (from: number, to: number) => {
    let out = "", i = from;
    for (const x of outer) {
      if (x.start < from || x.end > to) continue;
      out += chars.slice(i, x.start).join("") + x.value;
      i = x.end;
    }
    return out + chars.slice(i, to).join("");
  };
  const now = steps[at];
  return { before: text(0, now.start), part: text(now.start, now.end), after: text(now.end, chars.length) };
}

/** A plain number of five digits or more (four may be a year) reads with its thousands apart, as the other steps do. */
const grouped = (value: string) => (/^-?\d{5,15}(\.\d+)?$/.test(value) ? value.replace(/^(-?)(\d+)/, (_, sign: string, whole: string) => sign + formatCount(Number(whole))) : value);

export class EvaluatePanel {
  private body: HTMLElement | null = null;
  private at: { sheetId: number; row: number; column: number } | null = null;
  private steps: FormulaSteps | null = null;
  private step = 0;
  private seq = 0;

  constructor(private host: EvaluatePanelHost) {}

  /** Evaluate the formula of the active cell; the panel opens when it is not. */
  open(): void {
    const here = this.host.here();
    if (!here) return;
    this.at = { sheetId: here.sheet.id, row: here.row, column: here.column };
    this.step = 0;
    const { right } = this.host;
    if (right.openId !== ID) {
      right.open(ID, { title: "Evaluate formula", onClose: (replaced) => { this.body = null; this.at = null; this.seq++; if (!replaced) this.host.focus(); } }, (body) => {
        this.body = el("div", { class: "side-form" });
        body.append(this.body);
      });
    }
    void this.load(true);
  }

  /** The sheet changed: work it out again, at the same step when it is still there. */
  refresh(): void { if (this.body && this.at) void this.load(); }

  private async load(focus = false): Promise<void> {
    const at = this.at, body = this.body, mine = ++this.seq;
    const sheet = this.host.sheets().find((s) => s.id === at?.sheetId);
    if (!at || !body) return;
    const again = () => el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn", type: "button", onclick: () => this.open() }, "Evaluate the active cell"));
    if (!sheet) { body.replaceChildren(el("p", { class: "side-note" }, "The sheet of this cell is gone."), again()); return; }
    try {
      const steps = await this.host.rpc.call("sheet_formula_steps", { sheet: sheet.index, row: at.row, column: at.column });
      if (mine !== this.seq) return;
      this.steps = steps;
      this.step = Math.min(this.step, steps.steps.length - 1);
      this.draw(focus ? "next" : undefined);
    } catch (e) {
      if (mine === this.seq) body.replaceChildren(el("p", { class: "side-note", role: "alert" }, `${columnLetter(at.column)}${at.row + 1}: ${(e as Error).message}.`), again());
    }
  }

  private draw(focus?: "next" | "back"): void {
    const { body, at, steps } = this;
    if (!body || !at || !steps) return;
    const n = steps.steps.length, now = steps.steps[this.step], f = shownFormula(steps, this.step), last = this.step === n - 1;
    const go = (to: number, focus: "next" | "back") => { this.step = Math.max(0, Math.min(n - 1, to)); this.draw(focus); };
    const chars = [...steps.formula];
    const back = el("button", { class: "btn", type: "button", disabled: this.step === 0, onclick: () => go(this.step - 1, "back") }, "Back");
    const next = el("button", { class: "btn btn-primary", type: "button", onclick: () => go(last ? 0 : this.step + 1, "next") }, last ? "Start again" : "Next");
    const name = `${columnLetter(at.column)}${at.row + 1}`;
    body.replaceChildren(
      section(name,
        el("code", { class: "side-formula" }, f.before, el("mark", { class: "formula-part" }, f.part), f.after),
        el("p", { class: `formula-gives${now.error ? " formula-gives-error" : ""}`, role: "status" }, el("span", {}, last ? "Result" : `Step ${this.step + 1} of ${n}`), el("b", {}, grouped(now.value) || "empty")),
        el("div", { class: "side-actions side-actions-start" }, back, next)),
      section("All steps", el("ol", { class: "side-rules side-picks side-steps" }, ...steps.steps.map((x, i) => el("li", {},
        el("button", { class: "side-rule", type: "button", "aria-current": i === this.step ? "step" : false, onclick: () => go(i, "next") },
          el("strong", { class: "mono-line" }, chars.slice(x.start, x.end).join("")), el("span", {}, grouped(x.value) || "empty")))))),
      ...(steps.note ? [el("p", { class: "side-note" }, steps.note)] : []),
      el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn", type: "button", onclick: () => this.open() }, "Evaluate the active cell")));
    if (focus) (focus === "back" && !back.disabled ? back : next).focus();
  }
}
