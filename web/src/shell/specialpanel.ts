// Go to special: finds cells by what they are, outlines them in the grid, and goes from one to
// the next. The grid selects one block at a time, so what is done to all of them is done here.
import type { Rpc } from "../api";
import { columnLetter, formatCount } from "../format";
import type { CellArea, SheetInfo, SpecialCells, SpecialKind } from "../protocol";
import { el } from "../ui";
import { selectBox } from "./dropdown";
import { section } from "./chartpanel";
import type { RightPanel } from "./rightpanel";
import { areaText } from "./rulespanel";

const ID = "special";

const KINDS: [SpecialKind, string][] = [
  ["blanks", "Blank cells"], ["formulas", "Formulas"], ["constants", "Typed values"], ["errors", "Errors"],
  ["rules", "Cells with rules"], ["notes", "Cells with notes"], ["visible", "Visible cells only"],
  ["region", "The block around the cell"], ["array", "The cells one formula fills"],
];

/** What was not found, after "No". */
const NONE: Record<SpecialKind, string> = {
  blanks: "blank cells", formulas: "formulas", constants: "typed values", errors: "errors", rules: "cells with rules", notes: "cells with notes",
  visible: "visible cells", region: "filled cells around the cell", array: "formula that fills several cells",
};

export interface SpecialPanelHost {
  rpc: Rpc;
  right: RightPanel;
  sheet(): SheetInfo | null;
  active(): { r: number; c: number };
  selected(): CellArea;
  select(area: CellArea): void;
  mark(areas: CellArea[]): void;
  canEdit(): boolean;
  /** Most cells one change writes. */
  most(): number;
  write(edits: { r: number; c: number; value: string | null }[]): Promise<boolean>;
  focus(): void;
}

export class SpecialPanel {
  private body: HTMLElement | null = null;
  private kind: SpecialKind = "blanks";
  private found: (SpecialCells & { sheet: number; within: CellArea | null }) | null = null;
  private at = 0;
  private said = "";
  private seq = 0;

  constructor(private host: SpecialPanelHost) {}

  open(): void {
    const { right } = this.host;
    if (right.openId !== ID) {
      right.open(ID, { title: "Go to special", onClose: (replaced) => { this.body = null; this.drop(); if (!replaced) this.host.focus(); } }, (body) => {
        this.body = el("div", { class: "side-form" });
        body.append(this.body);
      });
    }
    this.draw();
    this.body?.querySelector<HTMLElement>(".special-kind")?.focus();
  }

  /** The cells changed, or another sheet is open: what was found may be wrong now. */
  drop(): void {
    this.seq++;
    if (!this.found && !this.said) return;
    this.found = null;
    this.said = "";
    this.host.mark([]);
    this.draw();
  }

  private async find(): Promise<void> {
    const sheet = this.host.sheet(), mine = ++this.seq;
    if (!sheet) return;
    const sel = this.host.selected(), { r, c } = this.host.active();
    const alone = this.kind === "region" || this.kind === "array", within = !alone && sel.rows * sel.columns > 1 ? sel : null;
    this.said = "";
    this.found = null;
    try {
      const out = await this.host.rpc.call("sheet_special", { sheet: sheet.index, kind: this.kind, row: r, column: c, ...(within ? { area: within } : {}) });
      if (mine !== this.seq) return;
      this.found = { ...out, sheet: sheet.id, within };
      this.at = 0;
      if (out.areas.length) this.host.select(out.areas[0]);
      this.host.mark(out.areas);
    } catch (e) { if (mine !== this.seq) return; this.said = (e as Error).message; this.host.mark([]); }
    this.draw();
    this.body?.querySelector<HTMLElement>(this.found?.areas.length ? ".special-next" : ".special-kind")?.focus();
  }

  private go(to: number): void {
    const areas = this.found?.areas;
    if (!areas?.length) return;
    this.at = (to + areas.length) % areas.length;
    this.host.select(areas[this.at]);
    this.draw();
  }

