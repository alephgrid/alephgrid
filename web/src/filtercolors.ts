// Colours in the filter popup: the ones a column's cells have, to filter or sort by.
import "./celltools.css";
import type { ColumnColorRule, ColumnRuleValue, Filter } from "./protocol";
import { colorName } from "./shell/dropdown";
import { el, showMenu } from "./ui";

export interface ColorChoice {
  /** What it is the colour of. */
  of: "Cell color" | "Text color" | "Color rule";
  /** `#RRGGBB`; null: cells without one. */
  color: string | null;
  /** More words for it, such as what a rule says. */
  about?: string;
  /** The filter goes by it now. */
  on?: boolean;
  filter(): Promise<void>;
  /** Sort: the cells that have it first, or last. */
  sort?(last: boolean): Promise<void>;
}

/** Names of a list of colours: two that would be called the same get their codes too. */
export function colorNames(all: (string | null)[]): (color: string) => string {
  const said = [...new Set(all.filter((c): c is string => !!c).map((c) => c.toUpperCase()))].map(colorName);
  return (color) => { const name = colorName(color); return said.filter((x) => x === name).length > 1 ? `${name} ${color.toUpperCase()}` : name; };
}

const nameOf = (c: ColorChoice, colorName: (color: string) => string) => c.about ?? (c.color ? colorName(c.color) : c.of === "Text color" ? "Automatic" : "No fill");

/** The section of the popup; `done` closes the popup before a choice runs. Null without colours. */
export function colorSection(all: ColorChoice[], done: () => void): HTMLElement | null {
  const groups = (["Cell color", "Text color", "Color rule"] as const).map((of) => all.filter((c) => c.of === of)).filter((g) => g.some((c) => c.color));
  if (!groups.length) return null;
  const names = colorNames(all.filter((c) => !c.about).map((c) => c.color)), called = (c: ColorChoice) => nameOf(c, names);
  return el("div", { class: "fp-colors" }, ...groups.map((group) => el("div", { role: "group", "aria-label": group[0].of }, el("span", { class: "fc-of" }, group[0].of),
    el("div", { class: "fc-list" }, ...group.map((c) => {
      const chip = el("span", { class: `swatch-chip${c.color ? "" : " fc-none"}`, "aria-hidden": "true" });
      if (c.color) chip.style.background = c.color;
      const button = el("button", { class: "btn fc-chip", type: "button", "aria-haspopup": "menu", "aria-pressed": String(!!c.on), title: `${group[0].of}: ${called(c)}`,
        onclick: () => {
          const r = button.getBoundingClientRect(), pick = (run: () => Promise<void>) => () => { done(); void run(); };
          showMenu([
            { label: "Show only these rows", action: pick(() => c.filter()) },
            ...(c.sort ? [{ label: "Sort: these rows first", action: pick(() => c.sort!(false)) }, { label: "Sort: these rows last", action: pick(() => c.sort!(true)) }] : []),
          ], r.left, r.bottom + 4, { label: `${group[0].of}: ${called(c)}`, above: r.top - 4 });
        } }, chip, el("span", {}, called(c)));
      return button;
    })))));
}

const WORDS: Partial<Record<ColumnColorRule["condition"], (r: ColumnColorRule) => string>> = {
  greater: (r) => `Greater than ${r.value}`, less: (r) => `Less than ${r.value}`, between: (r) => `${r.value} to ${r.and ?? ""}`, equal: (r) => `Equal to ${r.value}`,
  contains: (r) => `Contains ${r.value}`, empty: () => "Empty", not_empty: () => "Not empty", top: (r) => `Top ${r.value}`, bottom: (r) => `Bottom ${r.value}`,
  above_average: () => "Above average", below_average: () => "Below average",
};

/** A Table's colours come from its rules: the condition of a rule as filters of its column, and
 *  the sort that brings its rows together, when there are ones. */
export function ruleFilters(rule: ColumnColorRule, i: number, values: ColumnRuleValue[]): { about: string; filters: Filter[]; largestFirst?: boolean } | null {
  const at = values.find((v) => v.rule === i)?.at, about = WORDS[rule.condition]?.(rule);
  if (!about) return null;
  const f = (op: Filter["op"], value: unknown = null): Filter => ({ column: rule.column, op, value: value as Filter["value"] });
  switch (rule.condition) {
    case "greater": return { about, filters: [f("gt", rule.value)], largestFirst: true };
    case "less": return { about, filters: [f("lt", rule.value)], largestFirst: false };
    case "between": return { about, filters: [f("gte", rule.value), f("lte", rule.and ?? "")] };
    case "equal": return { about, filters: [f("eq", rule.value)] };
    case "contains": return { about, filters: [f("contains", rule.value)] };
    case "empty": return { about, filters: [f("is_empty")] };
    case "not_empty": return { about, filters: [f("not_empty")] };
    case "top": return at === undefined ? null : { about, filters: [f("gte", at)], largestFirst: true };
    case "bottom": return at === undefined ? null : { about, filters: [f("lte", at)], largestFirst: false };
    case "above_average": return at === undefined ? null : { about, filters: [f("gt", at)], largestFirst: true };
    case "below_average": return at === undefined ? null : { about, filters: [f("lt", at)], largestFirst: false };
    default: return null;
  }
}
