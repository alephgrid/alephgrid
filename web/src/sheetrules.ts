// S.10: how a sheet's rules look in its cells: fills, colour scales and bars, the arrow of a
// list, and the mark on a value its rule does not allow. The panel that edits them is
// shell/rulespanel.ts.

import { parseColor } from "./contrast";
import type { CellStyle, ColorScale, RuleProblem, RuleScale, SheetColorRule, SheetRules, SheetValidation } from "./protocol";
import { areaContains } from "./sheetarea";

/** The bar a rule draws in a cell, in shares of the cell's width: from the zero line to the
 *  number. `axis`: the rule's cells hold numbers on both sides of zero, so the line is drawn. */
export interface CellBar { zero: number; end: number; axis: boolean }

/** Whether a colour rule's condition holds for a cell showing `t` whose number is `n`. */
export function ruleMatches(x: SheetColorRule, t: string, n: number | null): boolean {
  const v = Number(x.value.replace(/,/g, ""));
  switch (x.condition) {
    case "greater": return n !== null && n > v;
    case "less": return n !== null && n < v;
    case "equal": return t === x.value || (n !== null && x.value.trim() !== "" && n === v);
    case "contains": return t.toLowerCase().includes(x.value.toLowerCase());
    case "empty": return t === "";
    case "not_empty": return t !== "";
    case "scale": case "bar": return n !== null;
    default: return false;
  }
}

/** The colour of a number between the points of a scale. */
export function scaleColor(s: ColorScale, at: RuleScale, n: number): string {
  const points: [number, string][] = [[at.low, s.low.color], ...(s.mid && at.mid !== undefined ? [[at.mid, s.mid.color] as [number, string]] : []), [at.high, s.high.color]];
  if (n <= points[0][0]) return points[0][1];
  for (let i = 1; i < points.length; i++) {
    const [a, from] = points[i - 1], [b, to] = points[i];
    if (n > b) continue;
    const x = parseColor(from), y = parseColor(to), t = b > a ? (n - a) / (b - a) : 1;
    if (!x || !y) return to;
    return `#${[0, 1, 2].map((k) => Math.round(x[k] + (y[k] - x[k]) * t).toString(16).padStart(2, "0")).join("")}`;
  }
  return points[points.length - 1][1];
}

/** A scale's colour on the dark sheet: a tint of it, so the light text stays; white, the usual
 *  middle, is no tint at all. The rule keeps the colour that was chosen. */
function onTheme(color: string): string {
  if (document.documentElement.dataset.theme !== "dark") return color;
  const c = parseColor(color);
  if (!c) return color;
  const strength = Math.min(1, (1 - Math.min(...c) / 255) * 2);
  return `${color}${Math.round(strength * 0.45 * 255).toString(16).padStart(2, "0")}`;
}

/** What is typed for each kind of rule, in words: "a number from 1 to 5". */
export function allows(v: SheetValidation, day: (n: number) => string, cells: (f: NonNullable<SheetValidation["from"]>) => string): string {
  const kind = v.kind ?? (v.list?.length || v.from ? "list" : "number");
  if (kind === "list") {
    if (v.from) return `a value from ${cells(v.from)}`;
    const some = (v.list ?? []).slice(0, 4).join(", ");
    return `${some}${(v.list?.length ?? 0) > 4 ? ` and ${v.list!.length - 4} more` : ""}`;
  }
  const w = kind === "date" ? day : (n: number) => String(n);
  const span = v.min !== undefined && v.max !== undefined ? ` from ${w(v.min)} to ${w(v.max)}`
    : v.min !== undefined ? ` ${w(v.min)} or ${kind === "date" ? "later" : "more"}` : v.max !== undefined ? ` ${w(v.max)} or ${kind === "date" ? "earlier" : "less"}` : "";
  if (kind === "text") return `text${span ? ` of${span} characters` : ""}${v.contains ? ` that contains “${v.contains}”` : ""}`;
  return `${kind === "date" ? "a date" : kind === "whole" ? "a whole number" : "a number"}${span}`;
}

/** The rules of the open sheet, with what the server found out about them. */
export class SheetRuleView {
  rules: SheetRules = { colors: [], validations: [] };
  private scales = new Map<number, RuleScale>();
  private wrong = new Map<string, string>();

  set(rules: SheetRules): void { this.rules = rules; }
  setScales(list: RuleScale[]): void { this.scales = new Map(list.map((s) => [s.rule, s])); }
  setProblems(list: RuleProblem[]): void { this.wrong = new Map(list.map((p) => [`${p.row}:${p.column}`, p.why])); }
  get hasScales(): boolean { return this.rules.colors.some((r) => r.scale || r.bar); }

  /** Why a cell's value breaks its rule, if it does. */
  problem(r: number, c: number): string | undefined { return this.wrong.get(`${r}:${c}`); }

  /** The list rule of a cell. */
  list(r: number, c: number): SheetValidation | undefined {
    return this.rules.validations.find((v) => (v.list?.length || v.from) && areaContains(v.area, r, c));
  }

  /** Cell (r, c)'s own style with the fill of the first matching colour rule; its own fill wins.
   *  `text` and `number` are read only when a rule covers the cell. */
  style(own: CellStyle | undefined, r: number, c: number, text: () => string, number: () => number | null): CellStyle | undefined {
    if (own?.fill) return own;
    for (const [i, x] of this.rules.colors.entries()) {
      if (x.bar || !areaContains(x.area, r, c) || !ruleMatches(x, text(), number())) continue;
      if (x.condition !== "scale") return { ...(own ?? {}), fill: x.color };
      const at = this.scales.get(i);
      if (x.scale) return at ? { ...(own ?? {}), fill: onTheme(scaleColor(x.scale, at, number()!)) } : own;
      // A shade by "low,high", from before scales had points.
      const [lo, hi] = x.value.split(",").map(Number);
      const t = Math.max(0, Math.min(1, (number()! - lo) / ((hi - lo) || 1)));
      return { ...(own ?? {}), fill: `${x.color}${Math.round(40 + t * 215).toString(16).padStart(2, "0")}` };
    }
    return own;
  }

  bar(r: number, c: number, number: () => number | null): CellBar | undefined {
    for (const [i, x] of this.rules.colors.entries()) {
      if (!x.bar || !areaContains(x.area, r, c)) continue;
      const at = this.scales.get(i), n = number();
      if (!at || n === null) return undefined;
      const share = (v: number) => Math.max(0, Math.min(1, (v - at.low) / (at.high - at.low || 1)));
      // Numbers under zero go the other way from the same line.
      return { zero: share(0), end: share(n), axis: at.low < 0 };
    }
    return undefined;
  }
}
