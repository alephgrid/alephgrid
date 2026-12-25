// U.16: the column header filter popup of a Table. Lists the column's distinct values with
// their counts (bounded, counted on the server over the whole table, honouring the other
// columns' filters), with search, select all, sort and clear. Condition filters ("greater
// than", "contains", …) stay available as the advanced option.

import type { Column, ColumnValues, Filter, FilterOp, ViewSpec } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { icon } from "./icons";
import { el } from "./ui";
import { formatCount, isNumericKind } from "./format";
import { colorSection, type ColorChoice } from "./filtercolors";

export interface FilterPopupHost {
  values(spec: ViewSpec, column: string, search: string): Promise<ColumnValues>;
  apply(spec: ViewSpec): Promise<void>;
  /** The conditions a column can be filtered by ("is greater than", …), shown under the values. */
  conditions?: { value: FilterOp; label: string; needsValue: boolean }[];
  /** A value as its column shows it; left out, as it is stored. */
  show?(value: string): string;
  /** The colours of the column, to filter or sort by. */
  colors?(): Promise<ColorChoice[]>;
  /** A filter by colour is on: it can be cleared here. */
  colored?: boolean;
  /** The column's heading and what it holds, when `column` does not say (cells of a sheet). */
  title?: string;
  kind?: Column["kind"];
  /** More about the filter, behind the question mark. */
  help?: string;
}

const EMPTY = "\u0000empty";

let open: { close: () => void } | null = null;

/** What a sort up and down is called for this kind of values, everywhere. */
export function sortWords(kind: Column["kind"]): [string, string] {
  return isNumericKind(kind) ? ["Smallest to largest", "Largest to smallest"]
    : kind === "date" || kind === "datetime" ? ["Oldest to newest", "Newest to oldest"]
    : kind === "bool" ? ["False first", "True first"] : ["A to Z", "Z to A"];
}

/** The same inside a sentence or after "Sort:". */
export function sortPhrase(kind: Column["kind"], desc: boolean): string {
  const word = sortWords(kind)[desc ? 1 : 0];
  return word.includes("Z") ? word : word.toLowerCase();
}

/** What a column of ordinary cells holds, from the text of the first ones that have any. */
export function guessKind(cells: { text: string; words: boolean }[]): Column["kind"] {
  const some = cells.filter((c) => c.text).slice(0, 20);
  if (!some.length || some.some((c) => c.words)) return "text";
  // A date is a number that is shown with its parts apart, or with the name of a month.
  return some.every((c) => /^\d{1,4}[-/.]\d{1,2}[-/.]\d{1,4}\b|\b[A-Z][a-z]{2,8}\b.*\d/.test(c.text)) ? "date" : "number";
}

export function closeFilterPopup(): void {
  open?.close();
}

