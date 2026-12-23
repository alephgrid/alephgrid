// Links and notes of the open sheet's cells: where they are, the card beside the active cell
// that shows them, and the dialogs that change them.
import type { Rpc } from "./api";
import { columnLetter } from "./format";
import type { CellLink, CellNote } from "./protocol";
import { icon } from "./icons";
import { el, formDialog, refusal, toastError } from "./ui";

export interface CellCardHost {
  rpc: Rpc;
  sheet(): number | null;
  /** The active cell, and where it is on the screen (null when it is out of sight). */
  at(): { r: number; c: number };
  box(r: number, c: number): { left: number; top: number; right: number; bottom: number } | null;
  /** The text a cell shows. */
  text(r: number, c: number): string;
  go(place: string): void;
  canEdit(): boolean;
  repaint(): void;
  /** Read the cells again after this window changed one. */
  changed(): Promise<void>;
  /** A link or a note was taken off: say so, with Undo. */
  took(what: "link" | "note"): void;
  focus(): void;
}

export class CellCard {
  readonly el = el("div", { class: "cell-card", role: "status", hidden: true });
  private links = new Map<string, CellLink>();
  private notes = new Map<string, CellNote>();
  private seq = 0;
  private dismissed = "";

  constructor(private host: CellCardHost) {}

  link(r: number, c: number): CellLink | undefined { return this.links.get(`${r}:${c}`); }
  note(r: number, c: number): string | undefined { return this.notes.get(`${r}:${c}`)?.text; }

  async load(): Promise<void> {
    const sheet = this.host.sheet(), mine = ++this.seq;
    if (sheet === null) { this.links.clear(); this.notes.clear(); this.show(); return; }
    try {
      const [links, notes] = await Promise.all([this.host.rpc.call("sheet_links", { sheet }), this.host.rpc.call("sheet_notes", { sheet })]);
      if (mine !== this.seq) return;
      this.links = new Map(links.map((l) => [`${l.row}:${l.column}`, l]));
      this.notes = new Map(notes.map((n) => [`${n.row}:${n.column}`, n]));
      this.host.repaint();
      this.show();
    } catch { /* the marks stay as they were */ }
  }

  clear(): void { this.seq++; this.links.clear(); this.notes.clear(); this.el.hidden = true; }

  /** Show the card of the active cell, or put it away. */
  show(moved = false): void {
    const { r, c } = this.host.at(), key = `${r}:${c}`;
    if (moved) this.dismissed = "";
    const link = this.link(r, c), note = this.note(r, c), box = this.host.sheet() === null ? null : this.host.box(r, c);
    if ((!link && !note) || !box || this.dismissed === key) { this.el.hidden = true; return; }
    const edit = this.host.canEdit();
    const act = (label: string, run: () => void) => el("button", { class: "btn btn-small", type: "button", onclick: run }, label);
    this.el.replaceChildren(
      el("button", { class: "icon-btn cell-card-close", type: "button", title: "Close", "aria-label": "Close", onclick: () => { this.dismissed = key; this.el.hidden = true; this.host.focus(); } }, icon("x")),
      ...(note ? [el("h3", {}, "Note"), el("p", { class: "cell-card-note" }, note),
        edit ? el("div", { class: "cell-card-actions" }, act("Edit note", () => void this.editNote()), act("Delete note", () => void this.take("note", r, c))) : ""] : []),
      ...(link ? [el("h3", {}, "Link"), el("p", { class: "cell-card-link" }, link.target),
        el("div", { class: "cell-card-actions" }, act(link.target.startsWith("#") ? "Go there" : "Open link", () => this.follow(link)),
          ...(edit && !link.computed ? [act("Edit link", () => void this.editLink()), act("Remove link", () => void this.take("link", r, c))] : []))] : []));
    this.el.hidden = false;
    this.place(box);
  }

