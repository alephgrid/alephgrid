// How one person looks at a workbook: split panes, zoom to the selection, full screen, another
// window, and formulas in R1C1. None of it is in the workbook, so nobody else sees a change.
import type { Cell, Grid, Range } from "./grid";
import type { Split } from "./panes";
import { addressR1C1, toA1, toR1C1 } from "./r1c1";
import { store, stored, unstore } from "./storage";
import { el, toast, type MenuItem } from "./ui";

const R1C1 = "alephgrid-r1c1";

export interface ViewHost {
  id: string;
  grid(): Grid;
  root(): HTMLElement;
  /** The open sheet's id, for what is kept with it. */
  sheet(): number | null;
  /** Whether it has frozen rows or columns. */
  frozen(): boolean;
  zoomed(): void;
  /** Formulas are written another way: draw the formula bar again. */
  notation(): void;
}

export class ViewOptions {
  /** Formulas and headings in R1C1. */
  numbered = stored(R1C1) === "1";
  /** In the status row while the sheet fills the window: the way back. */
  readonly fullEl = el("button", { class: "status-chip", type: "button", hidden: true, title: "Show the menus and tools again (Escape)", onclick: () => this.fullScreen(false) }, el("span", {}, "Full screen"), el("b", {}, "Leave"));
  private open: number | null = null;
  private full = false;
  private abort = new AbortController();

