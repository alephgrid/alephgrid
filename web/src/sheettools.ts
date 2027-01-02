// What the dialogs of the Data menu share: the sheet they work on, fields that hold cells, and
// the shape of a dialog that asks, runs once and says what it did.
import type { Seen } from "./aim";
import type { Rpc } from "./api";
import { columnLetter } from "./format";
import { icon } from "./icons";
import { parseAddress, quoteSheet } from "./names";
import type { CellArea, CellSpot, SheetInfo } from "./protocol";
import { areaText } from "./shell/rulespanel";
import { busy, dialogParts, el, FieldError, formErrors, isBusy, openModal, toast, toastError, withPick, type FormErrors, type ToastAction } from "./ui";

export interface SheetHost {
  rpc: Rpc;
  sheet(): SheetInfo | null;
  sheets(): SheetInfo[];
  maxRows(): number;
  cell(): CellSpot;
  selection(): CellArea;
  /** The filled block around the active cell, or the selection when it has more than one cell. */
  block(): Promise<CellArea | null>;
  /** What a cell of the open sheet shows. */
  text(row: number, column: number): string;
  /** A number written the way a cell of the open sheet shows its own. */
  like(at: CellSpot, n: number): string;
  /** How these rows of sheet `id` lay when the dialog was opened, which every change of cells tells the server (see
   *  aim.ts). It fails when they are not there any more. */
  layout(id: number, at: { row: number; rows?: number }): Seen<number>;
  /** What a cell of the open sheet had then, as far as it was read: the change is refused when it has something else. */
  had(at: CellSpot): string | undefined;
  /** Read the open sheet again, with its sizes and groups. */
  changed(): Promise<void>;
  /** Do `work`, which moves rows or columns: what the person does meanwhile waits for it. */
  moving<T>(work: () => Promise<T>): Promise<T>;
  /** Show a sheet that was just made. */
  open(sheet: SheetInfo): Promise<void>;
  select(area: CellArea): void;
  /** Ask for cells of the open sheet for the field `label`; null when the person went back. */
  pick(label: string, start: CellArea, one?: boolean): Promise<CellArea | null>;
  /** Results shown over empty cells, before they are written; null takes them away. */
  ghosts(cells: { row: number; column: number; text: string }[] | null): void;
  /** The Undo of a message about the change just made. */
  back(): ToastAction;
  focus(): void;
}

export interface SheetPlace { sheet: number; area: CellArea }

export const spotText = (s: CellSpot): string => `${columnLetter(s.column)}${s.row + 1}`;

/** The cells a field names, on the open sheet unless it names another. */
export function readArea(host: SheetHost, text: string): SheetPlace | null {
  const t = parseAddress(text, host.maxRows()), here = host.sheet();
  const sheet = t && (t.sheet === null ? here : host.sheets().find((s) => s.name.toLowerCase() === t.sheet!.toLowerCase()));
  return t && sheet ? { sheet: sheet.index, area: { row: t.r0, column: t.c0, rows: t.r1 - t.r0 + 1, columns: t.c1 - t.c0 + 1 } } : null;
}

/** The cells of the open sheet a field names, or an error that shows at that field. */
export function areaHere(host: SheetHost, input: HTMLInputElement, text = input.value): CellArea {
  const at = readArea(host, text);
  if (!at) throw new FieldError(input, "Write cells, as in B2 or B2:D9.");
  if (at.sheet !== host.sheet()?.index) throw new FieldError(input, "Name cells of this sheet.");
  return at.area;
}

export function spotHere(host: SheetHost, input: HTMLInputElement): CellSpot {
  const a = readArea(host, input.value) && areaHere(host, input);
  if (!a || a.rows !== 1 || a.columns !== 1) throw new FieldError(input, "Write one cell, as in B2.");
  return { row: a.row, column: a.column };
}

/** A cell with the words left of it, which say what it is: "B2 (Unit price)". */
export function namedSpot(host: SheetHost, s: CellSpot): string {
  const left = s.column ? host.text(s.row, s.column - 1).trim() : "";
  return left && !/^[\d.,$€£%()\s-]+$/.test(left) ? `${spotText(s)} (${left})` : spotText(s);
}

/** A number for reading, as its cell would show it: six digits that count, and never fewer than its whole part. */
export function brief(host: SheetHost, at: CellSpot, n: number): string {
  const text = host.like(at, Math.abs(n) >= 1e5 ? Math.round(n) : Number(n.toPrecision(6)));
  // A cell without a format shows every digit it has: zeros past the six say nothing.
  return /\.\d{5,}$/.test(text) ? text.replace(/\.?0+$/, "") : text;
}

/** What a tool that works something out says: still at it, found, not possible, or stopped. */
export type Outcome = "run" | "good" | "bad" | "plain";
export function outcomeLine(): { node: HTMLElement; say(text: string, how?: Outcome): void } {
  const face = el("span", { class: "outcome-face", "aria-hidden": "true" }), words = el("span", { role: "status" }), node = el("p", { class: "outcome", hidden: true }, face, words);
  return { node, say: (text, how = "plain") => {
    node.hidden = !text;
    // The counting text changes several times a second: the sign beside it stays the same node.
    if (node.dataset.how !== how) { node.dataset.how = how; face.replaceChildren(how === "run" ? el("span", { class: "spinner" }) : icon(how === "good" ? "checkCircle" : how === "bad" ? "warning" : "clock")); }
    words.textContent = text;
  } };
}