  /** The grid scrolled: stay beside the cell. */
  follows(): void { if (!this.el.hidden) { const { r, c } = this.host.at(), box = this.host.box(r, c); if (box) this.place(box); else this.el.hidden = true; } }

  private place(box: { left: number; top: number; right: number; bottom: number }): void {
    const { offsetWidth: w, offsetHeight: h } = this.el;
    // Beside the cell, not over the ones below it, which are the next to be read.
    const right = box.right + 8 + w <= innerWidth, beside = right || box.left - w - 16 >= 0;
    this.el.style.left = `${right ? box.right + 8 : beside ? box.left - w - 8 : Math.max(8, Math.min(box.left, innerWidth - w - 8))}px`;
    // No room at either side, as on a phone: under the cell, or over it near the bottom.
    const top = beside ? box.top : box.bottom + 8 + h > innerHeight - 40 ? box.top - h - 8 : box.bottom + 8;
    this.el.style.top = `${Math.max(8, Math.min(top, innerHeight - h - 40))}px`;
  }

  /** Open a link. Only web and mail addresses leave the page, and the new page gets no hold on this one. */
  follow(link: CellLink): void {
    if (link.target.startsWith("#")) this.host.go(link.target.slice(1));
    else if (/^(https?:\/\/|mailto:)/i.test(link.target)) window.open(link.target, "_blank", "noopener,noreferrer");
  }

  /** Take the link or the note off; the cell keeps its text. Undo brings it back. */
  private async take(what: "link" | "note", row: number, column: number): Promise<void> {
    const sheet = this.host.sheet();
    if (sheet === null) return;
    try {
      if (what === "link") await this.host.rpc.call("sheet_link_set", { sheet, row, column, target: "" });
      else await this.host.rpc.call("sheet_note_set", { sheet, row, column, text: "" });
      this.host.took(what);
      await this.load();
      await this.host.changed();
    } catch (e) { toastError(e); }
    this.host.focus();
  }

  async editLink(): Promise<void> {
    const sheet = this.host.sheet(), { r: row, c: column } = this.host.at();
    if (sheet === null) return;
    const old = this.link(row, column), text = this.host.text(row, column);
    if (old?.computed) { toastError(new Error("This link comes from a formula. Change the formula instead.")); return; }
    const done = await formDialog(`Link ${columnLetter(column)}${row + 1}`, [
      { name: "target", label: "Link to", value: old?.target ?? "", placeholder: "https://example.com", hint: "A web address, a mailto: address, or a cell here (#Sheet1!A1)." },
      { name: "text", label: "Text in the cell", value: "", placeholder: text, hint: "Leave it empty to keep what is in the cell." },
    ], old ? "Save link" : "Add link", (v) => {
      if (!v.target.trim()) return old ? "Write an address, or use Remove link on the cell's card" : "Write an address";
      const target = v.target.trim();
      // "example.com" is meant as an address on the web.
      const whole = /^[^\s:#/@]+\.[a-z]{2,}([/?#]\S*)?$/i.test(target) ? `https://${target}` : target;
      const label = v.text.trim() || (text ? "" : whole);
      return refusal(() => this.host.rpc.call("sheet_link_set", { sheet, row, column, target: whole, ...(whole && label && label !== text ? { text: label } : {}) }));
    }, { parts: [] });
    if (done) await this.host.changed();
    this.host.focus();
  }

  async editNote(): Promise<void> {
    const sheet = this.host.sheet(), { r: row, c: column } = this.host.at();
    if (sheet === null) return;
    const old = this.note(row, column) ?? "";
    await formDialog(`Note on ${columnLetter(column)}${row + 1}`, [{ name: "text", label: "Note", type: "textarea", value: old, hint: old ? "Leave it empty to delete the note." : "Stays with the cell, also in Excel files. For a conversation, add a comment." }], "Save note",
      (v) => v.text.trim() || old ? refusal(() => this.host.rpc.call("sheet_note_set", { sheet, row, column, text: v.text })) : "Write a note", { parts: [] });
    this.host.focus();
  }
}
