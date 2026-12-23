import data from "../../crates/alephgrid-core/data/function_catalog.json";
import { argumentsOf, exampleCall, inUse } from "./functions";
import type { WorkbookFunction } from "./protocol";
import { selectBox } from "./shell/dropdown";
import { el, openModal } from "./ui";

export const builtinFunctions = data.functions.filter(f => f.sheet_status === "registered" && f.signature !== null);

const plural = (n: number, noun: string) => `${n} ${noun}${n === 1 ? "" : "s"}`;

/** Fixture cells as entered: a leading apostrophe stores text, `=` a formula, nothing an empty cell. */
function fixtureInput(row: number, column: number): string {
  const v = data.fixture.find(x => x.row === row && x.column === column)?.value;
  return v === undefined ? "(empty)" : v;
}

/** The functions people wrote in this workbook, and the place to change them. */
interface CustomFunctions { list(): Promise<WorkbookFunction[]>; manage(name?: string): void }
const WHERE: Record<string, string> = {
  formula: "Works in cells and in Table columns.",
  python: "Python. Works in cells and in Table columns.",
  sql: "SQL. Works in cells, in Table columns and in SQL queries.",
};

/** Read-only, bounded catalog UI. Recognition never implies certified compatibility. */
export function formulaHelp(custom: CustomFunctions): () => void {
  let own: WorkbookFunction[] = [];
  const search = el("input", { type: "search", "aria-label": "Search built-in formulas", placeholder: "Search name or category" });
  const support = selectBox({ "aria-label": "Formula availability" },
    el("option", { value: "all" }, "All formulas"),
    el("option", { value: "registered" }, "Work in cells"),
    el("option", { value: "not_registered" }, "Not available yet"),
    el("option", { value: "table" }, "Work in Table columns"),
    el("option", { value: "custom" }, "Custom functions"));
  const list = el("div", { class: "catalog-list", "aria-label": "Matching formulas", role: "region" });
  const details = el("section", { class: "catalog-details", "aria-label": "Formula details" });
  const count = el("p", { role: "status" });
  const manage = (name?: string) => { modal.close(); custom.manage(name); };
  const showOwn = (f: WorkbookFunction) => {
    const d = inUse(f), example = exampleCall(f, true);
    details.replaceChildren(el("h3", {}, f.name), el("p", {}, d.documentation || "No description yet."),
      el("pre", {}, `${f.name}(${argumentsOf(d).join(", ")})`), el("p", {}, `A custom function of this workbook. ${WHERE[d.kind]}`),
      example ? el("p", {}, el("code", {}, example)) : "", el("button", { class: "btn btn-small", type: "button", onclick: () => manage(f.name) }, "Open function"));
  };
  const show = (f: typeof data.functions[number]) => {
    details.replaceChildren(el("h3", {}, f.name), el("p", {}, f.summary),
      el("p", {}, f.sheet_status === "registered" ? "Works in cells." : "Not available in cells."),
      el("p", {}, "table_modes" in f && f.table_status === "supported"
        ? "Works in Table columns."
        : "Does not work in Table columns yet."),
      el("pre", {}, f.signature ?? "No description of its arguments yet."),
      // Notes about how the list was checked are for its makers.
      ...[f.argument_modes, ...f.limitations].filter((s) => s && !/certif|compatibility (claim|guarantee)|registry|verified case/i.test(s)).map(s => el("p", {}, s)));
    const args = ("arguments" in f ? f.arguments : undefined) ?? [];
    if (args.length) details.append(el("h4", {}, "Arguments"), el("dl", { class: "catalog-arguments" },
      ...args.flatMap(a => [el("dt", {}, el("code", {}, a.name)), el("dd", {}, a.rule, " ", el("span", { class: "muted" }, `Cases: ${a.cases.join(", ")}`))])));
    if (f.examples.length) {
      const fixture = el("table", {}, el("caption", {}, "Example inputs in A1:C4"),
        el("thead", {}, el("tr", {}, ...["Row", "A", "B", "C"].map(s => el("th", { scope: "col" }, s)))));
      const body = el("tbody");
      for (let r = 0; r < 4; r++) body.append(el("tr", {}, el("th", { scope: "row" }, String(r + 1)),
        ...[0, 1, 2].map(c => el("td", {}, data.fixture.find(x => x.row === r && x.column === c)?.value ?? ""))));
      fixture.append(body);
      const typed = el("table", {}, el("caption", {}, "Example inputs in F1:G8"),
        el("thead", {}, el("tr", {}, ...["Row", "F", "G"].map(s => el("th", { scope: "col" }, s)))));
      const typedBody = el("tbody");
      for (let r = 0; r < 8; r++) typedBody.append(el("tr", {}, el("th", { scope: "row" }, String(r + 1)),
        ...[5, 6].map(c => el("td", {}, fixtureInput(r, c)))));
      typed.append(typedBody);
      details.append(fixture, typed, ...f.examples.map(e => el("p", {}, el("code", {}, e.formula), " → ", el("strong", {}, e.expected))),
        el("p", { class: "muted" }, "These examples are tested."));
    } else details.append(el("p", {}, "No example yet."));
    if (f.verification_cases.length) {
      const verified = f.verification_cases.filter(c => c.status === "verified").length;
      const evidence = el("details", {}, el("summary", {}, `${plural(verified, "tested case")}, ${plural(f.verification_cases.length - verified, "known gap")}`),
        el("p", {}, "They use the inputs above. The expected results come from the source named with each case."));
      for (const c of f.verification_cases) evidence.append(el("p", {},
        el("strong", {}, `${c.status === "verified" ? "Tested case" : "Known gap"}: ${c.mode}`),
        ` (${c.id}) · `, el("code", {}, c.formula), " → expected ", el("code", {}, JSON.stringify(c.expected)),
        c.note ? ` · ${c.note}` : "", el("br"), el("span", { class: "muted" }, `Source: ${c.oracle}`)));
      details.append(evidence);
    }
  };
  const render = () => {
    const q = search.value.trim().toLowerCase();
    const matches = data.functions.filter(f => (support.value === "all" || f.sheet_status === support.value || (support.value === "not_registered" && f.sheet_status !== "registered") || (support.value === "table" && f.table_status === "supported"))
      && `${f.name} ${f.category} ${f.summary}`.toLowerCase().includes(q));
    const mine = support.value === "all" || support.value === "custom" ? own.filter((f) => `${f.name} custom ${inUse(f).documentation}`.toLowerCase().includes(q)) : [];
    const all = [...mine.map((f) => ({ name: f.name, own: true, open: () => showOwn(f) })), ...matches.map((f) => ({ name: f.name, own: false, open: () => show(f) }))];
    count.textContent = plural(all.length, "formula");
    const open = (i: number) => { [...list.children].forEach((x, j) => (i === j ? x.setAttribute("aria-current", "true") : x.removeAttribute("aria-current"))); all[i].open(); };
    list.scrollTop = 0;
    list.replaceChildren(...all.map((f, i) => el("button", { class: "catalog-item", type: "button", onclick: () => open(i) }, f.name, f.own ? el("span", { class: "fn-lang" }, "Custom") : null)));
    if (all.length) open(0); else details.replaceChildren(el("p", {}, "No matching formulas."));
  };
  search.addEventListener("input", render); support.addEventListener("change", render);
  const panel = el("section", { class: "dialog catalog-dialog" }, el("h2", {}, "Formula help"),
    el("p", {}, "Formulas for cells. Columns in a Table can use SQL expressions too."),
    el("div", { class: "catalog-find" }, el("label", { class: "field" }, el("span", {}, "Search formulas"), search), el("label", { class: "field" }, el("span", {}, "Availability"), support)), count,
    el("div", { class: "catalog-columns" }, list, details),
    el("div", { class: "dialog-actions" }, el("button", { class: "btn", type: "button", onclick: () => manage() }, "Custom functions…"), el("div", { class: "spacer" }), el("button", { class: "btn", onclick: () => modal.close() }, "Close")));
  const modal = openModal(panel, () => modal.close());
  render(); search.focus();
  custom.list().then((f) => { own = f.sort((a, b) => a.name.localeCompare(b.name)); if (own.length && !list.scrollTop) render(); }, () => { /* the built-in functions still show */ });
  return () => modal.close();
}