/** Several ranges of the open sheet, with commas between them. */
export function areasHere(host: SheetHost, input: HTMLInputElement): CellArea[] {
  const all = input.value.split(",").map((t) => t.trim()).filter(Boolean).map((t) => areaHere(host, input, t));
  if (!all.length) throw new FieldError(input, "Write cells, as in B2 or B2:D9.");
  return all;
}

export const placeText = (host: SheetHost, p: SheetPlace): string => {
  const name = host.sheets().find((s) => s.index === p.sheet)?.name;
  return p.sheet === host.sheet()?.index || !name ? areaText(p.area) : `${quoteSheet(name)}!${areaText(p.area)}`;
};

export const textInput = (value = "", placeholder = "", label?: string) =>
  el("input", { type: "text", value, placeholder, autocomplete: "off", spellcheck: false, ...(label ? { "aria-label": label } : {}) });

export const field = (label: string, node: HTMLElement, hint?: string) =>
  el("label", { class: "field" }, el("span", {}, label), node, hint ? el("small", {}, hint) : null);

/** What a field of cells takes: one cell, one range, or several with commas between them. */
type Takes = "cell" | "cells" | "ranges";

/** `input` with a button that picks its cells on the sheet. `label` says there which field asks. */
export function pickable(host: SheetHost, label: string, input: HTMLInputElement, takes: Takes = "cells"): HTMLElement {
  return withPick(input, async (now) => {
    const parts = now.split(",").map((t) => t.trim()).filter(Boolean), last = readArea(host, parts.at(-1) ?? "");
    const start = last && last.sheet === host.sheet()?.index ? last.area : { ...host.cell(), rows: 1, columns: 1 };
    const got = await host.pick(label, start, takes === "cell");
    return got && [...(takes === "ranges" ? parts.slice(0, -1) : []), areaText(got)].join(", ");
  });
}

/** A field that holds cells, written or picked on the sheet. */
export const cellsField = (host: SheetHost, label: string, input: HTMLInputElement, hint?: string, takes?: Takes) => field(label, pickable(host, label, input, takes), hint);

export function checkBox(label: string, checked = false): { input: HTMLInputElement; node: HTMLElement } {
  const input = el("input", { type: "checkbox" });
  input.checked = checked;
  return { input, node: el("label", { class: "side-check" }, input, el("span", {}, label)) };
}

export const button = (label: string, onclick: () => void, kind = "") => el("button", { class: `btn${kind ? ` ${kind}` : ""}`, type: "button", onclick }, label);

export interface ToolDialog { form: HTMLFormElement; errors: FormErrors; close(): void }

/** A dialog with one main action. `run` answers with what was done, which a toast says with an
 *  Undo; a refusal stays in the dialog. `other` is a second action at the left of the foot. */
export function toolDialog(host: SheetHost, title: string, lede: string, submitLabel: string, body: (HTMLElement | null)[], run: (sent: () => void) => Promise<string | null>,
  other?: { label: string; run: (sent: () => void) => Promise<string | null> }): ToolDialog {
  const error = el("div", { class: "dialog-error", role: "alert" });
  const submit = el("button", { type: "submit", class: "btn btn-primary" }, submitLabel);
  const act = async (go: typeof run) => {
    if (isBusy(submit)) return;
    errors.clear();
    const free = [submit, ...(more ? [more] : [])].map(busy);
    let open = true;
    const close = () => { if (open) { open = false; modal.close(); host.focus(); } };
    try {
      const said = await go(close);
      close();
      if (said) toast(said, "success", 5000, host.back());
    } catch (x) { free.forEach((f) => f()); if (open) errors.show(x); else toastError(x); }
  };
  const more = other ? button(other.label, () => void act(other.run), "sheet-dialog-other") : null;
  const form = el("form", { class: "dialog sheet-dialog", onsubmit: (e: Event) => { e.preventDefault(); void act(run); } },
    ...dialogParts(title, [el("p", {}, lede), ...body, error], [more, button("Cancel", () => modal.close()), submit], () => modal.close()));
  const errors = formErrors(form, error);
  const modal = openModal(form, () => modal.close());
  return { form, errors, close: () => modal.close() };
}

/** Rows of fields that can be added and taken away. */
export function rowList(label: string, addLabel: string, make: () => HTMLElement[], least = 0): { node: HTMLElement; add: (cells?: HTMLElement[]) => void } {
  const rows = el("div", { class: "what-rows" });
  const add = (cells = make()) => {
    const row = el("div", { class: "what-row", role: "group", "aria-label": label }, ...cells, el("button", { class: "icon-btn", type: "button", title: "Remove", "aria-label": `Remove this ${label.toLowerCase()}`, onclick: () => {
      if (rows.childElementCount <= least) return;
      const next = (row.nextElementSibling ?? row.previousElementSibling)?.querySelector<HTMLElement>("input") ?? more;
      row.remove(); next.focus();
    } }, icon("x")));
    rows.append(row);
    return row;
  };
  const more = el("button", { class: "btn what-add", type: "button", onclick: () => add().querySelector<HTMLElement>("input")?.focus() }, icon("plus"), addLabel);
  return { node: el("div", { class: "what-list" }, rows, more), add: (cells) => { add(cells); } };
}
