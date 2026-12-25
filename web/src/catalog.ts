import data from "../../crates/alephgrid-core/data/function_catalog.json";
import { columnIndex, columnLetter } from "./format";
import { argumentsOf, exampleCall, inUse } from "./functions";
import type { WorkbookFunction } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { dialogParts, el, openModal } from "./ui";

export const builtinFunctions = data.functions.filter(f => f.sheet_status === "registered" && f.signature !== null);

const plural = (n: number, noun: string) => `${n} ${noun}${n === 1 ? "" : "s"}`;

/** The functions people wrote in this workbook, and the place to change them. */
interface CustomFunctions { list(): Promise<WorkbookFunction[]>; manage(name?: string): void; canInsert(): boolean; insert(name: string): void }
const WHERE: Record<string, string> = {
  formula: "Works in cells and in table columns.",
  python: "Python. Works in cells and in table columns.",
  sql: "SQL. Works in cells, in table columns and in SQL queries.",
};

/** Read-only, bounded catalog UI. Recognition never implies certified compatibility. */
export function formulaHelp(custom: CustomFunctions): () => void {
  let own: WorkbookFunction[] = [];
  const search = el("input", { type: "search", "aria-label": "Search functions", placeholder: "Name or category" });
  const support = selectBox({ "aria-label": "Where it works" },
    el("option", { value: "all" }, "All functions"),
    el("option", { value: "registered" }, "Work in cells"),
    el("option", { value: "not_registered" }, "Not available yet"),
    el("option", { value: "table" }, "Work in table columns"),
    el("option", { value: "custom" }, "Custom functions"));
  const list = el("div", { class: "catalog-list", "aria-label": "Matching functions", role: "region" });
  const details = el("section", { class: "catalog-details", tabindex: "0", "aria-label": "Function details" });
  const count = el("p", { role: "status" });
  // One stop for Tab; the arrow keys, Home and End move in the list.
  let at = 0;
  const go = (i: number) => {
    const items = list.children as HTMLCollectionOf<HTMLElement>;
    items[at]?.setAttribute("tabindex", "-1");
    at = Math.max(0, Math.min(items.length - 1, i));
    items[at].tabIndex = 0;
    return items[at];
  };
  list.addEventListener("keydown", (e) => {
    const to = e.key === "ArrowDown" ? at + 1 : e.key === "ArrowUp" ? at - 1 : e.key === "PageDown" ? at + 10 : e.key === "PageUp" ? at - 10 : e.key === "Home" ? 0 : e.key === "End" ? list.children.length - 1 : -2;
    if (to === -2) return;
    e.preventDefault();
    go(to).focus();
  });
  const manage = (name?: string) => { modal.close(); custom.manage(name); };
  const signature = (name: string, args: string) => el("pre", { class: "catalog-signature" }, el("strong", {}, name), args);
  const showOwn = (f: WorkbookFunction) => {
    const d = inUse(f), example = exampleCall(f, true);
    details.replaceChildren(el("h3", {}, f.name), signature(f.name, `(${argumentsOf(d).join(", ")})`), el("p", {}, d.documentation || "No description yet."),
      example ? el("div", {}, el("h4", {}, "Example"), el("p", {}, el("code", {}, example))) : "",
      el("p", { class: "catalog-where" }, `A custom function of this workbook. ${WHERE[d.kind]}`),
      el("div", {}, el("button", { class: "btn", type: "button", onclick: () => manage(f.name) }, "Open function")));
    offer(f.name);
  };
  let chosen: string | null = null;
  const insert = el("button", { class: "btn btn-primary", type: "button", hidden: !custom.canInsert(), title: "Begin a formula with this function in the active cell", onclick: () => { if (chosen) { modal.close(); custom.insert(chosen); } } }, "Insert");
  const offer = (name: string | null) => { chosen = name; insert.disabled = !name; };
  /** The rules of the arguments, without what is there for the makers of the list. */
  const plain = (rule: string) => rule.replace(/ with the local patch/g, "").split(/(?<=\.) /).filter((s) => !/certif|verified/i.test(s)).join(" ").replace(/\bErrors? propagates?\b/g, "Errors pass through").replace(/\berrors? propagates?\b/g, "errors pass through");
  /** The cells an example reads, as a small sheet. */
  const cells = (formulas: string[]) => {
    const read = formulas.flatMap((f) => [...f.replace(/"[^"]*"/g, "").matchAll(/\$?\b([A-G])\$?([1-8])\b(?::\$?([A-G])\$?([1-8]))?/g)]);
    if (!read.length) return null;
    const at = (m: RegExpMatchArray, end: boolean) => ({ c: columnIndex((end && m[3]) || m[1]), r: Number((end && m[4]) || m[2]) - 1 });
    const ends = read.flatMap((m) => [at(m, false), at(m, true)]), rows = Math.max(...ends.map((x) => x.r)) + 1;
    const c0 = Math.min(...ends.map((x) => x.c)), c1 = Math.max(...ends.map((x) => x.c)), columns = Array.from({ length: c1 - c0 + 1 }, (_, i) => c0 + i);
    const value = (r: number, c: number) => data.fixture.find((x) => x.row === r && x.column === c)?.value.replace(/^'/, "") ?? "";
    return el("table", { "aria-label": "Cells of the example" }, el("thead", {}, el("tr", {}, el("th", { "aria-label": "Row" }), ...columns.map((c) => el("th", { scope: "col" }, columnLetter(c))))),
      el("tbody", {}, ...Array.from({ length: rows }, (_, r) => el("tr", {}, el("th", { scope: "row" }, String(r + 1)),
        ...columns.map((c) => { const v = value(r, c); return el("td", { class: /^-?[\d.]+$/.test(v) ? "number" : "" }, v); })))));
  };
  const show = (f: typeof data.functions[number]) => {
    const works = f.sheet_status === "registered", table = "table_modes" in f && f.table_status === "supported";
    const args = ("arguments" in f ? f.arguments : undefined) ?? [], gaps = f.verification_cases.filter((c) => c.status !== "verified");
    const open = f.signature?.indexOf("(") ?? -1;
    details.replaceChildren(el("h3", {}, f.name),
      f.signature ? signature(open < 0 ? f.signature : f.signature.slice(0, open), open < 0 ? "" : f.signature.slice(open)) : "",
      el("p", {}, `${f.summary.replace(/\.$/, "")}.`),
      args.length ? el("div", {}, el("h4", {}, "Arguments"), el("dl", { class: "catalog-arguments" },
        ...args.flatMap((a) => [el("dt", {}, el("code", {}, a.name)), el("dd", {}, plain(a.rule))]))) : "",
      f.examples.length ? el("div", { class: "catalog-example" }, el("h4", {}, f.examples.length === 1 ? "Example" : "Examples"), cells(f.examples.map((e) => e.formula)),
        ...f.examples.map((e) => el("p", {}, el("code", {}, e.formula), " gives ", el("strong", {}, e.expected)))) : "",
      gaps.length ? el("div", {}, el("h4", {}, "Known differences from other spreadsheets"), el("ul", {}, ...gaps.map((c) => el("li", {}, `${c.mode[0].toUpperCase()}${c.mode.slice(1)}: `, el("code", {}, c.formula))))) : "",
      el("p", { class: "catalog-where" }, !works ? "Not available in cells yet." : table ? "Works in cells and in table columns." : "Works in cells, not in table columns yet."));
    offer(works ? f.name : null);
    details.scrollTop = 0;
  };
  const render = () => {
    const q = search.value.trim().toLowerCase();
    const matches = data.functions.filter(f => (support.value === "all" || f.sheet_status === support.value || (support.value === "not_registered" && f.sheet_status !== "registered") || (support.value === "table" && f.table_status === "supported"))
      && `${f.name} ${f.category} ${f.summary}`.toLowerCase().includes(q));
    const mine = support.value === "all" || support.value === "custom" ? own.filter((f) => `${f.name} custom ${inUse(f).documentation}`.toLowerCase().includes(q)) : [];
    const all = [...mine.map((f) => ({ name: f.name, own: true, open: () => showOwn(f) })), ...matches.map((f) => ({ name: f.name, own: false, open: () => show(f) }))];
    count.textContent = plural(all.length, "function");
    const open = (i: number) => { [...list.children].forEach((x, j) => (i === j ? x.setAttribute("aria-current", "true") : x.removeAttribute("aria-current"))); all[i].open(); };
    list.scrollTop = 0;
    at = 0;
    list.replaceChildren(...all.map((f, i) => el("button", { class: "catalog-item", type: "button", tabindex: i ? "-1" : "0", onclick: () => { go(i); open(i); } }, f.name, f.own ? el("span", { class: "fn-lang" }, "Custom") : null)));
    if (all.length) open(0); else { details.replaceChildren(el("p", {}, "No function matches.")); offer(null); }
  };
  search.addEventListener("input", render); support.addEventListener("change", render);
  const panel = el("section", { class: "dialog sheet-dialog wide catalog-dialog" }, ...dialogParts("Function help", [
    el("div", { class: "catalog-find" }, el("label", { class: "field" }, el("span", {}, "Search functions"), search), el("label", { class: "field" }, el("span", {}, "Where it works"), support)),
    el("div", { class: "catalog-columns" }, el("div", { class: "catalog-side" }, count, list), details)],
    [el("button", { class: "btn", type: "button", onclick: () => manage() }, "Custom functions…"), el("div", { class: "spacer" }), el("button", { class: "btn", type: "button", onclick: () => modal.close() }, "Close"), insert], () => modal.close()));
  const modal = openModal(panel, () => modal.close());
  render(); search.focus();
  custom.list().then((f) => { own = f.sort((a, b) => a.name.localeCompare(b.name)); if (own.length && !list.scrollTop) render(); }, () => { /* the built-in functions still show */ });
  return () => modal.close();
}
