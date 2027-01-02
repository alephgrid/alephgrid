// Flash fill: the engine finds the pattern of the results typed in a column; what it gives for
// the empty cells is shown over them, and written when the person accepts it.
import type { Seen } from "./aim";
import { formatCount } from "./format";
import type { FlashFill } from "./protocol";
import { button, type SheetHost } from "./sheettools";
import { el, toast } from "./ui";

/** Nothing failed: what is still needed for a pattern, or that there is nothing to fill. */
const HINT = /^(type one or two|no cell of this column|no pattern gives|the pattern of the typed|flash fill reads)/i;

export class FlashFillPreview {
  private bar: HTMLElement | null = null;
  private seq = 0;

  constructor(private host: SheetHost, private room: HTMLElement) {}

  async start(): Promise<void> {
    this.drop();
    const { host } = this, sheet = host.sheet();
    if (!sheet) return;
    const mine = ++this.seq, at = host.cell();
    let fill: FlashFill, layout: Seen<number>;
    // How the cells lay before the pattern was looked for: what is found is for those.
    try { layout = host.layout(sheet.id, at); fill = await host.rpc.call("sheet_flash_fill", { sheet: sheet.index, row: at.row, column: at.column }); } catch (e) { if (mine === this.seq) { const why = (e as Error).message; toast(why[0].toUpperCase() + why.slice(1), HINT.test(why) ? "info" : "error"); } return; }
    if (mine !== this.seq || host.sheet()?.id !== sheet.id) return;
    host.ghosts(fill.cells.map((c, i) => ({ row: c.row, column: c.column, text: fill.shown[i] })));
    const n = fill.cells.length, left = fill.left_out ? ` ${formatCount(fill.left_out)} ${fill.left_out === 1 ? "cell does" : "cells do"} not fit and ${fill.left_out === 1 ? "stays" : "stay"} empty.` : "";
    const yes = button("Fill", () => void this.accept(sheet.index, layout, fill), "btn-primary"), no = button("Dismiss", () => { this.drop(); host.focus(); });
    this.bar = el("div", { class: "flash-bar", role: "dialog", "aria-label": "Flash fill", onkeydown: (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); this.drop(); host.focus(); } } },
      el("p", { role: "status" }, el("strong", {}, `Fill ${formatCount(n)} ${n === 1 ? "cell" : "cells"}:`), ` ${fill.pattern}.${left}`), no, yes);
    this.room.append(this.bar);
    yes.focus();
  }

  /** Take the preview away; nothing was written. */
  drop(): void {
    this.seq++;
    if (!this.bar) return;
    this.bar.remove();
    this.bar = null;
    this.host.ghosts(null);
  }

  private async accept(sheet: number, layout: Seen<number>, fill: FlashFill): Promise<void> {
    this.drop();
    try {
      await this.host.rpc.call("sheet_set", { sheet, layout, inputs: fill.cells.map((c) => ({ ...c, base: "" })), reads: fill.reads });
      await this.host.changed();
      toast(`${formatCount(fill.cells.length)} ${fill.cells.length === 1 ? "cell" : "cells"} filled`, "success", 5000, this.host.back());
    } catch (e) { toast((e as Error).message, "error"); }
    this.host.focus();
  }
}
