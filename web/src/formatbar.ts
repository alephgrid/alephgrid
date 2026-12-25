// S.01 / S.02: the cell format toolbar: bold, italic, underline, strikethrough,
// text and fill color, alignment, merge, wrap, number format, more or fewer decimals and clear
// formatting. Each change is one undo step on the server.

import type { IconName } from "./icons";
import { LINE_STYLES } from "./cellborders";
import { dropdown, swatchButton, swatchPopup } from "./shell/dropdown";
import { divider, extra, tool } from "./shell/toolbar";
import { disabledFor, el, formDialog, type MenuItem } from "./ui";
import type { CellStyle, StylePatch } from "./protocol";

export interface FormatHost {
  /** The style of the active cell, to show and toggle. */
  current(): CellStyle | undefined;
  apply(patch: StylePatch): Promise<void>;
  clear(): Promise<void>;
  /** Draw lines of a style (`thin`, `double`, ...) and colour (`#RRGGBB`, or empty). */
  border(kind: string, line: string, color: string): Promise<void>;
  /** Open the Format cells dialog. */
  more(tab: "Number" | "Border"): void;
  merge(mode: "merge" | "center" | "across" | "unmerge"): Promise<void>;
  /** The active cell is in a Table: a format goes to the whole column, and some are for ordinary
   *  cells only. */
  inTable(): boolean;
}

const NUMBER_FORMATS: { label: string; code: string }[] = [
  { label: "General", code: "" },
  { label: "Number (1,234.56)", code: "#,##0.00" },
  { label: "Whole number (1,235)", code: "#,##0" },
  { label: "Currency ($1,234.56)", code: "$#,##0.00" },
  { label: "Percent (12.35%)", code: "0.00%" },
  { label: "Date (2026-11-01)", code: "yyyy-mm-dd" },
  { label: "Time (13:45:00)", code: "hh:mm:ss" },
  { label: "Date and time", code: "yyyy-mm-dd hh:mm" },
  { label: "Scientific (1.23E+03)", code: "0.00E+00" },
  { label: "Text", code: "@" },
];

