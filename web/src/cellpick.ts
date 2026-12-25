// Pick cells on the sheet for a field of a dialog: the dialog steps aside, a bar at the top says
// which field asks and what is picked, and the dialog comes back with the answer. The pointer and
// the arrow keys pick, as for a reference in a formula; the selection of the sheet stays.
import type { Cell, Range } from "./grid";
import { rangeAddress } from "./references";
import { el } from "./ui";

export interface PickSheet {
  /** The element that holds the grid: all else rests while cells are picked. */
  wrap: HTMLElement;
  /** Outline the cells picked so far; null takes the outline away. */
  mark(range: Range | null): void;
  /** The shown cell next to `cell`; the same one at the edge of the sheet. */
  next(cell: Cell, dr: number, dc: number): Cell;
  show(cell: Cell): void;
}

const ARROWS: Record<string, [number, number]> = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] };
const between = (a: Cell, b: Cell): Range => ({ r0: Math.min(a.r, b.r), r1: Math.max(a.r, b.r), c0: Math.min(a.c, b.c), c1: Math.max(a.c, b.c) });

export class CellPick {
  /** Takes what the pointer picks, while a field asks. */
  private took: ((range: Range) => void) | null = null;

  constructor(private sheet: PickSheet) {}

  /** The grid's pointer: true when the cells go to a field that asks. */
  point(range: Range, phase: "start" | "move" | "end"): boolean {
    if (!this.took) return false;
    if (phase !== "end") this.took(range);
    return true;
  }

  /** Ask for cells for the field `label`, from `start` on. `one`: a single cell. */
  ask(label: string, start: Range, one = false): Promise<Range | null> {
    if (this.took) return Promise.resolve(null);
    const { sheet } = this;
    return new Promise((resolve) => {
      let anchor: Cell = { r: start.r0, c: start.c0 }, to: Cell = one ? anchor : { r: start.r1, c: start.c1 };
      const says = el("output", { class: "pick-cells", "aria-live": "polite" });
      const use = el("button", { class: "btn btn-primary", type: "button", onclick: () => end(true) }, one ? "Use this cell" : "Use these cells");
      const bar = el("div", { class: "pick-bar", role: "dialog", "aria-label": `Pick cells for ${label}` },
        el("span", { class: "pick-label" }, label), says,
        el("span", { class: "pick-hint" }, one ? "Click a cell, or use the arrow keys." : "Drag over cells, or use the arrow keys with Shift."),
        el("button", { class: "btn", type: "button", onclick: () => end(false) }, "Back"), use);
      const show = () => { const r = between(anchor, to); says.textContent = rangeAddress(r); sheet.mark(r); };
      this.took = (r) => {
        anchor = { r: r.r0, c: r.c0 };
        to = one ? anchor : { r: r.r1, c: r.c1 };
        show();
      };
      bar.addEventListener("keydown", (e) => {
        // The page and the dialog that waits do not hear these keys.
        e.stopPropagation();
        const step = ARROWS[e.key];
        if (step) {
          e.preventDefault();
          to = sheet.next(to, ...step);
          if (!e.shiftKey || one) anchor = to;
          sheet.show(to);
          show();
        } else if (e.key === "Escape") { e.preventDefault(); end(false); }
        else if (e.key === "Tab") {
          e.preventDefault();
          const all = [...bar.querySelectorAll("button")];
          all[(all.indexOf(document.activeElement as HTMLButtonElement) + 1) % all.length].focus();
        }
      });
      // Everything beside the grid rests: another sheet or a menu would leave the field behind.
      const away = [...document.querySelectorAll<HTMLElement>(".backdrop")], resting: HTMLElement[] = [];
      for (let at: HTMLElement | null = sheet.wrap; at && at !== document.body; at = at.parentElement)
        for (const x of at.parentElement?.children ?? []) if (x !== at && x instanceof HTMLElement && !x.inert) { x.inert = true; resting.push(x); }
      for (const b of away) b.classList.add("pick-away");
      const back = () => { if (!bar.contains(document.activeElement)) use.focus({ preventScroll: true }); };
      const no = (e: Event) => { e.preventDefault(); e.stopPropagation(); };
      sheet.wrap.addEventListener("focusin", back);
      sheet.wrap.addEventListener("contextmenu", no, true);
      sheet.wrap.classList.add("picking-cells");
      const end = (keep: boolean) => {
        this.took = null;
        bar.remove();
        sheet.wrap.removeEventListener("focusin", back);
        sheet.wrap.removeEventListener("contextmenu", no, true);
        sheet.wrap.classList.remove("picking-cells");
        for (const x of resting) x.inert = false;
        for (const b of away) b.classList.remove("pick-away");
        sheet.mark(null);
        resolve(keep ? between(anchor, to) : null);
      };
      document.body.append(bar);
      sheet.show(to);
      show();
      use.focus({ preventScroll: true });
    });
  }
}
