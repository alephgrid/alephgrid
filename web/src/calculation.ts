// When the workbook calculates: with every change, or when someone asks. While it waits, the
// status row says that results may be out of date. The options are the workbook's: everyone has them.
import type { Rpc } from "./api";
import type { BookLinks, CalculationState } from "./protocol";
import { columnLetter, formatCount } from "./format";
import { dialogParts, el, formErrors, openModal, toast, toastError, type MenuItem } from "./ui";

export interface CalculationHost {
  rpc: Rpc;
  /** The open sheet's index. */
  sheet(): number | null;
  sheetName(index: number): string;
  /** Why this person cannot change the workbook, or false. */
  locked(): false | string;
  /** Results are others now. */
  refresh(): Promise<void>;
  goTo(sheet: number, row: number, column: number): Promise<void>;
  focus(): void;
  /** The marker came or went: fit the status row. */
  marked(): void;
}

export class CalculationControl {
  private state: CalculationState | null = null;
  private timer = 0;
  private asked = 0;
  readonly el = el("button", { class: "status-chip status-stale", type: "button", hidden: true, onclick: () => void this.now() },
    el("span", {}, "Results may be out of date"), el("b", {}, "Calculate now"));

  constructor(private host: CalculationHost) {}

  dispose(): void { clearTimeout(this.timer); this.asked++; }

  menuItems(none: false | string): MenuItem[] {
    const locked = none || this.host.locked();
    return [
      { label: "Calculate now", hint: "F9", disabled: locked, action: () => void this.now() },
      { label: "Calculate sheet", hint: "⇧F9", disabled: locked, action: () => void this.sheetNow() },
      { label: "Calculate automatically", toggle: true, checked: !this.state?.options.manual, disabled: locked, action: () => void this.setManual(!this.state?.options.manual) },
      { label: "Calculation options…", disabled: none, action: () => void this.options() },
      { label: "Links to other workbooks…", disabled: none, action: () => void this.links() },
    ];
  }

  /** Ask how things are, soon: many changes in a row are one question. */
  soon(): void {
    clearTimeout(this.timer);
    this.timer = window.setTimeout(() => void this.load(), 120);
  }

  /** After a change of cells: only a workbook that waits to be asked can be out of date by it. */
  changed(): void { if (this.state?.options.manual) this.soon(); }

  private async load(): Promise<void> {
    const mine = ++this.asked;
    try {
      const state = await this.host.rpc.call("calculation", {});
      if (mine === this.asked) this.show(state);
    } catch { /* the marker stays as it was; the next change asks again */ }
  }

  private show(state: CalculationState): void {
    this.state = state;
    const marked = state.options.manual && state.pending;
    this.el.title = this.host.locked() || "This workbook calculates only when someone asks (F9)";
    this.el.toggleAttribute("disabled", !!this.host.locked());
    if (this.el.hidden === !marked) return;
    this.el.hidden = !marked;
    this.host.marked();
  }

  private async run(what: () => Promise<CalculationState>): Promise<boolean> {
    const locked = this.host.locked();
    if (locked) { toast(locked, "error"); return false; }
    try {
      const state = await what();
      this.asked++;
      this.show(state);
      await this.host.refresh();
      return true;
    } catch (e) { toastError(e); return false; }
  }

  async now(): Promise<void> {
    if (await this.run(() => this.host.rpc.call("calculate", {}))) toast("Calculated");
    this.host.focus();
  }

  async sheetNow(): Promise<void> {
    const sheet = this.host.sheet();
    if (sheet === null) return;
    if (await this.run(() => this.host.rpc.call("calculate", { sheet }))) toast(`Calculated ${this.host.sheetName(sheet)}`);
    this.host.focus();
  }

  private async setManual(manual: boolean): Promise<void> {
    await this.load();
    if (!this.state) return;
    const options = { ...this.state.options, manual };
    if (await this.run(() => this.host.rpc.call("set_calculation", { options })))
      toast(manual ? "Formulas now keep their results until you calculate (F9)" : "Formulas now follow every change");
    this.host.focus();
  }