  constructor(private host: ViewHost) {
    const { signal } = this.abort;
    document.addEventListener("fullscreenchange", () => { if (this.full && !document.fullscreenElement) this.fullScreen(false); }, { signal });
    // Escape first closes what is open over the sheet, or drops a copied range.
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && this.full && !e.defaultPrevented && !document.querySelector(".backdrop, .menu, .popover")) this.fullScreen(false);
    }, { signal });
  }

  dispose(): void { this.abort.abort(); if (document.fullscreenElement) void document.exitFullscreen().catch(() => undefined); }

  /** Items of the View and Formulas menus. */
  zoomItems(none: false | string): MenuItem[] {
    return [{ label: "Zoom to selection", disabled: none, action: () => this.zoomToSelection() }];
  }

  fullItem(): MenuItem { return { label: "Full screen", hint: "Escape leaves", toggle: true, checked: this.full, action: () => this.fullScreen(!this.full) }; }
  notationItem(): MenuItem { return { label: "R1C1 references", hint: "Show columns as numbers", toggle: true, checked: this.numbered, action: () => this.toggleNotation() }; }
  windowItems(): MenuItem[] {
    return [{ label: "New window", hint: "Same workbook", action: () => this.newWindow() }, { label: "View side by side", action: () => this.sideBySide() }];
  }

  splitItems(none: false | string): MenuItem[] {
    const split = !!this.host.grid().getSplit();
    return [
      { label: "Split into four panes", hint: "At the active cell", disabled: none, action: () => this.split("four") },
      { label: "Split left and right", disabled: none, action: () => this.split("columns") },
      { label: "Split top and bottom", disabled: none, action: () => this.split("rows") },
      { label: "Remove split", disabled: none || (!split && "Not split"), action: () => this.unsplit() },
    ];
  }

  // ------------------------------------------------------------------ panes

  split(how: "four" | "columns" | "rows"): void {
    const grid = this.host.grid();
    grid.splitHere(how !== "rows", how !== "columns");
    this.keep();
    grid.focus();
    if (this.host.frozen()) toast("While the sheet is split, its frozen rows and columns scroll. They are frozen again when you remove the split.");
  }

  unsplit(): void {
    this.host.grid().setSplit(null);
    this.keep();
    this.host.grid().focus();
  }

  private key = (sheet: number) => `alephgrid-split-${this.host.id}-${sheet}`;

  /** Remember the split of the open sheet, in this browser. */
  keep(): void {
    if (this.open === null) return;
    const split = this.host.grid().getSplit();
    if (split) store(this.key(this.open), JSON.stringify(split)); else unstore(this.key(this.open));
  }

  /** Another sheet opens: its own split, or none. Call `leave` while the last one is shown. */
  leave(): void { this.keep(); this.open = null; this.host.grid().setSplit(null); }

  enter(): void {
    this.open = this.host.sheet();
    if (this.open === null) return;
    try {
      const s = JSON.parse(stored(this.key(this.open)) ?? "null") as Split | null;
      const ok = s && [s.x, s.y, ...s.sx, ...s.sy].every((n) => Number.isFinite(n) && n >= 0) && s.sx.length === 2 && s.sy.length === 2;
      if (ok) this.host.grid().setSplit(s);
    } catch { /* not one of ours */ }
  }

  // ------------------------------------------------------- zoom and windows

  zoomToSelection(): void { this.host.grid().zoomToSelection(); this.host.zoomed(); this.host.grid().focus(); }

  fullScreen(on: boolean): void {
    if (on === this.full) return;
    this.full = on;
    this.host.root().classList.toggle("workbook-full", on);
    this.fullEl.hidden = !on;
    // The page fills its window in any case; the window fills the screen where the browser lets it.
    if (on) void document.documentElement.requestFullscreen?.().catch(() => undefined);
    else if (document.fullscreenElement) void document.exitFullscreen().catch(() => undefined);
    this.host.grid().focus();
  }

  private address(): string {
    const sheet = this.host.sheet();
    return `${location.pathname}${sheet === null ? "" : `?sheet=${sheet}`}`;
  }

  newWindow(): boolean {
    const w = Math.min(1200, screen.availWidth), h = Math.min(800, screen.availHeight);
    const opened = window.open(this.address(), "_blank", `popup,width=${w},height=${h},left=${Math.max(0, screen.availWidth - w)},top=0`);
    if (!opened) toast("The browser did not open a window. Allow pop-ups for this page, then try again.", "error");
    return !!opened;
  }

  /** A page may not move its own window: open the other one on the right half, and say the rest. */
  sideBySide(): void {
    const w = Math.floor(screen.availWidth / 2);
    if (!window.open(this.address(), "_blank", `popup,width=${w},height=${screen.availHeight},left=${w},top=0`)) {
      toast("The browser did not open a window. Allow pop-ups for this page, then try again.", "error");
      return;
    }
    toast("The second window is on the right half of the screen. Put this one on the left half: a page cannot move its own window. Both show the same workbook, and a change in one shows in the other.", "info", 12000);
  }

  // ---------------------------------------------------------------- R1C1

  toggleNotation(): void {
    this.numbered = !this.numbered;
    if (this.numbered) store(R1C1, "1"); else unstore(R1C1);
    this.host.grid().numbered = this.numbered;
    this.host.notation();
    this.host.grid().invalidate();
    this.host.grid().focus();
  }

  /** A formula of a cell the way this person reads formulas. */
  shown(text: string, r: number, c: number): string { return this.numbered ? toR1C1(text, r, c) : text; }

  /** What this person typed in a cell, as the engine reads it. Throws when it leaves the sheet. */
  typed(text: string, r: number, c: number): string { return this.numbered ? toA1(text, r, c) : text; }

  /** The same for text that is still being written. */
  draft(text: string, r: number, c: number): string { try { return this.typed(text, r, c); } catch { return text; } }

  range(range: Range, a1: string): string {
    if (!this.numbered) return a1;
    const one = range.r0 === range.r1 && range.c0 === range.c1;
    return one ? addressR1C1(range.r0, range.c0) : `${addressR1C1(range.r0, range.c0)}:${addressR1C1(range.r1, range.c1)}`;
  }

  /** Where a picked range goes in a formula: over the reference at the caret, if there is one. */
  insertion(text: string, start: number, end: number, a1: (text: string, start: number, end: number) => { start: number; end: number } | null): { start: number; end: number } | null {
    if (this.numbered) {
      const part = String.raw`(?:\[[+-]?\d+\]|\d+)?`, one = `R${part}C${part}`;
      for (const m of text.matchAll(new RegExp(String.raw`(?<![\p{L}\p{N}_."'!])${one}(?::${one})?(?![\p{L}\p{N}_(!])`, "giu")))
        if (m.index <= start && m.index + m[0].length >= end) {
          // Not inside a text: an odd number of quotes stands before it.
          if ((text.slice(0, m.index).match(/"/g)?.length ?? 0) % 2) return null;
          return { start: m.index, end: m.index + m[0].length };
        }
    }
    return a1(text, start, end);
  }

  /** A picked range in a formula of the cell `at`. */
  picked(address: string, at: Cell): string { return this.numbered ? toR1C1(`=${address}`, at.r, at.c).slice(1) : address; }
}
