// The strips left of the row numbers and above the column letters that show groups of rows and
// columns: a line beside each group, and a button on the line after it that folds it. The
// buttons are ordinary ones, so the keyboard and a screen reader reach them.
import { icon } from "./icons";
import type { LineGroup, SheetOutline } from "./protocol";
import { el } from "./ui";

export type LineAxis = "rows" | "columns";

export interface OutlineHost {
  /** Where lines are on the screen, from the grid's corner; null when none of them shows. */
  span(axis: LineAxis, start: number, count: number): { from: number; to: number } | null;
  /** Size of the column letters' row and of the row numbers' column. */
  origin(): { x: number; y: number };
  fold(axis: LineAxis, group: LineGroup, collapsed: boolean): void;
  level(axis: LineAxis, level: number): void;
  name(axis: LineAxis, line: number): string;
}

/** Width of one level: a lane 24 px wide, so that each button is a target of that size. */
const STEP = 24;

/** How many groups hold each group, itself included. */
export function levels(groups: LineGroup[]): number[] {
  return groups.map((g) => groups.filter((o) => o.start <= g.start && o.start + o.count >= g.start + g.count).length);
}

/** The innermost group that holds a line, or that has its button on it. */
export function groupAt(groups: LineGroup[], line: number): LineGroup | null {
  const size = (list: LineGroup[]) => list.reduce<LineGroup | null>((best, g) => (!best || g.count < best.count ? g : best), null);
  return size(groups.filter((g) => line >= g.start && line < g.start + g.count)) ?? size(groups.filter((g) => line === g.start + g.count));
}

export class OutlineStrips {
  readonly rows = el("div", { class: "outline outline-rows", role: "group", "aria-label": "Row groups", hidden: true });
  readonly columns = el("div", { class: "outline outline-columns", role: "group", "aria-label": "Column groups", hidden: true });
  private outline: SheetOutline = { rows: [], columns: [] };
  private items: { axis: LineAxis; group: LineGroup; line: HTMLElement; button: HTMLButtonElement }[] = [];

  constructor(private wrap: HTMLElement, private host: OutlineHost) {}

  get(axis: LineAxis): LineGroup[] { return this.outline[axis]; }

  set(outline: SheetOutline): void {
    if (JSON.stringify(outline) === JSON.stringify(this.outline)) return;
    const focused = this.items.find((x) => x.button === document.activeElement);
    this.outline = outline;
    this.items = [];
    for (const axis of ["rows", "columns"] as const) {
      const strip = this[axis], groups = outline[axis], level = levels(groups), depth = Math.max(0, ...level);
      strip.hidden = !depth;
      const size = depth ? (depth + 1) * STEP : 0;
      this.wrap.style.setProperty(axis === "rows" ? "--outline-w" : "--outline-h", `${size}px`);
      const what = axis === "rows" ? "rows" : "columns";
      const heads = depth ? Array.from({ length: depth + 1 }, (_, i) => el("button", { class: "outline-level", type: "button", title: i === depth ? `Show all ${what}` : `Show ${what} to level ${i + 1}`,
        "aria-label": `Level ${i + 1}: show ${i === depth ? `all ${what}` : `${what} to this level`}`, style: axis === "rows" ? `left:${i * STEP}px` : `top:${i * STEP}px`, onclick: () => this.host.level(axis, i + 1) }, String(i + 1))) : [];
      const body = el("div", { class: "outline-body" });
      groups.forEach((group, i) => {
        const at = `${(level[i] - 1) * STEP}px`;
        const line = el("span", { class: "outline-line", "aria-hidden": "true", style: axis === "rows" ? `left:${at}` : `top:${at}` });
        const names = `${what} ${this.host.name(axis, group.start)} to ${this.host.name(axis, group.start + group.count - 1)}`;
        const button = el("button", { class: "outline-fold", type: "button", "aria-expanded": String(!group.collapsed), "aria-label": `${group.collapsed ? "Show" : "Fold"} ${names}`, title: `${group.collapsed ? "Show" : "Fold"} ${names}`,
          style: axis === "rows" ? `left:${at}` : `top:${at}`, onclick: () => this.host.fold(axis, group, !group.collapsed) }, icon(group.collapsed ? "plus" : "minus", 12));
        body.append(line, button);
        this.items.push({ axis, group, line, button });
      });
      strip.replaceChildren(body, ...heads);
    }
    this.place();
    // A fold redraws its button; whoever pressed it stays on it.
    if (focused) this.items.find((x) => x.axis === focused.axis && x.group.start === focused.group.start && x.group.count === focused.group.count)?.button.focus();
  }

  /** Follow the grid, after it drew. */
  place(): void {
    if (!this.items.length) return;
    const { x, y } = this.host.origin();
    this.rows.style.setProperty("--outline-from", `${y}px`);
    this.columns.style.setProperty("--outline-from", `${x}px`);
    for (const { axis, group, line, button } of this.items) {
      const from = axis === "rows" ? y : x;
      const span = group.collapsed ? null : this.host.span(axis, group.start, group.count);
      const next = this.host.span(axis, group.start + group.count, 1);
      line.hidden = !span;
      if (span) {
        // The bracket ends at its own button, whose box is 16 px.
        const size = `${Math.max(0, (next ? (next.from + next.to) / 2 - 8 : span.to) - span.from - 2)}px`;
        if (axis === "rows") { line.style.top = `${span.from - from + 2}px`; line.style.height = size; } else { line.style.left = `${span.from - from + 2}px`; line.style.width = size; }
      }
      button.hidden = !next;
      if (next) {
        const mid = `${(next.from + next.to) / 2 - from - STEP / 2}px`;
        if (axis === "rows") button.style.top = mid; else button.style.left = mid;
      }
    }
  }
}