/** The same decimals with a thousands separator, or without it when there is one. */
function toggleThousands(code: string): string {
  if (code.includes(",")) return code.replace(/#,##0/g, "0").replace(/^(\$|\[\$[^\]]*\])/, "");
  const decimals = /0(\.0+)/.exec(code)?.[1];
  return `#,##0${decimals ?? (code ? "" : ".00")}`;
}

/** A number format with one more (or fewer) decimal place. */
function stepDecimals(code: string, more: boolean): string {
  const base = code === "" || code.toLowerCase() === "general" ? "0" : code;
  const m = /0(\.0*)?/.exec(base);
  if (!m) return more ? `${base}.0` : base;
  const decimals = m[1] ? m[1].length - 1 : 0;
  const next = Math.max(0, Math.min(10, decimals + (more ? 1 : -1)));
  const replacement = next ? `0.${"0".repeat(next)}` : "0";
  return base.slice(0, m.index) + replacement + base.slice(m.index + m[0].length);
}

const SIZES = [8, 9, 10, 11, 12, 13, 14, 16, 18, 20, 24, 28, 36];
const DEFAULT_SIZE = 13;

const HORIZONTAL: { value: "left" | "center" | "right"; label: string; icon: IconName }[] = [
  { value: "left", label: "Align left", icon: "alignLeft" },
  { value: "center", label: "Align center", icon: "alignCenter" },
  { value: "right", label: "Align right", icon: "alignRight" },
];

const VERTICAL: { value: string; label: string; icon: IconName }[] = [
  { value: "top", label: "Top", icon: "alignTop" },
  { value: "center", label: "Middle", icon: "alignMiddle" },
  { value: "bottom", label: "Bottom", icon: "alignBottom" },
];

const BORDERS: { kind: string; label: string; icon: IconName }[] = [
  { kind: "all", label: "All borders", icon: "borderAll" },
  { kind: "outer", label: "Outside borders", icon: "borderOuter" },
  { kind: "inner", label: "Inside borders", icon: "borderInner" },
  { kind: "top", label: "Top border", icon: "borderTop" },
  { kind: "bottom", label: "Bottom border", icon: "borderBottom" },
  { kind: "left", label: "Left border", icon: "borderLeft" },
  { kind: "right", label: "Right border", icon: "borderRight" },
  { kind: "none", label: "No borders", icon: "borderNone" },
];

/** "Percent (12.35%)" is the menu's text; the button shows "Percent". */
const shortName = (label: string) => label.replace(/ \(.*$/, "");

export function formatBar(host: FormatHost): HTMLElement & { sync(): void } {
  const toggle = (name: IconName, label: string, key: "b" | "i" | "u" | "s" | "wrap", keys?: string) => {
    const b = tool(name, label, () => void host.apply({ [key]: !(host.current()?.[key] ?? false) }), { title: keys ? `${label} (${keys})` : label });
    b.setAttribute("aria-pressed", "false");
    return b;
  };
  const toggles = {
    b: toggle("bold", "Bold", "b", "⌘B"), i: toggle("italic", "Italic", "i", "⌘I"), u: toggle("underline", "Underline", "u", "⌘U"),
    s: toggle("strike", "Strikethrough", "s"), wrap: toggle("wrap", "Wrap text", "wrap"),
  };
  const align = dropdown({ label: "Alignment", icon: "alignLeft", items: () => HORIZONTAL.map((a) => ({
    label: a.label, icon: a.icon, checked: host.current()?.h === a.value, action: () => void host.apply({ h: host.current()?.h === a.value ? "" : a.value }) })) });

  const custom = async () => {
    const v = await formDialog("Custom number format", [{ name: "code", label: "Format code", value: host.current()?.num_fmt ?? "", mono: true, hint: "For example #,##0.0, 0.00% or yyyy-mm-dd" }], "Apply");
    if (v) void host.apply({ num_fmt: v.code });
  };
  const known = () => NUMBER_FORMATS.find((f) => f.code === (host.current()?.num_fmt ?? ""));
  const format = dropdown({ label: "Number format", class: "dd-format", items: () => [
    ...NUMBER_FORMATS.map((f): MenuItem => ({ label: f.label, checked: f === known(), action: () => void host.apply({ num_fmt: f.code }) })),
    "sep", { label: "Custom…", checked: !known(), action: () => void custom() }] });
  const decimals = (more: boolean) => tool(more ? "decimalsMore" : "decimalsLess", more ? "More decimals" : "Fewer decimals",
    () => void host.apply({ num_fmt: stepDecimals(host.current()?.num_fmt ?? "", more) }));

  const code = () => host.current()?.num_fmt ?? "";
  const numberTool = (name: IconName, label: string, on: () => boolean, next: () => string) => {
    const b = tool(name, label, () => void host.apply({ num_fmt: next() }));
    b.setAttribute("aria-pressed", "false");
    return Object.assign(b, { show: () => b.setAttribute("aria-pressed", String(on())) });
  };
  const numbers = [
    numberTool("currency", "Currency", () => /^(\$|\[\$)/.test(code()), () => (/^(\$|\[\$)/.test(code()) ? "" : "$#,##0.00")),
    numberTool("percent", "Percent", () => code().includes("%"), () => (code().includes("%") ? "" : "0.00%")),
    numberTool("thousands", "Thousands separator", () => code().includes(","), () => toggleThousands(code())),
  ];
  const merge = dropdown({ label: "Merge cells", icon: "merge", items: () => [
    { label: "Merge cells", action: () => void host.merge("merge") },
    { label: "Merge and center", action: () => void host.merge("center") },
    { label: "Merge each row", action: () => void host.merge("across") },
    "sep", { label: "Unmerge cells", action: () => void host.merge("unmerge") }] });

  const size = dropdown({ label: "Font size", class: "dd-size", items: () => SIZES.map((n) => ({
    label: String(n), checked: n === (host.current()?.size ?? DEFAULT_SIZE), action: () => void host.apply({ size: n }) })) });
  const vertical = dropdown({ label: "Vertical alignment", icon: "alignBottom", items: () => VERTICAL.map((v) => ({
    label: v.label, icon: v.icon, checked: v.value === (host.current()?.v ?? "bottom"), action: () => void host.apply({ v: v.value === "bottom" ? "" : v.value }) })) });
  // The line that the borders are drawn with; choosing one opens the menu again to say where.
  let line = "thin", lineColor = "";
  const again = () => setTimeout(() => borders.click());
  const borders = dropdown({ label: "Borders", icon: "borders", items: () => [
    ...BORDERS.map((b): MenuItem => ({ label: b.label, icon: b.icon, action: () => void host.border(b.kind, line, lineColor) })),
    "sep", ...LINE_STYLES.map((l): MenuItem => ({ label: `${l.label} line`, checked: l.value === line, action: () => { line = l.value; again(); } })),
    "sep", { label: "Line color…", hint: lineColor || "Automatic", action: () => setTimeout(() => swatchPopup(borders, { label: "Line color", none: "Automatic", current: () => lineColor || undefined, pick: (c) => { lineColor = c; again(); } })) },
    { label: "More borders…", action: () => host.more("Border") }] });
  const text = swatchButton({ label: "Text color", icon: "textColor", none: "Automatic", current: () => host.current()?.color, pick: (color) => void host.apply({ color }) });
  const fill = swatchButton({ label: "Fill color", icon: "fillColor", none: "No fill", current: () => host.current()?.fill, pick: (color) => void host.apply({ fill: color }) });
  const clear = tool("clearFormat", "Clear formatting", () => void host.clear());

  const bar = el("div", { class: "format-bar", role: "toolbar", "aria-label": "Cell format" },
    format, ...numbers, decimals(false), decimals(true), divider(),
    size, toggles.b, toggles.i, toggles.u, extra(toggles.s), text, fill, borders, divider(),
    align, merge, extra(vertical), extra(toggles.wrap), extra(clear));
  const cellOnly = [size, borders, merge, vertical];
  const titles = new Map(cellOnly.map((b) => [b, b.title]));
  /** Show the active cell's format on the controls. */
  const sync = () => {
    const st = host.current();
    for (const [key, b] of Object.entries(toggles)) b.setAttribute("aria-pressed", String(!!st?.[key as keyof typeof toggles]));
    align.setIcon(HORIZONTAL.find((a) => a.value === st?.h)?.icon ?? "alignLeft");
    size.setValue(String(st?.size ?? DEFAULT_SIZE));
    vertical.setIcon(VERTICAL.find((v) => v.value === (st?.v ?? "bottom"))?.icon ?? "alignBottom");
    text.setColor(st?.color);
    fill.setColor(st?.fill);
    for (const b of numbers) b.show();
    format.setValue(shortName(known()?.label ?? "Custom"));
    const inTable = host.inTable();
    for (const b of cellOnly) disabledFor(b, inTable && "For ordinary cells only", titles.get(b) ?? "");
    format.title = inTable ? "Number format of the whole column" : "Number format";
  };
  // The grid does not exist yet: start from the defaults, not from `host`.
  size.setValue(String(DEFAULT_SIZE));
  format.setValue(NUMBER_FORMATS[0].label);
  text.setColor(undefined);
  fill.setColor(undefined);
  return Object.assign(bar, { sync });
}
