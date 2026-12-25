// Links and notes of the open sheet's cells: where they are, the card beside the active cell
// that shows them, and the dialogs that change them.
import type { Rpc } from "./api";
import { columnLetter } from "./format";
import type { CellLink, CellNote, SheetInfo } from "./protocol";
import { parseAddress, quoteSheet } from "./names";
import { icon } from "./icons";
import { el, formDialog, refusal, toastError, wrong } from "./ui";

export interface CellCardHost {
  rpc: Rpc;
  sheet(): number | null;
  /** The active cell, and where it is on the screen (null when it is out of sight). */
  at(): { r: number; c: number };
  box(r: number, c: number): { left: number; top: number; right: number; bottom: number } | null;
  /** The text a cell shows. */
  text(r: number, c: number): string;
  sheets(): SheetInfo[];
  /** What the rule on a cell says while it is selected. */
  prompt(r: number, c: number): { title?: string; text: string } | null;
  go(place: string): void;
  canEdit(): boolean;
  repaint(): void;
  /** Read the cells again after this window changed one. */
  changed(): Promise<void>;
  /** A link or a note was taken off: say so, with Undo. */
  took(what: "link" | "note"): void;
  focus(): void;
}

/** Where a link goes, in words: "#Tasks!C5" reads "Tasks, cell C5". */
function placeOf(target: string): string {
  const at = /^#(?:'((?:[^']|'')+)'|([^'!]+))!(\$?[A-Z]+\$?\d+(?::\$?[A-Z]+\$?\d+)?)$/i.exec(target);
  return at ? `${at[1]?.replaceAll("''", "'") ?? at[2]}, ${at[3].includes(":") ? "cells" : "cell"} ${at[3].replaceAll("$", "")}` : target;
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
    const link = this.link(r, c), note = this.note(r, c), prompt = this.host.prompt(r, c), box = this.host.sheet() === null ? null : this.host.box(r, c);
    if ((!link && !note && !prompt) || !box || this.dismissed === key) { this.el.hidden = true; return; }
    const edit = this.host.canEdit();
    const act = (label: string, run: () => void) => el("button", { class: "btn btn-small", type: "button", onclick: run }, label);
    this.el.replaceChildren(
      el("button", { class: "icon-btn cell-card-close", type: "button", title: "Close", "aria-label": "Close", onclick: () => { this.dismissed = key; this.el.hidden = true; this.host.focus(); } }, icon("x")),
      ...(prompt ? [el("h3", {}, prompt.title || "What to enter"), el("p", { class: "cell-card-note" }, prompt.text)] : []),
      ...(note ? [el("h3", {}, "Note"), el("p", { class: "cell-card-note" }, note),
        edit ? el("div", { class: "cell-card-actions" }, act("Edit note", () => void this.editNote()), act("Delete note", () => void this.take("note", r, c))) : ""] : []),
      ...(link ? [el("h3", {}, "Link"), el("p", { class: "cell-card-link" }, placeOf(link.target)),
        el("div", { class: "cell-card-actions" }, act(link.target.startsWith("#") ? "Go to cell" : "Open link", () => this.follow(link)),
          ...(edit && !link.computed ? [act("Edit link", () => void this.editLink()), act("Remove link", () => void this.take("link", r, c))] : []))] : []));
    this.el.hidden = false;
    this.place(box);
  }

  /** The grid scrolled: stay beside the cell. */
  follows(): void { if (!this.el.hidden) { const { r, c } = this.host.at(), box = this.host.box(r, c); if (box) this.place(box); else this.el.hidden = true; } }

  private place(box: { left: number; top: number; right: number; bottom: number }): void {
    const { offsetWidth: w, offsetHeight: h } = this.el;
    // Beside the cell, not over the ones below it, which are the next to be read.
    // Nor over the panel at the side, unless that takes the whole window.
    const panel = document.querySelector(".right-panel")?.getBoundingClientRect(), edge = panel?.width && panel.left > box.left ? panel.left : innerWidth;
    const right = box.right + 8 + w <= edge, beside = right || box.left - w - 16 >= 0;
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
    const sheets = this.host.sheets(), names = await this.host.rpc.call("sheet_names").catch(() => []);
    if (this.host.sheet() !== sheet) return;
    const was = old?.target ?? "", inside = was.startsWith("#") ? was.slice(1) : "", spot = inside ? parseAddress(inside, Number.MAX_SAFE_INTEGER) : null;
    const kindNow = inside ? "place" : /^mailto:/i.test(was) ? "mail" : "web";
    const named = names.find((n) => n.name.toLowerCase() === inside.toLowerCase()), here = sheets.find((s) => s.index === sheet)?.name ?? "";
    const NAME = "=";
    const place = (v: Record<string, string>) => v.kind === "place";
    const done = await formDialog(`Link ${columnLetter(column)}${row + 1}`, [
      { name: "kind", label: "Link to", type: "select", value: kindNow, options: [{ value: "web", label: "A web address" }, { value: "place", label: "A place in this workbook" }, { value: "mail", label: "An email address" }] },
      { name: "web", label: "Web address", value: kindNow === "web" ? was : "", placeholder: "https://example.com", when: (v) => v.kind === "web" },
      { name: "sheet", label: "Sheet", type: "select", value: named ? NAME : sheets.find((s) => s.name.toLowerCase() === spot?.sheet?.toLowerCase())?.name ?? here,
        options: [...sheets.map((s) => ({ value: s.name, label: s.name })), ...(names.length ? [{ value: NAME, label: "A named range" }] : [])], when: place },
      { name: "cell", label: "Cell", value: spot ? inside.slice(inside.lastIndexOf("!") + 1) : "A1", placeholder: "A1", when: (v) => place(v) && v.sheet !== NAME },
      ...(names.length ? [{ name: "named", label: "Name", type: "select" as const, value: named?.name ?? names[0].name, options: names.map((n) => ({ value: n.name, label: n.name })), when: (v: Record<string, string>) => place(v) && v.sheet === NAME }] : []),
      { name: "mail", label: "Email address", value: kindNow === "mail" ? was.slice(7) : "", placeholder: "name@example.com", when: (v) => v.kind === "mail" },
      { name: "text", label: "Text in the cell", value: "", placeholder: text, hint: "Leave it empty to keep what is in the cell." },
    ], old ? "Save link" : "Add link", (v) => {
      let target: string, shown: string;
      if (v.kind === "mail") {
        shown = v.mail.trim().replace(/^mailto:/i, "");
        if (!/^[^\s@]+@[^\s@]+$/.test(shown.split("?")[0])) return wrong("mail", "Write an email address, for example name@example.com.");
        target = `mailto:${shown}`;
      } else if (v.kind === "place") {
        if (v.sheet !== NAME && !parseAddress(v.cell, Number.MAX_SAFE_INTEGER)) return wrong("cell", "Write a cell or a range, for example A1 or B2:C9.");
        shown = v.sheet === NAME ? v.named : `${quoteSheet(v.sheet)}!${v.cell.trim().slice(v.cell.trim().lastIndexOf("!") + 1).toUpperCase()}`;
        target = `#${shown}`;
      } else {
        const typed = v.web.trim();
        if (!typed) return wrong("web", old ? "Write an address, or use Remove link on the cell's card." : "Write an address.");
        // "example.com" is meant as an address on the web.
        shown = target = /^[^\s:#/@]+\.[a-z]{2,}([/?#]\S*)?$/i.test(typed) ? `https://${typed}` : typed;
        if (!/^https?:\/\/\S+$/i.test(target)) return wrong("web", "Start the web address with https:// or http://.");
      }
      const label = v.text.trim() || (text ? "" : shown);
      return refusal(() => this.host.rpc.call("sheet_link_set", { sheet, row, column, target, ...(label && label !== text ? { text: label } : {}) }));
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
