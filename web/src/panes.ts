// A sheet split into two or four panes that scroll apart. The grid draws and answers each pane
// as if it were a small grid of its own; this holds where the split is, how far each side is
// scrolled, and the bars between the panes.
import { el } from "./ui";

/** Sizes in unscaled pixels from the cells' top-left; 0: not split that way. */
export interface Split { x: number; y: number; sx: [number, number]; sy: [number, number] }
/** 0: the left or upper side, 1: the right or lower one. */
export interface PaneAt { x: 0 | 1; y: 0 | 1 }

/** The width of a split bar. */
export const BAR = 6;
/** The least that stays of a pane. */
export const LEAST = 48;

export interface BarsHost {
  /** Move a bar to this many pixels of the screen from the grid's edge; past an end it goes. */
  move(axis: "x" | "y", to: number): void;
  /** Move it by a step, for the arrow keys. */
  step(axis: "x" | "y", by: number): void;
  remove(axis: "x" | "y"): void;
}

/** The two bars, as separators that the pointer drags and the arrow keys move. */
export class SplitBars {
  private bars: { x: HTMLElement; y: HTMLElement };

  constructor(private grid: HTMLElement, host: BarsHost) {
    const bar = (axis: "x" | "y") => {
      const e = el("div", { class: `split-bar split-bar-${axis}`, role: "separator", tabindex: "0", hidden: true,
        "aria-orientation": axis === "x" ? "vertical" : "horizontal", "aria-label": axis === "x" ? "Split between left and right" : "Split between top and bottom",
        "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": "0", title: "Drag or use the arrow keys to move the split. Double-click or press Delete to remove it." });
      e.addEventListener("pointerdown", (down) => {
        if (down.button) return;
        down.preventDefault(); down.stopPropagation();
        e.setPointerCapture(down.pointerId);
        e.focus();
        const move = (m: PointerEvent) => { const r = grid.getBoundingClientRect(); host.move(axis, axis === "x" ? m.clientX - r.left : m.clientY - r.top); };
        const done = () => { e.removeEventListener("pointermove", move); e.removeEventListener("pointerup", done); e.removeEventListener("pointercancel", done); };
        e.addEventListener("pointermove", move); e.addEventListener("pointerup", done); e.addEventListener("pointercancel", done);
      });
      e.addEventListener("dblclick", (d) => { d.stopPropagation(); host.remove(axis); });
      e.addEventListener("keydown", (k) => {
        const by = axis === "x" ? { ArrowLeft: -24, ArrowRight: 24 }[k.key] : { ArrowUp: -24, ArrowDown: 24 }[k.key];
        if (by === undefined && k.key !== "Delete" && k.key !== "Backspace" && k.key !== "Escape") return;
        k.preventDefault(); k.stopPropagation();
        if (by) host.step(axis, by);
        else if (k.key === "Escape") grid.focus();
        else { host.remove(axis); grid.focus(); }
      });
      return e;
    };
    this.bars = { x: bar("x"), y: bar("y") };
    grid.append(this.bars.x, this.bars.y);
  }

  /** Put the bars at these pixels of the screen; null: no bar. */
  place(x: number | null, y: number | null): void {
    this.bars.x.hidden = x === null;
    this.bars.y.hidden = y === null;
    const put = (bar: HTMLElement, at: number, side: "left" | "top", room: number) => {
      bar.style[side] = `${at}px`;
      // How far along it is, in hundredths.
      bar.setAttribute("aria-valuenow", String(room ? Math.max(0, Math.min(100, Math.round((100 * at) / room))) : 0));
    };
    if (x !== null) put(this.bars.x, x, "left", this.grid.clientWidth);
    if (y !== null) put(this.bars.y, y, "top", this.grid.clientHeight);
  }
}
