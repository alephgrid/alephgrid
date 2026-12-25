// Point mode: while a formula is typed, the arrow keys pick cells of the grid instead of moving
// the caret. F2 switches between the two. The same for the editor in the cell and the formula bar.
import type { Cell, Range } from "./grid";
import { lockReferences, referenceInsertion } from "./references";

export interface PointHost {
  /** Put the range into the formula at the caret; false when no reference can go there. */
  pick(range: Range, phase: "start" | "move" | "end"): boolean;
  /** The cell the formula is for (or the active one, on another sheet). */
  from(): Cell;
  /** The shown cell next to `cell`; the same one at the edge of the sheet. */
  next(cell: Cell, dr: number, dc: number): Cell;
  /** The far end of the filled cells in a direction. */
  jump(cell: Cell, dr: number, dc: number): Promise<Cell | null>;
  show(cell: Cell): void;
  /** Where the picked reference starts in the text. */
  start(): number | null;
}

const ARROWS: Record<string, [number, number]> = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] };

/** Whether a new reference can start at the caret: after an operator, a bracket or a comma. */
export function wantsReference(text: string, caret: number): boolean {
  const at = referenceInsertion(text, caret, caret);
  return !!at && at.start === at.end && !/^[\p{L}\p{N}_.$"'[]/u.test(text.slice(caret));
}

export class PointMode {
  private on = false;
  /** The range picked last, and the text and caret it left: any other text is a new start. */
  private picked: { anchor: Cell; to: Cell; text: string; caret: number } | null = null;
  private seq = 0;

  constructor(private host: PointHost) {}

  /** An edit began: by typing (`typed`), or in what the cell holds. */
  begin(typed: boolean): void { this.on = typed; this.picked = null; this.seq++; }

  /** The caret was put somewhere by hand. */
  edit(): void { this.on = false; this.picked = null; }

  get pointing(): boolean { return this.on; }

  /** A range was picked with the mouse: arrow keys go on from it. */
  took(range: Range, field: HTMLTextAreaElement): void {
    this.picked = { anchor: { r: range.r0, c: range.c0 }, to: { r: range.r1, c: range.c1 }, text: field.value, caret: field.selectionStart ?? 0 };
  }

  /** Another sheet is shown: the next arrow starts there. */
  moved(): void { this.picked = null; this.seq++; }

  /** Handles a key of the field a formula is typed in; true when it was one of these. */
  key(e: KeyboardEvent, field: HTMLTextAreaElement): boolean {
    if (e.isComposing || e.defaultPrevented) return false;
    if (e.key === "F2" && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      this.on = !this.on;
      if (!this.on) this.picked = null;
      e.preventDefault();
      return true;
    }
    const picked = this.live(field), start = this.host.start();
    if (e.key === "F4" && picked && start !== null) {
      // The whole range just picked, and the caret stays after it: the formula goes on.
      const locked = lockReferences(field.value, start, picked.caret);
      if (!locked) return false;
      e.preventDefault();
      field.value = locked.text;
      field.setSelectionRange(locked.end, locked.end);
      field.dispatchEvent(new Event("input", { bubbles: true }));
      this.picked = { ...picked, text: field.value, caret: locked.end };
      return true;
    }
    const by = ARROWS[e.key];
    if (!by || !this.on || e.altKey || !field.value.startsWith("=")) return false;
    const caret = field.selectionStart ?? 0, live = picked;
    if (field.selectionStart !== field.selectionEnd || (!live && !wantsReference(field.value, caret))) return false;
    e.preventDefault();
    const from = live ? live.to : this.host.from();
    const put = (to: Cell) => {
      const anchor = e.shiftKey ? live?.anchor ?? from : to;
      const range = { r0: Math.min(anchor.r, to.r), r1: Math.max(anchor.r, to.r), c0: Math.min(anchor.c, to.c), c1: Math.max(anchor.c, to.c) };
      if (!this.host.pick(range, live ? "move" : "start")) return;
      this.picked = { anchor, to, text: field.value, caret: field.selectionStart ?? 0 };
      this.host.show(to);
    };
    const seq = ++this.seq;
    if (e.ctrlKey || e.metaKey) {
      const { value } = field;
      void this.host.jump(from, by[0], by[1]).then((to) => { if (to && seq === this.seq && field.value === value && document.activeElement === field) put(to); }, () => undefined);
    } else put(this.host.next(from, by[0], by[1]));
    return true;
  }

  /** The pick that the text still ends in at the caret: another one takes its place. */
  live(field: HTMLTextAreaElement) {
    const p = this.picked;
    return p && p.text === field.value && p.caret === field.selectionStart ? p : null;
  }
}