  private async write(value: string | null): Promise<void> {
    const found = this.found;
    if (!found) return;
    if (value?.trimStart().startsWith("=")) { this.said = "Write a value. For a formula, write it in one cell and fill it from there."; this.draw(); return; }
    const edits = found.areas.flatMap((a) => Array.from({ length: a.rows * a.columns }, (_, i) => ({ r: a.row + Math.floor(i / a.columns), c: a.column + (i % a.columns), value })));
    // What was found is another thing after the change; the refresh drops it.
    if (await this.host.write(edits)) { this.drop(); this.host.focus(); }
  }

  private draw(): void {
    const { body, found } = this;
    if (!body) return;
    const kind = selectBox({ class: "special-kind", "aria-label": "Select" }, ...KINDS.map(([value, label]) => el("option", { value }, label)));
    kind.value = this.kind;
    kind.addEventListener("change", () => { this.kind = kind.value as SpecialKind; this.drop(); this.body?.querySelector<HTMLElement>(".special-kind")?.focus(); });
    const ask = el("form", { class: "side-form", onsubmit: (e: Event) => { e.preventDefault(); void this.find(); } },
      el("div", { class: "side-field" }, el("span", { "aria-hidden": "true" }, "Select"), kind),
      el("p", { class: "side-note" }, "Looks in the selected cells, or in the whole sheet when one cell is selected."),
      el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn btn-primary", type: "submit" }, "Find cells")));
    const parts: HTMLElement[] = [ask];
    if (this.said) parts.push(el("p", { class: "side-error", role: "alert" }, this.said));
    if (found) {
      const { areas, cells, more } = found, where = found.within ? ` in ${areaText(found.within)}` : "";
      const count = !cells ? `No ${NONE[this.kind]}${where || ` in ${this.host.sheet()?.name ?? "this sheet"}`}.` : `${formatCount(cells)} ${cells === 1 ? "cell" : "cells"} in ${more ? `more than ${formatCount(areas.length)}` : formatCount(areas.length)} ${areas.length === 1 ? "block" : "blocks"}${where}.`;
      parts.push(section("Found", el("p", { class: "side-note", role: "status" }, count),
        areas.length > 1 ? el("div", { class: "side-actions side-actions-start" },
          el("button", { class: "btn special-back", type: "button", onclick: () => { this.go(this.at - 1); this.body?.querySelector<HTMLElement>(".special-back")?.focus(); } }, "Previous"),
          el("button", { class: "btn special-next", type: "button", onclick: () => { this.go(this.at + 1); this.body?.querySelector<HTMLElement>(".special-next")?.focus(); } }, "Next"),
          el("span", { class: "side-note special-at" }, `${formatCount(this.at + 1)} of ${formatCount(areas.length)} · ${areaText(areas[this.at])}`)) : null,
        areas.length > 1 ? el("ul", { class: "side-rules side-picks" }, ...areas.slice(0, 100).map((a, i) => el("li", {},
          el("button", { class: "side-rule", type: "button", "aria-current": i === this.at ? "true" : false, onclick: () => { this.go(i); this.host.focus(); } }, el("strong", {}, areaText(a) || columnLetter(a.column)))))) : null,
        areas.length > 100 ? el("p", { class: "side-note" }, "The first 100 blocks are listed; Next goes on.") : null));
      if (cells && !more && this.host.canEdit() && ["blanks", "formulas", "constants", "errors"].includes(this.kind)) {
        if (cells > this.host.most()) parts.push(el("p", { class: "side-note" }, `At most ${formatCount(this.host.most())} cells are written at once.`));
        else {
          const value = el("input", { class: "side-input", type: "text", autocomplete: "off" });
          parts.push(el("form", { class: "side-form", onsubmit: (e: Event) => { e.preventDefault(); if (value.value) void this.write(value.value); } },
            el("label", { class: "side-field" }, el("span", {}, "Write in all of them"), value),
            el("div", { class: "side-actions side-actions-start" }, el("button", { class: "btn", type: "submit" }, "Write"),
              this.kind === "blanks" ? null : el("button", { class: "btn", type: "button", onclick: () => void this.write(null) }, "Clear them"))));
        }
      }
    }
    body.replaceChildren(...parts);
  }
}
