// The fields of a pivot table, in the right-hand slot: the columns of its source, and the four
// places they go. Fields are dragged, or placed with their menus; every change is saved at once
// and is one step to undo.

import type { Rpc } from "../api";
import { formatCount, isNumericKind } from "../format";
import { icon, kindIcon } from "../icons";
import type { Aggregate, PivotColumn, PivotField, PivotShow, PivotSpec, PivotValue, PlacedPivot } from "../protocol";
import { busy, dialogParts, el, formDialog, moreBelow, openModal, pointerDrag, showMenu, submenu, type MenuItem, wrong } from "../ui";
import { section } from "./chartpanel";
import type { RightPanel } from "./rightpanel";

interface PivotPanelHost {
  rpc: Rpc;
  right: RightPanel;
  canEdit(): boolean;
  find(id: string): PlacedPivot | undefined;
  /** The pivot as the server has it now. */
  changed(p: PlacedPivot): Promise<void>;
  refresh(p: PlacedPivot): Promise<void>;
  /** Let a person choose what the pivot reads instead of a source that is gone. */
  source(p: PlacedPivot): Promise<void>;
  move(p: PlacedPivot): Promise<void>;
  remove(p: PlacedPivot): Promise<void>;
  leave(): void;
}

const ID = "pivot";
type Place = "filters" | "columns" | "rows" | "values";
const PLACES: { place: Place; label: string; empty: string }[] = [
  { place: "rows", label: "Rows", empty: "Drag row fields here" },
  { place: "columns", label: "Columns", empty: "Drag column fields here" },
  { place: "values", label: "Values", empty: "Drag number fields here" },
  { place: "filters", label: "Filters", empty: "Drag filter fields here" },
];
const SUMMARIES: { value: Aggregate; label: string }[] = [
  { value: "sum", label: "Sum" }, { value: "average", label: "Average" }, { value: "count", label: "Count all" },
  { value: "min", label: "Min" }, { value: "max", label: "Max" }, { value: "count_distinct", label: "Distinct count" },
];
const SHOWS: { value: PivotShow; label: string }[] = [
  { value: "plain", label: "No calculation" }, { value: "percent_of_total", label: "Percent of grand total" },
  { value: "percent_of_row", label: "Percent of row" }, { value: "percent_of_column", label: "Percent of column" },
];
/** Number formats, shown as they write. */
export const FORMATS = [
  { value: "", label: "Automatic" }, { value: "#,##0", label: "1,235" }, { value: "#,##0.00", label: "1,234.56" },
  { value: "$#,##0.00", label: "$1,234.56" }, { value: "0.0%", label: "12.3%" }, { value: "yyyy-mm-dd", label: "2026-11-01" }, { value: "custom", label: "Another format…" },
];

const summary = (a: Aggregate) => SUMMARIES.find((s) => s.value === a)!.label;
const titleOf = (v: PivotValue) => v.name?.trim() || `${summary(v.aggregate)} of ${v.column ?? "rows"}`;
type Entry = PivotField | PivotValue;

export class PivotPanel {
  /** The pivot whose fields are open. */
  shown: string | null = null;
  /** The pivots whose fields a person closed: selecting a cell of one does not open them again. */
  readonly dismissed = new Set<string>();
  /** The panel closes because its pivot is gone, or another sheet is open. */
  private leaving = false;
  /** It closed with the focus in it, which needs a new place then. */
  private inside = false;
  private columns: PivotColumn[] = [];
  private body: HTMLElement | null = null;
  private problem = "";
  /** Why nothing can be read from the source any more: it was deleted. */
  private gone = "";
  private find = "";
  private saving: Promise<void> = Promise.resolve();
  private drawn = "";
  /** How many changes of a pivot are on their way. Its panel is not drawn again before their answers:
   *  it would show a field that was just ticked without its tick. */
  private pending = new Map<PlacedPivot["id"], number>();
  /** Opened on purpose: the focus goes to the fields once they are here. */
  private entering = false;

  constructor(private host: PivotPanelHost) {}

  open(p: PlacedPivot, enter = false): void {
    const { right } = this.host;
    this.entering = enter;
    this.shown = p.id;
    this.dismissed.delete(p.id);
    this.problem = "";
    if (right.openId !== ID) {
      right.open(ID, { title: "Pivot table fields", onClose: (replaced) => { if (this.shown && !replaced && !this.leaving) this.dismissed.add(this.shown); this.shown = null; this.body = null; if (!replaced && (!this.leaving || this.inside)) this.host.leave(); } }, (body) => { this.body = body; });
    }
    this.columns = [];
    this.gone = "";
    void this.read(p, true);
  }