/** Open the popup for `column` of `spec` at (x, y). */
export function filterPopup(column: Column, spec: ViewSpec, x: number, y: number, host: FilterPopupHost, returnFocus?: { focus(): void } | null): void {
  closeFilterPopup();
  const current = spec.filters.find((f) => f.column === column.name && f.op === "in");
  const others = spec.filters.filter((f) => !(f.column === column.name && f.op === "in"));
  const chosen = new Set<string>(Array.isArray(current?.value) ? (current!.value as (string | null)[]).map((v) => (v === null ? EMPTY : String(v))) : []);
  let allChosen = !current;
  let loaded: ColumnValues | null = null;
  let seq = 0;

  const search = el("input", { type: "search", class: "fp-search", placeholder: "Search values", "aria-label": `Search values of ${host.title ?? column.name}` }) as HTMLInputElement;
  const all = el("input", { type: "checkbox", "aria-label": "Select all" }) as HTMLInputElement;
  const list = el("div", { class: "fp-list", role: "group", "aria-label": `Values of ${host.title ?? column.name}` });
  const note = el("span", { "aria-live": "polite" });
  const [up, down] = sortWords(host.kind ?? column.kind);
  const sorted = spec.sort[0]?.column === column.name ? spec.sort[0].desc : null;
  const sortAsc = el("button", { class: "btn fp-sort", type: "button", "aria-pressed": String(sorted === false) }, icon("arrowUp", 14), up);
  const sortDesc = el("button", { class: "btn fp-sort", type: "button", "aria-pressed": String(sorted === true) }, icon("arrowDown", 14), down);
  // A condition of this column that is on already shows here, to be changed.
  const was = spec.filters.find((f) => f.column === column.name && f.op !== "in");
  const conditions = host.conditions ?? [];
  const op = selectBox({ "aria-label": "Condition" }, el("option", { value: "" }, "No condition"), ...conditions.map((c) => el("option", { value: c.value }, c.label)));
  const operand = el("input", { type: "text", "aria-label": "Value of the condition", placeholder: "Value", autocomplete: "off", spellcheck: "false" });
  const needs = () => conditions.find((c) => c.value === op.value)?.needsValue ?? false;
  if (was) { op.value = was.op; operand.value = was.value === null || was.value === undefined ? "" : String(was.value); }
  operand.disabled = !needs();
  op.addEventListener("change", () => { operand.disabled = !needs(); if (needs()) operand.focus(); });
  const clear = el("button", { class: "btn btn-ghost", type: "button", disabled: !host.colored && !spec.filters.some((f) => f.column === column.name) }, "Clear filter");
  const cancel = el("button", { class: "btn", type: "button" }, "Cancel");
  const apply = el("button", { class: "btn btn-primary", type: "button" }, "Apply");

  const colors = el("div", { hidden: true });
  const popup = el("div", { class: "filter-popup", role: "dialog", "aria-label": `Filter ${host.title ?? column.name}`, "aria-modal": "false" },
    el("h2", { class: "fp-title", title: host.title ?? column.name }, `Filter ${host.title ?? column.name}`),
    el("div", { class: "fp-sorts" }, sortAsc, sortDesc),
    search,
    el("div", { class: "fp-values" }, el("label", { class: "fp-all" }, all, el("span", {}, "Select all")), list),
    el("div", { class: "fp-note" }, note, host.help ? el("button", { class: "fp-help", type: "button", title: host.help, "aria-label": host.help }, icon("help", 14)) : null),
    conditions.length ? el("div", { class: "fp-condition" }, el("span", {}, "Or by condition"), op, operand) : null,
    colors,
    el("div", { class: "fp-actions" }, clear, el("span", { class: "fp-spacer" }), cancel, apply),
  );

  const isChosen = (key: string) => allChosen || chosen.has(key);
  const syncAll = () => {
    const keys = (loaded?.values ?? []).map((v) => (v.value === null ? EMPTY : v.value));
    const n = keys.filter(isChosen).length;
    all.checked = keys.length > 0 && n === keys.length;
    all.indeterminate = n > 0 && n < keys.length;
  };
  const render = () => {
    const values = loaded?.values ?? [];
    // As the cells show them. Two values that would read the same are written in full.
    const shown = values.map((v) => (v.value === null ? "(Empty)" : v.value === "" ? "(Blank text)" : host.show?.(v.value) ?? v.value));
    const seen = new Map<string, number>();
    for (const t of shown) seen.set(t, (seen.get(t) ?? 0) + 1);
    list.replaceChildren(...values.map((v, i) => {
      const key = v.value === null ? EMPTY : v.value;
      const box = el("input", { type: "checkbox", checked: isChosen(key) }) as HTMLInputElement;
      box.addEventListener("change", () => {
        if (allChosen) {
          allChosen = false;
          for (const w of values) chosen.add(w.value === null ? EMPTY : w.value);
        }
        if (box.checked) chosen.add(key); else chosen.delete(key);
        syncAll();
      });
      return el("label", { class: "fp-item" }, box,
        el("span", { class: v.value === null ? "fp-value fp-empty" : "fp-value" }, seen.get(shown[i])! > 1 && v.value ? v.value : shown[i]),
        el("span", { class: "fp-count" }, formatCount(v.count)));
    }));
    if (!loaded) note.textContent = "Loading values…";
    else if (!values.length) note.textContent = search.value ? "No value matches." : "No values.";
    else note.textContent = loaded.truncated
      ? `Showing ${formatCount(values.length)} of ${formatCount(loaded.distinct)} values; search to find others.`
      : `${formatCount(loaded.distinct)} values in ${formatCount(loaded.rows)} rows.`;
    syncAll();
  };
  const load = async () => {
    const mine = ++seq;
    try {
      const out = await host.values({ ...spec, filters: others }, column.name, search.value);
      if (mine !== seq) return;
      loaded = out;
    } catch (e) {
      if (mine !== seq) return;
      loaded = { values: [], distinct: 0, rows: 0, truncated: false };
      note.textContent = (e as Error).message;
      return;
    }
    render();
  };

  let timer = 0;
  search.addEventListener("input", () => { window.clearTimeout(timer); timer = window.setTimeout(load, 200); });
  all.addEventListener("change", () => {
    const keys = (loaded?.values ?? []).map((v) => (v.value === null ? EMPTY : v.value));
    if (!search.value) {
      allChosen = all.checked;
      chosen.clear();
    } else {
      if (allChosen) { allChosen = false; }
      for (const k of keys) if (all.checked) chosen.add(k); else chosen.delete(k);
    }
    render();
  });

  const finish = async (next: ViewSpec | null) => {
    close();
    if (next) await host.apply(next);
  };
  sortAsc.addEventListener("click", () => finish({ ...spec, sort: [{ column: column.name, desc: false }] }));
  sortDesc.addEventListener("click", () => finish({ ...spec, sort: [{ column: column.name, desc: true }] }));
  clear.addEventListener("click", () => finish({ ...spec, filters: spec.filters.filter((f) => f.column !== column.name) }));
  cancel.addEventListener("click", () => close());
  apply.addEventListener("click", () => {
    if (needs() && !operand.value.trim()) { operand.focus(); operand.setAttribute("aria-invalid", "true"); return; }
    // The condition shown takes the place of the one this popup opened with.
    const others = spec.filters.filter((f) => f !== was && !(f.column === column.name && f.op === "in"));
    if (op.value) others.push({ column: column.name, op: op.value as FilterOp, value: (needs() ? operand.value.trim() : null) as Filter["value"] });
    if (allChosen && !search.value) return finish({ ...spec, filters: others });
    const keys = allChosen ? (loaded?.values ?? []).map((v) => (v.value === null ? EMPTY : v.value)) : [...chosen];
    const value = keys.map((k) => (k === EMPTY ? null : k));
    const filter: Filter = { column: column.name, op: "in", value: value as unknown as Filter["value"] };
    return finish({ ...spec, filters: [...others, filter] });
  });

  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(); }
    if (e.key === "Enter" && (e.target === search || e.target === operand)) { e.preventDefault(); apply.click(); }
    if (e.key === "Tab") {
      const f = [...popup.querySelectorAll<HTMLElement>("button:not([disabled]), input")];
      const i = f.indexOf(document.activeElement as HTMLElement);
      if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
      else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0].focus(); }
    }
  };
  const onDown = (e: MouseEvent) => { if (!popup.contains(e.target as Node) && !(e.target as Element).closest?.(".menu")) close(); };
  popup.addEventListener("keydown", onKey);
  let listenTimer = 0;
  const close = () => {
    if (!popup.isConnected) return;
    popup.remove();
    clearTimeout(listenTimer);
    document.removeEventListener("mousedown", onDown, true);
    open = null;
    returnFocus?.focus();
  };
  open = { close };
  document.body.append(popup);
  const w = Math.min(320, window.innerWidth - 16);
  popup.style.width = `${w}px`;
  popup.style.left = `${Math.max(8, Math.min(x, window.innerWidth - w - 8))}px`;
  popup.style.top = `${Math.max(8, Math.min(y, window.innerHeight - popup.offsetHeight - 8))}px`;
  listenTimer = window.setTimeout(() => document.addEventListener("mousedown", onDown, true));
  render();
  search.focus();
  void load();
  void host.colors?.().then((all) => {
    const section = colorSection(all, close);
    if (!section || !popup.isConnected) return;
    colors.replaceWith(section);
    // It grew: keep all of it in the window.
    popup.style.top = `${Math.max(8, Math.min(y, window.innerHeight - popup.offsetHeight - 8))}px`;
  }, () => undefined);
}