  async options(): Promise<void> {
    await this.load();
    if (!this.state) { toast("The calculation options could not be read. Try again.", "error"); return; }
    const o = this.state.options, locked = this.host.locked();
    const radio = (value: string, on: boolean) => el("input", { type: "radio", name: "calc-mode", value, checked: on, disabled: !!locked });
    const automatic = radio("automatic", !o.manual), manual = radio("manual", o.manual);
    const iterate = el("input", { type: "checkbox", checked: o.iterate, disabled: !!locked });
    const rounds = el("input", { type: "text", inputmode: "numeric", value: String(o.max_rounds), autocomplete: "off" });
    const change = el("input", { type: "text", inputmode: "decimal", value: String(o.max_change), autocomplete: "off" });
    const sync = () => { rounds.disabled = change.disabled = !iterate.checked || !!locked; };
    iterate.addEventListener("change", sync); sync();
    const error = el("div", { class: "dialog-error", role: "alert" });
    const choice = (input: HTMLElement, label: string, about: string) => el("label", { class: "calc-choice" }, input, el("span", {}, label, el("small", {}, about)));
    const form = el("form", { class: "dialog sheet-dialog calc-dialog", onsubmit: async (e: Event) => {
      e.preventDefault();
      const max_rounds = Number(rounds.value.trim()), max_change = Number(change.value.trim());
      if (iterate.checked && !(Number.isInteger(max_rounds) && max_rounds >= 1 && max_rounds <= 32767)) { errors.show("Write a whole number from 1 to 32767.", rounds); return; }
      if (iterate.checked && !(change.value.trim() && Number.isFinite(max_change) && max_change >= 0)) { errors.show("Write a number, 0 or more.", change); return; }
      const options = { manual: manual.checked, iterate: iterate.checked, ...(iterate.checked ? { max_rounds, max_change } : { max_rounds: o.max_rounds, max_change: o.max_change }) };
      if (await this.run(() => this.host.rpc.call("set_calculation", { options }))) { modal.close(); this.host.focus(); }
    } }, ...dialogParts("Calculation options", [
      el("fieldset", { class: "calc-group" }, el("legend", {}, "Formulas in cells"),
        choice(automatic, "Automatic", "They follow every change."),
        choice(manual, "Manual", "They keep their results until someone calculates: F9 for all sheets, Shift+F9 for this one.")),
      el("fieldset", { class: "calc-group" }, el("legend", {}, "Circular references"),
        choice(iterate, "Allow circular references", "A formula may read its own result. Off, it is an error."),
        el("div", { class: "calc-numbers" },
          el("label", { class: "field" }, el("span", {}, "Maximum rounds"), rounds),
          el("label", { class: "field" }, el("span", {}, "Stop when changes are smaller than"), change))),
      el("p", { class: "dialog-note" }, "These are the workbook's options, for everyone who opens it. Formulas of Tables always follow their data."),
      error],
      locked ? [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Close")]
        : [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), el("button", { class: "btn btn-primary", type: "submit" }, "Save")],
      () => modal.close()));
    const errors = formErrors(form, error);
    const modal = openModal(form, () => modal.close());
    (o.manual ? manual : automatic).focus();
  }

  /** The cells whose values came from other workbooks. */
  async links(): Promise<void> {
    let found: BookLinks;
    const read = () => this.host.rpc.call("book_links", {});
    try { found = await read(); } catch (e) { toastError(e); return; }
    const body = el("div", { class: "book-links" }), error = el("div", { class: "dialog-error", role: "alert" });
    const all = el("button", { class: "btn", type: "button", onclick: () => void drop() }, "Break all links");
    const close = el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Close");
    const drop = async (book?: string) => {
      error.textContent = "";
      try {
        const n = await this.host.rpc.call("book_links_break", book === undefined ? {} : { book });
        toast(`${n === 1 ? "1 cell is" : `${formatCount(n)} cells are`} now an ordinary value. Undo brings the link back.`, "success");
        found = await read();
        paint();
        close.focus();
      } catch (e) { error.textContent = (e as Error).message; }
    };
    const paint = () => {
      const locked = this.host.locked(), books = [...new Set(found.links.flatMap((l) => l.books))];
      all.hidden = !books.length || !!locked;
      body.replaceChildren(...(books.length ? [
        el("p", { class: "dialog-note" }, "These cells link to other workbooks. They keep their last values and do not update."),
        ...books.map((book) => {
          const cells = found.links.filter((l) => l.books.includes(book));
          return el("section", { class: "book-link", "aria-label": book },
            el("header", {}, el("h3", {}, book), el("span", {}, cells.length === 1 ? "1 cell" : `${formatCount(cells.length)} cells`),
              locked ? null : el("button", { class: "btn btn-small", type: "button", onclick: () => void drop(book) }, "Break links")),
            el("div", { class: "book-link-cells", role: "table", "aria-label": `Cells that read ${book}` },
              ...cells.slice(0, 200).map((l) => el("div", { role: "row" },
                el("span", { role: "cell" }, el("button", { class: "book-link-go", type: "button", onclick: () => { modal.close(); void this.host.goTo(l.sheet, l.row, l.column); } }, `${this.host.sheetName(l.sheet)}!${columnLetter(l.column)}${l.row + 1}`)),
                el("code", { role: "cell", title: l.formula }, l.formula), el("span", { role: "cell", class: "book-link-value", title: l.value }, l.value || "Empty"))),
              cells.length > 200 ? el("p", { class: "dialog-note" }, `And ${cells.length - 200} more.`) : null));
        }),
        found.count > found.links.length ? el("p", { class: "dialog-note" }, `${formatCount(found.count)} cells in all; the first ${formatCount(found.links.length)} are listed.`) : null,
      ].filter((n) => n !== null) : [el("p", { class: "dialog-note" }, "No cell has a value from another workbook. When an imported file reads other workbooks, those cells are listed here.")]));
    };
    const dialog = el("div", { class: "dialog sheet-dialog book-links-dialog" }, ...dialogParts("Links to other workbooks", [body, error], [all, close], () => modal.close()));
    paint();
    const modal = openModal(dialog, () => modal.close());
    close.focus();
  }
}
