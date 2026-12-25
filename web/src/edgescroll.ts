// A drag that reaches the edge of the grid scrolls it, faster the further out the pointer is.

/** The part of the grid that scrolls, in its own pixels. */
export interface ScrollBox { left: number; top: number; right: number; bottom: number }

/** How close to an edge the pointer scrolls, and how far one step goes at most. */
const NEAR = 6, MOST = 120;

/** How far to scroll for a pointer at (x, y); nothing while it is well inside. */
export function edgeStep(x: number, y: number, box: ScrollBox): { dx: number; dy: number } {
  const along = (at: number, from: number, to: number) => {
    const out = at < from + NEAR ? at - from - NEAR : at > to - NEAR ? at - to + NEAR : 0;
    return Math.sign(out) * Math.min(MOST, 8 + Math.abs(out) / 2) * (out ? 1 : 0);
  };
  return { dx: along(x, box.left, box.right), dy: along(y, box.top, box.bottom) };
}

/** Repeats a step while a drag is held at an edge. `step` says whether to go on. */
export class EdgeScroll {
  private timer = 0;
  constructor(private step: () => boolean) {}
  run(): void {
    if (this.timer) return;
    this.timer = window.setInterval(() => { if (!this.step()) this.stop(); }, 40);
  }
  stop(): void { clearInterval(this.timer); this.timer = 0; }
}
