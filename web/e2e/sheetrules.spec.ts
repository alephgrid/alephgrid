// Sheet colour rules (S.10): condition matching and fills (pure functions; no server or browser).

import { expect, test } from "@playwright/test";
import type { CellStyle, SheetColorRule, SheetRules } from "../src/protocol";

// The colour helpers ask the page for a canvas when they load; these tests never draw.
const g = globalThis as { document?: unknown };
g.document ??= { addEventListener: () => {}, documentElement: { dataset: {} }, createElement: () => ({ getContext: () => null }) };
const { ruleMatches, SheetRuleView } = await import("../src/sheetrules");

const area = { row: 0, column: 0, rows: 2, columns: 2 };
const rule = (condition: string, value: string, color = "#FFC7CE"): SheetColorRule => ({ area, condition, value, color });

test("ruleMatches checks conditions on the text shown, and on the number behind it", () => {
  // The number is the cell's own, so a formatted one ("1,000") still compares.
  expect(ruleMatches(rule("greater", "10"), "1,000", 1000)).toBe(true);
  expect(ruleMatches(rule("greater", "10"), "", null)).toBe(false);
  expect(ruleMatches(rule("greater", "10"), "99", null)).toBe(false);
  expect(ruleMatches(rule("less", "10"), "9.5", 9.5)).toBe(true);
  expect(ruleMatches(rule("less", "10"), "", null)).toBe(false);
  expect(ruleMatches(rule("equal", "yes"), "yes", null)).toBe(true);
  expect(ruleMatches(rule("equal", "yes"), "Yes", null)).toBe(false);
  expect(ruleMatches(rule("equal", "5"), "$5.00", 5)).toBe(true);
  expect(ruleMatches(rule("contains", "AB"), "xabx", null)).toBe(true);
  expect(ruleMatches(rule("empty", ""), "", null)).toBe(true);
  expect(ruleMatches(rule("not_empty", ""), "", null)).toBe(false);
  expect(ruleMatches(rule("scale", "0,100"), "50", 50)).toBe(true);
  expect(ruleMatches(rule("scale", "0,100"), "n/a", null)).toBe(false);
  expect(ruleMatches(rule("unknown", ""), "x", null)).toBe(false);
});

test("the first matching rule inside its area fills a cell, and a cell's own fill wins", () => {
  const fill = (rules: SheetRules, own: CellStyle | undefined, text: string, r: number, c: number) => {
    const view = new SheetRuleView();
    view.set(rules);
    return view.style(own, r, c, () => text, () => (text === "" || isNaN(Number(text)) ? null : Number(text)));
  };
  const rules: SheetRules = { colors: [rule("greater", "5", "#00FF00"), rule("not_empty", "", "#0000FF")], validations: [] };
  expect(fill(rules, undefined, "7", 0, 0)).toEqual({ fill: "#00FF00" });
  expect(fill(rules, { b: true }, "1", 1, 1)).toEqual({ b: true, fill: "#0000FF" });
  expect(fill(rules, undefined, "7", 2, 0)).toBeUndefined();
  expect(fill(rules, { fill: "#123456" }, "7", 0, 0)).toEqual({ fill: "#123456" });
  const scale: SheetRules = { colors: [rule("scale", "0,100", "#FF0000")], validations: [] };
  expect(fill(scale, undefined, "0", 0, 0)).toEqual({ fill: "#FF000028" });
  expect(fill(scale, undefined, "100", 0, 0)).toEqual({ fill: "#FF0000ff" });
});