  /** The pivots were read again: show this one as it is now, or close when it is gone. */
  sync(): void {
    if (!this.shown) return;
    const p = this.host.find(this.shown);
    if (!p) { this.leaving = true; this.inside = this.host.right.el.contains(document.activeElement); try { this.host.right.close(ID); } finally { this.leaving = false; } return; }
    if (JSON.stringify(p) !== this.drawn) void this.read(p);
  }

  private async read(p: PlacedPivot, entered = false): Promise<void> {
    if (entered || !this.pending.has(p.id)) this.draw(p);
    let gone = "";
    try { this.columns = await this.host.rpc.call("pivot_columns", { source: p.spec.source }); } catch (e) {
      const { message } = e as Error;
      this.columns = [];
      if (/ (was|were) deleted$/.test(message)) gone = message; else this.problem = message;
    }
    this.gone = gone;
    const now = this.shown === p.id && this.host.find(p.id);
    if (now && !this.pending.has(p.id)) this.draw(now);
  }

  /** Change the fields, after the changes already on their way. */
  private change(edit: (s: PivotSpec) => void): Promise<void> {
    const id = this.shown;
    if (id) this.pending.set(id, (this.pending.get(id) ?? 0) + 1);
    const done = () => { const n = this.pending.get(id!)! - 1; if (n > 0) this.pending.set(id!, n); else this.pending.delete(id!); return !(n > 0); };
    this.saving = this.saving.then(async () => {
      const p = id && this.host.find(id);
      if (!p) { if (id) done(); return; }
      const spec = structuredClone(p.spec);
      // Fields sorted by a value keep that value wherever it goes.
      const sorted = [...spec.rows, ...spec.columns].map((f) => ({ f, by: f.sort?.value === undefined ? undefined : spec.values[f.sort.value] }));
      edit(spec);
      for (const { f, by } of sorted) if (by && f.sort?.value !== undefined && spec.values[f.sort.value] !== by) {
        const at = spec.values.indexOf(by);
        f.sort = at < 0 ? { descending: false } : { ...f.sort, value: at };
      }
      try {
        const next = await this.host.rpc.call("pivot_set", { sheet: p.sheet, pivot: p.id, spec });
        this.problem = "";
        await this.host.changed(next);
      } catch (e) { this.problem = (e as Error).message; }
      const last = done(), now = this.shown === id && this.host.find(p.id);
      if (now && last) this.draw(now);
    });
    return this.saving;
  }

  private entry(spec: PivotSpec, place: Place, column: string): Entry {
    if (place !== "values") return { column, sort: { descending: false } };
    const kind = this.columns.find((c) => c.name === column)?.kind ?? "text";
    const v: PivotValue = { aggregate: isNumericKind(kind) ? "sum" : "count", column, show: "plain" };
    const taken = new Set(spec.values.map((x) => titleOf(x).toLowerCase())), base = titleOf(v);
    for (let i = 2; taken.has(titleOf(v).toLowerCase()); i++) v.name = `${base} ${i}`;
    return v;
  }

  /** Put a field into a place, taking it from where it was. A field may be in Values and
   *  elsewhere at once, and never in Rows and Columns both. */
  private put(column: string, to: Place, at?: number, from?: { place: Place; index: number }): void {
    void this.change((s) => {
      let moved: Entry | undefined, index = at ?? Infinity;
      if (from) {
        [moved] = (s[from.place] as Entry[]).splice(from.index, 1);
        if (from.place === to && from.index < index) index--;
      }
      if (to === "rows" || to === "columns") for (const side of ["rows", "columns"] as const) s[side] = s[side].filter((f) => f.column !== column);
      if (to === "filters") s.filters = s.filters.filter((f) => f.column !== column);
      const same = moved && (from!.place === "values") === (to === "values");
      (s[to] as Entry[]).splice(Math.min(index, s[to].length), 0, same ? moved! : this.entry(s, to, column));
    });
  }

