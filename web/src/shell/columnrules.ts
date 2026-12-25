// The Colors tab of the rules panel for a Table's column: a condition, a colour scale or data
// bars, for every row of the column.

import type { Rpc } from "../api";
import { isNumericKind } from "../format";
import type { Column, ColumnColorRule, ColumnCondition, Presentation } from "../protocol";
import { busy, el, FieldError, formErrors, isBusy } from "../ui";
import { section } from "./chartpanel";
import { selectBox, swatchField, type SwatchField } from "./dropdown";
import { ruleMark, type ColorItem } from "./rulespanel";

const WORDS: Record<ColumnCondition, string> = {
  greater: "Greater than", less: "Less than", between: "Between", equal: "Equal to", contains: "Contains", empty: "Is empty", not_empty: "Is not empty",
  duplicate: "Duplicate values", unique: "Unique values", top: "Top values", bottom: "Bottom values",
  above_average: "Above average", below_average: "Below average", formula: "Where a formula is true", scale: "Color scale", bar: "Data bars",
};
const DAYS: Partial<Record<ColumnCondition, string>> = { greater: "After", less: "Before", equal: "On" };

/** The conditions a column of this kind can have. */
export function conditionsFor(col: Pick<Column, "kind">): ColumnCondition[] {
  const number = isNumericKind(col.kind), day = col.kind === "date" || col.kind === "datetime";
  return [...(number || day ? ["greater", "less", "between"] as const : []), "equal", ...(number || day ? [] : ["contains"] as const), "empty", "not_empty", "duplicate", "unique",
    ...(number || day ? ["top", "bottom"] as const : []), ...(number ? ["above_average", "below_average"] as const : []), "formula"];
}

const word = (c: ColumnCondition, day: boolean) => (day && DAYS[c]) || WORDS[c];

/** A rule in words: "Between 10 and 20". */
export function ruleText(r: ColumnColorRule, day = false): string {
  const w = word(r.condition, day);
  if (r.condition === "between") return `${w} ${r.value} and ${r.and}`;
  if (r.condition === "top" || r.condition === "bottom") return `${r.condition === "top" ? "Highest" : "Lowest"} ${r.value}`;
  return r.condition === "formula" ? r.value : r.value ? `${w} ${r.value}` : w;
}

export interface ColumnRulesContext {
  rpc: Rpc;
  table: string;
  column: string;
  kind: Column["kind"];
  scales: { label: string; low: string; mid?: string; high: string }[];
  bar: string;
  field(label: string, control: HTMLElement): HTMLElement;
  input(o?: Record<string, unknown>): HTMLInputElement;
  kindOf(column: string): Column["kind"];
  /** The rule being changed, as it was; or a new one is written though there are others. */
  editing: string | null;
  adding: boolean;
  edit(rule: string): void;
  /** The rule is saved or gone. */
  done(): void;
  list(title: string, items: ColorItem[]): HTMLElement[];
  buttons(old: boolean, any: boolean, remove: () => Promise<void>, fail: (e: Error) => void): { go: HTMLButtonElement; row: HTMLElement };
  sample(fill: SwatchField): HTMLElement;
  /** Why a rule no longer works, if it does not. */
  problem(rule: number): string | undefined;
  /** The rules were saved: say so, and read them again. `to`: where in the list a new one is. */
  saved(said: string, to?: number): void;
}

const isDay = (kind: Column["kind"]) => kind === "date" || kind === "datetime";