  private draw(p: PlacedPivot): void {
    const body = this.body;
    if (!body) return;
    this.drawn = JSON.stringify(p);
    const off = !this.host.canEdit(), spec = p.spec;
    const focused = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>("[data-key]"), key = focused && body.contains(focused) ? focused.dataset.key : undefined, scroll = body.scrollTop, listed = body.querySelector(".pivot-fields")?.scrollTop ?? 0;
    const uses = (name: string) => PLACES.filter(({ place }) => (spec[place] as { column?: string }[]).some((f) => f.column === name));

    if (this.gone) { this.drawGone(body, p, off); return; }

    const status = el("div", { class: "side-status", role: "status" });
    const trouble = this.problem || (p.problem ? `This is an earlier result: ${p.problem}` : "");
    if (trouble) status.append(el("p", { class: "side-error" }, trouble));
    else if (p.stale) status.append(el("div", { class: "pivot-stale" }, icon("clock"),
      el("p", {}, el("strong", {}, "Out of date"), `“${p.source_name}” has changed since this pivot table was made.`), this.refreshButton(p, "btn btn-primary", "refresh-now")));

    const list = el("div", { class: "pivot-fields", role: "list", "aria-label": "Fields" });
    const fill = () => {
      const wanted = this.find.toLowerCase(), seen = this.columns.filter((c) => c.name.toLowerCase().includes(wanted));
      list.replaceChildren(...seen.slice(0, 200).map((c) => {
        const at = uses(c.name);
        // A tick puts the field where its kind usually goes; taking it off takes it out everywhere.
        const tick = el("input", { type: "checkbox", checked: at.length > 0, disabled: off, "data-key": `use:${c.name}`, "aria-label": `Use ${c.name}` });
        tick.addEventListener("change", () => { if (tick.checked) this.put(c.name, isNumericKind(c.kind) ? "values" : "rows"); else this.takeOut(c.name); });
        const field = el("button", { class: "pivot-field", type: "button", disabled: off, "data-key": `field:${c.name}`, "aria-haspopup": "menu", title: `${c.name}: drag it, or press for a menu` },
          kindIcon(c.kind), el("span", {}, c.name), el("small", {}, at.map((x) => x.label).join(", ")));
        field.addEventListener("click", () => this.menuAt(field, c.name, PLACES.map(({ place, label }) => ({ label: `Add to ${label}`, checked: place !== "values" && at.some((x) => x.place === place), action: () => this.put(c.name, place) }))));
        this.drags(field, c.name);
        return el("div", { class: "pivot-use", role: "listitem" }, tick, field);
      }));
      if (seen.length > 200) list.append(el("p", { class: "side-note" }, `${formatCount(seen.length - 200)} more. Type to find them.`));
      if (!seen.length && this.columns.length) list.append(el("p", { class: "side-note" }, "No field has that name."));
    };
    fill();
    const search = this.columns.length > 8 ? el("input", { class: "side-input", type: "search", placeholder: "Find a field", "aria-label": "Find a field", value: this.find, "data-key": "find" }) : null;
    search?.addEventListener("input", () => { this.find = search.value; fill(); });

    const places = PLACES.map(({ place, label, empty }) => {
      const entries = spec[place] as Entry[];
      const chips = entries.map((f, i) => {
        const value = place === "values" ? (f as PivotValue) : null, field = value ? null : (f as PivotField);
        const name = value ? titleOf(value) : field!.column;
        const note = value ? (value.show && value.show !== "plain" ? SHOWS.find((s) => s.value === value.show)!.label : "")
          : field!.items ? `${formatCount(field!.items.length)} chosen` : field!.sort?.value !== undefined ? `by ${titleOf(spec.values[field!.sort.value] ?? spec.values[0])}` : field!.sort?.descending ? "Z to A" : "";
        const chip = el("button", { class: "pivot-chip", type: "button", disabled: off, "data-key": `${place}:${i}`, "data-index": i, "aria-haspopup": "menu", title: `${name}: drag it, or press for its settings` },
          el("span", {}, name), note ? el("small", {}, note) : null, icon("chevron", 12));
        chip.addEventListener("click", () => this.menuAt(chip, name, value ? this.valueItems(spec, i) : this.fieldItems(p, place as Exclude<Place, "values">, i)));
        this.drags(chip, name, { place, index: i, column: (f as { column?: string }).column });
        return chip;
      });
      return el("div", { class: "pivot-place", role: "group", "aria-label": label, "data-place": place }, el("h3", {}, label), ...(chips.length ? chips : [el("p", { class: "side-note" }, empty)]));
    });

    const check = (label: string, of: "subtotals" | "total_row" | "total_column" | "slicers") => {
      const box = el("input", { type: "checkbox", checked: spec[of], disabled: off, "data-key": of });
      box.addEventListener("change", () => void this.change((s) => { s[of] = box.checked; }));
      return el("label", { class: "side-check" }, box, label);
    };
    const areas = el("div", { class: "pivot-places" }, ...places);
    const act = (label: string, run: () => Promise<void>, cls = "btn") => el("button", { class: cls, type: "button", disabled: off, "data-key": label, onclick: () => void run() }, label);
    body.classList.add("side-form");
    body.replaceChildren(
      ...(status.childNodes.length ? [status] : []),
      el("div", { class: "side-status pivot-from" }, el("p", {}, "From ", el("strong", {}, p.source_name)), this.refreshButton(p, "btn", "refresh")),
      section(this.columns.length ? `Fields (${formatCount(this.columns.length)})` : "Fields", el("p", { class: "side-note" }, "Tick a field to use it, or drag it to a box."), search, list), areas,
      section("Totals", check("Subtotals", "subtotals"), check("Grand total row", "total_row"), check("Grand total column", "total_column")),
      ...(spec.source.from === "table" ? [section("Slicers", check("Use slicers of the source table", "slicers"))] : []),
      el("div", { class: "side-actions side-actions-start" }, act("Move…", () => this.host.move(p)), act("Delete…", () => this.host.remove(p))));
    moreBelow(list);
    list.scrollTop = listed;
    body.scrollTop = scroll;
    if (key) body.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });
    else if (this.entering && this.columns.length) (search ?? body.querySelector<HTMLElement>(".pivot-field"))?.focus({ preventScroll: true });
    if (this.columns.length) this.entering = false;
  }

  /** The source is gone: the numbers stay, and there are two ways on. */
  private drawGone(body: HTMLElement, p: PlacedPivot, off: boolean): void {
    const act = (label: string, cls: string, run: () => Promise<void>) => el("button", { class: cls, type: "button", disabled: off, "data-key": label, onclick: () => void run() }, label);
    const { source } = p.spec;
    body.classList.add("side-form");
    body.replaceChildren(el("div", { class: "side-status", role: "status" }, el("div", { class: "pivot-stale" }, icon("clock"),
      el("p", {}, el("strong", {}, source.from === "table" ? `The table “${source.table}” was deleted` : "The cells it reads were deleted"), "The pivot table shows its last numbers and cannot be refreshed."),
      act("Choose another source…", "btn btn-primary", () => this.host.source(p)), act("Delete pivot table…", "btn", () => this.host.remove(p)))));
    if (this.entering) body.querySelector<HTMLElement>("button")?.focus({ preventScroll: true });
    this.entering = false;
  }

  private refreshButton(p: PlacedPivot, cls: string, key: string): HTMLButtonElement {
    const button = el("button", { class: cls, type: "button", disabled: !this.host.canEdit(), "data-key": key }, "Refresh");
    button.addEventListener("click", async () => { const done = busy(button); await this.host.refresh(p); done(); });
    return button;
  }

  /** Take a field out of every place it stands in. */
  private takeOut(column: string): void {
    void this.change((s) => { for (const { place } of PLACES) (s[place] as Entry[]) = (s[place] as Entry[]).filter((f) => f.column !== column); });
  }

  private menuAt(button: HTMLElement, label: string, items: MenuItem[]): void {
    const r = button.getBoundingClientRect();
    showMenu(items, r.left, r.bottom + 4, { label, above: r.top - 4 });
  }

  private moves(place: Place, i: number, column: string | undefined, count: number): MenuItem[] {
    const step = (by: number) => void this.change((s) => { const l = s[place] as Entry[]; l.splice(i + by, 0, ...l.splice(i, 1)); });
    return [
      "sep",
      { label: "Move up", icon: "arrowUp", disabled: i === 0, action: () => step(-1) },
      { label: "Move down", icon: "arrowDown", disabled: i === count - 1, action: () => step(1) },
      ...(column ? PLACES.filter((x) => x.place !== place).map((x): MenuItem => ({ label: `Move to ${x.label}`, action: () => this.put(column, x.place, undefined, { place, index: i }) })) : []),
      "sep",
      { label: "Remove", danger: true, action: () => void this.change((s) => { s[place].splice(i, 1); }) },
    ];
  }

  private fieldItems(p: PlacedPivot, place: Exclude<Place, "values">, i: number): MenuItem[] {
    const spec = p.spec, f = spec[place][i];
    const kind = this.columns.find((c) => c.name === f.column)?.kind ?? "text";
    const ends = isNumericKind(kind) ? ["smallest to largest", "largest to smallest"] : kind === "date" || kind === "datetime" ? ["oldest to newest", "newest to oldest"] : ["A to Z", "Z to A"];
    const sort = (descending: boolean, value?: number): MenuItem => {
      const label = value === undefined ? `Sort ${ends[+descending]}` : `Sort by ${titleOf(spec.values[value])}, ${descending ? "largest to smallest" : "smallest to largest"}`;
      return { label, checked: !!f.sort?.descending === descending && f.sort?.value === value, action: () => void this.change((s) => { s[place][i].sort = { descending, ...(value === undefined ? {} : { value }) }; }) };
    };
    return [
      { label: "Choose items…", icon: "filter", hint: f.items ? `${formatCount(f.items.length)} chosen` : "All", action: () => void this.chooseItems(p, place, i) },
      ...(place === "filters" ? [] : ["sep" as const, sort(false), sort(true), ...spec.values.flatMap((_, v) => [sort(true, v), sort(false, v)])]),
      ...this.moves(place, i, f.column, spec[place].length),
    ];
  }

  private valueItems(spec: PivotSpec, i: number): MenuItem[] {
    const v = spec.values[i], numeric = isNumericKind(this.columns.find((c) => c.name === v.column)?.kind ?? "text");
    const set = (patch: (v: PivotValue) => void) => void this.change((s) => {
      patch(s.values[i]);
      // A name made to tell two values apart may be needed again.
      const mine = s.values[i], taken = new Set(s.values.filter((x) => x !== mine).map((x) => titleOf(x).toLowerCase())), base = titleOf(mine);
      for (let n = 2; taken.has(titleOf(mine).toLowerCase()); n++) mine.name = `${base} ${n}`;
    });
    const own = v.name && !SUMMARIES.some((s) => v.name!.startsWith(`${s.label} of `));
    return [
      submenu("Summarize by", SUMMARIES.map((s): MenuItem => ({ label: s.label, checked: v.aggregate === s.value,
        disabled: !v.column && s.value !== "count" ? "Needs a column" : !numeric && (s.value === "sum" || s.value === "average") && "Needs numbers",
        action: () => set((x) => { x.aggregate = s.value; if (!own) delete x.name; }) })), { hint: summary(v.aggregate) }),
      submenu("Show values as", SHOWS.map((s): MenuItem => ({ label: s.label, checked: (v.show ?? "plain") === s.value, action: () => set((x) => { x.show = s.value; }) })), { hint: SHOWS.find((s) => s.value === (v.show ?? "plain"))!.label }),
      "sep",
      { label: "Name and number format…", action: () => void this.nameAndFormat(v, set) },
      ...this.moves("values", i, v.column, spec.values.length),
    ];
  }

  private async nameAndFormat(v: PivotValue, set: (patch: (v: PivotValue) => void) => void): Promise<void> {
    const code = v.format ?? "", known = FORMATS.some((f) => f.value === code);
    const got = await formDialog("Value settings", [
      { name: "name", label: "Name", value: v.name ?? "", placeholder: titleOf({ ...v, name: undefined }) },
      { name: "format", label: "Number format", type: "select", value: known ? code : "custom", options: FORMATS },
      { name: "code", label: "Format code", value: known ? "" : code, mono: true, placeholder: "0.000", when: (x) => x.format === "custom" },
    ], "Save", (x) => (x.format === "custom" && !x.code.trim() ? wrong("code", "Write a format code, for example 0.000.") : null), { parts: [] });
    if (!got) return;
    const format = got.format === "custom" ? got.code.trim() : got.format;
    set((x) => { if (got.name.trim()) x.name = got.name.trim(); else delete x.name; if (format) x.format = format; else delete x.format; });
  }

  /** Which items of a field are kept. */
  private async chooseItems(p: PlacedPivot, place: Exclude<Place, "values">, i: number): Promise<void> {
    const f = p.spec[place][i];
    let all: (string | null)[], truncated: boolean;
    try { ({ items: all, truncated } = await this.host.rpc.call("pivot_items", { source: p.spec.source, column: f.column })); } catch (e) { this.problem = (e as Error).message; this.draw(p); return; }
    // Items chosen before stay in the list, though the source may not have them now.
    all = [...all, ...(f.items ?? []).filter((x) => !all.includes(x))];
    const kept = new Set(f.items ?? all);
    const list = el("div", { class: "pivot-items", role: "group", "aria-label": `Items of ${f.column}` }), error = el("div", { class: "dialog-error", role: "alert" });
    const search = el("input", { type: "search", placeholder: "Find an item", "aria-label": "Find an item" });
    const seen = () => all.filter((x) => (x ?? "(blank)").toLowerCase().includes(search.value.toLowerCase()));
    const fill = () => list.replaceChildren(...seen().map((x) => {
      const box = el("input", { type: "checkbox", checked: kept.has(x) });
      box.addEventListener("change", () => { if (box.checked) kept.add(x); else kept.delete(x); });
      return el("label", { class: "side-check" }, box, x ?? "(blank)");
    }));
    search.addEventListener("input", fill);
    const every = (on: boolean) => el("button", { class: "btn", type: "button", onclick: () => { for (const x of seen()) if (on) kept.add(x); else kept.delete(x); fill(); } }, on ? "Select all" : "Select none");
    fill();
    const save = () => {
      if (!kept.size) { error.textContent = "Keep at least one item."; return; }
      const whole = !truncated && all.every((x) => kept.has(x));
      modal.close();
      void this.change((s) => { const field = s[place][i]; if (whole) delete field.items; else field.items = all.filter((x) => kept.has(x)); });
    };
    const box = el("form", { class: "dialog sheet-dialog", onsubmit: (e: Event) => { e.preventDefault(); save(); } }, ...dialogParts(`Filter ${f.column}`, [
      search, el("div", { class: "side-actions side-actions-start" }, every(true), every(false)), moreBelow(list),
      truncated ? el("p", { class: "side-note" }, `The first ${formatCount(all.length)} items. When you apply, only the ticked ones are kept.`) : null, error,
    ], [el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Cancel"), el("button", { class: "btn btn-primary", type: "submit" }, "Apply")], () => modal.close()));
    const modal = openModal(box, () => modal.close());
    search.focus();
  }

  /** Drag a field to a place; a press that does not move stays a click. */
  private drags(node: HTMLElement, label: string, from?: { place: Place; index: number; column?: string }): void {
    node.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || (node as HTMLButtonElement).disabled) return;
      const x = e.clientX, y = e.clientY;
      let ghost: HTMLElement | null = null, over: HTMLElement | null = null, at = 0;
      const mark = el("div", { class: "pivot-drop" });
      node.addEventListener("pointercancel", () => { over = null; done(); }, { once: true });
      const done = () => { ghost?.remove(); mark.remove(); over?.removeAttribute("data-over"); };
      pointerDrag(node, e, (m) => {
        if (!ghost) {
          if (Math.hypot(m.clientX - x, m.clientY - y) < 5) return;
          ghost = el("div", { class: "pivot-chip pivot-ghost", "aria-hidden": "true" }, el("span", {}, label));
          document.body.append(ghost);
        }
        ghost.style.transform = `translate(${m.clientX + 8}px, ${m.clientY + 8}px)`;
        const hit = document.elementsFromPoint(m.clientX, m.clientY).map((n) => n.closest<HTMLElement>(".pivot-place")).find(Boolean) ?? null;
        // Counting rows of no column can only stand in Values.
        const to = hit && (from && !from.column && hit.dataset.place !== "values") ? null : hit;
        if (to !== over) { over?.removeAttribute("data-over"); over = to; over?.setAttribute("data-over", ""); }
        mark.remove();
        if (!over) return;
        const chips = [...over.querySelectorAll<HTMLElement>(".pivot-chip")];
        const next = chips.findIndex((c) => { const r = c.getBoundingClientRect(); return m.clientY < r.top + r.height / 2; });
        at = next < 0 ? chips.length : next;
        if (chips[at]) chips[at].before(mark); else over.append(mark);
      }, () => {
        const to = over?.dataset.place as Place | undefined, dragged = !!ghost;
        done();
        if (!dragged) return;
        // The click that ends a drag is not a press of the button.
        const stop = (c: Event) => { c.stopPropagation(); c.preventDefault(); };
        node.addEventListener("click", stop, { capture: true, once: true });
        setTimeout(() => node.removeEventListener("click", stop, { capture: true }), 0);
        if (!to) { if (from) void this.change((s) => { s[from.place].splice(from.index, 1); }); return; }
        if (from && !from.column) { void this.change((s) => { const [v] = s.values.splice(from.index, 1); s.values.splice(at > from.index ? at - 1 : at, 0, v); }); return; }
        this.put(from?.column ?? label, to, at, from);
      });
    });
  }
}