export async function columnRules(panel: ColumnRulesContext): Promise<HTMLElement[]> {
  const p: Presentation = await panel.rpc.call("presentation", { table: panel.table }), rules = p.colors ?? [];
  const at = panel.editing === null ? -1 : rules.findIndex((r) => JSON.stringify(r) === panel.editing), old = rules[at];
  // A rule is changed as its own column has it, whichever is selected.
  const x = old ? { ...panel, column: old.column, kind: panel.kindOf(old.column) } : panel;
  const { field, input } = x, number = isNumericKind(x.kind), day = isDay(x.kind);
  const put = async (colors: ColumnColorRule[], said: string, to?: number) => {
    // Other settings may have changed since the panel was drawn.
    const now = await x.rpc.call("presentation", { table: x.table });
    await x.rpc.call("save_presentation", { table: x.table, presentation: { ...now, colors } });
    x.done();
    x.saved(said, to);
  };
  const drop = (i: number) => put(rules.filter((_, j) => j !== i), `Rule removed from ${rules[i].column}`);
  if (!old && !x.adding && rules.length) {
    // The newest first: it is the one that counts. They are kept the other way round.
    const swap = (i: number, by: number) => i + by < 0 || i + by >= rules.length ? null : async () => {
      const next = [...rules];
      next.splice(i + by, 0, ...next.splice(i, 1));
      await put(next, `Rule on ${rules[i].column} moved ${by > 0 ? "up" : "down"}`, rules.length - 1 - (i + by));
    };
    return x.list("Rules in this table", rules.map((r, i): ColorItem => ({ mark: ruleMark(r), where: r.column, what: x.problem(i) ? `Not working: ${x.problem(i)}` : ruleText(r, isDay(x.kindOf(r.column))), here: r.column === x.column,
      edit: () => x.edit(JSON.stringify(r)), up: swap(i, 1), down: swap(i, -1), remove: () => drop(i) })).reverse());
  }
  const plain = old && !old.bar && !old.scale ? old : undefined, counted = plain?.condition === "top" || plain?.condition === "bottom";
  const opts = (list: [string, string][]) => list.map(([value, label]) => el("option", { value }, label));
  const look = selectBox({ "aria-label": "Format by" }, ...opts([["condition", "A condition"], ...(number ? [["scale", "A color scale"], ["bar", "Data bars"]] as [string, string][] : [])]));
  const condition = selectBox({ "aria-label": "Condition" }, ...opts(conditionsFor(x).map((c) => [c, word(c, day)])));
  if (plain) condition.value = plain.condition; else if (old) look.value = old.bar ? "bar" : "scale";
  const type = x.kind === "date" ? "date" : "text";
  const value = input({ type, value: counted ? "" : plain?.value ?? "" }), and = input({ type, value: plain?.and ?? "" }), many = input({ value: counted ? plain!.value : "10", inputmode: "decimal" }), formula = input({ class: "side-input mono", value: plain?.condition === "formula" ? plain.value : "", placeholder: `=[@[${x.column}]]>100`, spellcheck: "false" });
  const valueField = field("Value", value), andField = field("And", and);
  const manyField = field("How many, such as 10 or 5%", many), formulaField = field("Formula, true for the rows to fill", formula);
  const fill = swatchField({ label: "Fill", color: plain?.color ?? "#D5EFE4" });
  const one = el("div", { class: "side-form" }, field("Condition", condition), valueField, andField, manyField, formulaField, el("div", { class: "side-field" }, el("span", {}, "Fill"), x.sample(fill)));
  const was = old?.scale, known = was ? x.scales.findIndex((s) => s.low === was.low.color && s.high === was.high.color && s.mid === was.mid?.color) : 0;
  const ramp = selectBox({ "aria-label": "Colors" }, ...opts([...x.scales.map((s, i): [string, string] => [String(i), s.label]), ...(known < 0 ? [["own", "Your own colors"] as [string, string]] : [])]));
  if (known !== 0) ramp.value = known < 0 ? "own" : String(known);
  const lowest = input({ placeholder: "Lowest", value: was?.low.value ?? "" }), highest = input({ placeholder: "Highest", value: was?.high.value ?? "" });
  const scale = el("div", { class: "side-form" }, field("Colors", ramp), el("div", { class: "side-pair" }, field("Minimum", lowest), field("Maximum", highest)));
  const barLow = input({ placeholder: "Automatic", value: old?.bar?.low ?? "" }), barHigh = input({ placeholder: "Automatic", value: old?.bar?.high ?? "" });
  const bars = el("div", { class: "side-form" }, el("p", { class: "side-note" }, "Green to the right of zero, red to the left of it."), el("div", { class: "side-pair" }, field("Minimum", barLow), field("Maximum", barHigh)));
  const error = el("p", { class: "side-error", role: "alert" });
  const sync = () => {
    const c = condition.value as ColumnCondition;
    one.hidden = look.value !== "condition"; scale.hidden = look.value !== "scale"; bars.hidden = look.value !== "bar";
    valueField.hidden = !["greater", "less", "between", "equal", "contains"].includes(c);
    andField.hidden = c !== "between"; manyField.hidden = c !== "top" && c !== "bottom"; formulaField.hidden = c !== "formula";
  };
  look.addEventListener("change", sync);
  condition.addEventListener("change", sync);
  sync();
  const bad = (i: HTMLInputElement, why: string): never => { throw new FieldError(i, why); };
  const amount = (i: HTMLInputElement): number => { const n = Number(i.value.replace(/,/g, "")); return i.value.trim() && Number.isFinite(n) ? n : bad(i, "Enter a number."); };
  const operand = (i: HTMLInputElement): string => {
    const t = i.value.trim();
    if (!t) return bad(i, day ? "Enter a date, such as 2026-01-31." : "Enter the value to compare with.");
    return number ? String(amount(i)) : t;
  };
  const read = (): ColumnColorRule => {
    const { column } = x;
    if (look.value === "bar") return { column, condition: "bar", value: "", color: x.bar, bar: { ...(barLow.value.trim() ? { low: amount(barLow) } : {}), ...(barHigh.value.trim() ? { high: amount(barHigh) } : {}) } };
    if (look.value === "scale") {
      const s = x.scales[Number(ramp.value)] ?? { low: was!.low.color, high: was!.high.color, mid: was!.mid?.color };
      return { column, condition: "scale", value: "", color: s.high, scale: {
        low: lowest.value.trim() ? { at: "number", value: amount(lowest), color: s.low } : { at: "lowest", color: s.low },
        ...(s.mid ? { mid: was?.mid ? { ...was.mid, color: s.mid } : { at: "percentile", value: 50, color: s.mid } } : {}),
        high: highest.value.trim() ? { at: "number", value: amount(highest), color: s.high } : { at: "highest", color: s.high },
      } };
    }
    const c = condition.value as ColumnCondition, color = fill.value;
    if (c === "between") return { column, condition: c, value: operand(value), and: operand(and), color };
    if (c === "top" || c === "bottom") return { column, condition: c, value: many.value.trim() || bad(many, "Enter how many, such as 10 or 5%."), color };
    if (c === "formula") { const f = formula.value.trim(); return { column, condition: c, value: f ? (f.startsWith("=") ? f : `=${f}`) : bad(formula, "Enter a formula, such as =[@amount]>100."), color }; }
    return { column, condition: c, value: valueField.hidden ? "" : operand(value), color };
  };
  const { go, row } = x.buttons(!!old, rules.length > 0, () => drop(at), (e) => errors.show(e));
  const form = el("form", { class: "side-section", onsubmit: (e: Event) => {
    e.preventDefault();
    if (isBusy(go)) return;
    errors.clear();
    let r: ColumnColorRule;
    try { r = read(); } catch (w) { errors.show(w); return; }
    const free = busy(go);
    (old ? put(rules.map((q, i) => (i === at ? r : q)), `Rule saved for ${x.column}`, rules.length - 1 - at) : put([...rules, r], `Rule added to ${x.column}`, 0)).catch((w: Error) => { free(); errors.show(w); }).finally(free);
  } }, field("Format by", look), one, scale, bars, el("div", { class: "side-foot" }, error, row));
  const errors = formErrors(form, error);
  return [
    el("p", { class: "side-note" }, "Applies to every row of ", el("strong", {}, x.column), ", filtered rows too."),
    form,
    ...(rules.length ? [] : [section("Rules in this table", el("p", { class: "side-note" }, "No rules yet. Add one above."))]),
  ];
}
